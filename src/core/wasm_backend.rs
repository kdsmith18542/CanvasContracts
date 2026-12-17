//! CoreIR v1 -> `baals-wasm-v1` WASM back end.
//!
//! Compiles CoreIR contracts into deterministic WASM for the BaaLS node. The
//! supported subset is:
//!
//! - one or more uniquely named handlers (`memory` is reserved) with a `by
//!   anyone` guard and no queued sends (graph lowering produces a single
//!   handler);
//! - handler parameters of type `uint`, `bool`, `text`, `address` or `bytes`,
//!   decoded from BaaLS's bincode `Vec<Vec<u8>>` arguments at
//!   `(args_ptr, args_len)` (canonical bytes described below);
//! - storage maps keyed by `text`, `address`, `bytes`, `u128` or `bool` with
//!   value types `u128`/asset, `text`/address, `bool`, `bytes` or `unit`,
//!   including bounded `Map<K, V, N>` maps (`max_entries` enforcement uses
//!   reserved per-map count and presence keys because the host cannot count
//!   or test key existence directly);
//! - handler typestate (`states`, `initial_state`, `in_state`, `next_state`
//!   and `SetState`), stored under the reserved NUL-prefixed storage key
//!   `b"\0canvas.typestate"`;
//! - `Bind` of `UInt`/`Bool`/`Text`/`Bytes` expressions (`CheckedBinOp`,
//!   `Compare`, `And`/`Or`/`Not`, `CallerAddress`, `ContractId`,
//!   `BlockHeight`, `Now`, `HashSha256`, `StorageGet`, `StorageTake`,
//!   `AssetMerge`, constants), including `linear: true` binds;
//! - `PutStorage`, `Emit`, `Revert` and run-time `If`.
//!
//! Values live in 24-byte slots in linear memory: the first 16 bytes hold the
//! payload (two little-endian i64 limbs for `u128`; pointer/length for text and
//! bytes) and offset 16 holds the tag (`1` bool, `2` uint, `4` text, `5`
//! bytes). u128 arithmetic is checked with generated helpers that trap on
//! overflow, underflow, division by zero or type mismatches.
//!
//! Storage uses the BaaLS `env.baals_storage_*` host functions with
//! deterministic keys (`<map name> 0x00 <encoded key>`; text/address keys are
//! UTF-8, bytes keys raw, uint keys 16 little-endian bytes, bool keys one byte)
//! and value encodings (16-byte little-endian u128 limbs, one byte for bool,
//! raw bytes for text/bytes). Amount maps read-modify-write with checked
//! addition; `StorageTake` subtracts with checked underflow, removes entries
//! that reach zero through `env.baals_storage_remove` and yields the taken
//! amount; scalar maps overwrite and return typed defaults when missing.
//! Bounded maps (`max_entries: Some(N)`) additionally maintain a reserved
//! NUL-prefixed 4-byte little-endian entry count
//! (`\0canvas.map_count\0<map name>`) and one non-empty 1-byte presence marker
//! per occupied entry (`\0canvas.map_present\0<map name> 0x00 <encoded key>`).
//! `PutStorage` of a new key traps when the count is already at least `N`,
//! updates to existing keys do not change the count, and `StorageTake`
//! removing an entry deletes its marker and decrements the count so the slot
//! can be reused. Markers are necessary because `baals_storage_read` returns
//! `0` both for a missing key and for a stored empty value (empty text/bytes).
//! Typestate guards and transitions use `$state_check`/`$state_set` against
//! the reserved state key; a wrong or undeclared state traps.
//!
//! Events are emitted through `env.baals_emit_event` with the UTF-8 event name
//! as topic and a compact tagged encoding of the event operands as data:
//! `tag`, then 16 bytes for uint, 1 byte for bool, or a 4-byte little-endian
//! length followed by raw bytes for text/bytes.
//!
//! Each handler is exported under its CoreIR name with the BaaLS ABI
//! `(args_ptr: i32, args_len: i32) -> i32`, writing an 8-byte little-endian
//! i64 result at offset 0 and returning `8`. The result is the last top-level
//! `GraphResult` operand when it is a `u128` or `bool` (otherwise 0), matching
//! the legacy graph result convention. A single parameterless handler named
//! `main` keeps the original `$main_impl` WASM bytes; when no handler is named
//! `main`, a fail-closed `main` export traps so BaaLS's fallback dispatch for
//! unknown methods cannot run an unrelated handler.
//!
//! Handler arguments use BaaLS's bincode encoding of `Vec<Vec<u8>>`: a
//! little-endian `u64` count, then for each argument a little-endian `u64`
//! length followed by raw bytes. Each argument's raw bytes are canonical for
//! its parameter type: 16-byte little-endian limbs for `uint`, one byte `0`/`1`
//! for `bool`, raw UTF-8 bytes for `text`/`address`, and raw bytes for
//! `bytes`. The decoder traps on wrong argument count, wrong length, non-0/1
//! bools, trailing bytes, integer/end overflow, or arguments overlapping the
//! static data region; `text`/`bytes` payloads are copied out of the argument
//! buffer before the handler runs.

use super::interp::{CHRONO_QUERY_FAILED, VIEW_FAILED};
use super::{
    CallerSpec, ChronoOp, CoreContract, CoreType, ExprKind, Handler, Literal, Operand, SendMessage,
    Stmt, ValueId,
};
use crate::core::graph_lowering::RESULT_EVENT;
use std::collections::{BTreeMap, BTreeSet};

const HOST_OUT: u32 = 0x100;
/// bincode `Vec<Vec<u8>>` with no elements: the argument list of a send.
const SEND_NO_ARGS: [u8; 8] = [0; 8];
const SEND_BAD_RECIPIENT: &str = "send recipient is not a 32-byte BaaLS contract id";
const SEND_BAD_PAYEE: &str = "payment recipient is not a 32-byte BaaLS wallet key";
const SEND_AMOUNT_TOO_LARGE: &str = "send amount exceeds the BaaLS value range";

/// The asset a BaaLS chain moves natively; contract-declared assets live in
/// contract storage and have no host transfer.
const NATIVE_ASSET: &str = "Native";
/// Route of a plain payment (the graph's TransferValue node): the recipient is
/// a wallet, paid with `baals_transfer_value` instead of a contract call.
const NATIVE_ROUTE: &str = "native";

/// Export tail for a handler with a result: the low 8 bytes, then the high
/// limb and a 16-byte length when the result does not fit 64 bits.
const WIDE_RESULT_TAIL: &str = "    i64.store\n    global.get $result_wide\n    if (result i32)\n      i32.const 8\n      global.get $result_high\n      i64.store\n      i32.const 16\n    else\n      i32.const 8\n    end\n  )\n";

/// The operand a handler returns: the last top-level `GraphResult` emit with
/// one value (what CCL `return` lowers to).
fn handler_result_operand(handler: &Handler) -> Option<Operand> {
    handler.body.iter().rev().find_map(|stmt| match stmt {
        Stmt::Emit { event, data } if event == RESULT_EVENT && data.len() == 1 => {
            Some(data[0].clone())
        }
        _ => None,
    })
}

/// Whether a send is a plain native payment to a wallet.
/// `$send_arg_size(slot)` and `$send_arg_write(slot, pos) -> pos'`: one
/// bincode call argument (u64 length, then 16-byte LE integers, a 0/1 byte
/// for bools, or the raw text/bytes). Unit values cannot be passed.
fn send_args_wat() -> String {
    format!(
        r#"  (func $send_arg_size (param $slot i32) (result i32)
    (local $tag i32)
    local.get $slot
    i32.load offset=16
    local.tee $tag
    i32.const {TAG_BOOL}
    i32.eq
    if
      i32.const 1
      return
    end
    local.get $tag
    i32.const {TAG_UINT}
    i32.eq
    local.get $tag
    i32.const {TAG_INT}
    i32.eq
    i32.or
    if
      i32.const 16
      return
    end
    local.get $tag
    i32.const {TAG_TEXT}
    i32.eq
    local.get $tag
    i32.const {TAG_BYTES}
    i32.eq
    i32.or
    if
      local.get $slot
      i32.load offset=4
      return
    end
    unreachable
  )
  (func $send_arg_write (param $slot i32) (param $pos i32) (result i32)
    (local $len i32) (local $tag i32)
    local.get $slot
    call $send_arg_size
    local.set $len
    local.get $pos
    local.get $len
    i64.extend_i32_u
    i64.store
    local.get $pos
    i32.const 8
    i32.add
    local.set $pos
    local.get $slot
    i32.load offset=16
    local.tee $tag
    i32.const {TAG_BOOL}
    i32.eq
    if
      local.get $pos
      local.get $slot
      i64.load
      i64.store8
    else
      local.get $tag
      i32.const {TAG_TEXT}
      i32.eq
      local.get $tag
      i32.const {TAG_BYTES}
      i32.eq
      i32.or
      if
        local.get $pos
        local.get $slot
        i32.load
        local.get $len
        call $copy
      else
        local.get $pos
        local.get $slot
        i32.const 16
        call $copy
      end
    end
    local.get $pos
    local.get $len
    i32.add
  )
"#
    )
}

fn is_native_payment(send: &SendMessage) -> bool {
    send.route == NATIVE_ROUTE && send.value.is_some()
}

fn send_failed_reason(route: &str) -> String {
    format!("send `{route}` failed")
}

/// `$hex_decode32(src, len, dst) -> ok`: decodes a 64-hex-digit string,
/// optionally prefixed with `0x`, into 32 bytes at `dst`; returns 0 for any
/// other length or a non-hex digit.
const HEX_DECODE32_WAT: &str = r#"  (func $hex_nibble (param $c i32) (result i32)
    local.get $c
    i32.const 48
    i32.ge_u
    local.get $c
    i32.const 57
    i32.le_u
    i32.and
    if
      local.get $c
      i32.const 48
      i32.sub
      return
    end
    local.get $c
    i32.const 97
    i32.ge_u
    local.get $c
    i32.const 102
    i32.le_u
    i32.and
    if
      local.get $c
      i32.const 87
      i32.sub
      return
    end
    local.get $c
    i32.const 65
    i32.ge_u
    local.get $c
    i32.const 70
    i32.le_u
    i32.and
    if
      local.get $c
      i32.const 55
      i32.sub
      return
    end
    i32.const -1
  )
  (func $hex_decode32 (param $src i32) (param $len i32) (param $dst i32) (result i32)
    (local $i i32) (local $hi i32) (local $lo i32)
    local.get $len
    i32.const 66
    i32.eq
    if
      local.get $src
      i32.load8_u
      i32.const 48
      i32.ne
      local.get $src
      i32.load8_u offset=1
      i32.const 120
      i32.ne
      i32.or
      if
        i32.const 0
        return
      end
      local.get $src
      i32.const 2
      i32.add
      local.set $src
      i32.const 64
      local.set $len
    end
    local.get $len
    i32.const 64
    i32.ne
    if
      i32.const 0
      return
    end
    block $done
      loop $loop
        local.get $i
        i32.const 32
        i32.ge_u
        br_if $done
        local.get $src
        local.get $i
        i32.const 1
        i32.shl
        i32.add
        local.tee $hi
        i32.load8_u offset=1
        call $hex_nibble
        local.set $lo
        local.get $hi
        i32.load8_u
        call $hex_nibble
        local.set $hi
        local.get $hi
        i32.const 0
        i32.lt_s
        local.get $lo
        i32.const 0
        i32.lt_s
        i32.or
        if
          i32.const 0
          return
        end
        local.get $dst
        local.get $i
        i32.add
        local.get $hi
        i32.const 4
        i32.shl
        local.get $lo
        i32.or
        i32.store8
        local.get $i
        i32.const 1
        i32.add
        local.set $i
        br $loop
      end
    end
    i32.const 1
  )
"#;
const TEMP_SLOT: u32 = 0x200;
const TAKE_SLOT: u32 = 0x240;
const READ_BUF: u32 = 0x10000;
const READ_BUF_CAP: u32 = 0x8000;
const KEY_BUF: u32 = 0x18000;
const KEY_BUF_CAP: u32 = 0x800;
const EVENT_BUF: u32 = 0x18800;
const EVENT_BUF_CAP: u32 = 0x2000;
const SLOT_BASE: u32 = 0x1A800;
const SLOT_SIZE: u32 = 24;
const MAX_MEMORY_BYTES: u32 = 16 * 65_536;

/// Reserved per-entry presence-marker buffer. Bounded maps need a non-empty
/// marker because `baals_storage_read` returns `0` both for a missing key and
/// for a stored empty value (for example an empty `text` scalar), and the host
/// exposes no key-existence or map-size primitive.
const MAP_KEY_BUF: u32 = 0x4000;
const MAP_KEY_BUF_CAP: u32 = 0x1000;
const MAP_PRESENT_PREFIX: &[u8] = b"\0canvas.map_present\0";
const MAP_COUNT_PREFIX: &[u8] = b"\0canvas.map_count\0";
const MAP_COUNT_BYTES: i32 = 4;

const TAG_UNIT: i32 = 0;
const TAG_BOOL: i32 = 1;
const TAG_UINT: i32 = 2;
const TAG_INT: i32 = 3;
const TAG_TEXT: i32 = 4;
const TAG_BYTES: i32 = 5;

const KEY_TEXT: i32 = 0;
const KEY_BYTES: i32 = 1;
const KEY_UINT: i32 = 2;
const KEY_BOOL: i32 = 3;
const KEY_INT: i32 = 4;

/// Fixed scratch slots used by the signed i128 helpers (below the fixed
/// read/key/event buffers and above the host/temp slots).
const I128_TMP_A: u32 = 0x280;
const I128_TMP_B: u32 = 0x298;
const I128_TMP_R: u32 = 0x2B0;

/// Reserved storage key holding the contract's current typestate (UTF-8 state
/// name). It starts with NUL, while ordinary map keys are `<map name> 0x00 ...`.
const TYPESTATE_KEY: &[u8] = b"\0canvas.typestate";

/// Compiled CoreIR WASM module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreWasmModule {
    pub wasm_bytes: Vec<u8>,
    pub imports: Vec<String>,
    pub exports: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum HostFn {
    StorageRead,
    StorageWrite,
    StorageRemove,
    GetSender,
    GetContractId,
    GetBlockTimestamp,
    GetBlockIndex,
    EmitEvent,
    Revert,
    HashSha256,
    VerifySignature,
    CallContract,
    TransferValue,
    GetCallValue,
    ChronoVerifyProof,
    ChronoVerifyRange,
    JsonQuery,
    ViewContract,
}

impl HostFn {
    fn name(self) -> &'static str {
        match self {
            HostFn::StorageRead => "baals_storage_read",
            HostFn::StorageWrite => "baals_storage_write",
            HostFn::StorageRemove => "baals_storage_remove",
            HostFn::GetSender => "baals_get_sender",
            HostFn::GetContractId => "baals_get_contract_id",
            HostFn::GetBlockTimestamp => "baals_get_block_timestamp",
            HostFn::GetBlockIndex => "baals_get_block_index",
            HostFn::EmitEvent => "baals_emit_event",
            HostFn::Revert => "baals_revert",
            HostFn::HashSha256 => "baals_hash_sha256",
            HostFn::VerifySignature => "baals_verify_signature",
            HostFn::CallContract => "baals_call_contract",
            HostFn::TransferValue => "baals_transfer_value",
            HostFn::GetCallValue => "baals_get_call_value",
            HostFn::ChronoVerifyProof => "baals_chrono_verify_proof",
            HostFn::ChronoVerifyRange => "baals_chrono_verify_range",
            HostFn::JsonQuery => "baals_json_query",
            HostFn::ViewContract => "baals_view_contract",
        }
    }

    fn wat_name(self) -> &'static str {
        match self {
            HostFn::StorageRead => "$storage_read",
            HostFn::StorageWrite => "$storage_write",
            HostFn::StorageRemove => "$storage_remove",
            HostFn::GetSender => "$get_sender",
            HostFn::GetContractId => "$get_contract_id",
            HostFn::GetBlockTimestamp => "$get_block_timestamp",
            HostFn::GetBlockIndex => "$get_block_index",
            HostFn::EmitEvent => "$emit_event",
            HostFn::Revert => "$revert",
            HostFn::HashSha256 => "$hash_sha256",
            HostFn::VerifySignature => "$verify_signature",
            HostFn::CallContract => "$call_contract",
            HostFn::TransferValue => "$transfer_value",
            HostFn::GetCallValue => "$get_call_value",
            HostFn::ChronoVerifyProof => "$chrono_verify_proof",
            HostFn::ChronoVerifyRange => "$chrono_verify_range",
            HostFn::JsonQuery => "$json_query",
            HostFn::ViewContract => "$view_contract",
        }
    }

    fn wat_signature(self) -> &'static str {
        match self {
            HostFn::StorageRead => "(param i32 i32 i32 i32) (result i32)",
            HostFn::StorageWrite => "(param i32 i32 i32 i32) (result i32)",
            HostFn::StorageRemove => "(param i32 i32) (result i32)",
            HostFn::GetSender => "(param i32)",
            HostFn::GetContractId => "(param i32)",
            HostFn::GetBlockTimestamp => "(result i64)",
            HostFn::GetBlockIndex => "(result i64)",
            HostFn::EmitEvent => "(param i32 i32 i32 i32)",
            HostFn::Revert => "(param i32 i32)",
            HostFn::HashSha256 => "(param i32 i32 i32)",
            // pubkey_ptr, pubkey_len, msg_ptr, msg_len, sig_ptr, sig_len
            HostFn::VerifySignature => "(param i32 i32 i32 i32 i32 i32) (result i32)",
            // callee_ptr, callee_len, method_ptr, method_len, args_ptr, args_len, value
            HostFn::CallContract => "(param i32 i32 i32 i32 i32 i32 i64) (result i32)",
            // recipient_ptr, recipient_len, amount
            HostFn::TransferValue => "(param i32 i32 i64) (result i32)",
            HostFn::GetCallValue => "(result i64)",
            // proof_ptr, proof_len, data_ptr, data_len, signer_ptr
            HostFn::ChronoVerifyProof => "(param i32 i32 i32 i32 i32) (result i32)",
            // proofs_ptr, proofs_len, chain_ptr, chain_len, from, to, signer_ptr
            HostFn::ChronoVerifyRange => "(param i32 i32 i32 i32 i64 i64 i32) (result i32)",
            // json_ptr, json_len, op, arg_ptr, arg_len, out_ptr, out_cap
            HostFn::JsonQuery => "(param i32 i32 i32 i32 i32 i32 i32) (result i32)",
            // callee_ptr, callee_len, method_ptr, method_len, args_ptr, args_len, out_ptr, out_cap
            HostFn::ViewContract => "(param i32 i32 i32 i32 i32 i32 i32 i32) (result i32)",
        }
    }
}

#[derive(Debug, Clone)]
struct StorageInfo {
    ty_code: i32,
    key_code: i32,
    is_amount: bool,
    name_ptr: u32,
    name_len: u32,
    max_entries: Option<u32>,
    /// Reserved key holding this bounded map's 4-byte little-endian entry
    /// count. Always zero/unused for unbounded maps.
    count_key_ptr: u32,
    count_key_len: u32,
}

/// Compiles a CoreIR contract into a `baals-wasm-v1` WASM module.
pub fn compile_core_contract(contract: &CoreContract) -> Result<CoreWasmModule, String> {
    if contract.handlers.is_empty() {
        return Err(
            "CoreIR WASM back end requires at least one handler, contract has none".to_string(),
        );
    }
    let mut names = BTreeSet::new();
    for handler in &contract.handlers {
        if handler.name == "memory" {
            return Err(
                "CoreIR WASM back end refuses handler named `memory` because it collides with the memory export"
                    .to_string(),
            );
        }
        if !names.insert(handler.name.as_str()) {
            return Err(format!(
                "CoreIR WASM back end refuses duplicate handler name `{}`",
                handler.name
            ));
        }
        if let CallerSpec::Role(role) = &handler.by {
            if !contract.roles.iter().any(|known| known == role) {
                return Err(format!(
                    "handler `{}` is guarded by undeclared role `{role}`",
                    handler.name
                ));
            }
        }
        for send in &handler.sends {
            if let Some(value) = &send.value {
                if value.asset != NATIVE_ASSET {
                    return Err(format!(
                        "CoreIR WASM back end can only send the chain's `{NATIVE_ASSET}` asset (handler `{}`, route `{}` sends `{}`): assets a contract declares live in its storage and BaaLS has no host transfer for them",
                        handler.name, send.route, value.asset
                    ));
                }
            }
            if is_native_payment(send) && !send.args.is_empty() {
                return Err(format!(
                    "CoreIR WASM back end cannot pass arguments with a `{NATIVE_ROUTE}` payment (handler `{}`): it pays a wallet, not a contract handler",
                    handler.name
                ));
            }
            if send.route.is_empty() || send.route.len() > 256 {
                return Err(format!(
                    "CoreIR WASM back end needs a 1 to 256 byte send route (handler `{}`)",
                    handler.name
                ));
            }
        }
    }

    if uses_access_control(contract) {
        for handler in &contract.handlers {
            if ACCESS_EXPORTS.contains(&handler.name.as_str()) {
                return Err(format!(
                    "CoreIR WASM back end refuses handler named `{}`: contracts with role or actor guards export it for access control",
                    handler.name
                ));
            }
        }
        for name in contract.roles.iter().chain(actor_names(contract).iter()) {
            if name.is_empty() || name.len() > MAX_ROLE_NAME {
                return Err(format!(
                    "role or actor name `{name}` must be 1 to {MAX_ROLE_NAME} bytes"
                ));
            }
        }
    }
    let mut compiler = Backend::new(contract);
    compiler.scan_contract()?;
    compiler.generate()
}

/// Exports generated for contracts with `by role`/`by actor` guards: the
/// deployer becomes admin in `init` (BaaLS runs it at deploy when the deploy
/// carries an init payload), and the admin grants and revokes roles.
const ACCESS_EXPORTS: [&str; 3] = ["init", "grant_role", "revoke_role"];
/// Storage key holding the admin's 32-byte key.
const ADMIN_KEY: &[u8] = b"\0canvas:admin";
/// Role membership keys: prefix || role || 0x00 || 32-byte account.
const ROLE_KEY_PREFIX: &[u8] = b"\0canvas:role:";
/// Actors are roles named `actor:<name>`, granted like roles.
const ACTOR_ROLE_PREFIX: &str = "actor:";
const MAX_ROLE_NAME: usize = 256;
const UNAUTHORIZED: &str = "UNAUTHORIZED";
const NOT_ADMIN: &str = "NOT_ADMIN";
const ALREADY_INITIALIZED: &str = "ALREADY_INITIALIZED";
const BAD_ROLE_ARGS: &str = "BAD_ROLE_ARGS";

fn uses_access_control(contract: &CoreContract) -> bool {
    contract
        .handlers
        .iter()
        .any(|handler| !matches!(handler.by, CallerSpec::Anyone))
}

fn actor_names(contract: &CoreContract) -> Vec<String> {
    let mut names: Vec<String> = contract
        .handlers
        .iter()
        .filter_map(|handler| match &handler.by {
            CallerSpec::Actor(actor) => Some(format!("{ACTOR_ROLE_PREFIX}{actor}")),
            _ => None,
        })
        .collect();
    names.sort();
    names.dedup();
    names
}

/// The stored role a handler guard requires, if any.
fn guard_role(handler: &Handler) -> Option<String> {
    match &handler.by {
        CallerSpec::Anyone => None,
        CallerSpec::Role(role) => Some(role.clone()),
        CallerSpec::Actor(actor) => Some(format!("{ACTOR_ROLE_PREFIX}{actor}")),
    }
}

fn param_type_supported(ty: &CoreType) -> bool {
    matches!(
        ty,
        CoreType::UInt { .. }
            | CoreType::Int { .. }
            | CoreType::Bool
            | CoreType::Text
            | CoreType::Bytes
            | CoreType::Address { .. }
    )
}

struct Backend<'a> {
    contract: &'a CoreContract,
    handler_index: usize,
    cursor: u32,
    handler_slots: Vec<BTreeMap<ValueId, u32>>,
    handler_hash_buffers: Vec<BTreeMap<ValueId, u32>>,
    handler_params: Vec<Vec<u32>>,
    literals: Vec<(Literal, u32)>,
    blobs: Vec<(Vec<u8>, u32)>,
    writes: Vec<(u32, Vec<u8>)>,
    storage: BTreeMap<String, StorageInfo>,
    hosts: BTreeSet<HostFn>,
    storage_used: bool,
    typed_keys_used: bool,
    bounded_put_used: bool,
    bounded_take_used: bool,
    bounded_storage_used: bool,
    present_prefix_ptr: u32,
    present_prefix_len: u32,
    compare_used: bool,
    take_used: bool,
    int_used: bool,
    unit_used: bool,
    typestate_used: bool,
    state_key_ptr: u32,
    state_key_len: u32,
    initial_state: Option<String>,
    initial_state_ptr: u32,
    initial_state_len: u32,
    sends_used: bool,
    /// 32-byte buffer for a decoded send recipient (BaaLS contract id).
    callee_buf: u32,
    /// Some send passes arguments: emit `$send_arg_size`/`$send_arg_write`.
    send_args_used: bool,
    /// Some expression is a `ContractView`: 32-byte contract id buffer and
    /// an 8-byte result buffer (0 until used).
    view_callee_buf: u32,
    view_out_buf: u32,
    /// Some handler returns a result: declare `$result_wide`/`$result_high`
    /// so a uint/int outside 64 bits is returned as 16 bytes, not truncated.
    wide_results: bool,
    access_control: bool,
    /// Buffer for role membership keys.
    role_key_buf: u32,
    /// 32-byte buffer for an account decoded by `grant_role`/`revoke_role`.
    account_buf: u32,
}

impl<'a> Backend<'a> {
    fn new(contract: &'a CoreContract) -> Self {
        Self {
            contract,
            handler_index: 0,
            cursor: SLOT_BASE,
            handler_slots: Vec::new(),
            handler_hash_buffers: Vec::new(),
            handler_params: Vec::new(),
            literals: Vec::new(),
            blobs: Vec::new(),
            writes: Vec::new(),
            storage: BTreeMap::new(),
            hosts: BTreeSet::new(),
            storage_used: false,
            typed_keys_used: false,
            bounded_put_used: false,
            bounded_take_used: false,
            bounded_storage_used: false,
            present_prefix_ptr: 0,
            present_prefix_len: 0,
            compare_used: false,
            take_used: false,
            int_used: false,
            unit_used: false,
            typestate_used: false,
            state_key_ptr: 0,
            state_key_len: 0,
            initial_state: None,
            initial_state_ptr: 0,
            initial_state_len: 0,
            sends_used: false,
            callee_buf: 0,
            send_args_used: false,
            view_callee_buf: 0,
            view_out_buf: 0,
            wide_results: false,
            access_control: false,
            role_key_buf: 0,
            account_buf: 0,
        }
    }

    fn param_slot(&self, index: u32) -> Result<u32, String> {
        self.handler_params
            .get(self.handler_index)
            .and_then(|slots| slots.get(index as usize))
            .copied()
            .ok_or_else(|| format!("handler parameter index {index} is out of range"))
    }

    fn error<T>(&self, message: impl Into<String>) -> Result<T, String> {
        Err(message.into())
    }

    fn alloc_static(&mut self, size: u32, align: u32) -> Result<u32, String> {
        let addr = align_up(self.cursor, align);
        let end = addr
            .checked_add(size)
            .ok_or_else(|| "CoreIR WASM static layout overflowed".to_string())?;
        if end > MAX_MEMORY_BYTES {
            return self.error(format!(
                "CoreIR WASM static data needs {} bytes, exceeding the baals-wasm-v1 limit of {} bytes",
                end, MAX_MEMORY_BYTES
            ));
        }
        self.cursor = end;
        Ok(addr)
    }

    fn intern_blob(&mut self, bytes: &[u8]) -> Result<u32, String> {
        if let Some((_, ptr)) = self.blobs.iter().find(|(blob, _)| blob == bytes) {
            return Ok(*ptr);
        }
        let ptr = self.alloc_static(bytes.len() as u32, 1)?;
        if !bytes.is_empty() {
            self.writes.push((ptr, bytes.to_vec()));
        }
        self.blobs.push((bytes.to_vec(), ptr));
        Ok(ptr)
    }

    fn blob_ptr(&self, bytes: &[u8]) -> u32 {
        self.blobs
            .iter()
            .find(|(blob, _)| blob == bytes)
            .map(|(_, ptr)| *ptr)
            .expect("blob was interned during the scan pass")
    }

    fn intern_literal(&mut self, literal: &Literal) -> Result<u32, String> {
        if let Some((_, addr)) = self.literals.iter().find(|(lit, _)| lit == literal) {
            return Ok(*addr);
        }
        let mut bytes = vec![0u8; SLOT_SIZE as usize];
        match literal {
            Literal::Bool(value) => {
                bytes[0..8].copy_from_slice(&(i64::from(*value)).to_le_bytes());
                bytes[16..20].copy_from_slice(&TAG_BOOL.to_le_bytes());
            }
            Literal::UInt(value) => {
                let lo = *value as u64;
                let hi = (*value >> 64) as u64;
                bytes[0..8].copy_from_slice(&lo.to_le_bytes());
                bytes[8..16].copy_from_slice(&hi.to_le_bytes());
                bytes[16..20].copy_from_slice(&TAG_UINT.to_le_bytes());
            }
            Literal::Text(text) => {
                let ptr = self.intern_blob(text.as_bytes())?;
                bytes[0..4].copy_from_slice(&ptr.to_le_bytes());
                bytes[4..8].copy_from_slice(&(text.len() as u32).to_le_bytes());
                bytes[16..20].copy_from_slice(&TAG_TEXT.to_le_bytes());
            }
            Literal::Bytes(raw) => {
                let ptr = self.intern_blob(raw)?;
                bytes[0..4].copy_from_slice(&ptr.to_le_bytes());
                bytes[4..8].copy_from_slice(&(raw.len() as u32).to_le_bytes());
                bytes[16..20].copy_from_slice(&TAG_BYTES.to_le_bytes());
            }
            Literal::Unit => {
                bytes[16..20].copy_from_slice(&TAG_UNIT.to_le_bytes());
            }
            Literal::Int(value) => {
                bytes[0..16].copy_from_slice(&value.to_le_bytes());
                bytes[16..20].copy_from_slice(&TAG_INT.to_le_bytes());
            }
        }
        let addr = self.alloc_static(SLOT_SIZE, 8)?;
        self.writes.push((addr, bytes));
        self.literals.push((literal.clone(), addr));
        Ok(addr)
    }

    fn literal_addr(&self, literal: &Literal) -> Result<u32, String> {
        self.literals
            .iter()
            .find(|(lit, _)| lit == literal)
            .map(|(_, addr)| *addr)
            .ok_or_else(|| format!("literal {literal:?} was not allocated"))
    }

    fn scan_operand(&mut self, operand: &Operand) -> Result<(), String> {
        match operand {
            Operand::Var(_) => Ok(()),
            Operand::Param(index) => {
                let _ = self.param_slot(*index)?;
                Ok(())
            }
            Operand::Lit(literal) => {
                // An int literal needs the int return path and helpers just
                // like a `Const` int binding.
                if matches!(literal, Literal::Int(_)) {
                    self.int_used = true;
                }
                self.intern_literal(literal)?;
                Ok(())
            }
        }
    }

    fn scan_contract(&mut self) -> Result<(), String> {
        let fields = self.contract.storage.clone();
        for field in fields {
            let (key, value, max_entries) = match field.ty {
                CoreType::Map {
                    key,
                    value,
                    max_entries,
                } => (key, value, max_entries),
                _ => {
                    return self.error(format!(
                        "CoreIR WASM back end only supports Map storage fields (field `{}`)",
                        field.name
                    ))
                }
            };
            let (count_key_ptr, count_key_len) = if max_entries.is_some() {
                if !self.bounded_storage_used {
                    self.present_prefix_ptr = self.intern_blob(MAP_PRESENT_PREFIX)?;
                    self.present_prefix_len = MAP_PRESENT_PREFIX.len() as u32;
                    self.bounded_storage_used = true;
                }
                let mut count_key = Vec::with_capacity(MAP_COUNT_PREFIX.len() + field.name.len());
                count_key.extend_from_slice(MAP_COUNT_PREFIX);
                count_key.extend_from_slice(field.name.as_bytes());
                let ptr = self.intern_blob(&count_key)?;
                (ptr, count_key.len() as u32)
            } else {
                (0, 0)
            };
            let key_code = match key.as_ref() {
                CoreType::Text | CoreType::Address { .. } => KEY_TEXT,
                CoreType::Bytes => KEY_BYTES,
                CoreType::UInt { .. } => KEY_UINT,
                CoreType::Bool => KEY_BOOL,
                CoreType::Int { .. } => {
                    self.int_used = true;
                    KEY_INT
                }
                other => {
                    return self.error(format!(
                    "CoreIR WASM back end does not support storage key type {other:?} (field `{}`)",
                    field.name
                ))
                }
            };
            if key_code != KEY_TEXT {
                self.typed_keys_used = true;
            }
            let (ty_code, is_amount) = match value.as_ref() {
                CoreType::UInt { .. } | CoreType::Asset(_) => (TAG_UINT, true),
                CoreType::Int { .. } => {
                    self.int_used = true;
                    (TAG_INT, false)
                }
                CoreType::Text | CoreType::Address { .. } => (TAG_TEXT, false),
                CoreType::Bool => (TAG_BOOL, false),
                CoreType::Bytes => (TAG_BYTES, false),
                CoreType::Unit => {
                    self.unit_used = true;
                    (TAG_UNIT, false)
                }
                other => {
                    return self.error(format!(
                        "CoreIR WASM back end does not support storage value type {other:?} (field `{}`)",
                        field.name
                    ))
                }
            };
            let name_ptr = self.intern_blob(field.name.as_bytes())?;
            let name_len = field.name.len() as u32;
            self.storage.insert(
                field.name,
                StorageInfo {
                    ty_code,
                    key_code,
                    is_amount,
                    name_ptr,
                    name_len,
                    max_entries,
                    count_key_ptr,
                    count_key_len,
                },
            );
        }
        if uses_access_control(self.contract) {
            self.access_control = true;
            // `$bytes_eq` compares the sender with the admin.
            self.compare_used = true;
            for host in [
                HostFn::GetSender,
                HostFn::StorageRead,
                HostFn::StorageWrite,
                HostFn::StorageRemove,
                HostFn::Revert,
            ] {
                self.hosts.insert(host);
            }
            let prefix_len = ROLE_KEY_PREFIX.len() as u32;
            self.role_key_buf = self.alloc_static(prefix_len + MAX_ROLE_NAME as u32 + 33, 8)?;
            self.writes
                .push((self.role_key_buf, ROLE_KEY_PREFIX.to_vec()));
            self.account_buf = self.alloc_static(32, 8)?;
            for blob in [
                ADMIN_KEY,
                &[1u8][..],
                UNAUTHORIZED.as_bytes(),
                NOT_ADMIN.as_bytes(),
                ALREADY_INITIALIZED.as_bytes(),
                BAD_ROLE_ARGS.as_bytes(),
            ] {
                self.intern_blob(blob)?;
            }
            let handlers = self.contract.handlers.clone();
            for handler in &handlers {
                if let Some(role) = guard_role(handler) {
                    self.intern_blob(role.as_bytes())?;
                }
            }
        }
        let handlers = self.contract.handlers.clone();
        for (index, handler) in handlers.iter().enumerate() {
            self.handler_index = index;
            self.handler_slots.push(BTreeMap::new());
            self.handler_hash_buffers.push(BTreeMap::new());
            let mut param_slots = Vec::with_capacity(handler.params.len());
            for param in &handler.params {
                if !param_type_supported(&param.ty) {
                    return self.error(format!(
                        "CoreIR WASM back end does not support handler parameter type {:?} (parameter `{}`)",
                        param.ty, param.name
                    ));
                }
                if matches!(param.ty, CoreType::Int { .. }) {
                    self.int_used = true;
                }
                param_slots.push(self.alloc_static(SLOT_SIZE, 8)?);
            }
            self.handler_params.push(param_slots);
            if handler_result_operand(handler).is_some() {
                self.wide_results = true;
            }
            if handler.in_state.is_some() || handler.next_state.is_some() {
                self.typestate_used = true;
                self.hosts.insert(HostFn::StorageRead);
                self.hosts.insert(HostFn::StorageWrite);
            }
            let body = handler.body.clone();
            for stmt in &body {
                self.scan_stmt(stmt)?;
            }
            for send in &handler.sends {
                self.scan_operand(&send.recipient)?;
                for arg in &send.args {
                    self.scan_operand(arg)?;
                    self.send_args_used = true;
                }
                if !self.sends_used {
                    self.sends_used = true;
                    self.hosts.insert(HostFn::Revert);
                    self.callee_buf = self.alloc_static(32, 8)?;
                }
                if let Some(value) = &send.value {
                    self.scan_operand(&value.amount)?;
                    self.intern_blob(SEND_AMOUNT_TOO_LARGE.as_bytes())?;
                }
                if is_native_payment(send) {
                    self.hosts.insert(HostFn::TransferValue);
                    self.intern_blob(SEND_BAD_PAYEE.as_bytes())?;
                } else {
                    self.hosts.insert(HostFn::CallContract);
                    // bincode `Vec<Vec<u8>>` with no arguments.
                    self.intern_blob(&SEND_NO_ARGS)?;
                    self.intern_blob(SEND_BAD_RECIPIENT.as_bytes())?;
                    self.intern_blob(send.route.as_bytes())?;
                }
                self.intern_blob(send_failed_reason(&send.route).as_bytes())?;
            }
        }
        if self.typestate_used {
            let state_key_ptr = self.intern_blob(TYPESTATE_KEY)?;
            self.state_key_ptr = state_key_ptr;
            self.state_key_len = TYPESTATE_KEY.len() as u32;
            let initial = self
                .contract
                .initial_state
                .clone()
                .or_else(|| self.contract.states.first().cloned());
            let mut names: Vec<String> = Vec::new();
            names.extend(self.contract.states.iter().cloned());
            for handler in &handlers {
                if let Some(expected) = &handler.in_state {
                    names.push(expected.clone());
                }
                if let Some(next) = &handler.next_state {
                    names.push(next.clone());
                }
            }
            if let Some(init) = &initial {
                names.push(init.clone());
            }
            names.sort();
            names.dedup();
            for name in names {
                self.intern_blob(name.as_bytes())?;
            }
            if let Some(init) = &initial {
                self.initial_state_ptr = self.blob_ptr(init.as_bytes());
                self.initial_state_len = init.len() as u32;
            }
            self.initial_state = initial;
        }
        self.handler_index = 0;
        Ok(())
    }

    fn scan_stmt(&mut self, stmt: &Stmt) -> Result<(), String> {
        match stmt {
            Stmt::Bind {
                result,
                linear,
                expr,
            } => {
                let _ = linear;
                if self.handler_slots[self.handler_index].contains_key(result) {
                    return self.error(format!("duplicate bind result v{}", result.0));
                }
                let addr = self.alloc_static(SLOT_SIZE, 8)?;
                self.handler_slots[self.handler_index].insert(*result, addr);
                if matches!(expr, ExprKind::HashSha256 { .. }) {
                    let buf = self.alloc_static(32, 8)?;
                    self.handler_hash_buffers[self.handler_index].insert(*result, buf);
                }
                self.scan_expr(expr)
            }
            Stmt::PutStorage { map, key, value } => {
                let Some(info) = self.storage.get(map) else {
                    return self
                        .error(format!("PutStorage targets undeclared storage map `{map}`"));
                };
                if info.max_entries.is_some() {
                    self.bounded_put_used = true;
                }
                self.storage_used = true;
                self.hosts.insert(HostFn::StorageRead);
                self.hosts.insert(HostFn::StorageWrite);
                self.scan_operand(key)?;
                self.scan_operand(value)
            }
            Stmt::Emit { event, data } => {
                self.hosts.insert(HostFn::EmitEvent);
                let _ = self.intern_blob(event.as_bytes())?;
                for operand in data {
                    self.scan_operand(operand)?;
                }
                Ok(())
            }
            Stmt::Revert { reason } => {
                self.hosts.insert(HostFn::Revert);
                let _ = self.intern_blob(reason.as_bytes())?;
                Ok(())
            }
            Stmt::If {
                condition,
                then_body,
                else_body,
            } => {
                self.scan_operand(condition)?;
                for stmt in then_body {
                    self.scan_stmt(stmt)?;
                }
                for stmt in else_body {
                    self.scan_stmt(stmt)?;
                }
                Ok(())
            }
            Stmt::SetState { state } => {
                self.typestate_used = true;
                self.hosts.insert(HostFn::StorageRead);
                self.hosts.insert(HostFn::StorageWrite);
                if self.contract.states.iter().any(|known| known == state) {
                    self.intern_blob(state.as_bytes())?;
                }
                Ok(())
            }
        }
    }

    fn scan_expr(&mut self, expr: &ExprKind) -> Result<(), String> {
        match expr {
            ExprKind::Const { value } => {
                if matches!(value, Literal::Int(_)) {
                    self.int_used = true;
                }
                if matches!(value, Literal::Unit) {
                    self.unit_used = true;
                }
                self.intern_literal(value)?;
                Ok(())
            }
            ExprKind::Param { index } => {
                let _ = self.param_slot(*index)?;
                Ok(())
            }
            ExprKind::CallerAddress => {
                self.hosts.insert(HostFn::GetSender);
                Ok(())
            }
            ExprKind::ContractId => {
                self.hosts.insert(HostFn::GetContractId);
                Ok(())
            }
            ExprKind::BlockHeight => {
                self.hosts.insert(HostFn::GetBlockIndex);
                Ok(())
            }
            ExprKind::Now => {
                self.hosts.insert(HostFn::GetBlockTimestamp);
                Ok(())
            }
            ExprKind::Payment => {
                self.hosts.insert(HostFn::GetCallValue);
                Ok(())
            }
            ExprKind::ContractView {
                contract,
                method,
                args,
                returns,
            } => {
                match returns {
                    CoreType::UInt { .. } | CoreType::Bool => {}
                    CoreType::Int { .. } => self.int_used = true,
                    other => {
                        return self.error(format!(
                            "ContractView returning {other:?} is not supported (BaaLS handlers return uint, int or bool)"
                        ))
                    }
                }
                self.scan_operand(contract)?;
                for arg in args {
                    self.scan_operand(arg)?;
                    self.send_args_used = true;
                }
                if self.view_callee_buf == 0 {
                    self.view_callee_buf = self.alloc_static(32, 8)?;
                    self.view_out_buf = self.alloc_static(16, 8)?;
                }
                self.hosts.insert(HostFn::ViewContract);
                self.hosts.insert(HostFn::Revert);
                self.intern_blob(VIEW_FAILED.as_bytes())?;
                self.intern_blob(&SEND_NO_ARGS)?;
                self.intern_blob(method.as_bytes())?;
                Ok(())
            }
            ExprKind::ChronoQuery { op, inputs } => {
                if inputs.len() != op.arity() {
                    return self.error(format!(
                        "ChronoQuery {op:?} takes {} operand(s), got {}",
                        op.arity(),
                        inputs.len()
                    ));
                }
                match op {
                    ChronoOp::VerifyProof { .. } | ChronoOp::VerifyRange { .. } => {
                        let Some(signer) = op.signer_bytes() else {
                            return self
                                .error("ChronoQuery proof check needs a 32-byte hex `signer` key");
                        };
                        let _ = self.intern_blob(&signer)?;
                        self.hosts
                            .insert(if matches!(op, ChronoOp::VerifyProof { .. }) {
                                HostFn::ChronoVerifyProof
                            } else {
                                HostFn::ChronoVerifyRange
                            });
                    }
                    ChronoOp::StringField { field } | ChronoOp::U64Field { field } => {
                        let _ = self.intern_blob(field.as_bytes())?;
                        let _ = self.intern_blob(CHRONO_QUERY_FAILED.as_bytes())?;
                        self.hosts.insert(HostFn::JsonQuery);
                        self.hosts.insert(HostFn::Revert);
                    }
                    ChronoOp::FindEvent | ChronoOp::TxBySender | ChronoOp::TxByRecipient => {
                        let _ = self.intern_blob(CHRONO_QUERY_FAILED.as_bytes())?;
                        self.hosts.insert(HostFn::JsonQuery);
                        self.hosts.insert(HostFn::Revert);
                    }
                }
                for input in inputs {
                    self.scan_operand(input)?;
                }
                Ok(())
            }
            ExprKind::CheckedBinOp { left, right, .. } => {
                self.scan_operand(left)?;
                self.scan_operand(right)
            }
            ExprKind::And { left, right } | ExprKind::Or { left, right } => {
                self.scan_operand(left)?;
                self.scan_operand(right)
            }
            ExprKind::Not { operand } => self.scan_operand(operand),
            ExprKind::HashSha256 { input } => {
                self.hosts.insert(HostFn::HashSha256);
                self.scan_operand(input)
            }
            ExprKind::VerifySignature {
                message,
                signature,
                public_key,
            } => {
                self.hosts.insert(HostFn::VerifySignature);
                self.scan_operand(message)?;
                self.scan_operand(signature)?;
                self.scan_operand(public_key)
            }
            ExprKind::StorageGet { map, key } => {
                if !self.storage.contains_key(map) {
                    return self
                        .error(format!("StorageGet targets undeclared storage map `{map}`"));
                }
                self.storage_used = true;
                self.hosts.insert(HostFn::StorageRead);
                self.scan_operand(key)
            }
            ExprKind::Compare { left, right, .. } => {
                self.compare_used = true;
                self.scan_operand(left)?;
                self.scan_operand(right)
            }
            ExprKind::StorageTake { map, key, amount } => {
                let Some(info) = self.storage.get(map) else {
                    return self.error(format!(
                        "StorageTake targets undeclared storage map `{map}`"
                    ));
                };
                if !info.is_amount {
                    return self.error(format!(
                        "StorageTake requires an amount map (map `{map}` holds non-amount values)"
                    ));
                }
                let bounded = info.max_entries.is_some();
                self.storage_used = true;
                self.take_used = true;
                if bounded {
                    self.bounded_take_used = true;
                }
                self.hosts.insert(HostFn::StorageRead);
                self.hosts.insert(HostFn::StorageWrite);
                self.hosts.insert(HostFn::StorageRemove);
                self.scan_operand(key)?;
                self.scan_operand(amount)
            }
            ExprKind::AssetMerge { asset, left, right } => {
                if !self
                    .contract
                    .assets
                    .iter()
                    .any(|declaration| declaration.name == *asset)
                {
                    return self.error(format!("AssetMerge references undeclared asset `{asset}`"));
                }
                self.scan_operand(left)?;
                self.scan_operand(right)
            }
            ExprKind::AssetMint { asset, cap, amount } => {
                self.check_capability("AssetMint", asset, cap)?;
                self.scan_operand(amount)
            }
            ExprKind::AssetBurn { asset, cap, value } => {
                self.check_capability("AssetBurn", asset, cap)?;
                self.unit_used = true;
                self.scan_operand(value)
            }
        }
    }

    /// Mint and burn need a declared asset and the role capability `cap`,
    /// which only a `by role cap` guard grants (as in the interpreter).
    fn check_capability(&self, what: &str, asset: &str, cap: &str) -> Result<(), String> {
        if !self
            .contract
            .assets
            .iter()
            .any(|declaration| declaration.name == asset)
        {
            return self.error(format!("{what} references undeclared asset `{asset}`"));
        }
        let handler = &self.contract.handlers[self.handler_index];
        if !matches!(&handler.by, CallerSpec::Role(role) if role == cap) {
            return self.error(format!(
                "{what} needs capability Cap<{cap}>, which handler `{}` only has when guarded `by {cap}`",
                handler.name
            ));
        }
        Ok(())
    }

    fn operand_addr(&self, operand: &Operand) -> Result<u32, String> {
        match operand {
            Operand::Var(id) => self.handler_slots[self.handler_index]
                .get(id)
                .copied()
                .ok_or_else(|| format!("value v{} is used before it is bound", id.0)),
            Operand::Param(index) => self.param_slot(*index),
            Operand::Lit(literal) => self.literal_addr(literal),
        }
    }

    fn generate(&mut self) -> Result<CoreWasmModule, String> {
        let mut imports = String::new();
        let mut import_names = Vec::new();
        for host in &self.hosts {
            imports.push_str(&format!(
                "  (import \"env\" \"{}\" (func {} {}))\n",
                host.name(),
                host.wat_name(),
                host.wat_signature()
            ));
            import_names.push(format!("env.{}", host.name()));
        }

        let heap_base = align_up(self.cursor, 8);
        let memory_pages = heap_base.div_ceil(65_536).max(2);
        if memory_pages > 16 {
            return self.error(format!(
                "CoreIR WASM static data needs {} pages, exceeding the baals-wasm-v1 limit of 16",
                memory_pages
            ));
        }

        let image_len = (self.cursor - SLOT_BASE) as usize;
        let mut image = vec![0u8; image_len];
        for (addr, bytes) in &self.writes {
            if *addr < SLOT_BASE {
                return self.error("internal error: static write before slot base");
            }
            let start = (*addr - SLOT_BASE) as usize;
            let end = start
                .checked_add(bytes.len())
                .ok_or_else(|| "static image overflow".to_string())?;
            if end > image.len() {
                return self.error("internal error: static write past image end");
            }
            image[start..end].copy_from_slice(bytes);
        }

        let mut wat = String::new();
        wat.push_str("(module\n");
        wat.push_str(&imports);
        wat.push_str(&format!(
            "  (memory (export \"memory\") {} 16)\n",
            memory_pages
        ));
        wat.push_str(&format!(
            "  (global $heap (mut i32) (i32.const {}))\n",
            heap_base
        ));
        if self.wide_results {
            wat.push_str("  (global $result_wide (mut i32) (i32.const 0))\n");
            wat.push_str("  (global $result_high (mut i64) (i64.const 0))\n");
        }
        if !image.is_empty() {
            wat.push_str(&format!("  (data (i32.const {}) \"", SLOT_BASE));
            for byte in &image {
                wat.push_str(&format!("\\{:02x}", byte));
            }
            wat.push_str("\")\n");
        }
        wat.push_str(&wat_helpers(
            self.storage_used,
            self.typed_keys_used,
            self.bounded_put_used,
            self.bounded_take_used,
            self.bounded_storage_used,
            self.present_prefix_ptr,
            self.present_prefix_len,
            self.compare_used,
            self.take_used,
            self.int_used,
            self.unit_used,
            self.typestate_used,
            self.state_key_ptr,
            self.state_key_len,
        ));
        if self.sends_used || self.access_control || self.view_callee_buf != 0 {
            wat.push_str(HEX_DECODE32_WAT);
        }
        if self.send_args_used {
            wat.push_str(&send_args_wat());
        }
        if self.access_control {
            wat.push_str(&self.wat_access_control());
        }
        let preserve_legacy = self.contract.handlers.len() == 1
            && self.contract.handlers[0].name == "main"
            && self.contract.handlers[0].params.is_empty();
        let mut exports = Vec::new();
        if preserve_legacy {
            self.handler_index = 0;
            wat.push_str(&self.wat_handler_legacy()?);
            exports.push("main".to_string());
        } else {
            for index in 0..self.contract.handlers.len() {
                wat.push_str(&self.wat_handler(index)?);
                exports.push(self.contract.handlers[index].name.clone());
            }
            if !self
                .contract
                .handlers
                .iter()
                .any(|handler| handler.name == "main")
            {
                // BaaLS falls back to `main` for unknown methods; without a
                // `main` handler the fallback must fail closed instead of
                // running an unrelated handler.
                wat.push_str(
                    "  (func (export \"main\") (param $args_ptr i32) (param $args_len i32) (result i32)\n    unreachable\n  )\n",
                );
                exports.push("main".to_string());
            }
        }
        if self.access_control {
            exports.extend(ACCESS_EXPORTS.iter().map(|name| name.to_string()));
        }
        exports.push("memory".to_string());
        exports.sort();
        exports.dedup();
        wat.push_str(")\n");

        let wasm_bytes = wat::parse_str(&wat)
            .map_err(|error| format!("CoreIR WASM back end produced invalid WAT: {error}"))?;
        Ok(CoreWasmModule {
            wasm_bytes,
            imports: import_names,
            exports,
        })
    }

    /// `init`, `grant_role`, `revoke_role` and the `$sender_has_role` guard.
    fn wat_access_control(&self) -> String {
        let key = self.role_key_buf;
        let prefix = ROLE_KEY_PREFIX.len();
        let account = self.account_buf;
        let admin = self.blob_ptr(ADMIN_KEY);
        let admin_len = ADMIN_KEY.len();
        let one = self.blob_ptr(&[1u8]);
        let blob = |text: &str| (self.blob_ptr(text.as_bytes()), text.len());
        let (not_admin, not_admin_len) = blob(NOT_ADMIN);
        let (already, already_len) = blob(ALREADY_INITIALIZED);
        let (bad, bad_len) = blob(BAD_ROLE_ARGS);
        let revert = |ptr: u32, len: usize| {
            format!(
                "      i32.const {ptr}\n      i32.const {len}\n      call $revert\n      i32.const 0\n      i64.const 0\n      i64.store\n      i32.const 8\n      return\n"
            )
        };
        let revert_not_admin = revert(not_admin, not_admin_len);
        let revert_already = revert(already, already_len);
        let revert_bad = revert(bad, bad_len);
        // Role-change exports: two bincode arguments (role name, account as
        // 32 bytes or 64 hex digits) copied into the key buffer, then the
        // admin check, then the change.
        let role_change = |name: &str, action: &str| {
            format!(
                r#"  (func (export "{name}") (param $args_ptr i32) (param $args_len i32) (result i32)
    (local $end i32) (local $role_ptr i32) (local $role_len i32) (local $acct_ptr i32) (local $acct_len i32)
    local.get $args_len
    i32.const 24
    i32.lt_u
    if
{revert_bad}    end
    local.get $args_ptr
    local.get $args_len
    i32.add
    local.set $end
    local.get $args_ptr
    i64.load
    i64.const 2
    i64.ne
    if
{revert_bad}    end
    local.get $args_ptr
    i32.load offset=12
    if
{revert_bad}    end
    local.get $args_ptr
    i32.load offset=8
    local.tee $role_len
    i32.eqz
    local.get $role_len
    i32.const {MAX_ROLE_NAME}
    i32.gt_u
    i32.or
    if
{revert_bad}    end
    local.get $args_ptr
    i32.const 16
    i32.add
    local.tee $role_ptr
    local.get $role_len
    i32.add
    local.tee $acct_ptr
    i32.const 8
    i32.add
    local.get $end
    i32.gt_u
    if
{revert_bad}    end
    local.get $acct_ptr
    i32.load offset=4
    if
{revert_bad}    end
    local.get $acct_ptr
    i32.load
    local.set $acct_len
    local.get $acct_ptr
    i32.const 8
    i32.add
    local.tee $acct_ptr
    local.get $acct_len
    i32.add
    local.get $end
    i32.ne
    if
{revert_bad}    end
    local.get $acct_len
    i32.const 32
    i32.eq
    if
      i32.const {account}
      local.get $acct_ptr
      i32.const 32
      call $copy
    else
      local.get $acct_ptr
      local.get $acct_len
      i32.const {account}
      call $hex_decode32
      i32.eqz
      if
{revert_bad}      end
    end
    local.get $role_ptr
    local.get $role_len
    i32.const {account}
    call $role_key
    local.set $role_len
    ;; Arguments are copied out: reading the sender may reuse their memory.
    i32.const {admin}
    i32.const {admin_len}
    i32.const {READ_BUF}
    i32.const {READ_BUF_CAP}
    call $storage_read
    i32.const 32
    i32.ne
    if
{revert_not_admin}    end
    i32.const {HOST_OUT}
    call $get_sender
    i32.const {READ_BUF}
    i32.const 32
    i32.const {HOST_OUT}
    i32.const 32
    call $bytes_eq
    i32.eqz
    if
{revert_not_admin}    end
{action}    i32.const 0
    i64.const 0
    i64.store
    i32.const 8
  )
"#
            )
        };
        let grant = role_change(
            "grant_role",
            &format!(
                "    i32.const {key}\n    local.get $role_len\n    i32.const {one}\n    i32.const 1\n    call $storage_write\n    drop\n"
            ),
        );
        let revoke = role_change(
            "revoke_role",
            &format!(
                "    i32.const {key}\n    local.get $role_len\n    call $storage_remove\n    drop\n"
            ),
        );
        format!(
            r#"  (func $role_key (param $role_ptr i32) (param $role_len i32) (param $account i32) (result i32)
    i32.const {key_body}
    local.get $role_ptr
    local.get $role_len
    call $copy
    i32.const {key_body}
    local.get $role_len
    i32.add
    i32.const 0
    i32.store8
    i32.const {key_body_plus1}
    local.get $role_len
    i32.add
    local.get $account
    i32.const 32
    call $copy
    local.get $role_len
    i32.const {fixed}
    i32.add
  )
  (func $sender_has_role (param $role_ptr i32) (param $role_len i32) (result i32)
    i32.const {HOST_OUT}
    call $get_sender
    local.get $role_ptr
    local.get $role_len
    i32.const {HOST_OUT}
    call $role_key
    local.set $role_len
    i32.const {key}
    local.get $role_len
    i32.const {READ_BUF}
    i32.const {READ_BUF_CAP}
    call $storage_read
    i32.const 0
    i32.gt_s
  )
  (func (export "init") (param $args_ptr i32) (param $args_len i32) (result i32)
    i32.const {admin}
    i32.const {admin_len}
    i32.const {READ_BUF}
    i32.const {READ_BUF_CAP}
    call $storage_read
    if
{revert_already}    end
    i32.const {HOST_OUT}
    call $get_sender
    i32.const {admin}
    i32.const {admin_len}
    i32.const {HOST_OUT}
    i32.const 32
    call $storage_write
    drop
    i32.const 0
    i64.const 0
    i64.store
    i32.const 8
  )
{grant}{revoke}"#,
            key_body = key + prefix as u32,
            key_body_plus1 = key + prefix as u32 + 1,
            fixed = prefix + 33,
        )
    }

    /// Emits the exact single-handler/`main`/parameterless entry point shape
    /// so existing golden WASM hashes remain stable.
    fn wat_handler_legacy(&self) -> Result<String, String> {
        let mut out = String::new();
        out.push_str("  (func $main_impl (result i64)\n");
        out.push_str("    (local $t0 i32) (local $t1 i32) (local $t2 i32) (local $ev_pos i32)\n");
        self.emit_handler_body(&mut out, 0)?;
        out.push_str("  )\n");
        let tail = if handler_result_operand(&self.contract.handlers[0]).is_some() {
            WIDE_RESULT_TAIL
        } else {
            "    i64.store\n    i32.const 8\n  )\n"
        };
        out.push_str(
            "  (func (export \"main\") (param $args_ptr i32) (param $args_len i32) (result i32)\n    i32.const 0\n    call $main_impl\n",
        );
        out.push_str(tail);
        Ok(out)
    }

    fn wat_handler(&mut self, index: usize) -> Result<String, String> {
        self.handler_index = index;
        let name = self.contract.handlers[index].name.clone();
        let has_params = !self.contract.handlers[index].params.is_empty();
        let mut out = String::new();
        if has_params {
            out.push_str(&format!(
                "  (func $handler_{index}_impl (param $args_ptr i32) (param $args_len i32) (result i64)\n"
            ));
            out.push_str(
                "    (local $t0 i32) (local $t1 i32) (local $t2 i32) (local $ev_pos i32) (local $args_end i32) (local $arg_ptr i32) (local $arg_len i32)\n",
            );
            self.emit_param_decode(&mut out, index, "    ")?;
        } else {
            out.push_str(&format!("  (func $handler_{index}_impl (result i64)\n"));
            out.push_str(
                "    (local $t0 i32) (local $t1 i32) (local $t2 i32) (local $ev_pos i32)\n",
            );
        }
        self.emit_handler_body(&mut out, index)?;
        out.push_str("  )\n");
        out.push_str(&format!(
            "  (func (export \"{}\") (param $args_ptr i32) (param $args_len i32) (result i32)\n    i32.const 0\n",
            wat_escape(name.as_bytes())
        ));
        if has_params {
            out.push_str("    local.get $args_ptr\n    local.get $args_len\n");
        }
        out.push_str(&format!("    call $handler_{index}_impl\n"));
        out.push_str(
            if handler_result_operand(&self.contract.handlers[index]).is_some() {
                WIDE_RESULT_TAIL
            } else {
                "    i64.store\n    i32.const 8\n  )\n"
            },
        );
        Ok(out)
    }

    fn emit_handler_body(&self, out: &mut String, index: usize) -> Result<(), String> {
        let handler = &self.contract.handlers[index];
        if let Some(role) = guard_role(handler) {
            let role_ptr = self.blob_ptr(role.as_bytes());
            let reason = self.blob_ptr(UNAUTHORIZED.as_bytes());
            out.push_str(&format!(
                "    i32.const {role_ptr}\n    i32.const {}\n    call $sender_has_role\n    i32.eqz\n    if\n      i32.const {reason}\n      i32.const {}\n      call $revert\n      i64.const 0\n      return\n    end\n",
                role.len(),
                UNAUTHORIZED.len()
            ));
        }
        if let Some(expected) = &handler.in_state {
            let expected_ptr = self.blob_ptr(expected.as_bytes());
            let expected_len = expected.len() as u32;
            match &self.initial_state {
                Some(_) => out.push_str(&format!(
                    "    i32.const {expected_ptr}\n    i32.const {expected_len}\n    i32.const {}\n    i32.const {}\n    call $state_check\n",
                    self.initial_state_ptr, self.initial_state_len
                )),
                None => out.push_str("    unreachable\n"),
            }
        }
        for stmt in &handler.body {
            self.emit_stmt(out, stmt, 4)?;
        }
        if let Some(next) = &handler.next_state {
            if self.contract.states.iter().any(|known| known == next) {
                let ptr = self.blob_ptr(next.as_bytes());
                let len = next.len() as u32;
                out.push_str(&format!(
                    "    i32.const {ptr}\n    i32.const {len}\n    call $state_set\n"
                ));
            } else {
                out.push_str("    unreachable\n");
            }
        }
        // Messages run after the body and state transition (messages after
        // commit), as synchronous BaaLS sub-calls; a failed call reverts the
        // whole handler, including its storage writes.
        for send in &handler.sends {
            self.emit_send(out, send)?;
        }
        // Return the last top-level GraphResult operand when it is a uint,
        // bool or int. A uint or int outside 64 bits also records its high
        // limb, and the export returns all 16 bytes instead of truncating.
        if let Some(operand) = handler_result_operand(handler) {
            let addr = self.operand_addr(&operand)?;
            out.push_str(&format!(
                "    i32.const {addr}\n    i32.load offset=16\n    i32.const {TAG_UINT}\n    i32.eq\n    i32.const {addr}\n    i64.load offset=8\n    i64.const 0\n    i64.ne\n    i32.and\n"
            ));
            if self.int_used {
                out.push_str(&format!(
                    "    i32.const {addr}\n    i32.load offset=16\n    i32.const {TAG_INT}\n    i32.eq\n    i32.const {addr}\n    i64.load offset=8\n    i32.const {addr}\n    i64.load\n    i64.const 63\n    i64.shr_s\n    i64.ne\n    i32.and\n    i32.or\n"
                ));
            }
            out.push_str(&format!(
                "    global.set $result_wide\n    i32.const {addr}\n    i64.load offset=8\n    global.set $result_high\n"
            ));
            if self.int_used {
                out.push_str(&format!(
                    "    (if (result i64)\n      (i32.eq (i32.load offset=16 (i32.const {addr})) (i32.const {TAG_UINT}))\n      (then (i64.load (i32.const {addr})))\n      (else\n        (if (result i64)\n          (i32.eq (i32.load offset=16 (i32.const {addr})) (i32.const {TAG_BOOL}))\n          (then (i64.load (i32.const {addr})))\n          (else\n            (if (result i64)\n              (i32.eq (i32.load offset=16 (i32.const {addr})) (i32.const {TAG_INT}))\n              (then (i64.load (i32.const {addr})))\n              (else (i64.const 0)))))))\n"
                ));
            } else {
                out.push_str(&format!(
                    "    (if (result i64)\n      (i32.eq (i32.load offset=16 (i32.const {})) (i32.const {}))\n      (then (i64.load (i32.const {})))\n      (else\n        (if (result i64)\n          (i32.eq (i32.load offset=16 (i32.const {})) (i32.const {}))\n          (then (i64.load (i32.const {})))\n          (else (i64.const 0)))))\n",
                    addr, TAG_UINT, addr, addr, TAG_BOOL, addr
                ));
            }
        } else {
            out.push_str("    i64.const 0\n");
        }
        Ok(())
    }

    /// Emits one send. The recipient must be a text/address value holding 64
    /// hex digits (optionally `0x`-prefixed). A `native` payment pays that
    /// wallet key with `env.baals_transfer_value` (a zero amount sends
    /// nothing); any other send calls the route on that contract with
    /// `env.baals_call_contract`, carrying the amount as native value. The
    /// amount must be a uint within BaaLS's non-negative i64 range.
    fn emit_send(&self, out: &mut String, send: &SendMessage) -> Result<(), String> {
        let addr = self.operand_addr(&send.recipient)?;
        let callee = self.callee_buf;
        let payment = is_native_payment(send);
        let bad = if payment {
            SEND_BAD_PAYEE
        } else {
            SEND_BAD_RECIPIENT
        };
        let bad_ptr = self.blob_ptr(bad.as_bytes());
        let bad_len = bad.len();
        let failed = send_failed_reason(&send.route);
        let failed_ptr = self.blob_ptr(failed.as_bytes());
        let failed_len = failed.len();
        // Recipient: text tag, then 32 decoded bytes in the callee buffer.
        out.push_str(&format!(
            "    i32.const {addr}\n    i32.load offset=16\n    i32.const {TAG_TEXT}\n    i32.ne\n    if\n      unreachable\n    end\n\
             \x20   i32.const {addr}\n    i32.load\n    i32.const {addr}\n    i32.load offset=4\n    i32.const {callee}\n    call $hex_decode32\n    i32.eqz\n    if\n      i32.const {bad_ptr}\n      i32.const {bad_len}\n      call $revert\n      i64.const 0\n      return\n    end\n"
        ));
        // Amount as an i64 left on the stack by `amount_wat`.
        let amount_wat = match &send.value {
            None => "    i64.const 0\n".to_string(),
            Some(value) => {
                let amount = self.operand_addr(&value.amount)?;
                let big_ptr = self.blob_ptr(SEND_AMOUNT_TOO_LARGE.as_bytes());
                let big_len = SEND_AMOUNT_TOO_LARGE.len();
                out.push_str(&format!(
                    "    i32.const {amount}\n    i32.load offset=16\n    i32.const {TAG_UINT}\n    i32.ne\n    if\n      unreachable\n    end\n\
                     \x20   i32.const {amount}\n    i64.load offset=8\n    i64.const 0\n    i64.ne\n    i32.const {amount}\n    i64.load\n    i64.const 0\n    i64.lt_s\n    i32.or\n    if\n      i32.const {big_ptr}\n      i32.const {big_len}\n      call $revert\n      i64.const 0\n      return\n    end\n"
                ));
                format!("    i32.const {amount}\n    i64.load\n")
            }
        };
        let revert_failed = format!(
            "    if\n      i32.const {failed_ptr}\n      i32.const {failed_len}\n      call $revert\n      i64.const 0\n      return\n    end\n"
        );
        if payment {
            let amount =
                self.operand_addr(&send.value.as_ref().expect("payment carries value").amount)?;
            out.push_str(&format!(
                "    i32.const {amount}\n    i64.load\n    i64.eqz\n    i32.eqz\n    if\n      i32.const {callee}\n      i32.const 32\n{amount_wat}      call $transfer_value\n      i32.const 0\n      i32.ne\n  {revert_failed}    end\n"
            ));
        } else {
            let route_ptr = self.blob_ptr(send.route.as_bytes());
            let route_len = send.route.len();
            let args_wat = self.emit_call_args(out, "    ", &send.args)?;
            out.push_str(&format!(
                "    i32.const {callee}\n    i32.const 32\n    i32.const {route_ptr}\n    i32.const {route_len}\n{args_wat}{amount_wat}    call $call_contract\n    i32.const 0\n    i32.lt_s\n{revert_failed}"
            ));
        }
        Ok(())
    }

    /// Writes the bincode `Vec<Vec<u8>>` arguments of a call and returns the
    /// WAT that pushes their pointer and length. Each argument carries the
    /// bytes the callee's parameter decoder expects for its type. With
    /// arguments, the buffer is fresh: $t0 = start, $t1 = write position.
    fn emit_call_args(
        &self,
        out: &mut String,
        pad: &str,
        args: &[Operand],
    ) -> Result<String, String> {
        if args.is_empty() {
            let args_ptr = self.blob_ptr(&SEND_NO_ARGS);
            let args_len = SEND_NO_ARGS.len();
            return Ok(format!(
                "{pad}i32.const {args_ptr}\n{pad}i32.const {args_len}\n"
            ));
        }
        let addrs = args
            .iter()
            .map(|arg| self.operand_addr(arg))
            .collect::<Result<Vec<_>, _>>()?;
        out.push_str(&format!("{pad}i32.const 8\n"));
        for addr in &addrs {
            out.push_str(&format!(
                "{pad}i32.const {addr}\n{pad}call $send_arg_size\n{pad}i32.add\n{pad}i32.const 8\n{pad}i32.add\n"
            ));
        }
        out.push_str(&format!(
            "{pad}call $alloc\n{pad}local.tee $t0\n{pad}i64.const {}\n{pad}i64.store\n{pad}local.get $t0\n{pad}i32.const 8\n{pad}i32.add\n{pad}local.set $t1\n",
            addrs.len()
        ));
        for addr in &addrs {
            out.push_str(&format!(
                "{pad}i32.const {addr}\n{pad}local.get $t1\n{pad}call $send_arg_write\n{pad}local.set $t1\n"
            ));
        }
        Ok(format!(
            "{pad}local.get $t0\n{pad}local.get $t1\n{pad}local.get $t0\n{pad}i32.sub\n"
        ))
    }

    /// `ContractView`: decodes the 64-hex contract id, calls the method
    /// read-only through `env.baals_view_contract` and stores its result (a
    /// Canvas handler's return value: 8 bytes, or 16 for a uint/int beyond
    /// 64 bits) typed as `returns`. Any failure, a bad id, or a result of the
    /// wrong size or bool range reverts with `VIEW_FAILED`, like the
    /// interpreter.
    #[allow(clippy::too_many_arguments)]
    fn emit_contract_view(
        &self,
        out: &mut String,
        pad: &str,
        dest: u32,
        contract: &Operand,
        method: &str,
        args: &[Operand],
        returns: &CoreType,
    ) -> Result<(), String> {
        let addr = self.operand_addr(contract)?;
        let callee = self.view_callee_buf;
        let result = self.view_out_buf;
        let failed_ptr = self.blob_ptr(VIEW_FAILED.as_bytes());
        let failed_len = VIEW_FAILED.len();
        let fail = format!(
            "{pad}if\n{pad}  i32.const {failed_ptr}\n{pad}  i32.const {failed_len}\n{pad}  call $revert\n{pad}  i64.const 0\n{pad}  return\n{pad}end\n"
        );
        out.push_str(&tag_check(pad, addr, TAG_TEXT));
        out.push_str(&format!(
            "{pad}i32.const {addr}\n{pad}i32.load\n{pad}i32.const {addr}\n{pad}i32.load offset=4\n{pad}i32.const {callee}\n{pad}call $hex_decode32\n{pad}i32.eqz\n"
        ));
        out.push_str(&fail);
        let args_wat = self.emit_call_args(out, pad, args)?;
        let method_ptr = self.blob_ptr(method.as_bytes());
        // $t2 = result length: 8 bytes, or 16 for a uint/int beyond 64 bits.
        out.push_str(&format!(
            "{pad}i32.const {callee}\n{pad}i32.const 32\n{pad}i32.const {method_ptr}\n{pad}i32.const {}\n{args_wat}{pad}i32.const {result}\n{pad}i32.const 16\n{pad}call $view_contract\n{pad}local.tee $t2\n{pad}i32.const 8\n{pad}i32.ne\n{pad}local.get $t2\n{pad}i32.const 16\n{pad}i32.ne\n{pad}i32.and\n",
            method.len()
        ));
        out.push_str(&fail);
        let wide = format!("{pad}local.get $t2\n{pad}i32.const 16\n{pad}i32.eq\n");
        let (tag, high) = match returns {
            CoreType::Int { .. } => (
                TAG_INT,
                format!(
                    "{wide}{pad}if (result i64)\n{pad}  i32.const {result}\n{pad}  i64.load offset=8\n{pad}else\n{pad}  i32.const {result}\n{pad}  i64.load\n{pad}  i64.const 63\n{pad}  i64.shr_s\n{pad}end\n"
                ),
            ),
            CoreType::Bool => {
                out.push_str(&format!(
                    "{pad}local.get $t2\n{pad}i32.const 8\n{pad}i32.ne\n{pad}i32.const {result}\n{pad}i64.load\n{pad}i64.const 1\n{pad}i64.gt_u\n{pad}i32.or\n"
                ));
                out.push_str(&fail);
                (TAG_BOOL, format!("{pad}i64.const 0\n"))
            }
            _ => (
                TAG_UINT,
                format!(
                    "{wide}{pad}if (result i64)\n{pad}  i32.const {result}\n{pad}  i64.load offset=8\n{pad}else\n{pad}  i64.const 0\n{pad}end\n"
                ),
            ),
        };
        out.push_str(&format!(
            "{pad}i32.const {dest}\n{pad}i32.const {result}\n{pad}i64.load\n{pad}i64.store\n{pad}i32.const {dest}\n{high}{pad}i64.store offset=8\n{pad}i32.const {dest}\n{pad}i32.const {tag}\n{pad}i32.store offset=16\n"
        ));
        Ok(())
    }

    /// Decodes BaaLS's bincode `Vec<Vec<u8>>` call arguments into the
    /// handler's parameter slots before the body runs. Each argument carries
    /// canonical raw bytes for its parameter type (16-byte LE uint, 1-byte
    /// bool, raw UTF-8 text/address, or raw bytes); arity, length, bool range,
    /// trailing bytes and argument-buffer bounds all trap on violation.
    fn emit_param_decode(&self, out: &mut String, index: usize, pad: &str) -> Result<(), String> {
        let params = &self.contract.handlers[index].params;
        if params.is_empty() {
            return Ok(());
        }
        let slots = &self.handler_params[index];
        out.push_str(&format!(
            "{pad}local.get $args_len\n{pad}i32.const 8\n{pad}i32.lt_u\n{pad}if\n{pad}  unreachable\n{pad}end\n{pad}local.get $args_ptr\n{pad}local.get $args_len\n{pad}i32.add\n{pad}local.tee $args_end\n{pad}local.get $args_ptr\n{pad}i32.lt_u\n{pad}if\n{pad}  unreachable\n{pad}end\n{pad}local.get $args_end\n{pad}i32.const {SLOT_BASE}\n{pad}i32.gt_u\n{pad}if\n{pad}  unreachable\n{pad}end\n{pad}local.get $args_ptr\n{pad}i64.load\n{pad}i64.const {}\n{pad}i64.ne\n{pad}if\n{pad}  unreachable\n{pad}end\n{pad}local.get $args_ptr\n{pad}i32.const 8\n{pad}i32.add\n{pad}local.set $arg_ptr\n",
            params.len()
        ));
        for (param, slot) in params.iter().zip(slots.iter()) {
            out.push_str(&format!(
                "{pad}local.get $arg_ptr\n{pad}i32.const 8\n{pad}i32.add\n{pad}local.get $args_end\n{pad}i32.gt_u\n{pad}if\n{pad}  unreachable\n{pad}end\n{pad}local.get $arg_ptr\n{pad}i32.load offset=4\n{pad}if\n{pad}  unreachable\n{pad}end\n{pad}local.get $arg_ptr\n{pad}i32.load\n{pad}local.set $arg_len\n{pad}local.get $arg_ptr\n{pad}i32.const 8\n{pad}i32.add\n{pad}local.set $t1\n{pad}local.get $t1\n{pad}local.get $arg_len\n{pad}i32.add\n{pad}local.tee $arg_ptr\n{pad}local.get $t1\n{pad}i32.lt_u\n{pad}if\n{pad}  unreachable\n{pad}end\n{pad}local.get $arg_ptr\n{pad}local.get $args_end\n{pad}i32.gt_u\n{pad}if\n{pad}  unreachable\n{pad}end\n"
            ));
            match &param.ty {
                CoreType::UInt { .. } | CoreType::Int { .. } => {
                    let tag = if matches!(&param.ty, CoreType::Int { .. }) {
                        TAG_INT
                    } else {
                        TAG_UINT
                    };
                    out.push_str(&format!(
                        "{pad}local.get $arg_len\n{pad}i32.const 16\n{pad}i32.ne\n{pad}if\n{pad}  unreachable\n{pad}end\n{pad}i32.const {slot}\n{pad}local.get $t1\n{pad}i32.const 16\n{pad}call $copy\n{pad}i32.const {slot}\n{pad}i32.const {tag}\n{pad}i32.store offset=16\n"
                    ));
                }
                CoreType::Bool => {
                    out.push_str(&format!(
                        "{pad}local.get $arg_len\n{pad}i32.const 1\n{pad}i32.ne\n{pad}if\n{pad}  unreachable\n{pad}end\n{pad}local.get $t1\n{pad}i32.load8_u\n{pad}local.tee $t0\n{pad}i32.const 1\n{pad}i32.gt_u\n{pad}if\n{pad}  unreachable\n{pad}end\n{pad}i32.const {slot}\n{pad}local.get $t0\n{pad}i64.extend_i32_u\n{pad}i64.store\n{pad}i32.const {slot}\n{pad}i32.const {TAG_BOOL}\n{pad}i32.store offset=16\n"
                    ));
                }
                CoreType::Text | CoreType::Address { .. } => {
                    emit_param_bytes_decode(out, pad, *slot, TAG_TEXT);
                }
                CoreType::Bytes => {
                    emit_param_bytes_decode(out, pad, *slot, TAG_BYTES);
                }
                other => {
                    return self.error(format!(
                        "CoreIR WASM back end does not support handler parameter type {other:?} (parameter `{}`)",
                        param.name
                    ));
                }
            }
        }
        out.push_str(&format!(
            "{pad}local.get $arg_ptr\n{pad}local.get $args_end\n{pad}i32.ne\n{pad}if\n{pad}  unreachable\n{pad}end\n"
        ));
        Ok(())
    }

    fn key_build_wat(&self, pad: &str, info: &StorageInfo, key_addr: u32) -> String {
        if info.key_code == KEY_TEXT {
            format!(
                "{pad}i32.const {}\n{pad}i32.const {}\n{pad}i32.const {key_addr}\n{pad}call $build_key\n",
                info.name_ptr, info.name_len
            )
        } else {
            format!(
                "{pad}i32.const {}\n{pad}i32.const {}\n{pad}i32.const {key_addr}\n{pad}i32.const {}\n{pad}call $build_key_typed\n",
                info.name_ptr, info.name_len, info.key_code
            )
        }
    }

    fn emit_stmt(&self, out: &mut String, stmt: &Stmt, indent: usize) -> Result<(), String> {
        let pad = " ".repeat(indent);
        match stmt {
            Stmt::Bind { result, expr, .. } => {
                let dest = *self.handler_slots[self.handler_index]
                    .get(result)
                    .ok_or_else(|| format!("missing slot for v{}", result.0))?;
                self.emit_expr(out, dest, expr, indent)?;
            }
            Stmt::PutStorage { map, key, value } => {
                let info = self
                    .storage
                    .get(map)
                    .ok_or_else(|| format!("PutStorage targets undeclared map `{map}`"))?;
                let key_addr = self.operand_addr(key)?;
                let value_addr = self.operand_addr(value)?;
                let key_build = self.key_build_wat(&pad, info, key_addr);
                if let Some(max_entries) = info.max_entries {
                    out.push_str(&format!(
                        "{key_build}{pad}local.set $t0\n{pad}i32.const {KEY_BUF}\n{pad}local.get $t0\n{pad}i32.const {value_addr}\n{pad}i32.const {}\n{pad}i32.const {max_entries}\n{pad}i32.const {}\n{pad}i32.const {}\n{pad}call $bounded_put\n",
                        info.ty_code,
                        info.count_key_ptr,
                        info.count_key_len,
                    ));
                } else {
                    out.push_str(&format!(
                        "{key_build}{pad}local.set $t0\n{pad}i32.const {KEY_BUF}\n{pad}local.get $t0\n{pad}i32.const {value_addr}\n{pad}i32.const {}\n{pad}call $storage_put\n",
                        info.ty_code
                    ));
                }
            }
            Stmt::Emit { event, data } => {
                let event_ptr = self.blob_ptr(event.as_bytes());
                let event_len = event.len() as u32;
                if data.is_empty() {
                    out.push_str(&format!(
                        "{pad}i32.const {}\n{pad}i32.const {}\n{pad}i32.const 0\n{pad}i32.const 0\n{pad}call $emit_event\n",
                        event_ptr, event_len
                    ));
                } else {
                    out.push_str(&format!(
                        "{pad}i32.const {}\n{pad}local.set $ev_pos\n",
                        EVENT_BUF
                    ));
                    for operand in data {
                        let addr = self.operand_addr(operand)?;
                        out.push_str(&format!(
                            "{pad}i32.const {}\n{pad}local.get $ev_pos\n{pad}call $event_append\n{pad}local.set $ev_pos\n",
                            addr
                        ));
                    }
                    out.push_str(&format!(
                        "{pad}i32.const {}\n{pad}i32.const {}\n{pad}i32.const {}\n{pad}local.get $ev_pos\n{pad}i32.const {}\n{pad}i32.sub\n{pad}call $emit_event\n",
                        event_ptr, event_len, EVENT_BUF, EVENT_BUF
                    ));
                }
            }
            Stmt::Revert { reason } => {
                let ptr = self.blob_ptr(reason.as_bytes());
                let len = reason.len() as u32;
                // `env.baals_revert` records the reason and returns; stop the
                // handler by returning from `main_impl` so the runtime (and
                // the BaaLS node) sees the recorded revert instead of a trap.
                out.push_str(&format!(
                    "{pad}i32.const {}\n{pad}i32.const {}\n{pad}call $revert\n{pad}i64.const 0\n{pad}return\n",
                    ptr, len
                ));
            }
            Stmt::If {
                condition,
                then_body,
                else_body,
            } => {
                let cond_addr = self.operand_addr(condition)?;
                out.push_str(&format!(
                    "{pad}i32.const {cond_addr}\n{pad}i32.load offset=16\n{pad}i32.const {}\n{pad}i32.ne\n{pad}if\n{pad}  unreachable\n{pad}end\n",
                    TAG_BOOL
                ));
                out.push_str(&format!(
                    "{pad}i32.const {cond_addr}\n{pad}i64.load\n{pad}i64.eqz\n{pad}i32.eqz\n{pad}if\n"
                ));
                for inner in then_body {
                    self.emit_stmt(out, inner, indent + 2)?;
                }
                out.push_str(&format!("{pad}else\n"));
                for inner in else_body {
                    self.emit_stmt(out, inner, indent + 2)?;
                }
                out.push_str(&format!("{pad}end\n"));
            }
            Stmt::SetState { state } => {
                if self.contract.states.iter().any(|known| known == state) {
                    let ptr = self.blob_ptr(state.as_bytes());
                    let len = state.len() as u32;
                    out.push_str(&format!(
                        "{pad}i32.const {ptr}\n{pad}i32.const {len}\n{pad}call $state_set\n"
                    ));
                } else {
                    out.push_str(&format!("{pad}unreachable\n"));
                }
            }
        }
        Ok(())
    }

    /// `ChronoQuery`: proof checks yield a bool; JSON reads revert with
    /// `CHRONO_QUERY_FAILED` when nothing matches, like the interpreter.
    fn emit_chrono_query(
        &self,
        out: &mut String,
        pad: &str,
        dest: u32,
        op: &ChronoOp,
        inputs: &[Operand],
    ) -> Result<(), String> {
        let addrs = inputs
            .iter()
            .map(|input| self.operand_addr(input))
            .collect::<Result<Vec<u32>, String>>()?;
        let store_bool = format!(
            "{pad}i32.const 1\n{pad}i32.eq\n{pad}i64.extend_i32_u\n{pad}i64.store\n{pad}i32.const {dest}\n{pad}i64.const 0\n{pad}i64.store offset=8\n{pad}i32.const {dest}\n{pad}i32.const {TAG_BOOL}\n{pad}i32.store offset=16\n"
        );
        match op {
            ChronoOp::VerifyProof { .. } => {
                let signer = self.blob_ptr(&op.signer_bytes().ok_or("malformed signer")?);
                let (proof, data) = (addrs[0], addrs[1]);
                out.push_str(&bytes_or_text_check(pad, proof));
                out.push_str(&bytes_or_text_check(pad, data));
                out.push_str(&format!("{pad}i32.const {dest}\n"));
                out.push_str(&ptr_len(pad, proof));
                out.push_str(&ptr_len(pad, data));
                out.push_str(&format!(
                    "{pad}i32.const {signer}\n{pad}call $chrono_verify_proof\n"
                ));
                out.push_str(&store_bool);
            }
            ChronoOp::VerifyRange { .. } => {
                let signer = self.blob_ptr(&op.signer_bytes().ok_or("malformed signer")?);
                let (proofs, chain, from, to) = (addrs[0], addrs[1], addrs[2], addrs[3]);
                out.push_str(&bytes_or_text_check(pad, proofs));
                out.push_str(&tag_check(pad, chain, TAG_TEXT));
                out.push_str(&tag_check(pad, from, TAG_UINT));
                out.push_str(&tag_check(pad, to, TAG_UINT));
                // Heights past i64 cannot verify (the host takes i64).
                out.push_str(&format!("{pad}i32.const {dest}\n"));
                out.push_str(&fits_i64(pad, from));
                out.push_str(&fits_i64(pad, to));
                out.push_str(&format!("{pad}i32.and\n{pad}if (result i32)\n"));
                let inner = format!("{pad}  ");
                out.push_str(&ptr_len(&inner, proofs));
                out.push_str(&ptr_len(&inner, chain));
                out.push_str(&format!(
                    "{inner}i32.const {from}\n{inner}i64.load\n{inner}i32.const {to}\n{inner}i64.load\n{inner}i32.const {signer}\n{inner}call $chrono_verify_range\n{pad}else\n{inner}i32.const 0\n{pad}end\n"
                ));
                out.push_str(&store_bool);
            }
            _ => {
                let json = addrs[0];
                let (code, result_tag) = match op {
                    ChronoOp::FindEvent => (0, TAG_BYTES),
                    ChronoOp::TxBySender => (1, TAG_BYTES),
                    ChronoOp::TxByRecipient => (2, TAG_BYTES),
                    ChronoOp::StringField { .. } => (3, TAG_TEXT),
                    _ => (4, TAG_UINT),
                };
                out.push_str(&bytes_or_text_check(pad, json));
                let arg = match op {
                    ChronoOp::StringField { field } | ChronoOp::U64Field { field } => format!(
                        "{pad}i32.const {}\n{pad}i32.const {}\n",
                        self.blob_ptr(field.as_bytes()),
                        field.len()
                    ),
                    _ => {
                        out.push_str(&tag_check(pad, addrs[1], TAG_TEXT));
                        ptr_len(pad, addrs[1])
                    }
                };
                // Results are no larger than a re-serialized subset of the
                // input; twice its length plus slack is always enough.
                out.push_str(&format!(
                    "{pad}i32.const {json}\n{pad}i32.load offset=4\n{pad}i32.const 1\n{pad}i32.shl\n{pad}i32.const 64\n{pad}i32.add\n{pad}local.tee $t1\n{pad}call $alloc\n{pad}local.set $t2\n"
                ));
                out.push_str(&ptr_len(pad, json));
                out.push_str(&format!("{pad}i32.const {code}\n"));
                out.push_str(&arg);
                let failed_ptr = self.blob_ptr(CHRONO_QUERY_FAILED.as_bytes());
                let failed_len = CHRONO_QUERY_FAILED.len();
                out.push_str(&format!(
                    "{pad}local.get $t2\n{pad}local.get $t1\n{pad}call $json_query\n{pad}local.tee $t0\n{pad}i32.const 0\n{pad}i32.lt_s\n{pad}if\n{pad}  i32.const {failed_ptr}\n{pad}  i32.const {failed_len}\n{pad}  call $revert\n{pad}  i64.const 0\n{pad}  return\n{pad}end\n"
                ));
                if result_tag == TAG_UINT {
                    out.push_str(&format!(
                        "{pad}i32.const {dest}\n{pad}local.get $t2\n{pad}i64.load\n{pad}i64.store\n{pad}i32.const {dest}\n{pad}i64.const 0\n{pad}i64.store offset=8\n"
                    ));
                } else {
                    out.push_str(&format!(
                        "{pad}i32.const {dest}\n{pad}local.get $t2\n{pad}i32.store\n{pad}i32.const {dest}\n{pad}local.get $t0\n{pad}i32.store offset=4\n"
                    ));
                }
                out.push_str(&format!(
                    "{pad}i32.const {dest}\n{pad}i32.const {result_tag}\n{pad}i32.store offset=16\n"
                ));
            }
        }
        Ok(())
    }

    fn emit_expr(
        &self,
        out: &mut String,
        dest: u32,
        expr: &ExprKind,
        indent: usize,
    ) -> Result<(), String> {
        let pad = " ".repeat(indent);
        match expr {
            ExprKind::Const { value } => {
                let lit = self.literal_addr(value)?;
                out.push_str(&format!(
                    "{pad}i32.const {dest}\n{pad}i32.const {lit}\n{pad}i32.const {SLOT_SIZE}\n{pad}call $copy\n"
                ));
            }
            ExprKind::CallerAddress | ExprKind::ContractId => {
                let host = match expr {
                    ExprKind::CallerAddress => HostFn::GetSender,
                    _ => HostFn::GetContractId,
                };
                out.push_str(&format!(
                    "{pad}i32.const {HOST_OUT}\n{pad}call {}\n{pad}i32.const 64\n{pad}call $alloc\n{pad}local.set $t0\n{pad}local.get $t0\n{pad}i32.const {HOST_OUT}\n{pad}i32.const 32\n{pad}call $hex_encode\n{pad}i32.const {dest}\n{pad}local.get $t0\n{pad}i32.store\n{pad}i32.const {dest}\n{pad}i32.const 64\n{pad}i32.store offset=4\n{pad}i32.const {dest}\n{pad}i32.const {TAG_TEXT}\n{pad}i32.store offset=16\n",
                    host.wat_name()
                ));
            }
            ExprKind::Payment => {
                // BaaLS values are u64 carried in an i64: the bits are the
                // low limb of the u128 amount.
                out.push_str(&format!(
                    "{pad}i32.const {dest}\n{pad}call $get_call_value\n{pad}i64.store\n{pad}i32.const {dest}\n{pad}i64.const 0\n{pad}i64.store offset=8\n{pad}i32.const {dest}\n{pad}i32.const {TAG_UINT}\n{pad}i32.store offset=16\n"
                ));
            }
            ExprKind::ChronoQuery { op, inputs } => {
                self.emit_chrono_query(out, &pad, dest, op, inputs)?;
            }
            ExprKind::ContractView {
                contract,
                method,
                args,
                returns,
            } => {
                self.emit_contract_view(out, &pad, dest, contract, method, args, returns)?;
            }
            ExprKind::BlockHeight | ExprKind::Now => {
                let host = if matches!(expr, ExprKind::Now) {
                    HostFn::GetBlockTimestamp
                } else {
                    HostFn::GetBlockIndex
                };
                out.push_str(&format!(
                    "{pad}i32.const {dest}\n{pad}call {}\n{pad}i64.store\n{pad}i32.const {dest}\n{pad}i64.const 0\n{pad}i64.store offset=8\n{pad}i32.const {dest}\n{pad}i32.const {TAG_UINT}\n{pad}i32.store offset=16\n",
                    host.wat_name()
                ));
            }
            ExprKind::CheckedBinOp { op, left, right } => {
                let a = self.operand_addr(left)?;
                let b = self.operand_addr(right)?;
                let helper = match op {
                    super::BinaryOp::Add => "$u128_add",
                    super::BinaryOp::Sub => "$u128_sub",
                    super::BinaryOp::Mul => "$u128_mul",
                    super::BinaryOp::Div => "$u128_divrem",
                    super::BinaryOp::Rem => "$u128_divrem",
                };
                let int_helper = match op {
                    super::BinaryOp::Add => "$i128_add",
                    super::BinaryOp::Sub => "$i128_sub",
                    super::BinaryOp::Mul => "$i128_mul",
                    super::BinaryOp::Div => "$i128_divrem",
                    super::BinaryOp::Rem => "$i128_divrem",
                };
                if self.int_used {
                    out.push_str(&format!(
                        "{pad}i32.const {a}\n{pad}i32.load offset=16\n{pad}i32.const {TAG_INT}\n{pad}i32.eq\n{pad}if\n{pad}  i32.const {dest}\n{pad}  i32.const {a}\n{pad}  i32.const {b}\n"
                    ));
                    if matches!(op, super::BinaryOp::Div | super::BinaryOp::Rem) {
                        let want_rem = i32::from(matches!(op, super::BinaryOp::Rem));
                        out.push_str(&format!("{pad}  i32.const {want_rem}\n"));
                    }
                    out.push_str(&format!(
                        "{pad}  call {int_helper}\n{pad}else\n{pad}  i32.const {dest}\n{pad}  i32.const {a}\n{pad}  i32.const {b}\n"
                    ));
                    if matches!(op, super::BinaryOp::Div | super::BinaryOp::Rem) {
                        let want_rem = i32::from(matches!(op, super::BinaryOp::Rem));
                        out.push_str(&format!("{pad}  i32.const {want_rem}\n"));
                    }
                    out.push_str(&format!("{pad}  call {helper}\n{pad}end\n"));
                } else {
                    out.push_str(&format!(
                        "{pad}i32.const {dest}\n{pad}i32.const {a}\n{pad}i32.const {b}\n"
                    ));
                    if matches!(op, super::BinaryOp::Div | super::BinaryOp::Rem) {
                        let want_rem = i32::from(matches!(op, super::BinaryOp::Rem));
                        out.push_str(&format!("{pad}i32.const {want_rem}\n"));
                    }
                    out.push_str(&format!("{pad}call {helper}\n"));
                }
            }
            ExprKind::And { left, right } | ExprKind::Or { left, right } => {
                let a = self.operand_addr(left)?;
                let b = self.operand_addr(right)?;
                let combine = if matches!(expr, ExprKind::And { .. }) {
                    "i64.and"
                } else {
                    "i64.or"
                };
                out.push_str(&format!(
                    "{pad}i32.const {a}\n{pad}i32.load offset=16\n{pad}i32.const {TAG_BOOL}\n{pad}i32.ne\n{pad}if\n{pad}  unreachable\n{pad}end\n{pad}i32.const {b}\n{pad}i32.load offset=16\n{pad}i32.const {TAG_BOOL}\n{pad}i32.ne\n{pad}if\n{pad}  unreachable\n{pad}end\n{pad}i32.const {dest}\n{pad}i32.const {a}\n{pad}i64.load\n{pad}i32.const {b}\n{pad}i64.load\n{pad}{combine}\n{pad}i64.store\n{pad}i32.const {dest}\n{pad}i32.const {TAG_BOOL}\n{pad}i32.store offset=16\n"
                ));
            }
            ExprKind::Not { operand } => {
                let a = self.operand_addr(operand)?;
                out.push_str(&format!(
                    "{pad}i32.const {a}\n{pad}i32.load offset=16\n{pad}i32.const {TAG_BOOL}\n{pad}i32.ne\n{pad}if\n{pad}  unreachable\n{pad}end\n{pad}i32.const {dest}\n{pad}i32.const {a}\n{pad}i64.load\n{pad}i64.eqz\n{pad}i64.extend_i32_u\n{pad}i64.store\n{pad}i32.const {dest}\n{pad}i32.const {TAG_BOOL}\n{pad}i32.store offset=16\n"
                ));
            }
            ExprKind::HashSha256 { input } => {
                let a = self.operand_addr(input)?;
                let result_id = self.handler_slots[self.handler_index]
                    .iter()
                    .find(|(_, addr)| **addr == dest)
                    .map(|(id, _)| *id)
                    .ok_or_else(|| "internal error: bind slot not found".to_string())?;
                let buf = self.handler_hash_buffers[self.handler_index]
                    .get(&result_id)
                    .copied()
                    .ok_or_else(|| "internal error: hash buffer not allocated".to_string())?;
                out.push_str(&format!(
                    "{pad}i32.const {a}\n{pad}i32.load offset=16\n{pad}local.tee $t0\n{pad}i32.const {TAG_TEXT}\n{pad}i32.eq\n{pad}local.get $t0\n{pad}i32.const {TAG_BYTES}\n{pad}i32.eq\n{pad}i32.or\n{pad}i32.eqz\n{pad}if\n{pad}  unreachable\n{pad}end\n{pad}i32.const {a}\n{pad}i32.load\n{pad}i32.const {a}\n{pad}i32.load offset=4\n{pad}i32.const {buf}\n{pad}call $hash_sha256\n{pad}i32.const {dest}\n{pad}i32.const {buf}\n{pad}i32.store\n{pad}i32.const {dest}\n{pad}i32.const 32\n{pad}i32.store offset=4\n{pad}i32.const {dest}\n{pad}i32.const {TAG_BYTES}\n{pad}i32.store offset=16\n"
                ));
            }
            ExprKind::VerifySignature {
                message,
                signature,
                public_key,
            } => {
                let m = self.operand_addr(message)?;
                let s = self.operand_addr(signature)?;
                let p = self.operand_addr(public_key)?;
                out.push_str(&format!(
                    "{pad}i32.const {m}\n{pad}i32.load offset=16\n{pad}local.tee $t0\n{pad}i32.const {TAG_TEXT}\n{pad}i32.eq\n{pad}local.get $t0\n{pad}i32.const {TAG_BYTES}\n{pad}i32.eq\n{pad}i32.or\n{pad}i32.eqz\n{pad}if\n{pad}  unreachable\n{pad}end\n{pad}i32.const {s}\n{pad}i32.load offset=16\n{pad}i32.const {TAG_BYTES}\n{pad}i32.ne\n{pad}if\n{pad}  unreachable\n{pad}end\n{pad}i32.const {p}\n{pad}i32.load offset=16\n{pad}i32.const {TAG_BYTES}\n{pad}i32.ne\n{pad}if\n{pad}  unreachable\n{pad}end\n{pad}i32.const {dest}\n{pad}i32.const {p}\n{pad}i32.load\n{pad}i32.const {p}\n{pad}i32.load offset=4\n{pad}i32.const {m}\n{pad}i32.load\n{pad}i32.const {m}\n{pad}i32.load offset=4\n{pad}i32.const {s}\n{pad}i32.load\n{pad}i32.const {s}\n{pad}i32.load offset=4\n{pad}call $verify_signature\n{pad}i32.const 1\n{pad}i32.eq\n{pad}i64.extend_i32_u\n{pad}i64.store\n{pad}i32.const {dest}\n{pad}i64.const 0\n{pad}i64.store offset=8\n{pad}i32.const {dest}\n{pad}i32.const {TAG_BOOL}\n{pad}i32.store offset=16\n"
                ));
            }
            ExprKind::StorageGet { map, key } => {
                let info = self
                    .storage
                    .get(map)
                    .ok_or_else(|| format!("StorageGet targets undeclared map `{map}`"))?;
                let key_addr = self.operand_addr(key)?;
                let key_build = self.key_build_wat(&pad, info, key_addr);
                out.push_str(&format!(
                    "{key_build}{pad}local.set $t0\n{pad}i32.const {dest}\n{pad}i32.const {KEY_BUF}\n{pad}local.get $t0\n{pad}i32.const {}\n{pad}call $storage_get\n",
                    info.ty_code
                ));
            }
            ExprKind::Compare { op, left, right } => {
                let a = self.operand_addr(left)?;
                let b = self.operand_addr(right)?;
                let (helper, post) = match op {
                    super::CompareOp::Eq => ("$value_eq", ""),
                    super::CompareOp::Ne => ("$value_eq", "{pad}i32.eqz\n"),
                    super::CompareOp::Lt => ("$value_cmp", "{pad}i32.const 0\n{pad}i32.lt_s\n"),
                    super::CompareOp::Le => ("$value_cmp", "{pad}i32.const 0\n{pad}i32.le_s\n"),
                    super::CompareOp::Gt => ("$value_cmp", "{pad}i32.const 0\n{pad}i32.gt_s\n"),
                    super::CompareOp::Ge => ("$value_cmp", "{pad}i32.const 0\n{pad}i32.ge_s\n"),
                };
                let post = post.replace("{pad}", &pad);
                out.push_str(&format!(
                    "{pad}i32.const {dest}\n{pad}i32.const {a}\n{pad}i32.const {b}\n{pad}call {helper}\n{post}{pad}i64.extend_i32_u\n{pad}i64.store\n{pad}i32.const {dest}\n{pad}i32.const {TAG_BOOL}\n{pad}i32.store offset=16\n"
                ));
            }
            ExprKind::Param { index } => {
                let src = self.param_slot(*index)?;
                out.push_str(&format!(
                    "{pad}i32.const {dest}\n{pad}i32.const {src}\n{pad}i32.const {SLOT_SIZE}\n{pad}call $copy\n"
                ));
            }
            ExprKind::StorageTake { map, key, amount } => {
                let info = self
                    .storage
                    .get(map)
                    .ok_or_else(|| format!("StorageTake targets undeclared map `{map}`"))?;
                let key_addr = self.operand_addr(key)?;
                let amount_addr = self.operand_addr(amount)?;
                let key_build = self.key_build_wat(&pad, info, key_addr);
                if info.max_entries.is_some() {
                    out.push_str(&format!(
                        "{key_build}{pad}local.set $t0\n{pad}i32.const {dest}\n{pad}i32.const {KEY_BUF}\n{pad}local.get $t0\n{pad}i32.const {amount_addr}\n{pad}i32.const {}\n{pad}i32.const {}\n{pad}call $bounded_storage_take\n",
                        info.count_key_ptr,
                        info.count_key_len,
                    ));
                } else {
                    out.push_str(&format!(
                        "{key_build}{pad}local.set $t0\n{pad}i32.const {dest}\n{pad}i32.const {KEY_BUF}\n{pad}local.get $t0\n{pad}i32.const {amount_addr}\n{pad}call $storage_take\n"
                    ));
                }
            }
            ExprKind::AssetMerge { left, right, .. } => {
                let a = self.operand_addr(left)?;
                let b = self.operand_addr(right)?;
                out.push_str(&format!(
                    "{pad}i32.const {dest}\n{pad}i32.const {a}\n{pad}i32.const {b}\n{pad}call $u128_add\n"
                ));
            }
            ExprKind::AssetMint { amount, .. } => {
                // The capability was checked at compile time and the role
                // guard at the handler's start: minting yields the amount
                // as a linear value the handler stores.
                let a = self.operand_addr(amount)?;
                out.push_str(&tag_check(&pad, a, TAG_UINT));
                out.push_str(&format!(
                    "{pad}i32.const {dest}\n{pad}i32.const {a}\n{pad}i32.const {SLOT_SIZE}\n{pad}call $copy\n"
                ));
            }
            ExprKind::AssetBurn { value, .. } => {
                // Burning consumes the linear amount (taken from storage by
                // the handler) and yields unit.
                let a = self.operand_addr(value)?;
                out.push_str(&tag_check(&pad, a, TAG_UINT));
                out.push_str(&format!(
                    "{pad}i32.const {dest}\n{pad}i64.const 0\n{pad}i64.store\n{pad}i32.const {dest}\n{pad}i64.const 0\n{pad}i64.store offset=8\n{pad}i32.const {dest}\n{pad}i32.const {TAG_UNIT}\n{pad}i32.store offset=16\n"
                ));
            }
        }
        Ok(())
    }
}

/// Traps unless the slot at `addr` holds bytes or text.
fn bytes_or_text_check(pad: &str, addr: u32) -> String {
    format!(
        "{pad}i32.const {addr}\n{pad}i32.load offset=16\n{pad}local.tee $t0\n{pad}i32.const {TAG_TEXT}\n{pad}i32.eq\n{pad}local.get $t0\n{pad}i32.const {TAG_BYTES}\n{pad}i32.eq\n{pad}i32.or\n{pad}i32.eqz\n{pad}if\n{pad}  unreachable\n{pad}end\n"
    )
}

/// Traps unless the slot at `addr` holds a value tagged `tag`.
fn tag_check(pad: &str, addr: u32, tag: i32) -> String {
    format!(
        "{pad}i32.const {addr}\n{pad}i32.load offset=16\n{pad}i32.const {tag}\n{pad}i32.ne\n{pad}if\n{pad}  unreachable\n{pad}end\n"
    )
}

/// Pushes the pointer and length of the bytes/text slot at `addr`.
fn ptr_len(pad: &str, addr: u32) -> String {
    format!("{pad}i32.const {addr}\n{pad}i32.load\n{pad}i32.const {addr}\n{pad}i32.load offset=4\n")
}

/// Pushes 1 when the u128 slot at `addr` fits in a non-negative i64.
fn fits_i64(pad: &str, addr: u32) -> String {
    format!(
        "{pad}i32.const {addr}\n{pad}i64.load offset=8\n{pad}i64.eqz\n{pad}i32.const {addr}\n{pad}i64.load\n{pad}i64.const 0\n{pad}i64.ge_s\n{pad}i32.and\n"
    )
}

fn emit_param_bytes_decode(out: &mut String, pad: &str, slot: u32, tag: i32) {
    out.push_str(&format!(
        "{pad}local.get $arg_len\n{pad}call $alloc\n{pad}local.tee $t0\n{pad}local.get $t1\n{pad}local.get $arg_len\n{pad}call $copy\n{pad}i32.const {slot}\n{pad}local.get $t0\n{pad}i32.store\n{pad}i32.const {slot}\n{pad}local.get $arg_len\n{pad}i32.store offset=4\n{pad}i32.const {slot}\n{pad}i32.const {tag}\n{pad}i32.store offset=16\n"
    ));
}

/// Escapes bytes for a WAT string literal (used for handler export names).
fn wat_escape(bytes: &[u8]) -> String {
    let mut out = String::new();
    for &byte in bytes {
        match byte {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            0x20..=0x7e => out.push(byte as char),
            _ => out.push_str(&format!("\\{byte:02x}")),
        }
    }
    out
}

fn align_up(value: u32, align: u32) -> u32 {
    (value + align - 1) & !(align - 1)
}

#[allow(clippy::too_many_arguments)]
fn wat_helpers(
    storage: bool,
    typed_keys: bool,
    bounded_put: bool,
    bounded_take: bool,
    bounded_storage: bool,
    present_prefix_ptr: u32,
    present_prefix_len: u32,
    compare: bool,
    take: bool,
    int_used: bool,
    unit_used: bool,
    typestate: bool,
    state_key_ptr: u32,
    state_key_len: u32,
) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        r#"  (func $alloc (param $len i32) (result i32)
    (local $ptr i32) (local $end i32) (local $pages i32) (local $need i32)
    global.get $heap
    i32.const 7
    i32.add
    i32.const -8
    i32.and
    local.tee $ptr
    local.get $len
    i32.add
    local.tee $end
    local.get $ptr
    i32.lt_u
    if
      unreachable
    end
    local.get $end
    i32.const {MAX_MEMORY_BYTES}
    i32.gt_u
    if
      unreachable
    end
    local.get $end
    i32.const 65535
    i32.add
    i32.const 16
    i32.shr_u
    local.tee $need
    memory.size
    local.tee $pages
    i32.gt_u
    if
      local.get $need
      local.get $pages
      i32.sub
      memory.grow
      i32.const -1
      i32.eq
      if
        unreachable
      end
    end
    local.get $end
    global.set $heap
    local.get $ptr
  )
  (func $copy (param $dst i32) (param $src i32) (param $len i32)
    (local $i i32)
    block $done
      loop $loop
        local.get $i
        local.get $len
        i32.ge_u
        br_if $done
        local.get $dst
        local.get $i
        i32.add
        local.get $src
        local.get $i
        i32.add
        i32.load8_u
        i32.store8
        local.get $i
        i32.const 1
        i32.add
        local.set $i
        br $loop
      end
    end
  )
  (func $hex_encode (param $dst i32) (param $src i32) (param $len i32)
    (local $i i32) (local $b i32) (local $d i32)
    block $done
      loop $loop
        local.get $i
        local.get $len
        i32.ge_u
        br_if $done
        local.get $src
        local.get $i
        i32.add
        i32.load8_u
        local.set $b
        local.get $dst
        local.get $i
        i32.const 1
        i32.shl
        i32.add
        local.get $b
        i32.const 4
        i32.shr_u
        local.tee $d
        i32.const 10
        i32.lt_u
        if (result i32)
          local.get $d
          i32.const 48
          i32.add
        else
          local.get $d
          i32.const 87
          i32.add
        end
        i32.store8
        local.get $dst
        local.get $i
        i32.const 1
        i32.shl
        i32.add
        i32.const 1
        i32.add
        local.get $b
        i32.const 15
        i32.and
        local.tee $d
        i32.const 10
        i32.lt_u
        if (result i32)
          local.get $d
          i32.const 48
          i32.add
        else
          local.get $d
          i32.const 87
          i32.add
        end
        i32.store8
        local.get $i
        i32.const 1
        i32.add
        local.set $i
        br $loop
      end
    end
  )
  (func $check_uint (param $p i32)
    local.get $p
    i32.load offset=16
    i32.const {TAG_UINT}
    i32.ne
    if
      unreachable
    end
  )
"#
    ));
    if int_used {
        out.push_str(&format!(
            r#"  (func $check_int (param $p i32)
    local.get $p
    i32.load offset=16
    i32.const {TAG_INT}
    i32.ne
    if
      unreachable
    end
  )
  (func $i128_cmp (param $a i32) (param $b i32) (result i32)
    local.get $a
    i64.load offset=8
    local.get $b
    i64.load offset=8
    i64.gt_s
    if
      i32.const 1
      return
    end
    local.get $a
    i64.load offset=8
    local.get $b
    i64.load offset=8
    i64.lt_s
    if
      i32.const -1
      return
    end
    local.get $a
    i64.load
    local.get $b
    i64.load
    i64.gt_u
    if
      i32.const 1
      return
    end
    local.get $a
    i64.load
    local.get $b
    i64.load
    i64.lt_u
    if
      i32.const -1
      return
    end
    i32.const 0
  )
  (func $i128_to_mag (param $dst i32) (param $src i32) (param $neg i32)
    (local $lo i64) (local $hi i64) (local $borrow i32)
    local.get $src
    call $check_int
    local.get $src
    i64.load
    local.set $lo
    local.get $src
    i64.load offset=8
    local.set $hi
    local.get $neg
    if
      local.get $lo
      i64.eqz
      i32.eqz
      local.set $borrow
      i64.const 0
      local.get $lo
      i64.sub
      local.set $lo
      i64.const 0
      local.get $hi
      i64.sub
      local.get $borrow
      i64.extend_i32_u
      i64.sub
      local.set $hi
    end
    local.get $dst
    local.get $lo
    i64.store
    local.get $dst
    local.get $hi
    i64.store offset=8
    local.get $dst
    i32.const {TAG_UINT}
    i32.store offset=16
  )
  (func $i128_fits_mag (param $mag i32) (param $neg i32)
    (local $lo i64) (local $hi i64)
    local.get $mag
    i64.load
    local.set $lo
    local.get $mag
    i64.load offset=8
    local.set $hi
    local.get $neg
    if
      local.get $hi
      i64.const -9223372036854775808
      i64.gt_u
      if
        unreachable
      end
      local.get $hi
      i64.const -9223372036854775808
      i64.eq
      local.get $lo
      i64.const 0
      i64.ne
      i32.and
      if
        unreachable
      end
    else
      local.get $hi
      i64.const 0
      i64.lt_s
      if
        unreachable
      end
    end
  )
  (func $i128_store (param $dst i32) (param $mag i32) (param $neg i32)
    (local $lo i64) (local $hi i64) (local $borrow i32)
    local.get $mag
    i64.load
    local.set $lo
    local.get $mag
    i64.load offset=8
    local.set $hi
    local.get $neg
    if
      local.get $lo
      i64.eqz
      i32.eqz
      local.set $borrow
      i64.const 0
      local.get $lo
      i64.sub
      local.set $lo
      i64.const 0
      local.get $hi
      i64.sub
      local.get $borrow
      i64.extend_i32_u
      i64.sub
      local.set $hi
    end
    local.get $dst
    local.get $lo
    i64.store
    local.get $dst
    local.get $hi
    i64.store offset=8
    local.get $dst
    i32.const {TAG_INT}
    i32.store offset=16
  )
  (func $i128_add (param $dst i32) (param $a i32) (param $b i32)
    (local $alo i64) (local $ahi i64) (local $blo i64) (local $bhi i64)
    (local $lo i64) (local $hi i64) (local $carry i32)
    local.get $a
    call $check_int
    local.get $b
    call $check_int
    local.get $a
    i64.load
    local.set $alo
    local.get $a
    i64.load offset=8
    local.set $ahi
    local.get $b
    i64.load
    local.set $blo
    local.get $b
    i64.load offset=8
    local.set $bhi
    local.get $alo
    local.get $blo
    i64.add
    local.tee $lo
    local.get $alo
    i64.lt_u
    local.set $carry
    local.get $ahi
    local.get $bhi
    i64.add
    local.get $carry
    i64.extend_i32_u
    i64.add
    local.set $hi
    local.get $ahi
    local.get $hi
    i64.xor
    local.get $bhi
    local.get $hi
    i64.xor
    i64.and
    i64.const 0
    i64.lt_s
    if
      unreachable
    end
    local.get $dst
    local.get $lo
    i64.store
    local.get $dst
    local.get $hi
    i64.store offset=8
    local.get $dst
    i32.const {TAG_INT}
    i32.store offset=16
  )
  (func $i128_sub (param $dst i32) (param $a i32) (param $b i32)
    (local $alo i64) (local $ahi i64) (local $blo i64) (local $bhi i64)
    (local $lo i64) (local $hi i64) (local $borrow i32)
    local.get $a
    call $check_int
    local.get $b
    call $check_int
    local.get $a
    i64.load
    local.set $alo
    local.get $a
    i64.load offset=8
    local.set $ahi
    local.get $b
    i64.load
    local.set $blo
    local.get $b
    i64.load offset=8
    local.set $bhi
    local.get $alo
    local.get $blo
    i64.sub
    local.set $lo
    local.get $alo
    local.get $blo
    i64.lt_u
    local.set $borrow
    local.get $ahi
    local.get $bhi
    i64.sub
    local.get $borrow
    i64.extend_i32_u
    i64.sub
    local.set $hi
    local.get $ahi
    local.get $bhi
    i64.xor
    local.get $ahi
    local.get $hi
    i64.xor
    i64.and
    i64.const 0
    i64.lt_s
    if
      unreachable
    end
    local.get $dst
    local.get $lo
    i64.store
    local.get $dst
    local.get $hi
    i64.store offset=8
    local.get $dst
    i32.const {TAG_INT}
    i32.store offset=16
  )
  (func $i128_mul (param $dst i32) (param $a i32) (param $b i32)
    (local $sa i32) (local $sb i32) (local $neg i32)
    local.get $a
    call $check_int
    local.get $b
    call $check_int
    local.get $a
    i64.load offset=8
    i64.const 0
    i64.lt_s
    local.set $sa
    local.get $b
    i64.load offset=8
    i64.const 0
    i64.lt_s
    local.set $sb
    local.get $sa
    local.get $sb
    i32.xor
    local.set $neg
    i32.const {I128_TMP_A}
    local.get $a
    local.get $sa
    call $i128_to_mag
    i32.const {I128_TMP_B}
    local.get $b
    local.get $sb
    call $i128_to_mag
    i32.const {I128_TMP_R}
    i32.const {I128_TMP_A}
    i32.const {I128_TMP_B}
    call $u128_mul
    i32.const {I128_TMP_R}
    local.get $neg
    call $i128_fits_mag
    local.get $dst
    i32.const {I128_TMP_R}
    local.get $neg
    call $i128_store
  )
  (func $i128_divrem (param $dst i32) (param $a i32) (param $b i32) (param $want_rem i32)
    (local $sa i32) (local $sb i32) (local $neg i32)
    local.get $a
    call $check_int
    local.get $b
    call $check_int
    local.get $b
    i64.load
    local.get $b
    i64.load offset=8
    i64.or
    i64.eqz
    if
      unreachable
    end
    local.get $a
    i64.load
    i64.const 0
    i64.eq
    local.get $a
    i64.load offset=8
    i64.const -9223372036854775808
    i64.eq
    i32.and
    local.get $b
    i64.load
    i64.const -1
    i64.eq
    i32.and
    local.get $b
    i64.load offset=8
    i64.const -1
    i64.eq
    i32.and
    if
      unreachable
    end
    local.get $a
    i64.load offset=8
    i64.const 0
    i64.lt_s
    local.set $sa
    local.get $b
    i64.load offset=8
    i64.const 0
    i64.lt_s
    local.set $sb
    local.get $want_rem
    if
      local.get $sa
      local.set $neg
    else
      local.get $sa
      local.get $sb
      i32.xor
      local.set $neg
    end
    i32.const {I128_TMP_A}
    local.get $a
    local.get $sa
    call $i128_to_mag
    i32.const {I128_TMP_B}
    local.get $b
    local.get $sb
    call $i128_to_mag
    i32.const {I128_TMP_R}
    i32.const {I128_TMP_A}
    i32.const {I128_TMP_B}
    local.get $want_rem
    call $u128_divrem
    i32.const {I128_TMP_R}
    local.get $neg
    call $i128_fits_mag
    local.get $dst
    i32.const {I128_TMP_R}
    local.get $neg
    call $i128_store
  )
"#
        ));
    }
    let value_eq_uint_cond = if int_used {
        format!(
            "    local.get $ta\n    i32.const {TAG_UINT}\n    i32.eq\n    local.get $ta\n    i32.const {TAG_INT}\n    i32.eq\n    i32.or"
        )
    } else {
        format!("    local.get $ta\n    i32.const {TAG_UINT}\n    i32.eq")
    };
    let value_eq_unit_branch = if unit_used {
        format!(
            "    local.get $ta\n    i32.const {TAG_UNIT}\n    i32.eq\n    if\n      i32.const 1\n      return\n    end\n"
        )
    } else {
        String::new()
    };
    let value_cmp_int_branch = if int_used {
        format!(
            "    local.get $ta\n    i32.const {TAG_INT}\n    i32.eq\n    if\n      local.get $a\n      local.get $b\n      call $i128_cmp\n      return\n    end\n"
        )
    } else {
        String::new()
    };
    if compare {
        out.push_str(&format!(
            r#"  (func $u128_cmp (param $a i32) (param $b i32) (result i32)
    local.get $a
    i64.load offset=8
    local.get $b
    i64.load offset=8
    i64.gt_u
    if
      i32.const 1
      return
    end
    local.get $a
    i64.load offset=8
    local.get $b
    i64.load offset=8
    i64.lt_u
    if
      i32.const -1
      return
    end
    local.get $a
    i64.load
    local.get $b
    i64.load
    i64.gt_u
    if
      i32.const 1
      return
    end
    local.get $a
    i64.load
    local.get $b
    i64.load
    i64.lt_u
    if
      i32.const -1
      return
    end
    i32.const 0
  )
  (func $bytes_eq (param $a_ptr i32) (param $a_len i32) (param $b_ptr i32) (param $b_len i32) (result i32)
    (local $i i32)
    local.get $a_len
    local.get $b_len
    i32.ne
    if
      i32.const 0
      return
    end
    block $done
      loop $loop
        local.get $i
        local.get $a_len
        i32.ge_u
        br_if $done
        local.get $a_ptr
        local.get $i
        i32.add
        i32.load8_u
        local.get $b_ptr
        local.get $i
        i32.add
        i32.load8_u
        i32.ne
        if
          i32.const 0
          return
        end
        local.get $i
        i32.const 1
        i32.add
        local.set $i
        br $loop
      end
    end
    i32.const 1
  )
  (func $bytes_cmp (param $a_ptr i32) (param $a_len i32) (param $b_ptr i32) (param $b_len i32) (result i32)
    (local $i i32) (local $min i32) (local $a_byte i32) (local $b_byte i32)
    local.get $a_len
    local.get $b_len
    local.get $a_len
    local.get $b_len
    i32.lt_u
    select
    local.set $min
    block $done
      loop $loop
        local.get $i
        local.get $min
        i32.ge_u
        br_if $done
        local.get $a_ptr
        local.get $i
        i32.add
        i32.load8_u
        local.set $a_byte
        local.get $b_ptr
        local.get $i
        i32.add
        i32.load8_u
        local.set $b_byte
        local.get $a_byte
        local.get $b_byte
        i32.lt_u
        if
          i32.const -1
          return
        end
        local.get $a_byte
        local.get $b_byte
        i32.gt_u
        if
          i32.const 1
          return
        end
        local.get $i
        i32.const 1
        i32.add
        local.set $i
        br $loop
      end
    end
    local.get $a_len
    local.get $b_len
    i32.lt_u
    if
      i32.const -1
      return
    end
    local.get $a_len
    local.get $b_len
    i32.gt_u
    if
      i32.const 1
      return
    end
    i32.const 0
  )
  (func $value_eq (param $a i32) (param $b i32) (result i32)
    (local $ta i32) (local $tb i32)
    local.get $a
    i32.load offset=16
    local.set $ta
    local.get $b
    i32.load offset=16
    local.set $tb
    local.get $ta
    local.get $tb
    i32.ne
    if
      i32.const 0
      return
    end
    local.get $ta
    i32.const {TAG_BOOL}
    i32.eq
    if
      local.get $a
      i64.load
      local.get $b
      i64.load
      i64.eq
      return
    end
{value_eq_uint_cond}
    if
      local.get $a
      local.get $b
      call $u128_cmp
      i32.eqz
      return
    end
    local.get $ta
    i32.const {TAG_TEXT}
    i32.eq
    local.get $ta
    i32.const {TAG_BYTES}
    i32.eq
    i32.or
    if
      local.get $a
      i32.load
      local.get $a
      i32.load offset=4
      local.get $b
      i32.load
      local.get $b
      i32.load offset=4
      call $bytes_eq
      return
    end
{value_eq_unit_branch}    unreachable
  )
  (func $value_cmp (param $a i32) (param $b i32) (result i32)
    (local $ta i32)
    local.get $a
    i32.load offset=16
    local.set $ta
    local.get $b
    i32.load offset=16
    local.get $ta
    i32.ne
    if
      unreachable
    end
    local.get $ta
    i32.const {TAG_UINT}
    i32.eq
    if
      local.get $a
      local.get $b
      call $u128_cmp
      return
    end
{value_cmp_int_branch}    local.get $ta
    i32.const {TAG_TEXT}
    i32.eq
    if
      local.get $a
      i32.load
      local.get $a
      i32.load offset=4
      local.get $b
      i32.load
      local.get $b
      i32.load offset=4
      call $bytes_cmp
      return
    end
    unreachable
  )
"#
        ));
    }
    out.push_str(
        r#"  (func $u128_add (param $dst i32) (param $a i32) (param $b i32)
    (local $a_lo i64) (local $a_hi i64) (local $b_lo i64) (local $b_hi i64)
    (local $lo i64) (local $sum_hi i64) (local $hi i64) (local $carry i32) (local $ovf i32)
    local.get $a
    call $check_uint
    local.get $b
    call $check_uint
    local.get $a
    i64.load
    local.set $a_lo
    local.get $a
    i64.load offset=8
    local.set $a_hi
    local.get $b
    i64.load
    local.set $b_lo
    local.get $b
    i64.load offset=8
    local.set $b_hi
    local.get $a_lo
    local.get $b_lo
    i64.add
    local.tee $lo
    local.get $a_lo
    i64.lt_u
    local.set $carry
    local.get $a_hi
    local.get $b_hi
    i64.add
    local.tee $sum_hi
    local.get $a_hi
    i64.lt_u
    local.set $ovf
    local.get $sum_hi
    local.get $carry
    i64.extend_i32_u
    i64.add
    local.tee $hi
    local.get $sum_hi
    i64.lt_u
    local.get $ovf
    i32.or
    if
      unreachable
    end
    local.get $dst
    local.get $lo
    i64.store
    local.get $dst
    local.get $hi
    i64.store offset=8
    local.get $dst
    i32.const 2
    i32.store offset=16
  )
  (func $u128_sub (param $dst i32) (param $a i32) (param $b i32)
    (local $a_lo i64) (local $a_hi i64) (local $b_lo i64) (local $b_hi i64)
    (local $lo i64) (local $t i64) (local $hi i64) (local $borrow i32) (local $b2 i32) (local $b3 i32)
    local.get $a
    call $check_uint
    local.get $b
    call $check_uint
    local.get $a
    i64.load
    local.set $a_lo
    local.get $a
    i64.load offset=8
    local.set $a_hi
    local.get $b
    i64.load
    local.set $b_lo
    local.get $b
    i64.load offset=8
    local.set $b_hi
    local.get $a_lo
    local.get $b_lo
    i64.sub
    local.set $lo
    local.get $a_lo
    local.get $b_lo
    i64.lt_u
    local.set $borrow
    local.get $a_hi
    local.get $b_hi
    i64.sub
    local.set $t
    local.get $a_hi
    local.get $b_hi
    i64.lt_u
    local.set $b2
    local.get $t
    local.get $borrow
    i64.extend_i32_u
    i64.sub
    local.set $hi
    local.get $borrow
    i64.extend_i32_u
    local.get $t
    i64.gt_u
    local.set $b3
    local.get $b2
    local.get $b3
    i32.or
    if
      unreachable
    end
    local.get $dst
    local.get $lo
    i64.store
    local.get $dst
    local.get $hi
    i64.store offset=8
    local.get $dst
    i32.const 2
    i32.store offset=16
  )
"#,
    );

    // u128_mul: schoolbook 4x4 base-2^32 limbs.
    out.push_str("  (func $u128_mul (param $dst i32) (param $a i32) (param $b i32)\n");
    out.push_str("    (local $a0 i64) (local $a1 i64) (local $a2 i64) (local $a3 i64)\n");
    out.push_str("    (local $b0 i64) (local $b1 i64) (local $b2 i64) (local $b3 i64)\n");
    out.push_str("    (local $alo i64) (local $ahi i64) (local $blo i64) (local $bhi i64)\n");
    out.push_str("    (local $carry i64) (local $t i64) (local $lo i64) (local $hi i64)\n");
    for i in 0..8 {
        out.push_str(&format!("    (local $r{i} i64)\n"));
    }
    out.push_str(
        "    local.get $a\n    call $check_uint\n    local.get $b\n    call $check_uint\n",
    );
    out.push_str("    local.get $a\n    i64.load\n    local.tee $alo\n    i64.const 0xffffffff\n    i64.and\n    local.set $a0\n");
    out.push_str("    local.get $alo\n    i64.const 32\n    i64.shr_u\n    local.set $a1\n");
    out.push_str("    local.get $a\n    i64.load offset=8\n    local.tee $ahi\n    i64.const 0xffffffff\n    i64.and\n    local.set $a2\n");
    out.push_str("    local.get $ahi\n    i64.const 32\n    i64.shr_u\n    local.set $a3\n");
    out.push_str("    local.get $b\n    i64.load\n    local.tee $blo\n    i64.const 0xffffffff\n    i64.and\n    local.set $b0\n");
    out.push_str("    local.get $blo\n    i64.const 32\n    i64.shr_u\n    local.set $b1\n");
    out.push_str("    local.get $b\n    i64.load offset=8\n    local.tee $bhi\n    i64.const 0xffffffff\n    i64.and\n    local.set $b2\n");
    out.push_str("    local.get $bhi\n    i64.const 32\n    i64.shr_u\n    local.set $b3\n");
    for i in 0..4 {
        out.push_str("    i64.const 0\n    local.set $carry\n");
        for j in 0..4 {
            out.push_str(&format!(
                "    local.get $r{}\n    local.get $a{}\n    local.get $b{}\n    i64.mul\n    i64.add\n    local.get $carry\n    i64.add\n    local.tee $t\n    i64.const 0xffffffff\n    i64.and\n    local.set $r{}\n    local.get $t\n    i64.const 32\n    i64.shr_u\n    local.set $carry\n",
                i + j,
                i,
                j,
                i + j
            ));
        }
        out.push_str(&format!(
            "    local.get $carry\n    local.set $r{}\n",
            i + 4
        ));
    }
    out.push_str(
        r#"    local.get $r4
    local.get $r5
    i64.or
    local.get $r6
    i64.or
    local.get $r7
    i64.or
    i64.eqz
    i32.eqz
    if
      unreachable
    end
    local.get $r0
    local.get $r1
    i64.const 32
    i64.shl
    i64.or
    local.set $lo
    local.get $r2
    local.get $r3
    i64.const 32
    i64.shl
    i64.or
    local.set $hi
    local.get $dst
    local.get $lo
    i64.store
    local.get $dst
    local.get $hi
    i64.store offset=8
    local.get $dst
    i32.const 2
    i32.store offset=16
  )
"#,
    );

    // u128_divrem: restoring binary long division over 128 bits.
    out.push_str(
        r#"  (func $u128_divrem (param $dst i32) (param $a i32) (param $b i32) (param $want_rem i32)
    (local $xlo i64) (local $xhi i64) (local $dlo i64) (local $dhi i64)
    (local $qlo i64) (local $qhi i64) (local $r0 i64) (local $r1 i64) (local $r2 i64)
    (local $bit i64) (local $top i64) (local $t0 i64) (local $t1 i64) (local $t2 i64)
    (local $ge i32) (local $borrow0 i32) (local $borrow1 i32) (local $b1a i32) (local $b1b i32) (local $i i32)
    local.get $a
    call $check_uint
    local.get $b
    call $check_uint
    local.get $a
    i64.load
    local.set $xlo
    local.get $a
    i64.load offset=8
    local.set $xhi
    local.get $b
    i64.load
    local.tee $dlo
    local.get $b
    i64.load offset=8
    local.tee $dhi
    i64.or
    i64.eqz
    if
      unreachable
    end
    i32.const 128
    local.set $i
    block $done
      loop $loop
        local.get $xhi
        i64.const 63
        i64.shr_u
        local.set $bit
        local.get $xhi
        i64.const 1
        i64.shl
        local.get $xlo
        i64.const 63
        i64.shr_u
        i64.or
        local.set $xhi
        local.get $xlo
        i64.const 1
        i64.shl
        local.set $xlo
        local.get $r1
        i64.const 63
        i64.shr_u
        local.set $top
        local.get $r2
        i64.const 1
        i64.shl
        local.get $top
        i64.or
        local.set $r2
        local.get $r1
        i64.const 1
        i64.shl
        local.get $r0
        i64.const 63
        i64.shr_u
        i64.or
        local.set $r1
        local.get $r0
        i64.const 1
        i64.shl
        local.get $bit
        i64.or
        local.set $r0
        local.get $r2
        i64.const 0
        i64.ne
        local.get $r1
        local.get $dhi
        i64.gt_u
        i32.or
        local.get $r1
        local.get $dhi
        i64.eq
        local.get $r0
        local.get $dlo
        i64.ge_u
        i32.and
        i32.or
        local.set $ge
        local.get $ge
        if
          local.get $r0
          local.get $dlo
          i64.sub
          local.set $t0
          local.get $r0
          local.get $dlo
          i64.lt_u
          local.set $borrow0
          local.get $r1
          local.get $dhi
          i64.sub
          local.set $t1
          local.get $r1
          local.get $dhi
          i64.lt_u
          local.set $b1a
          local.get $t1
          local.get $borrow0
          i64.extend_i32_u
          i64.sub
          local.set $t2
          local.get $t1
          local.get $borrow0
          i64.extend_i32_u
          i64.lt_u
          local.set $b1b
          local.get $b1a
          local.get $b1b
          i32.or
          local.set $borrow1
          local.get $r2
          local.get $borrow1
          i64.extend_i32_u
          i64.sub
          local.set $r2
          local.get $t0
          local.set $r0
          local.get $t2
          local.set $r1
        end
        local.get $qhi
        i64.const 1
        i64.shl
        local.get $qlo
        i64.const 63
        i64.shr_u
        i64.or
        local.set $qhi
        local.get $qlo
        i64.const 1
        i64.shl
        local.get $ge
        i64.extend_i32_u
        i64.or
        local.set $qlo
        local.get $i
        i32.const 1
        i32.sub
        local.tee $i
        i32.eqz
        br_if $done
        br $loop
      end
    end
    local.get $want_rem
    if
      local.get $dst
      local.get $r0
      i64.store
      local.get $dst
      local.get $r1
      i64.store offset=8
    else
      local.get $dst
      local.get $qlo
      i64.store
      local.get $dst
      local.get $qhi
      i64.store offset=8
    end
    local.get $dst
    i32.const 2
    i32.store offset=16
  )
"#,
    );

    out.push_str(&format!(
        r#"  (func $build_key (param $map_ptr i32) (param $map_len i32) (param $key_slot i32) (result i32)
    (local $kptr i32) (local $klen i32) (local $total i32)
    local.get $key_slot
    i32.load offset=16
    i32.const {TAG_TEXT}
    i32.ne
    if
      unreachable
    end
    local.get $key_slot
    i32.load
    local.set $kptr
    local.get $key_slot
    i32.load offset=4
    local.set $klen
    local.get $map_len
    i32.const 1
    i32.add
    local.get $klen
    i32.add
    local.tee $total
    i32.const {KEY_BUF_CAP}
    i32.gt_u
    if
      unreachable
    end
    i32.const {KEY_BUF}
    local.get $map_ptr
    local.get $map_len
    call $copy
    i32.const {KEY_BUF}
    local.get $map_len
    i32.add
    i32.const 0
    i32.store8
    i32.const {KEY_BUF}
    local.get $map_len
    i32.add
    i32.const 1
    i32.add
    local.get $kptr
    local.get $klen
    call $copy
    local.get $total
  )
"#
    ));

    // event_append: append tagged value at $slot to event buffer position $pos,
    // returning the new position.
    let event_wide_tag_cond = if int_used {
        format!(
            "    local.get $tag\n    i32.const {TAG_UINT}\n    i32.eq\n    local.get $tag\n    i32.const {TAG_INT}\n    i32.eq\n    i32.or"
        )
    } else {
        format!("    local.get $tag\n    i32.const {TAG_UINT}\n    i32.eq")
    };
    let event_unit_branch = if unit_used {
        format!(
            "    local.get $tag\n    i32.const {TAG_UNIT}\n    i32.eq\n    if\n      local.get $pos\n      return\n    end\n"
        )
    } else {
        String::new()
    };
    out.push_str(&format!(
        r#"  (func $event_append (param $slot i32) (param $pos i32) (result i32)
    (local $tag i32) (local $len i32) (local $ptr i32)
    local.get $pos
    i32.const {EVENT_END}
    i32.ge_u
    if
      unreachable
    end
    local.get $pos
    local.get $slot
    i32.load offset=16
    local.tee $tag
    i32.store8
    local.get $pos
    i32.const 1
    i32.add
    local.set $pos
    local.get $tag
    i32.const {TAG_BOOL}
    i32.eq
    if
      local.get $pos
      i32.const {EVENT_END}
      i32.gt_u
      if
        unreachable
      end
      local.get $pos
      local.get $slot
      i32.load8_u
      i32.store8
      local.get $pos
      i32.const 1
      i32.add
      return
    end
{event_wide_tag_cond}
    if
      local.get $pos
      i32.const 16
      i32.add
      local.tee $len
      i32.const {EVENT_END}
      i32.gt_u
      if
        unreachable
      end
      local.get $pos
      local.get $slot
      i32.const 16
      call $copy
      local.get $len
      return
    end
    local.get $tag
    i32.const {TAG_TEXT}
    i32.eq
    local.get $tag
    i32.const {TAG_BYTES}
    i32.eq
    i32.or
    if
      local.get $slot
      i32.load
      local.set $ptr
      local.get $slot
      i32.load offset=4
      local.set $len
      local.get $pos
      i32.const 4
      i32.add
      local.get $len
      i32.add
      local.tee $tag
      i32.const {EVENT_END}
      i32.gt_u
      if
        unreachable
      end
      local.get $pos
      local.get $len
      i32.store
      local.get $pos
      i32.const 4
      i32.add
      local.get $ptr
      local.get $len
      call $copy
      local.get $tag
      return
    end
{event_unit_branch}    unreachable
  )
"#,
        EVENT_END = EVENT_BUF + EVENT_BUF_CAP
    ));

    let storage_uint_cond = if int_used {
        format!(
            "    local.get $ty\n    i32.const {TAG_UINT}\n    i32.eq\n    local.get $ty\n    i32.const {TAG_INT}\n    i32.eq\n    i32.or"
        )
    } else {
        format!("    local.get $ty\n    i32.const {TAG_UINT}\n    i32.eq")
    };
    let storage_fixed_tag = if int_used {
        "local.get $ty".to_string()
    } else {
        format!("i32.const {TAG_UINT}")
    };
    let storage_unit_get_check = if unit_used {
        format!(
            "        local.get $ty\n        i32.const {TAG_UNIT}\n        i32.eq\n        local.get $ret\n        i32.const 0\n        i32.ne\n        i32.and\n        if\n          unreachable\n        end\n"
        )
    } else {
        String::new()
    };
    let storage_put_int_open = if int_used {
        format!(
            "      local.get $ty\n      i32.const {TAG_INT}\n      i32.eq\n      if\n        local.get $value_ptr\n        i32.load offset=16\n        i32.const {TAG_INT}\n        i32.ne\n        if\n          unreachable\n        end\n        local.get $key_ptr\n        local.get $key_len\n        local.get $value_ptr\n        i32.const 16\n        call $storage_write\n        if\n          unreachable\n        end\n      else\n"
        )
    } else {
        String::new()
    };
    let storage_put_int_close = if int_used { "      end\n" } else { "" };
    if storage {
        out.push_str(&format!(
            r#"  (func $storage_get (param $dst i32) (param $key_ptr i32) (param $key_len i32) (param $ty i32)
    (local $ret i32) (local $ptr i32)
    local.get $key_ptr
    local.get $key_len
    i32.const {READ_BUF}
    i32.const {READ_BUF_CAP}
    call $storage_read
    local.tee $ret
    i32.const 0
    i32.lt_s
    if
      unreachable
    end
{storage_uint_cond}
    if
      local.get $ret
      i32.eqz
      if
        local.get $dst
        i64.const 0
        i64.store
        local.get $dst
        i64.const 0
        i64.store offset=8
      else
        local.get $ret
        i32.const 16
        i32.ne
        if
          unreachable
        end
        local.get $dst
        i32.const {READ_BUF}
        i64.load
        i64.store
        local.get $dst
        i32.const {READ_BUF}
        i64.load offset=8
        i64.store offset=8
      end
      local.get $dst
      {storage_fixed_tag}
      i32.store offset=16
    else
      local.get $ty
      i32.const {TAG_BOOL}
      i32.eq
      if
        local.get $ret
        i32.eqz
        if
          local.get $dst
          i64.const 0
          i64.store
        else
          local.get $ret
          i32.const 1
          i32.ne
          if
            unreachable
          end
          local.get $dst
          i32.const {READ_BUF}
          i32.load8_u
          i64.extend_i32_u
          i64.store
        end
        local.get $dst
        i32.const {TAG_BOOL}
        i32.store offset=16
      else
{storage_unit_get_check}        local.get $ret
        i32.eqz
        if
          local.get $dst
          i32.const 0
          i32.store
          local.get $dst
          i32.const 0
          i32.store offset=4
        else
          local.get $ret
          call $alloc
          local.set $ptr
          local.get $ptr
          i32.const {READ_BUF}
          local.get $ret
          call $copy
          local.get $dst
          local.get $ptr
          i32.store
          local.get $dst
          local.get $ret
          i32.store offset=4
        end
        local.get $dst
        local.get $ty
        i32.store offset=16
      end
    end
  )
  (func $storage_put (param $key_ptr i32) (param $key_len i32) (param $value_ptr i32) (param $ty i32)
    local.get $ty
    i32.const {TAG_UINT}
    i32.eq
    if
      local.get $value_ptr
      i32.load offset=16
      i32.const {TAG_UINT}
      i32.ne
      if
        unreachable
      end
      i32.const {TEMP_SLOT}
      local.get $key_ptr
      local.get $key_len
      i32.const {TAG_UINT}
      call $storage_get
      i32.const {TEMP_SLOT}
      i32.const {TEMP_SLOT}
      local.get $value_ptr
      call $u128_add
      local.get $key_ptr
      local.get $key_len
      i32.const {TEMP_SLOT}
      i32.const 16
      call $storage_write
      if
        unreachable
      end
    else
      local.get $ty
      i32.const {TAG_BOOL}
      i32.eq
      if
        local.get $value_ptr
        i32.load offset=16
        i32.const {TAG_BOOL}
        i32.ne
        if
          unreachable
        end
        local.get $key_ptr
        local.get $key_len
        local.get $value_ptr
        i32.const 1
        call $storage_write
        if
          unreachable
        end
      else
{storage_put_int_open}        local.get $value_ptr
        i32.load offset=16
        local.get $ty
        i32.ne
        if
          unreachable
        end
        local.get $key_ptr
        local.get $key_len
        local.get $value_ptr
        i32.load
        local.get $value_ptr
        i32.load offset=4
        call $storage_write
        if
          unreachable
        end
{storage_put_int_close}      end
    end
  )
"#
        ));
    }
    if typed_keys {
        out.push_str(&format!(
            r#"  (func $build_key_typed (param $map_ptr i32) (param $map_len i32) (param $key_slot i32) (param $kind i32) (result i32)
    (local $kptr i32) (local $klen i32) (local $total i32)
    local.get $kind
    i32.const {KEY_UINT}
    i32.eq
    if
      local.get $key_slot
      i32.load offset=16
      i32.const {TAG_UINT}
      i32.ne
      if
        unreachable
      end
      local.get $key_slot
      local.set $kptr
      i32.const 16
      local.set $klen
    else
      local.get $kind
      i32.const {KEY_BOOL}
      i32.eq
      if
        local.get $key_slot
        i32.load offset=16
        i32.const {TAG_BOOL}
        i32.ne
        if
          unreachable
        end
        local.get $key_slot
        local.set $kptr
        i32.const 1
        local.set $klen
      else
        local.get $kind
        i32.const {KEY_INT}
        i32.eq
        if
          local.get $key_slot
          i32.load offset=16
          i32.const {TAG_INT}
          i32.ne
          if
            unreachable
          end
          local.get $key_slot
          local.set $kptr
          i32.const 16
          local.set $klen
        else
          local.get $kind
          i32.const {KEY_BYTES}
          i32.eq
          if
            local.get $key_slot
            i32.load offset=16
            i32.const {TAG_BYTES}
            i32.ne
            if
              unreachable
            end
            local.get $key_slot
            i32.load
            local.set $kptr
            local.get $key_slot
            i32.load offset=4
            local.set $klen
          else
            unreachable
          end
        end
      end
    end
    local.get $map_len
    i32.const 1
    i32.add
    local.get $klen
    i32.add
    local.tee $total
    i32.const {KEY_BUF_CAP}
    i32.gt_u
    if
      unreachable
    end
    i32.const {KEY_BUF}
    local.get $map_ptr
    local.get $map_len
    call $copy
    i32.const {KEY_BUF}
    local.get $map_len
    i32.add
    i32.const 0
    i32.store8
    i32.const {KEY_BUF}
    local.get $map_len
    i32.add
    i32.const 1
    i32.add
    local.get $kptr
    local.get $klen
    call $copy
    local.get $total
  )
"#
        ));
    }
    if typestate {
        out.push_str(&format!(
            r#"  (func $state_check (param $expected_ptr i32) (param $expected_len i32) (param $initial_ptr i32) (param $initial_len i32)
    (local $ret i32) (local $ptr i32) (local $len i32) (local $i i32)
    i32.const {state_key_ptr}
    i32.const {state_key_len}
    i32.const {READ_BUF}
    i32.const {READ_BUF_CAP}
    call $storage_read
    local.tee $ret
    i32.const 0
    i32.lt_s
    if
      unreachable
    end
    local.get $ret
    i32.eqz
    if
      local.get $initial_ptr
      local.set $ptr
      local.get $initial_len
      local.set $len
    else
      i32.const {READ_BUF}
      local.set $ptr
      local.get $ret
      local.set $len
    end
    local.get $len
    local.get $expected_len
    i32.ne
    if
      unreachable
    end
    i32.const 0
    local.set $i
    block $done
      loop $loop
        local.get $i
        local.get $len
        i32.ge_u
        br_if $done
        local.get $ptr
        local.get $i
        i32.add
        i32.load8_u
        local.get $expected_ptr
        local.get $i
        i32.add
        i32.load8_u
        i32.ne
        if
          unreachable
        end
        local.get $i
        i32.const 1
        i32.add
        local.set $i
        br $loop
      end
    end
  )
  (func $state_set (param $ptr i32) (param $len i32)
    i32.const {state_key_ptr}
    i32.const {state_key_len}
    local.get $ptr
    local.get $len
    call $storage_write
    if
      unreachable
    end
  )
"#
        ));
    }
    if take {
        out.push_str(&format!(
            r#"  (func $storage_take (param $dst i32) (param $key_ptr i32) (param $key_len i32) (param $amount_slot i32)
    local.get $amount_slot
    i32.load offset=16
    i32.const {TAG_UINT}
    i32.ne
    if
      unreachable
    end
    i32.const {TEMP_SLOT}
    local.get $key_ptr
    local.get $key_len
    i32.const {TAG_UINT}
    call $storage_get
    i32.const {TAKE_SLOT}
    i32.const {TEMP_SLOT}
    local.get $amount_slot
    call $u128_sub
    i32.const {TAKE_SLOT}
    i64.load
    i32.const {TAKE_SLOT}
    i64.load offset=8
    i64.or
    i64.eqz
    if
      local.get $key_ptr
      local.get $key_len
      call $storage_remove
      if
        unreachable
      end
    else
      local.get $key_ptr
      local.get $key_len
      i32.const {TAKE_SLOT}
      i32.const 16
      call $storage_write
      if
        unreachable
      end
    end
    local.get $dst
    local.get $amount_slot
    i32.const 16
    call $copy
    local.get $dst
    i32.const {TAG_UINT}
    i32.store offset=16
  )
"#
        ));
    }
    if bounded_put || bounded_take {
        debug_assert!(bounded_storage);
        out.push_str(&format!(
            r#"  (func $build_present_key (param $key_ptr i32) (param $key_len i32) (result i32)
    (local $total i32)
    i32.const {present_prefix_len}
    local.get $key_len
    i32.add
    local.tee $total
    i32.const {MAP_KEY_BUF_CAP}
    i32.gt_u
    if
      unreachable
    end
    i32.const {MAP_KEY_BUF}
    i32.const {present_prefix_ptr}
    i32.const {present_prefix_len}
    call $copy
    i32.const {MAP_KEY_BUF}
    i32.const {present_prefix_len}
    i32.add
    local.get $key_ptr
    local.get $key_len
    call $copy
    local.get $total
  )
  (func $marker_present (param $key_ptr i32) (param $key_len i32) (result i32)
    (local $ret i32)
    local.get $key_ptr
    local.get $key_len
    i32.const {READ_BUF}
    i32.const 1
    call $storage_read
    local.tee $ret
    i32.const 0
    i32.lt_s
    if
      unreachable
    end
    local.get $ret
    i32.eqz
    if
      i32.const 0
      return
    end
    local.get $ret
    i32.const 1
    i32.ne
    if
      unreachable
    end
    i32.const {READ_BUF}
    i32.load8_u
    i32.const 1
    i32.ne
    if
      unreachable
    end
    i32.const 1
  )
  (func $map_count_read (param $key_ptr i32) (param $key_len i32) (result i32)
    (local $ret i32)
    local.get $key_ptr
    local.get $key_len
    i32.const {READ_BUF}
    i32.const {MAP_COUNT_BYTES}
    call $storage_read
    local.tee $ret
    i32.eqz
    if
      i32.const 0
      return
    end
    local.get $ret
    i32.const {MAP_COUNT_BYTES}
    i32.ne
    if
      unreachable
    end
    i32.const {READ_BUF}
    i32.load
  )
  (func $map_count_write (param $key_ptr i32) (param $key_len i32) (param $count i32)
    i32.const {TEMP_SLOT}
    local.get $count
    i32.store
    local.get $key_ptr
    local.get $key_len
    i32.const {TEMP_SLOT}
    i32.const {MAP_COUNT_BYTES}
    call $storage_write
    if
      unreachable
    end
  )
"#
        ));
    }
    if bounded_put {
        out.push_str(&format!(
            r#"  (func $bounded_put (param $key_ptr i32) (param $key_len i32) (param $value_ptr i32) (param $ty i32) (param $max i32) (param $count_key_ptr i32) (param $count_key_len i32)
    (local $present i32) (local $marker_len i32) (local $count i32)
    local.get $key_ptr
    local.get $key_len
    call $build_present_key
    local.set $marker_len
    i32.const {MAP_KEY_BUF}
    local.get $marker_len
    call $marker_present
    local.set $present
    local.get $present
    i32.eqz
    if
      local.get $count_key_ptr
      local.get $count_key_len
      call $map_count_read
      local.tee $count
      local.get $max
      i32.ge_u
      if
        unreachable
      end
      local.get $count_key_ptr
      local.get $count_key_len
      local.get $count
      i32.const 1
      i32.add
      call $map_count_write
      i32.const {TEMP_SLOT}
      i32.const 1
      i32.store8
      i32.const {MAP_KEY_BUF}
      local.get $marker_len
      i32.const {TEMP_SLOT}
      i32.const 1
      call $storage_write
      if
        unreachable
      end
    end
    local.get $key_ptr
    local.get $key_len
    local.get $value_ptr
    local.get $ty
    call $storage_put
  )
"#
        ));
    }
    if bounded_take {
        out.push_str(&format!(
            r#"  (func $bounded_storage_take (param $dst i32) (param $key_ptr i32) (param $key_len i32) (param $amount_slot i32) (param $count_key_ptr i32) (param $count_key_len i32)
    (local $present i32) (local $marker_len i32) (local $count i32)
    local.get $amount_slot
    i32.load offset=16
    i32.const {TAG_UINT}
    i32.ne
    if
      unreachable
    end
    local.get $key_ptr
    local.get $key_len
    call $build_present_key
    local.set $marker_len
    i32.const {MAP_KEY_BUF}
    local.get $marker_len
    call $marker_present
    local.set $present
    i32.const {TEMP_SLOT}
    local.get $key_ptr
    local.get $key_len
    i32.const {TAG_UINT}
    call $storage_get
    i32.const {TAKE_SLOT}
    i32.const {TEMP_SLOT}
    local.get $amount_slot
    call $u128_sub
    i32.const {TAKE_SLOT}
    i64.load
    i32.const {TAKE_SLOT}
    i64.load offset=8
    i64.or
    i64.eqz
    if
      local.get $present
      if
        local.get $key_ptr
        local.get $key_len
        call $storage_remove
        if
          unreachable
        end
        i32.const {MAP_KEY_BUF}
        local.get $marker_len
        call $storage_remove
        if
          unreachable
        end
        local.get $count_key_ptr
        local.get $count_key_len
        call $map_count_read
        local.tee $count
        i32.eqz
        if
          unreachable
        end
        local.get $count_key_ptr
        local.get $count_key_len
        local.get $count
        i32.const 1
        i32.sub
        call $map_count_write
      end
    else
      local.get $key_ptr
      local.get $key_len
      i32.const {TAKE_SLOT}
      i32.const 16
      call $storage_write
      if
        unreachable
      end
    end
    local.get $dst
    local.get $amount_slot
    i32.const 16
    call $copy
    local.get $dst
    i32.const {TAG_UINT}
    i32.store offset=16
  )
"#
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::core::{
        AssetDecl, AssetKind, AssetTransfer, BinaryOp, CallerSpec, CompareOp, CoreContract,
        CoreType, ExprKind, Handler, Literal, Operand, Param, SendMessage, Stmt, StorageField,
        ValueId,
    };
    use crate::wasm::WasmRuntime;
    use sha2::{Digest, Sha256};

    fn simulate(contract: &CoreContract) -> Result<crate::wasm::SimulationResult, String> {
        simulate_with_storage(contract, &BTreeMap::new())
    }

    fn simulate_with_storage(
        contract: &CoreContract,
        initial_storage: &BTreeMap<Vec<u8>, Vec<u8>>,
    ) -> Result<crate::wasm::SimulationResult, String> {
        let module = compile_core_contract(contract)?;
        let validation = crate::validation::validate_wasm_against_profile(
            &module.wasm_bytes,
            &crate::validation::baals_wasm_v1_profile(),
        )
        .map_err(|error| error.to_string())?;
        assert_eq!(validation.status, "pass", "{:?}", validation.errors);
        let runtime = WasmRuntime::new(&Config::default()).map_err(|error| error.to_string())?;
        runtime
            .simulate_with_storage(
                &module.wasm_bytes,
                serde_json::json!({}),
                1_000_000,
                initial_storage,
            )
            .map_err(|error| error.to_string())
    }

    const CALLEE_HEX: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

    fn sending_contract(recipient: &str) -> CoreContract {
        let mut contract = contract_with(vec![], vec![]);
        contract.handlers[0].sends.push(SendMessage {
            args: vec![],
            route: "ping".to_string(),
            recipient: Operand::Lit(Literal::Text(recipient.to_string())),
            value: None,
        });
        contract
    }

    /// Runs one export of a compiled callee as BaaLS does: bincode args at
    /// offset 0, output from offset 0. `None` when it reverts or traps.
    fn run_callee(wasm: &[u8], method: &str, args: &[u8]) -> Option<Vec<u8>> {
        let engine = wasmtime::Engine::default();
        let module = wasmtime::Module::new(&engine, wasm).unwrap();
        let mut linker = wasmtime::Linker::new(&engine);
        linker
            .func_wrap(
                "env",
                "baals_revert",
                |mut caller: wasmtime::Caller<'_, bool>, _ptr: i32, _len: i32| {
                    *caller.data_mut() = true;
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "env",
                "baals_emit_event",
                |_: i32, _: i32, _: i32, _: i32| {},
            )
            .unwrap();
        let mut store = wasmtime::Store::new(&engine, false);
        let instance = linker.instantiate(&mut store, &module).ok()?;
        let func = instance
            .get_typed_func::<(i32, i32), i32>(&mut store, method)
            .ok()?;
        let memory = instance.get_memory(&mut store, "memory").unwrap();
        memory.write(&mut store, 0, args).unwrap();
        let len = func.call(&mut store, (0, args.len() as i32)).ok()?;
        if *store.data() {
            return None;
        }
        let mut output = vec![0u8; len.max(0) as usize];
        memory.read(&store, 0, &mut output).unwrap();
        Some(output)
    }

    #[derive(Default)]
    struct ViewHost {
        /// (callee, method, bincode args) of each view.
        views: Vec<(Vec<u8>, String, Vec<u8>)>,
        revert: Option<String>,
    }

    /// Runs `caller.main`; `env.baals_view_contract` runs `callee` through
    /// the local runtime and copies its output, as the node does.
    fn run_view(caller: &CoreContract, callee: &CoreContract) -> (ViewHost, Vec<u8>) {
        let module = compile_core_contract(caller).unwrap();
        let validation = crate::validation::validate_wasm_against_profile(
            &module.wasm_bytes,
            &crate::validation::baals_wasm_v1_profile(),
        )
        .unwrap();
        assert_eq!(validation.status, "pass", "{:?}", validation.errors);
        fn read(caller: &mut wasmtime::Caller<'_, ViewHost>, ptr: i32, len: i32) -> Vec<u8> {
            let memory = caller
                .get_export("memory")
                .and_then(|export| export.into_memory())
                .unwrap();
            let mut bytes = vec![0u8; len as usize];
            memory.read(&*caller, ptr as usize, &mut bytes).unwrap();
            bytes
        }
        let engine = wasmtime::Engine::default();
        let wasm = wasmtime::Module::new(&engine, &module.wasm_bytes).unwrap();
        let mut linker = wasmtime::Linker::new(&engine);
        let callee_wasm = compile_core_contract(callee).unwrap().wasm_bytes;
        linker
            .func_wrap(
                "env",
                "baals_view_contract",
                move |mut caller: wasmtime::Caller<'_, ViewHost>,
                      callee_ptr: i32,
                      callee_len: i32,
                      method_ptr: i32,
                      method_len: i32,
                      args_ptr: i32,
                      args_len: i32,
                      out_ptr: i32,
                      out_cap: i32|
                      -> i32 {
                    let id = read(&mut caller, callee_ptr, callee_len);
                    let method =
                        String::from_utf8(read(&mut caller, method_ptr, method_len)).unwrap();
                    let args = read(&mut caller, args_ptr, args_len);
                    caller
                        .data_mut()
                        .views
                        .push((id, method.clone(), args.clone()));
                    let Some(output) = run_callee(&callee_wasm, &method, &args) else {
                        return -1;
                    };
                    if output.len() > out_cap as usize {
                        return -2;
                    }
                    let memory = caller
                        .get_export("memory")
                        .and_then(|export| export.into_memory())
                        .unwrap();
                    memory
                        .write(&mut caller, out_ptr as usize, &output)
                        .unwrap();
                    output.len() as i32
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "env",
                "baals_revert",
                |mut caller: wasmtime::Caller<'_, ViewHost>, ptr: i32, len: i32| {
                    let reason = String::from_utf8(read(&mut caller, ptr, len)).unwrap();
                    caller.data_mut().revert = Some(reason);
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "env",
                "baals_emit_event",
                |_: i32, _: i32, _: i32, _: i32| {},
            )
            .unwrap();
        let mut store = wasmtime::Store::new(&engine, ViewHost::default());
        let instance = linker.instantiate(&mut store, &wasm).unwrap();
        let main = instance
            .get_typed_func::<(i32, i32), i32>(&mut store, "main")
            .unwrap();
        let len = main.call(&mut store, (0, 0)).unwrap();
        let memory = instance.get_memory(&mut store, "memory").unwrap();
        let mut output = vec![0u8; len.max(0) as usize];
        memory.read(&store, 0, &mut output).unwrap();
        (store.into_data(), output)
    }

    #[test]
    fn results_beyond_64_bits_return_16_bytes() {
        let returning = |value: Literal| {
            CoreContract::new("Result").with_handler(named_handler(
                "get",
                vec![Stmt::Emit {
                    event: RESULT_EVENT.to_string(),
                    data: vec![Operand::Lit(value)],
                }],
            ))
        };
        let run = |value: Literal| {
            let wasm = compile_core_contract(&returning(value)).unwrap().wasm_bytes;
            run_callee(&wasm, "get", &[0u8; 8]).unwrap()
        };
        assert_eq!(run(Literal::UInt(u64::MAX as u128)), u64::MAX.to_le_bytes());
        assert_eq!(run(Literal::UInt(1u128 << 64)), (1u128 << 64).to_le_bytes());
        assert_eq!(run(Literal::UInt(u128::MAX)), u128::MAX.to_le_bytes());
        assert_eq!(run(Literal::Int(-5)), (-5i64).to_le_bytes());
        assert_eq!(run(Literal::Int(i64::MIN as i128)), i64::MIN.to_le_bytes());
        let below = i64::MIN as i128 - 1;
        assert_eq!(run(Literal::Int(below)), below.to_le_bytes());
        let above = i64::MAX as i128 + 1;
        assert_eq!(run(Literal::Int(above)), above.to_le_bytes());
        assert_eq!(run(Literal::Bool(true)), 1u64.to_le_bytes());
    }

    #[test]
    fn contract_views_return_the_callees_typed_result() {
        // Oracle.quote(x) returns x + 1; Oracle.negate(x) returns 0 - x;
        // Oracle.even(x) returns x == 4; Oracle.fail() reverts.
        let uint = CoreType::UInt { bits: 128 };
        let quote = Handler {
            params: vec![Param {
                name: "x".to_string(),
                ty: uint.clone(),
            }],
            ..named_handler(
                "quote",
                vec![
                    Stmt::Bind {
                        result: ValueId(0),
                        linear: false,
                        expr: ExprKind::CheckedBinOp {
                            op: BinaryOp::Add,
                            left: Operand::Param(0),
                            right: Operand::Lit(Literal::UInt(1)),
                        },
                    },
                    Stmt::Emit {
                        event: RESULT_EVENT.to_string(),
                        data: vec![Operand::Var(ValueId(0))],
                    },
                ],
            )
        };
        let negate = Handler {
            params: vec![Param {
                name: "x".to_string(),
                ty: CoreType::Int { bits: 128 },
            }],
            ..named_handler(
                "negate",
                vec![
                    Stmt::Bind {
                        result: ValueId(0),
                        linear: false,
                        expr: ExprKind::CheckedBinOp {
                            op: BinaryOp::Sub,
                            left: Operand::Lit(Literal::Int(0)),
                            right: Operand::Param(0),
                        },
                    },
                    Stmt::Emit {
                        event: RESULT_EVENT.to_string(),
                        data: vec![Operand::Var(ValueId(0))],
                    },
                ],
            )
        };
        let even = Handler {
            params: vec![Param {
                name: "x".to_string(),
                ty: uint.clone(),
            }],
            ..named_handler(
                "even",
                vec![
                    Stmt::Bind {
                        result: ValueId(0),
                        linear: false,
                        expr: ExprKind::Compare {
                            op: CompareOp::Eq,
                            left: Operand::Param(0),
                            right: Operand::Lit(Literal::UInt(4)),
                        },
                    },
                    Stmt::Emit {
                        event: RESULT_EVENT.to_string(),
                        data: vec![Operand::Var(ValueId(0))],
                    },
                ],
            )
        };
        let fail = named_handler(
            "fail",
            vec![Stmt::Revert {
                reason: "no".to_string(),
            }],
        );
        let oracle = CoreContract::new("Oracle")
            .with_handler(quote)
            .with_handler(negate)
            .with_handler(even)
            .with_handler(fail);

        let viewer = |method: &str, args: Vec<Operand>, returns: CoreType| {
            CoreContract::new("Viewer").with_handler(named_handler(
                "main",
                vec![
                    Stmt::Bind {
                        result: ValueId(0),
                        linear: false,
                        expr: ExprKind::ContractView {
                            contract: Operand::Lit(Literal::Text(CALLEE_HEX.to_string())),
                            method: method.to_string(),
                            args,
                            returns,
                        },
                    },
                    Stmt::Emit {
                        event: RESULT_EVENT.to_string(),
                        data: vec![Operand::Var(ValueId(0))],
                    },
                ],
            ))
        };

        let (host, output) = run_view(
            &viewer("quote", vec![Operand::Lit(Literal::UInt(41))], uint.clone()),
            &oracle,
        );
        assert_eq!(host.revert, None);
        assert_eq!(host.views.len(), 1);
        assert_eq!(host.views[0].0, hex::decode(CALLEE_HEX).unwrap());
        assert_eq!(host.views[0].1, "quote");
        assert_eq!(output, 42u64.to_le_bytes());

        // A u128 beyond 64 bits crosses the view intact (16-byte result).
        let big = (1u128 << 100) + 7;
        let (host, output) = run_view(
            &viewer(
                "quote",
                vec![Operand::Lit(Literal::UInt(big))],
                uint.clone(),
            ),
            &oracle,
        );
        assert_eq!(host.revert, None);
        assert_eq!(output, (big + 1).to_le_bytes());

        let (host, output) = run_view(
            &viewer(
                "negate",
                vec![Operand::Lit(Literal::Int(5))],
                CoreType::Int { bits: 128 },
            ),
            &oracle,
        );
        assert_eq!(host.revert, None);
        assert_eq!(output, (-5i64).to_le_bytes());

        let (host, output) = run_view(
            &viewer("even", vec![Operand::Lit(Literal::UInt(4))], CoreType::Bool),
            &oracle,
        );
        assert_eq!(host.revert, None);
        assert_eq!(output, 1u64.to_le_bytes());

        // A reverting callee, a missing method or a non-bool result for a
        // bool view revert the caller with VIEW_FAILED.
        for (method, args, returns) in [
            ("fail", vec![], uint.clone()),
            ("missing", vec![], uint.clone()),
            (
                "quote",
                vec![Operand::Lit(Literal::UInt(9))],
                CoreType::Bool,
            ),
        ] {
            let (host, _) = run_view(&viewer(method, args, returns), &oracle);
            assert_eq!(host.revert.as_deref(), Some(VIEW_FAILED), "{method}");
        }

        // Other result types are refused at compile time.
        let error = compile_core_contract(&viewer("quote", vec![], CoreType::Text)).unwrap_err();
        assert!(error.contains("ContractView returning"), "{error}");
    }

    #[test]
    fn send_arguments_are_encoded_as_the_callees_parameters() {
        use crate::baals::args::{encode_args_bincode, encode_call_arg};
        let mut contract = sending_contract(CALLEE_HEX);
        contract.handlers[0].sends[0].args = vec![
            Operand::Lit(Literal::UInt(300)),
            Operand::Lit(Literal::Int(-2)),
            Operand::Lit(Literal::Bool(true)),
            Operand::Lit(Literal::Text("memo".to_string())),
            Operand::Lit(Literal::Bytes(vec![0xde, 0xad])),
        ];
        let host = run_send(&contract, 0);
        assert_eq!(host.revert, None);
        let expected = encode_args_bincode(&[
            300u128.to_le_bytes().to_vec(),
            (-2i128).to_le_bytes().to_vec(),
            vec![1],
            b"memo".to_vec(),
            vec![0xde, 0xad],
        ]);
        assert_eq!(host.calls[0].2, expected);
        // The same bytes `canvas call --arg` sends for those values.
        assert_eq!(
            host.calls[0].2,
            encode_args_bincode(&[
                encode_call_arg(&serde_json::json!(300)).unwrap(),
                encode_call_arg(&serde_json::json!(-2)).unwrap(),
                encode_call_arg(&serde_json::json!(true)).unwrap(),
                encode_call_arg(&serde_json::json!("memo")).unwrap(),
                vec![0xde, 0xad],
            ])
        );

        // A compiled callee decodes them into its parameters.
        let callee = CoreContract::new("Callee").with_handler(Handler {
            params: vec![
                Param {
                    name: "amount".to_string(),
                    ty: CoreType::UInt { bits: 128 },
                },
                Param {
                    name: "delta".to_string(),
                    ty: CoreType::Int { bits: 128 },
                },
                Param {
                    name: "flag".to_string(),
                    ty: CoreType::Bool,
                },
                Param {
                    name: "memo".to_string(),
                    ty: CoreType::Text,
                },
                Param {
                    name: "blob".to_string(),
                    ty: CoreType::Bytes,
                },
            ],
            ..named_handler(
                "ping",
                vec![Stmt::Emit {
                    event: RESULT_EVENT.to_string(),
                    data: vec![Operand::Param(0), Operand::Param(3), Operand::Param(4)],
                }],
            )
        });
        let args: Vec<Vec<u8>> = [
            300u128.to_le_bytes().to_vec(),
            (-2i128).to_le_bytes().to_vec(),
            vec![1],
            b"memo".to_vec(),
            vec![0xde, 0xad],
        ]
        .to_vec();
        let result = call_with_storage(&callee, "ping", &args, &BTreeMap::new()).unwrap();
        use crate::core::interp::Value;
        let mut expected = Vec::new();
        encode_value(&Value::UInt(300), &mut expected);
        encode_value(&Value::Text("memo".to_string()), &mut expected);
        encode_value(&Value::Bytes(vec![0xde, 0xad]), &mut expected);
        assert_eq!(event_data(&result, 0), expected);

        // Unit values cannot be passed, and native payments take none.
        let mut unit = sending_contract(CALLEE_HEX);
        unit.handlers[0].sends[0].args = vec![Operand::Lit(Literal::Unit)];
        let trapped = std::panic::catch_unwind(|| run_send(&unit, 0));
        assert!(trapped.is_err(), "a unit argument traps");
        let mut paying = sending_contract(CALLEE_HEX);
        paying.handlers[0].sends[0].route = NATIVE_ROUTE.to_string();
        paying.handlers[0].sends[0].value = Some(AssetTransfer {
            asset: NATIVE_ASSET.to_string(),
            amount: Operand::Lit(Literal::UInt(1)),
        });
        paying.handlers[0].sends[0].args = vec![Operand::Lit(Literal::UInt(1))];
        assert!(compile_core_contract(&paying)
            .unwrap_err()
            .contains("cannot pass arguments"));
    }

    #[derive(Default)]
    struct SendHost {
        calls: Vec<(Vec<u8>, String, Vec<u8>, i64)>,
        payments: Vec<(Vec<u8>, i64)>,
        revert: Option<String>,
        call_result: i32,
    }

    /// Runs `main` with recording `env.baals_call_contract` and
    /// `env.baals_transfer_value` stubs that both return `call_result`.
    fn run_send(contract: &CoreContract, call_result: i32) -> SendHost {
        let module = compile_core_contract(contract).unwrap();
        let validation = crate::validation::validate_wasm_against_profile(
            &module.wasm_bytes,
            &crate::validation::baals_wasm_v1_profile(),
        )
        .unwrap();
        assert_eq!(validation.status, "pass", "{:?}", validation.errors);

        fn read(caller: &mut wasmtime::Caller<'_, SendHost>, ptr: i32, len: i32) -> Vec<u8> {
            let memory = caller
                .get_export("memory")
                .and_then(|export| export.into_memory())
                .unwrap();
            let mut bytes = vec![0u8; len as usize];
            memory.read(&*caller, ptr as usize, &mut bytes).unwrap();
            bytes
        }

        let engine = wasmtime::Engine::default();
        let wasm = wasmtime::Module::new(&engine, &module.wasm_bytes).unwrap();
        let mut linker = wasmtime::Linker::new(&engine);
        linker
            .func_wrap(
                "env",
                "baals_call_contract",
                |mut caller: wasmtime::Caller<'_, SendHost>,
                 callee_ptr: i32,
                 callee_len: i32,
                 method_ptr: i32,
                 method_len: i32,
                 args_ptr: i32,
                 args_len: i32,
                 value: i64|
                 -> i32 {
                    let callee = read(&mut caller, callee_ptr, callee_len);
                    let method =
                        String::from_utf8(read(&mut caller, method_ptr, method_len)).unwrap();
                    let args = read(&mut caller, args_ptr, args_len);
                    let host = caller.data_mut();
                    host.calls.push((callee, method, args, value));
                    host.call_result
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "env",
                "baals_transfer_value",
                |mut caller: wasmtime::Caller<'_, SendHost>,
                 recipient_ptr: i32,
                 recipient_len: i32,
                 amount: i64|
                 -> i32 {
                    let recipient = read(&mut caller, recipient_ptr, recipient_len);
                    let host = caller.data_mut();
                    host.payments.push((recipient, amount));
                    host.call_result
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "env",
                "baals_revert",
                |mut caller: wasmtime::Caller<'_, SendHost>, ptr: i32, len: i32| {
                    let reason = String::from_utf8(read(&mut caller, ptr, len)).unwrap();
                    caller.data_mut().revert = Some(reason);
                },
            )
            .unwrap();
        let mut store = wasmtime::Store::new(
            &engine,
            SendHost {
                call_result,
                ..SendHost::default()
            },
        );
        let instance = linker.instantiate(&mut store, &wasm).unwrap();
        let main = instance
            .get_typed_func::<(i32, i32), i32>(&mut store, "main")
            .unwrap();
        main.call(&mut store, (0, 0)).unwrap();
        store.into_data()
    }

    #[test]
    fn value_less_send_calls_the_recipient_contract_route() {
        let host = run_send(&sending_contract(CALLEE_HEX), 0);
        assert_eq!(host.revert, None);
        assert_eq!(host.calls.len(), 1);
        let (callee, method, args, value) = &host.calls[0];
        assert_eq!(callee, &hex::decode(CALLEE_HEX).unwrap());
        assert_eq!(method, "ping");
        assert_eq!(args, &vec![0u8; 8], "empty bincode Vec<Vec<u8>>");
        assert_eq!(*value, 0);

        // A `0x` prefix and upper-case digits are accepted.
        let prefixed = format!("0x{}", CALLEE_HEX.to_uppercase());
        let host = run_send(&sending_contract(&prefixed), 0);
        assert_eq!(host.calls[0].0, hex::decode(CALLEE_HEX).unwrap());
    }

    fn value_send(route: &str, asset: &str, amount: u128) -> CoreContract {
        let mut contract = contract_with(vec![], vec![]);
        contract.handlers[0].sends.push(SendMessage {
            args: vec![],
            route: route.to_string(),
            recipient: Operand::Lit(Literal::Text(CALLEE_HEX.to_string())),
            value: Some(AssetTransfer {
                asset: asset.to_string(),
                amount: Operand::Lit(Literal::UInt(amount)),
            }),
        });
        contract
    }

    #[test]
    fn value_send_calls_the_route_carrying_the_amount() {
        let contract = value_send("deposit", NATIVE_ASSET, 1_500);
        let module = compile_core_contract(&contract).unwrap();
        assert!(module
            .imports
            .contains(&"env.baals_call_contract".to_string()));
        assert!(!module
            .imports
            .contains(&"env.baals_transfer_value".to_string()));
        let host = run_send(&contract, 0);
        assert_eq!(host.revert, None);
        assert!(host.payments.is_empty());
        assert_eq!(host.calls.len(), 1);
        let (callee, method, _, value) = &host.calls[0];
        assert_eq!(callee, &hex::decode(CALLEE_HEX).unwrap());
        assert_eq!(method, "deposit");
        assert_eq!(*value, 1_500);
    }

    #[test]
    fn native_payment_pays_the_wallet_with_transfer_value() {
        let contract = value_send(NATIVE_ROUTE, NATIVE_ASSET, 300);
        let module = compile_core_contract(&contract).unwrap();
        assert!(module
            .imports
            .contains(&"env.baals_transfer_value".to_string()));
        assert!(!module
            .imports
            .contains(&"env.baals_call_contract".to_string()));
        let host = run_send(&contract, 0);
        assert_eq!(host.revert, None);
        assert!(host.calls.is_empty());
        assert_eq!(host.payments, vec![(hex::decode(CALLEE_HEX).unwrap(), 300)]);

        let host = run_send(&value_send(NATIVE_ROUTE, NATIVE_ASSET, 0), 0);
        assert_eq!(host.revert, None);
        assert!(host.payments.is_empty(), "a zero payment sends nothing");

        let host = run_send(&contract, -1);
        assert_eq!(host.revert.as_deref(), Some("send `native` failed"));
    }

    #[test]
    fn value_beyond_the_baals_range_reverts_before_sending() {
        for amount in [1u128 << 63, 1u128 << 64, u128::MAX] {
            for route in ["deposit", NATIVE_ROUTE] {
                let host = run_send(&value_send(route, NATIVE_ASSET, amount), 0);
                assert!(
                    host.calls.is_empty() && host.payments.is_empty(),
                    "{route} {amount}"
                );
                assert_eq!(
                    host.revert.as_deref(),
                    Some(SEND_AMOUNT_TOO_LARGE),
                    "{route} {amount}"
                );
            }
        }
        let host = run_send(&value_send("deposit", NATIVE_ASSET, (1u128 << 63) - 1), 0);
        assert_eq!(host.calls[0].3, i64::MAX);
    }

    #[test]
    fn malformed_payee_reverts_without_paying() {
        let mut contract = value_send(NATIVE_ROUTE, NATIVE_ASSET, 5);
        contract.handlers[0].sends[0].recipient = Operand::Lit(Literal::Text("0xabc".to_string()));
        let host = run_send(&contract, 0);
        assert!(host.payments.is_empty());
        assert_eq!(host.revert.as_deref(), Some(SEND_BAD_PAYEE));
    }

    #[test]
    fn failed_send_reverts_the_handler() {
        let host = run_send(&sending_contract(CALLEE_HEX), -1);
        assert_eq!(host.calls.len(), 1);
        assert_eq!(host.revert.as_deref(), Some("send `ping` failed"));
    }

    #[test]
    fn malformed_send_recipient_reverts_without_calling() {
        for bad in [
            "0xabc",
            &CALLEE_HEX[..62],
            &format!("{}zz", &CALLEE_HEX[..62]),
        ] {
            let host = run_send(&sending_contract(bad), 0);
            assert!(host.calls.is_empty(), "{bad}");
            assert_eq!(host.revert.as_deref(), Some(SEND_BAD_RECIPIENT), "{bad}");
        }
    }

    #[test]
    fn sends_fail_closed_in_local_simulation() {
        let mut contract = contract_with(
            vec![map("flags", CoreType::Bool)],
            vec![put("flags", "sent", Operand::Lit(Literal::Bool(true)))],
        );
        contract.handlers[0].sends.push(SendMessage {
            args: vec![],
            route: "ping".to_string(),
            recipient: Operand::Lit(Literal::Text(CALLEE_HEX.to_string())),
            value: None,
        });
        // The local runtime cannot reach other contracts, so the send fails
        // and the handler reverts instead of pretending it was delivered.
        let error = call(&contract, "main", &[]).unwrap_err();
        assert!(
            error.contains(&hex::encode("send `ping` failed")),
            "{error}"
        );
    }

    fn call_with_storage(
        contract: &CoreContract,
        method: &str,
        args: &[Vec<u8>],
        initial_storage: &BTreeMap<Vec<u8>, Vec<u8>>,
    ) -> Result<crate::wasm::SimulationResult, String> {
        let module = compile_core_contract(contract)?;
        let validation = crate::validation::validate_wasm_against_profile(
            &module.wasm_bytes,
            &crate::validation::baals_wasm_v1_profile(),
        )
        .map_err(|error| error.to_string())?;
        assert_eq!(validation.status, "pass", "{:?}", validation.errors);
        let runtime = WasmRuntime::new(&Config::default()).map_err(|error| error.to_string())?;
        runtime
            .call_with_storage(
                &module.wasm_bytes,
                method,
                args,
                serde_json::json!({}),
                1_000_000,
                initial_storage,
            )
            .map_err(|error| error.to_string())
    }

    fn call(
        contract: &CoreContract,
        method: &str,
        args: &[Vec<u8>],
    ) -> Result<crate::wasm::SimulationResult, String> {
        call_with_storage(contract, method, args, &BTreeMap::new())
    }

    fn named_handler(name: &str, body: Vec<Stmt>) -> Handler {
        Handler {
            name: name.to_string(),
            ..handler(body)
        }
    }

    fn raw_uint(value: u128) -> Vec<u8> {
        value.to_le_bytes().to_vec()
    }

    fn map(name: &str, value: CoreType) -> StorageField {
        StorageField {
            name: name.to_string(),
            ty: CoreType::Map {
                key: Box::new(CoreType::Text),
                value: Box::new(value),
                max_entries: None,
            },
        }
    }

    fn bounded_map(name: &str, value: CoreType, max_entries: u32) -> StorageField {
        let mut field = map(name, value);
        let CoreType::Map {
            max_entries: bound, ..
        } = &mut field.ty
        else {
            unreachable!("map helper builds a Map")
        };
        *bound = Some(max_entries);
        field
    }

    fn map_count_key(map: &str) -> Vec<u8> {
        let mut key = MAP_COUNT_PREFIX.to_vec();
        key.extend_from_slice(map.as_bytes());
        key
    }

    fn map_present_key(map: &str, key: &str) -> Vec<u8> {
        let mut marker = MAP_PRESENT_PREFIX.to_vec();
        marker.extend_from_slice(map.as_bytes());
        marker.push(0);
        marker.extend_from_slice(key.as_bytes());
        marker
    }

    fn map_count(storage: &BTreeMap<Vec<u8>, Vec<u8>>, map: &str) -> u32 {
        let bytes = storage
            .get(&map_count_key(map))
            .unwrap_or_else(|| panic!("missing count key for bounded map `{map}`"));
        u32::from_le_bytes(bytes.as_slice().try_into().expect("4-byte map count"))
    }

    fn handler(body: Vec<Stmt>) -> Handler {
        Handler {
            name: "main".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![],
            in_state: None,
            next_state: None,
            params: vec![],
            body,
            sends: vec![],
        }
    }

    fn contract_with(storage: Vec<StorageField>, body: Vec<Stmt>) -> CoreContract {
        CoreContract::new("Test")
            .with_storage(storage)
            .with_handler(handler(body))
    }

    fn bind(result: u32, expr: ExprKind) -> Stmt {
        Stmt::Bind {
            result: ValueId(result),
            linear: false,
            expr,
        }
    }

    fn constant(result: u32, value: Literal) -> Stmt {
        bind(result, ExprKind::Const { value })
    }

    fn put(map: &str, key: &str, value: Operand) -> Stmt {
        Stmt::PutStorage {
            map: map.to_string(),
            key: Operand::Lit(Literal::Text(key.to_string())),
            value,
        }
    }

    fn get(result: u32, map: &str, key: &str) -> Stmt {
        bind(
            result,
            ExprKind::StorageGet {
                map: map.to_string(),
                key: Operand::Lit(Literal::Text(key.to_string())),
            },
        )
    }

    fn var(id: u32) -> Operand {
        Operand::Var(ValueId(id))
    }

    fn event_data(result: &crate::wasm::SimulationResult, index: usize) -> Vec<u8> {
        let text = result.events[index].data["data"].as_str().unwrap();
        hex::decode(text.strip_prefix("0x").unwrap()).unwrap()
    }

    fn u128_contract_with_literals(expr: ExprKind) -> CoreContract {
        contract_with(
            vec![map("storage", CoreType::UInt { bits: 128 })],
            vec![
                bind(0, expr),
                put("storage", "out", var(0)),
                get(1, "storage", "out"),
                Stmt::Emit {
                    event: RESULT_EVENT.to_string(),
                    data: vec![var(1)],
                },
            ],
        )
    }

    #[test]
    fn compiles_storage_rw_and_runs() {
        let contract = u128_contract_with_literals(ExprKind::Const {
            value: Literal::UInt(42),
        });
        let module = compile_core_contract(&contract).unwrap();
        assert_eq!(module.exports, vec!["main", "memory"]);
        assert_eq!(
            module.imports,
            vec![
                "env.baals_storage_read".to_string(),
                "env.baals_storage_write".to_string(),
                "env.baals_emit_event".to_string(),
            ]
        );
        let again = compile_core_contract(&contract).unwrap();
        assert_eq!(
            module.wasm_bytes, again.wasm_bytes,
            "compilation is deterministic"
        );

        let result = simulate(&contract).unwrap();
        assert_eq!(result.output["result"].as_i64(), Some(42));
        let stored = result
            .env_storage
            .get(b"storage\0out".as_slice())
            .expect("stored value");
        assert_eq!(stored.len(), 16);
        assert_eq!(
            u128::from_le_bytes(stored.as_slice().try_into().unwrap()),
            42
        );
    }

    #[test]
    fn u128_arithmetic_helpers_work_for_large_values() {
        let big = (1u128 << 100) + 7;
        let a = Literal::UInt(big);
        let b = Literal::UInt(1000);
        let cases = [
            (
                ExprKind::CheckedBinOp {
                    op: BinaryOp::Add,
                    left: Operand::Lit(a.clone()),
                    right: Operand::Lit(b.clone()),
                },
                big + 1000,
            ),
            (
                ExprKind::CheckedBinOp {
                    op: BinaryOp::Sub,
                    left: Operand::Lit(a.clone()),
                    right: Operand::Lit(b.clone()),
                },
                big - 1000,
            ),
            (
                ExprKind::CheckedBinOp {
                    op: BinaryOp::Mul,
                    left: Operand::Lit(Literal::UInt(123_456_789_012_345)),
                    right: Operand::Lit(Literal::UInt(987_654_321_098_765)),
                },
                123_456_789_012_345u128 * 987_654_321_098_765u128,
            ),
            (
                ExprKind::CheckedBinOp {
                    op: BinaryOp::Div,
                    left: Operand::Lit(a.clone()),
                    right: Operand::Lit(b.clone()),
                },
                big / 1000,
            ),
            (
                ExprKind::CheckedBinOp {
                    op: BinaryOp::Rem,
                    left: Operand::Lit(a),
                    right: Operand::Lit(b),
                },
                big % 1000,
            ),
        ];
        for (expr, expected) in cases {
            let contract = u128_contract_with_literals(expr);
            let result = simulate(&contract).unwrap();
            let stored = result.env_storage.get(b"storage\0out".as_slice()).unwrap();
            let value = u128::from_le_bytes(stored.as_slice().try_into().unwrap());
            assert_eq!(value, expected);
        }
    }

    #[test]
    fn u128_arithmetic_failure_cases_trap() {
        let max = Literal::UInt(u128::MAX);
        let cases = [
            ExprKind::CheckedBinOp {
                op: BinaryOp::Add,
                left: Operand::Lit(max.clone()),
                right: Operand::Lit(Literal::UInt(1)),
            },
            ExprKind::CheckedBinOp {
                op: BinaryOp::Sub,
                left: Operand::Lit(Literal::UInt(0)),
                right: Operand::Lit(Literal::UInt(1)),
            },
            ExprKind::CheckedBinOp {
                op: BinaryOp::Mul,
                left: Operand::Lit(max),
                right: Operand::Lit(Literal::UInt(2)),
            },
            ExprKind::CheckedBinOp {
                op: BinaryOp::Div,
                left: Operand::Lit(Literal::UInt(10)),
                right: Operand::Lit(Literal::UInt(0)),
            },
            ExprKind::CheckedBinOp {
                op: BinaryOp::Rem,
                left: Operand::Lit(Literal::UInt(10)),
                right: Operand::Lit(Literal::UInt(0)),
            },
        ];
        for expr in cases {
            let contract = u128_contract_with_literals(expr);
            let error = simulate(&contract).unwrap_err();
            assert!(
                error.contains("unreachable") || error.contains("Execution failed"),
                "{error}"
            );
        }
    }

    #[test]
    fn amount_maps_accumulate_and_trap_on_overflow() {
        let contract = contract_with(
            vec![map("storage", CoreType::UInt { bits: 128 })],
            vec![
                constant(0, Literal::UInt(5)),
                put("storage", "k", var(0)),
                constant(1, Literal::UInt(7)),
                put("storage", "k", var(1)),
                get(2, "storage", "k"),
                Stmt::Emit {
                    event: RESULT_EVENT.to_string(),
                    data: vec![var(2)],
                },
            ],
        );
        let result = simulate(&contract).unwrap();
        assert_eq!(result.output["result"].as_i64(), Some(12));
        let stored = result.env_storage.get(b"storage\0k".as_slice()).unwrap();
        assert_eq!(
            u128::from_le_bytes(stored.as_slice().try_into().unwrap()),
            12
        );

        let overflow = contract_with(
            vec![map("storage", CoreType::UInt { bits: 128 })],
            vec![
                constant(0, Literal::UInt(u128::MAX)),
                put("storage", "k", var(0)),
                constant(1, Literal::UInt(1)),
                put("storage", "k", var(1)),
            ],
        );
        assert!(simulate(&overflow).is_err());
    }

    #[test]
    fn scalar_storage_roundtrips_text_bool_and_bytes() {
        let contract = contract_with(
            vec![
                map("texts", CoreType::Text),
                map("flags", CoreType::Bool),
                map("blobs", CoreType::Bytes),
            ],
            vec![
                constant(0, Literal::Text("hello".to_string())),
                put("texts", "k", var(0)),
                constant(1, Literal::Text("world".to_string())),
                put("texts", "k", var(1)),
                constant(2, Literal::Text("k".to_string())),
                bind(
                    3,
                    ExprKind::StorageGet {
                        map: "texts".to_string(),
                        key: var(2),
                    },
                ),
                put("texts", "echo", var(3)),
                get(4, "texts", "missing"),
                put("texts", "empty_text", var(4)),
                constant(5, Literal::Bool(true)),
                put("flags", "f", var(5)),
                get(6, "flags", "f"),
                bind(7, ExprKind::Not { operand: var(6) }),
                put("flags", "not_f", var(7)),
                get(8, "flags", "missing"),
                put("flags", "default", var(8)),
                constant(9, Literal::Bytes(vec![0, 1, 255])),
                put("blobs", "b", var(9)),
                get(10, "blobs", "b"),
                put("blobs", "b2", var(10)),
                get(11, "blobs", "missing"),
                put("blobs", "empty", var(11)),
                Stmt::Emit {
                    event: "Values".to_string(),
                    data: vec![var(3), var(6), var(8), var(10)],
                },
            ],
        );
        let result = simulate(&contract).unwrap();
        assert_eq!(
            result.env_storage.get(b"texts\0k".as_slice()).unwrap(),
            b"world"
        );
        assert_eq!(
            result.env_storage.get(b"texts\0echo".as_slice()).unwrap(),
            b"world"
        );
        assert_eq!(
            result
                .env_storage
                .get(b"texts\0empty_text".as_slice())
                .unwrap(),
            b""
        );
        assert_eq!(
            result.env_storage.get(b"flags\0f".as_slice()).unwrap(),
            &[1]
        );
        assert_eq!(
            result.env_storage.get(b"flags\0not_f".as_slice()).unwrap(),
            &[0]
        );
        assert_eq!(
            result
                .env_storage
                .get(b"flags\0default".as_slice())
                .unwrap(),
            &[0]
        );
        assert_eq!(
            result.env_storage.get(b"blobs\0b".as_slice()).unwrap(),
            &[0, 1, 255]
        );
        assert_eq!(
            result.env_storage.get(b"blobs\0b2".as_slice()).unwrap(),
            &[0, 1, 255]
        );
        assert_eq!(
            result.env_storage.get(b"blobs\0empty".as_slice()).unwrap(),
            b""
        );

        assert_eq!(result.events.len(), 1);
        assert_eq!(
            result.events[0].name,
            format!("0x{}", hex::encode(b"Values"))
        );
        let mut expected = Vec::new();
        expected.push(TAG_TEXT as u8);
        expected.extend_from_slice(&5u32.to_le_bytes());
        expected.extend_from_slice(b"world");
        expected.extend_from_slice(&[TAG_BOOL as u8, 1, TAG_BOOL as u8, 0]);
        expected.push(TAG_BYTES as u8);
        expected.extend_from_slice(&3u32.to_le_bytes());
        expected.extend_from_slice(&[0, 1, 255]);
        assert_eq!(event_data(&result, 0), expected);
    }

    #[test]
    fn typestate_guard_and_next_state_persist_through_storage() {
        let mut contract = CoreContract::new("Machine")
            .with_states(&["Open", "Released"])
            .with_handler(Handler {
                name: "main".to_string(),
                by: CallerSpec::Anyone,
                uses: vec![],
                in_state: Some("Open".to_string()),
                next_state: Some("Released".to_string()),
                params: vec![],
                body: vec![Stmt::Emit {
                    event: RESULT_EVENT.to_string(),
                    data: vec![Operand::Lit(Literal::UInt(7))],
                }],
                sends: vec![],
            });
        assert_eq!(
            compile_core_contract(&contract).unwrap().imports,
            vec![
                "env.baals_storage_read".to_string(),
                "env.baals_storage_write".to_string(),
                "env.baals_emit_event".to_string(),
            ]
        );

        let first = simulate(&contract).unwrap();
        assert_eq!(first.output["result"].as_i64(), Some(7));
        assert_eq!(
            first.env_storage.get(TYPESTATE_KEY).map(Vec::as_slice),
            Some(b"Released".as_slice())
        );

        // A second call sees the persisted Released state and fails the Open guard.
        assert!(simulate_with_storage(&contract, &first.env_storage).is_err());

        // Changing the initial state to Released makes the first call fail too.
        contract.initial_state = Some("Released".to_string());
        assert!(simulate(&contract).is_err());

        // Undeclared initial/next transitions trap instead of persisting bad state.
        let mut undeclared_next = contract.clone();
        undeclared_next.initial_state = None;
        undeclared_next.handlers[0].next_state = Some("Missing".to_string());
        assert!(simulate(&undeclared_next).is_err());

        let undeclared_in = CoreContract::new("Machine")
            .with_states(&[])
            .with_handler(Handler {
                name: "main".to_string(),
                by: CallerSpec::Anyone,
                uses: vec![],
                in_state: Some("Open".to_string()),
                next_state: None,
                params: vec![],
                body: vec![],
                sends: vec![],
            });
        assert!(simulate(&undeclared_in).is_err());
    }

    #[test]
    fn set_state_updates_persisted_state_and_refuses_unknown_states() {
        let contract = CoreContract::new("Machine")
            .with_states(&["Open", "Closed"])
            .with_handler(handler(vec![Stmt::SetState {
                state: "Closed".to_string(),
            }]));
        let result = simulate(&contract).unwrap();
        assert_eq!(
            result.env_storage.get(TYPESTATE_KEY).map(Vec::as_slice),
            Some(b"Closed".as_slice())
        );

        let unknown = CoreContract::new("Machine")
            .with_states(&["Open", "Closed"])
            .with_handler(handler(vec![Stmt::SetState {
                state: "Missing".to_string(),
            }]));
        assert!(simulate(&unknown).is_err());

        // Declared SetState followed by an undeclared next_state traps and
        // does not report success.
        let mut override_next = contract.clone();
        override_next.handlers[0].next_state = Some("Missing".to_string());
        assert!(simulate(&override_next).is_err());
    }

    #[test]
    fn typed_storage_map_keys_roundtrip_uint_bool_and_bytes() {
        let uint128 = || CoreType::UInt { bits: 128 };
        let contract = CoreContract::new("Test")
            .with_assets(vec![AssetDecl {
                name: "Coin".to_string(),
                kind: AssetKind::Coin,
            }])
            .with_storage(vec![
                StorageField {
                    name: "balances".to_string(),
                    ty: CoreType::Map {
                        key: Box::new(uint128()),
                        value: Box::new(CoreType::Asset("Coin".to_string())),
                        max_entries: None,
                    },
                },
                StorageField {
                    name: "flags".to_string(),
                    ty: CoreType::Map {
                        key: Box::new(CoreType::Bool),
                        value: Box::new(CoreType::Bool),
                        max_entries: None,
                    },
                },
                StorageField {
                    name: "blobs".to_string(),
                    ty: CoreType::Map {
                        key: Box::new(CoreType::Bytes),
                        value: Box::new(CoreType::Bytes),
                        max_entries: None,
                    },
                },
            ])
            .with_handler(handler(vec![
                constant(0, Literal::UInt(10)),
                Stmt::PutStorage {
                    map: "balances".to_string(),
                    key: Operand::Lit(Literal::UInt(42)),
                    value: var(0),
                },
                Stmt::Bind {
                    result: ValueId(1),
                    linear: true,
                    expr: ExprKind::StorageTake {
                        map: "balances".to_string(),
                        key: Operand::Lit(Literal::UInt(42)),
                        amount: Operand::Lit(Literal::UInt(4)),
                    },
                },
                Stmt::PutStorage {
                    map: "flags".to_string(),
                    key: Operand::Lit(Literal::Bool(true)),
                    value: Operand::Lit(Literal::Bool(true)),
                },
                Stmt::Bind {
                    result: ValueId(2),
                    linear: false,
                    expr: ExprKind::StorageGet {
                        map: "flags".to_string(),
                        key: Operand::Lit(Literal::Bool(true)),
                    },
                },
                Stmt::PutStorage {
                    map: "blobs".to_string(),
                    key: Operand::Lit(Literal::Bytes(vec![0xde, 0xad])),
                    value: Operand::Lit(Literal::Bytes(vec![1, 2, 3])),
                },
                Stmt::Bind {
                    result: ValueId(3),
                    linear: false,
                    expr: ExprKind::StorageGet {
                        map: "blobs".to_string(),
                        key: Operand::Lit(Literal::Bytes(vec![0xde, 0xad])),
                    },
                },
                Stmt::Emit {
                    event: RESULT_EVENT.to_string(),
                    data: vec![var(1), var(2), var(3)],
                },
            ]));
        let module = compile_core_contract(&contract).unwrap();
        assert_eq!(
            module.imports,
            vec![
                "env.baals_storage_read".to_string(),
                "env.baals_storage_write".to_string(),
                "env.baals_storage_remove".to_string(),
                "env.baals_emit_event".to_string(),
            ]
        );
        let result = simulate(&contract).unwrap();
        let mut balances_key = b"balances\0".to_vec();
        balances_key.extend_from_slice(&42u128.to_le_bytes());
        assert_eq!(
            result.env_storage.get(&balances_key).map(Vec::as_slice),
            Some(&6u128.to_le_bytes()[..])
        );
        assert_eq!(
            result
                .env_storage
                .get(b"flags\0\x01".as_slice())
                .map(Vec::as_slice),
            Some(&[1u8][..])
        );
        assert_eq!(
            result
                .env_storage
                .get(b"blobs\0\xde\xad".as_slice())
                .map(Vec::as_slice),
            Some(&[1u8, 2, 3][..])
        );
        let data = event_data(&result, 0);
        assert_eq!(data[0], TAG_UINT as u8);
        assert_eq!(u128::from_le_bytes(data[1..17].try_into().unwrap()), 4u128);
        assert_eq!(&data[17..19], &[TAG_BOOL as u8, 1]);
        assert_eq!(data[19], TAG_BYTES as u8);
        assert_eq!(&data[20..24], &3u32.to_le_bytes());
        assert_eq!(&data[24..27], &[1u8, 2, 3]);

        let mismatch = contract_with(
            vec![StorageField {
                name: "nums".to_string(),
                ty: CoreType::Map {
                    key: Box::new(uint128()),
                    value: Box::new(uint128()),
                    max_entries: None,
                },
            }],
            vec![Stmt::PutStorage {
                map: "nums".to_string(),
                key: Operand::Lit(Literal::Text("not-a-uint".to_string())),
                value: Operand::Lit(Literal::UInt(1)),
            }],
        );
        assert!(simulate(&mismatch).is_err());
    }

    #[test]
    fn runtime_if_selects_branches_and_rejects_non_bool_conditions() {
        let make = |condition: bool| {
            contract_with(
                vec![map("flags", CoreType::Bool), map("texts", CoreType::Text)],
                vec![
                    constant(0, Literal::Bool(condition)),
                    put("flags", "cond", var(0)),
                    get(1, "flags", "cond"),
                    Stmt::If {
                        condition: var(1),
                        then_body: vec![
                            constant(2, Literal::Text("then".to_string())),
                            put("texts", "branch", var(2)),
                        ],
                        else_body: vec![
                            constant(3, Literal::Text("else".to_string())),
                            put("texts", "branch", var(3)),
                        ],
                    },
                    get(4, "texts", "branch"),
                    put("texts", "out", var(4)),
                ],
            )
        };
        let taken = simulate(&make(true)).unwrap();
        assert_eq!(
            taken.env_storage.get(b"texts\0out".as_slice()).unwrap(),
            b"then"
        );
        let not_taken = simulate(&make(false)).unwrap();
        assert_eq!(
            not_taken.env_storage.get(b"texts\0out".as_slice()).unwrap(),
            b"else"
        );

        let bad_condition = contract_with(
            vec![map("amounts", CoreType::UInt { bits: 128 })],
            vec![
                constant(0, Literal::UInt(1)),
                Stmt::If {
                    condition: var(0),
                    then_body: vec![],
                    else_body: vec![],
                },
            ],
        );
        assert!(simulate(&bad_condition).is_err());
    }

    #[test]
    fn boolean_logic_ops_work_and_reject_non_bools() {
        let contract = contract_with(
            vec![map("flags", CoreType::Bool)],
            vec![
                constant(0, Literal::Bool(false)),
                bind(1, ExprKind::Not { operand: var(0) }),
                put("flags", "not", var(1)),
                constant(2, Literal::Bool(true)),
                bind(
                    3,
                    ExprKind::And {
                        left: var(1),
                        right: var(2),
                    },
                ),
                put("flags", "and", var(3)),
                bind(
                    4,
                    ExprKind::Or {
                        left: var(0),
                        right: var(3),
                    },
                ),
                put("flags", "or", var(4)),
                bind(
                    5,
                    ExprKind::And {
                        left: var(1),
                        right: var(0),
                    },
                ),
                put("flags", "and_false", var(5)),
                Stmt::Emit {
                    event: RESULT_EVENT.to_string(),
                    data: vec![var(4)],
                },
            ],
        );
        let result = simulate(&contract).unwrap();
        assert_eq!(result.output["result"].as_i64(), Some(1));
        assert_eq!(
            result.env_storage.get(b"flags\0not".as_slice()).unwrap(),
            &[1]
        );
        assert_eq!(
            result.env_storage.get(b"flags\0and".as_slice()).unwrap(),
            &[1]
        );
        assert_eq!(
            result.env_storage.get(b"flags\0or".as_slice()).unwrap(),
            &[1]
        );
        assert_eq!(
            result
                .env_storage
                .get(b"flags\0and_false".as_slice())
                .unwrap(),
            &[0]
        );

        let bad = contract_with(
            vec![map("amounts", CoreType::UInt { bits: 128 })],
            vec![
                constant(0, Literal::Bool(false)),
                constant(1, Literal::UInt(5)),
                bind(
                    2,
                    ExprKind::And {
                        left: var(0),
                        right: var(1),
                    },
                ),
            ],
        );
        assert!(simulate(&bad).is_err());

        let bad_not = contract_with(
            vec![map("amounts", CoreType::UInt { bits: 128 })],
            vec![
                constant(0, Literal::UInt(5)),
                bind(1, ExprKind::Not { operand: var(0) }),
            ],
        );
        assert!(simulate(&bad_not).is_err());
    }

    #[test]
    fn compare_ops_match_coreir_semantics() {
        use super::super::CompareOp;

        let mut body = Vec::new();
        let mut next = 0u32;
        let mut add_compare =
            |body: &mut Vec<Stmt>, left: Literal, right: Literal, op: CompareOp, key: &str| {
                let l = next;
                let r = next + 1;
                let result = next + 2;
                next += 3;
                body.push(constant(l, left));
                body.push(constant(r, right));
                body.push(bind(
                    result,
                    ExprKind::Compare {
                        op,
                        left: var(l),
                        right: var(r),
                    },
                ));
                body.push(put("flags", key, var(result)));
            };

        let big_lo = (1u128 << 100) + 5;
        let big_hi = (1u128 << 100) + 7;
        for (op, key, expected) in [
            (CompareOp::Lt, "uint_lt", true),
            (CompareOp::Le, "uint_le", true),
            (CompareOp::Gt, "uint_gt", false),
            (CompareOp::Ge, "uint_ge", false),
            (CompareOp::Eq, "uint_eq", false),
            (CompareOp::Ne, "uint_ne", true),
        ] {
            add_compare(
                &mut body,
                Literal::UInt(big_lo),
                Literal::UInt(big_hi),
                op,
                key,
            );
            let contract = contract_with(vec![map("flags", CoreType::Bool)], body.clone());
            let result = simulate(&contract).unwrap();
            assert_eq!(
                result.env_storage.get(format!("flags\0{key}").as_bytes()),
                Some(&vec![u8::from(expected)]),
                "{key}"
            );
            body.clear();
        }

        // High-limb ordering and across-type equality/inequality.
        add_compare(
            &mut body,
            Literal::UInt((1u128 << 100) + 1),
            Literal::UInt((1u128 << 64) + 1),
            CompareOp::Gt,
            "high_limb_gt",
        );
        add_compare(
            &mut body,
            Literal::UInt(1),
            Literal::Bool(true),
            CompareOp::Eq,
            "cross_eq",
        );
        add_compare(
            &mut body,
            Literal::UInt(1),
            Literal::Bool(true),
            CompareOp::Ne,
            "cross_ne",
        );
        add_compare(
            &mut body,
            Literal::Text("abc".to_string()),
            Literal::Text("abd".to_string()),
            CompareOp::Lt,
            "text_lt",
        );
        add_compare(
            &mut body,
            Literal::Text("abc".to_string()),
            Literal::Text("abc".to_string()),
            CompareOp::Eq,
            "text_eq",
        );
        add_compare(
            &mut body,
            Literal::Text("ab".to_string()),
            Literal::Text("abc".to_string()),
            CompareOp::Le,
            "text_prefix_le",
        );
        add_compare(
            &mut body,
            Literal::Bool(true),
            Literal::Bool(true),
            CompareOp::Eq,
            "bool_eq",
        );
        add_compare(
            &mut body,
            Literal::Bytes(vec![1, 2, 3]),
            Literal::Bytes(vec![1, 2, 3]),
            CompareOp::Eq,
            "bytes_eq",
        );
        add_compare(
            &mut body,
            Literal::Bytes(vec![1, 2]),
            Literal::Bytes(vec![1, 3]),
            CompareOp::Ne,
            "bytes_ne",
        );
        let contract = contract_with(vec![map("flags", CoreType::Bool)], body);
        let result = simulate(&contract).unwrap();
        for (key, expected) in [
            ("high_limb_gt", true),
            ("cross_eq", false),
            ("cross_ne", true),
            ("text_lt", true),
            ("text_eq", true),
            ("text_prefix_le", true),
            ("bool_eq", true),
            ("bytes_eq", true),
            ("bytes_ne", true),
        ] {
            assert_eq!(
                result.env_storage.get(format!("flags\0{key}").as_bytes()),
                Some(&vec![u8::from(expected)]),
                "{key}"
            );
        }

        // Comparison results feed run-time branches.
        let branch = contract_with(
            vec![map("texts", CoreType::Text)],
            vec![
                bind(
                    0,
                    ExprKind::Compare {
                        op: CompareOp::Lt,
                        left: Operand::Lit(Literal::UInt(1)),
                        right: Operand::Lit(Literal::UInt(2)),
                    },
                ),
                Stmt::If {
                    condition: var(0),
                    then_body: vec![put(
                        "texts",
                        "branch",
                        Operand::Lit(Literal::Text("yes".to_string())),
                    )],
                    else_body: vec![put(
                        "texts",
                        "branch",
                        Operand::Lit(Literal::Text("no".to_string())),
                    )],
                },
            ],
        );
        let result = simulate(&branch).unwrap();
        assert_eq!(
            result.env_storage.get(b"texts\0branch".as_slice()).unwrap(),
            b"yes"
        );

        // Ordering is only defined for matching uint/text values.
        for (left, right) in [
            (Literal::Bool(true), Literal::Bool(false)),
            (Literal::Bytes(vec![1]), Literal::Bytes(vec![2])),
            (Literal::UInt(1), Literal::Text("1".to_string())),
        ] {
            let bad = contract_with(
                vec![],
                vec![bind(
                    0,
                    ExprKind::Compare {
                        op: CompareOp::Lt,
                        left: Operand::Lit(left),
                        right: Operand::Lit(right),
                    },
                )],
            );
            assert!(simulate(&bad).is_err());
        }
    }

    #[test]
    fn environment_reads_hit_baals_env_host_functions() {
        let contract = contract_with(
            vec![
                map("ids", CoreType::Text),
                map("nums", CoreType::UInt { bits: 128 }),
            ],
            vec![
                bind(0, ExprKind::CallerAddress),
                bind(1, ExprKind::ContractId),
                bind(2, ExprKind::BlockHeight),
                bind(3, ExprKind::Now),
                put("ids", "sender", var(0)),
                put("ids", "contract", var(1)),
                put("nums", "height", var(2)),
                put("nums", "now", var(3)),
                Stmt::Emit {
                    event: RESULT_EVENT.to_string(),
                    data: vec![var(2)],
                },
            ],
        );
        let module = compile_core_contract(&contract).unwrap();
        assert_eq!(
            module.imports,
            vec![
                "env.baals_storage_read".to_string(),
                "env.baals_storage_write".to_string(),
                "env.baals_get_sender".to_string(),
                "env.baals_get_contract_id".to_string(),
                "env.baals_get_block_timestamp".to_string(),
                "env.baals_get_block_index".to_string(),
                "env.baals_emit_event".to_string(),
            ]
        );

        let result = simulate(&contract).unwrap();
        assert_eq!(result.output["result"].as_i64(), Some(1));
        assert_eq!(
            result.env_storage.get(b"ids\0sender".as_slice()).unwrap(),
            "11".repeat(32).as_bytes()
        );
        assert_eq!(
            result.env_storage.get(b"ids\0contract".as_slice()).unwrap(),
            "22".repeat(32).as_bytes()
        );
        let height = result.env_storage.get(b"nums\0height".as_slice()).unwrap();
        assert_eq!(
            u128::from_le_bytes(height.as_slice().try_into().unwrap()),
            1
        );
        let now = result.env_storage.get(b"nums\0now".as_slice()).unwrap();
        assert!(u128::from_le_bytes(now.as_slice().try_into().unwrap()) > 0);
    }

    #[test]
    fn hash_sha256_produces_digest_bytes_and_rejects_other_types() {
        let contract = contract_with(
            vec![map("blobs", CoreType::Bytes)],
            vec![
                bind(
                    0,
                    ExprKind::HashSha256 {
                        input: Operand::Lit(Literal::Text("abc".to_string())),
                    },
                ),
                put("blobs", "digest", var(0)),
                get(1, "blobs", "digest"),
                put("blobs", "echo", var(1)),
                bind(
                    2,
                    ExprKind::HashSha256 {
                        input: Operand::Lit(Literal::Bytes(vec![])),
                    },
                ),
                put("blobs", "empty", var(2)),
            ],
        );
        let result = simulate(&contract).unwrap();
        assert_eq!(
            result.env_storage.get(b"blobs\0digest".as_slice()).unwrap(),
            Sha256::digest(b"abc").as_slice()
        );
        assert_eq!(
            result.env_storage.get(b"blobs\0echo".as_slice()).unwrap(),
            Sha256::digest(b"abc").as_slice()
        );
        assert_eq!(
            result.env_storage.get(b"blobs\0empty".as_slice()).unwrap(),
            Sha256::digest(b"").as_slice()
        );

        let bad = contract_with(
            vec![map("amounts", CoreType::UInt { bits: 128 })],
            vec![bind(
                0,
                ExprKind::HashSha256 {
                    input: Operand::Lit(Literal::UInt(5)),
                },
            )],
        );
        assert!(simulate(&bad).is_err());
    }

    #[test]
    fn verify_signature_calls_host_and_rejects_bad_types() {
        const MESSAGE: &str = "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa";
        const SIGNATURE_HEX: &str = "f984d6ce0945988ef50ebe934dd27c2d51598383b74328cca0403c508ef5411a7f4d1ebb2830321ab2af159a6091bc956fbdb69d490194cb508ba243dd864503";
        const PUBLIC_KEY_HEX: &str =
            "9a7d96547c998e805816a8843d88cb9d8ad7da58f1e56eeefd974306a5dab8b1";
        let signature = hex::decode(SIGNATURE_HEX).unwrap();
        let public_key = hex::decode(PUBLIC_KEY_HEX).unwrap();
        let contract = |message: Literal, signature: Vec<u8>| {
            contract_with(
                vec![map("flags", CoreType::Bool)],
                vec![
                    bind(
                        0,
                        ExprKind::VerifySignature {
                            message: Operand::Lit(message.clone()),
                            signature: Operand::Lit(Literal::Bytes(signature.clone())),
                            public_key: Operand::Lit(Literal::Bytes(public_key.clone())),
                        },
                    ),
                    put("flags", "ok", var(0)),
                    Stmt::Emit {
                        event: RESULT_EVENT.to_string(),
                        data: vec![var(0)],
                    },
                ],
            )
        };

        let valid = contract(Literal::Text(MESSAGE.to_string()), signature.clone());
        let module = compile_core_contract(&valid).unwrap();
        assert!(
            module
                .imports
                .iter()
                .any(|import| import == "env.baals_verify_signature"),
            "{:?}",
            module.imports
        );
        let result = simulate(&valid).unwrap();
        assert_eq!(result.output["result"].as_i64(), Some(1));
        assert_eq!(
            result.env_storage.get(b"flags\0ok".as_slice()).unwrap(),
            &[1]
        );

        // Bytes message form and a tampered signature.
        let mut tampered = signature;
        tampered[0] ^= 0xff;
        let invalid = contract(Literal::Bytes(MESSAGE.as_bytes().to_vec()), tampered);
        let result = simulate(&invalid).unwrap();
        assert_eq!(result.output["result"].as_i64(), Some(0));
        assert_eq!(
            result.env_storage.get(b"flags\0ok".as_slice()).unwrap(),
            &[0]
        );

        // A non-bytes/text message traps; an empty (but bytes-typed) signature
        // simply verifies false.
        let bad_message = contract(Literal::UInt(5), hex::decode(SIGNATURE_HEX).unwrap());
        assert!(simulate(&bad_message).is_err());
        let empty_signature = contract(Literal::Text(MESSAGE.to_string()), Vec::new());
        let result = simulate(&empty_signature).unwrap();
        assert_eq!(result.output["result"].as_i64(), Some(0));
    }

    #[test]
    fn emit_event_encodes_tagged_operand_payloads() {
        let big = 0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10u128;
        let contract = contract_with(
            vec![],
            vec![
                constant(0, Literal::UInt(big)),
                constant(1, Literal::Bool(true)),
                constant(2, Literal::Text("hi".to_string())),
                constant(3, Literal::Bytes(vec![0xde, 0xad])),
                Stmt::Emit {
                    event: "Mixed".to_string(),
                    data: vec![var(0), var(1), var(2), var(3)],
                },
                Stmt::Emit {
                    event: "Empty".to_string(),
                    data: vec![],
                },
            ],
        );
        let result = simulate(&contract).unwrap();
        assert_eq!(result.output["result"].as_i64(), Some(0));
        assert_eq!(result.events.len(), 2);
        assert_eq!(
            result.events[0].name,
            format!("0x{}", hex::encode(b"Mixed"))
        );
        let mut expected = Vec::new();
        expected.push(TAG_UINT as u8);
        expected.extend_from_slice(&big.to_le_bytes());
        expected.extend_from_slice(&[TAG_BOOL as u8, 1]);
        expected.push(TAG_TEXT as u8);
        expected.extend_from_slice(&2u32.to_le_bytes());
        expected.extend_from_slice(b"hi");
        expected.push(TAG_BYTES as u8);
        expected.extend_from_slice(&2u32.to_le_bytes());
        expected.extend_from_slice(&[0xde, 0xad]);
        assert_eq!(event_data(&result, 0), expected);
        assert_eq!(
            result.events[1].name,
            format!("0x{}", hex::encode(b"Empty"))
        );
        assert!(event_data(&result, 1).is_empty());
    }

    /// Event payload encoding of one interpreter value.
    fn encode_value(value: &crate::core::interp::Value, out: &mut Vec<u8>) {
        use crate::core::interp::Value;
        match value {
            Value::UInt(number) => {
                out.push(TAG_UINT as u8);
                out.extend_from_slice(&number.to_le_bytes());
            }
            Value::Bool(flag) => out.extend_from_slice(&[TAG_BOOL as u8, u8::from(*flag)]),
            Value::Text(text) => {
                out.push(TAG_TEXT as u8);
                out.extend_from_slice(&(text.len() as u32).to_le_bytes());
                out.extend_from_slice(text.as_bytes());
            }
            Value::Bytes(raw) => {
                out.push(TAG_BYTES as u8);
                out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
                out.extend_from_slice(raw);
            }
            other => panic!("unexpected value {other:?}"),
        }
    }

    /// A one-leaf `chrononode-proof-v1` proof signed by `key`.
    fn chrono_proof(key: &ed25519_dalek::SigningKey, height: u64, hash: [u8; 32]) -> String {
        use ed25519_dalek::Signer;
        use sha2::{Digest, Sha256};
        let (chain, backend, pointer) = ("doge", "fs", format!("b/{height}"));
        let tag = b"chrononode:v1:block";
        let mut h = Sha256::new();
        h.update((tag.len() as u16).to_be_bytes());
        h.update(tag);
        h.update((chain.len() as u16).to_be_bytes());
        h.update(chain);
        h.update(height.to_be_bytes());
        h.update(hash);
        h.update((backend.len() as u16).to_be_bytes());
        h.update(backend);
        h.update((pointer.len() as u16).to_be_bytes());
        h.update(&pointer);
        let root: [u8; 32] = h.finalize().into();
        serde_json::json!({
            "version": "chrononode-proof-v1", "chain_id": chain, "height": height,
            "block_hash": hex::encode(hash), "storage_backend": backend,
            "storage_pointer": pointer, "proof": [],
            "checkpoint": {"root": hex::encode(root),
                "signer_pubkey": hex::encode(key.verifying_key().to_bytes()),
                "signature": hex::encode(key.sign(&root).to_bytes())},
        })
        .to_string()
    }

    #[test]
    fn chrono_queries_match_the_interpreter() {
        use crate::core::interp::{Caller, Interpreter};
        use crate::core::ChronoOp;
        let key = ed25519_dalek::SigningKey::from_bytes(&[3u8; 32]);
        let signer = hex::encode(key.verifying_key().to_bytes());
        let stranger = hex::encode(
            ed25519_dalek::SigningKey::from_bytes(&[4u8; 32])
                .verifying_key()
                .to_bytes(),
        );
        let hash = [0x5a; 32];
        let proof = chrono_proof(&key, 7, hash);
        let range = format!(
            "[{},{}]",
            chrono_proof(&key, 7, hash),
            chrono_proof(&key, 8, [1; 32])
        );
        let block = r#"{"events":[{"type":"Mint","n":1},{"event_type":"Burn","n":2}],"transactions":[{"from":"0xAB","to":"cd"},{"sender":"ab","recipient":"ef"}]}"#;
        let doc = r#"{"chain_id":"bitcoin","dormant_since_block":123456}"#;
        let text = |value: &str| Operand::Lit(Literal::Text(value.to_string()));
        let bytes = |value: &[u8]| Operand::Lit(Literal::Bytes(value.to_vec()));
        let uint = |value: u128| Operand::Lit(Literal::UInt(value));
        let cases: Vec<(ChronoOp, Vec<Operand>)> = vec![
            (
                ChronoOp::VerifyProof {
                    signer: signer.clone(),
                },
                vec![text(&proof), bytes(&hash)],
            ),
            (
                ChronoOp::VerifyProof {
                    signer: signer.clone(),
                },
                vec![bytes(proof.as_bytes()), text(&hex::encode(hash))],
            ),
            (
                ChronoOp::VerifyProof {
                    signer: stranger.clone(),
                },
                vec![text(&proof), bytes(&hash)],
            ),
            (
                ChronoOp::VerifyProof {
                    signer: signer.clone(),
                },
                vec![text(&proof), bytes(&[0; 32])],
            ),
            (
                ChronoOp::VerifyRange {
                    signer: signer.clone(),
                },
                vec![text(&range), text("doge"), uint(7), uint(8)],
            ),
            (
                ChronoOp::VerifyRange {
                    signer: signer.clone(),
                },
                vec![text(&range), text("doge"), uint(7), uint(9)],
            ),
            (
                ChronoOp::VerifyRange {
                    signer: signer.clone(),
                },
                vec![text(&range), text("doge"), uint(7), uint(u128::MAX)],
            ),
            (ChronoOp::FindEvent, vec![text(block), text("Burn")]),
            (
                ChronoOp::TxBySender,
                vec![bytes(block.as_bytes()), text("0xab")],
            ),
            (ChronoOp::TxByRecipient, vec![text(block), text("EF")]),
            (ChronoOp::TxByRecipient, vec![text(block), text("none")]),
            (
                ChronoOp::StringField {
                    field: "chain_id".to_string(),
                },
                vec![text(doc)],
            ),
            (
                ChronoOp::U64Field {
                    field: "dormant_since_block".to_string(),
                },
                vec![text(doc)],
            ),
        ];
        for (op, inputs) in cases {
            let contract = contract_with(
                vec![],
                vec![
                    bind(
                        0,
                        ExprKind::ChronoQuery {
                            op: op.clone(),
                            inputs,
                        },
                    ),
                    Stmt::Emit {
                        event: RESULT_EVENT.to_string(),
                        data: vec![var(0)],
                    },
                ],
            );
            let outcome = Interpreter::new(contract.clone())
                .call("main", &[], &Caller::anyone())
                .unwrap_or_else(|error| panic!("{op:?}: {error}"));
            let mut expected = Vec::new();
            encode_value(&outcome.events[0].data[0], &mut expected);
            let result = simulate(&contract).unwrap_or_else(|error| panic!("{op:?}: {error}"));
            assert_eq!(event_data(&result, 0), expected, "{op:?}");
        }

        // Nothing found: both revert with the same reason.
        for (op, input) in [
            (ChronoOp::FindEvent, vec![text(block), text("Swap")]),
            (
                ChronoOp::U64Field {
                    field: "chain_id".to_string(),
                },
                vec![text(doc)],
            ),
            (ChronoOp::TxBySender, vec![text("not json"), text("ab")]),
        ] {
            let contract = contract_with(
                vec![],
                vec![bind(
                    0,
                    ExprKind::ChronoQuery {
                        op: op.clone(),
                        inputs: input,
                    },
                )],
            );
            let error = Interpreter::new(contract.clone())
                .call("main", &[], &Caller::anyone())
                .unwrap_err();
            assert_eq!(
                error,
                crate::core::interp::AbortReason::Reverted(
                    crate::core::interp::CHRONO_QUERY_FAILED.to_string()
                )
            );
            let error = simulate(&contract).unwrap_err();
            assert!(
                error.contains(&hex::encode(CHRONO_QUERY_FAILED.as_bytes())),
                "{op:?}: {error}"
            );
        }

        // A malformed pinned signer is refused at compile time.
        let bad = contract_with(
            vec![],
            vec![bind(
                0,
                ExprKind::ChronoQuery {
                    op: ChronoOp::VerifyProof {
                        signer: "zz".to_string(),
                    },
                    inputs: vec![text(&proof), bytes(&hash)],
                },
            )],
        );
        assert!(compile_core_contract(&bad).unwrap_err().contains("signer"));
    }

    /// `mint`/`burn` by `Minter`, `peek` by anyone, all reporting the
    /// caller's balance.
    fn token_contract() -> CoreContract {
        use crate::core::{AssetDecl, AssetKind};
        let balance_of = |first: u32| {
            vec![
                Stmt::Bind {
                    result: ValueId(first),
                    linear: false,
                    expr: ExprKind::StorageGet {
                        map: "balances".to_string(),
                        key: var(0),
                    },
                },
                Stmt::Emit {
                    event: RESULT_EVENT.to_string(),
                    data: vec![var(first)],
                },
            ]
        };
        let mut mint = vec![
            bind(0, ExprKind::CallerAddress),
            Stmt::Bind {
                result: ValueId(1),
                linear: true,
                expr: ExprKind::AssetMint {
                    asset: "Coin".to_string(),
                    cap: "Minter".to_string(),
                    amount: Operand::Lit(Literal::UInt(5)),
                },
            },
            Stmt::PutStorage {
                map: "balances".to_string(),
                key: var(0),
                value: var(1),
            },
        ];
        mint.extend(balance_of(2));
        let mut burn = vec![
            bind(0, ExprKind::CallerAddress),
            Stmt::Bind {
                result: ValueId(1),
                linear: true,
                expr: ExprKind::StorageTake {
                    map: "balances".to_string(),
                    key: var(0),
                    amount: Operand::Lit(Literal::UInt(2)),
                },
            },
            bind(
                2,
                ExprKind::AssetBurn {
                    asset: "Coin".to_string(),
                    cap: "Minter".to_string(),
                    value: var(1),
                },
            ),
        ];
        burn.extend(balance_of(3));
        let mut peek = vec![bind(0, ExprKind::CallerAddress)];
        peek.extend(balance_of(1));
        let minter = |name: &str, body| Handler {
            by: CallerSpec::Role("Minter".to_string()),
            ..named_handler(name, body)
        };
        CoreContract::new("Token")
            .with_assets(vec![AssetDecl {
                name: "Coin".to_string(),
                kind: AssetKind::Coin,
            }])
            .with_roles(&["Minter"])
            .with_storage(vec![map("balances", CoreType::Asset("Coin".to_string()))])
            .with_handler(minter("mint", mint))
            .with_handler(minter("burn", burn))
            .with_handler(named_handler("peek", peek))
    }

    #[test]
    fn role_guards_admin_grants_and_mint_burn_follow_the_interpreter() {
        use crate::core::interp::{Caller, Interpreter, Value};
        let contract = token_contract();
        let module = compile_core_contract(&contract).unwrap();
        for export in ["init", "grant_role", "revoke_role"] {
            assert!(module.exports.contains(&export.to_string()), "{export}");
        }
        let mut storage = BTreeMap::new();
        let mut step = |method: &str, args: &[Vec<u8>]| -> Result<Vec<u8>, String> {
            let result = call_with_storage(&contract, method, args, &storage)?;
            storage = result.env_storage.clone();
            Ok(result
                .events
                .first()
                .map(|_| event_data(&result, 0))
                .unwrap_or_default())
        };
        let uint = |value: u128| {
            let mut out = vec![TAG_UINT as u8];
            out.extend_from_slice(&value.to_le_bytes());
            out
        };
        let reverted = |result: Result<Vec<u8>, String>, reason: &str| {
            let error = result.unwrap_err();
            assert!(error.contains(&hex::encode(reason)), "{reason}: {error}");
        };
        let sender_hex = hex::encode([0x11u8; 32]).into_bytes();
        let grant = [b"Minter".to_vec(), sender_hex.clone()];

        reverted(step("mint", &[]), UNAUTHORIZED);
        reverted(step("grant_role", &grant), NOT_ADMIN);
        step("init", &[]).unwrap();
        reverted(step("init", &[]), ALREADY_INITIALIZED);
        reverted(step("grant_role", &[b"Minter".to_vec()]), BAD_ROLE_ARGS);
        reverted(
            step("grant_role", &[b"Minter".to_vec(), b"zz".to_vec()]),
            BAD_ROLE_ARGS,
        );
        step("grant_role", &grant).unwrap();
        assert_eq!(step("mint", &[]).unwrap(), uint(5));
        assert_eq!(step("mint", &[]).unwrap(), uint(10));
        assert_eq!(step("burn", &[]).unwrap(), uint(8));
        assert_eq!(step("peek", &[]).unwrap(), uint(8));
        // Raw 32-byte accounts work too; revoking ends minting.
        step("revoke_role", &[b"Minter".to_vec(), vec![0x11; 32]]).unwrap();
        reverted(step("mint", &[]), UNAUTHORIZED);

        // The interpreter agrees for a caller holding the role.
        let caller = Caller::anyone()
            .with_role("Minter")
            .with_address(&hex::encode([0x11u8; 32]));
        let mut interpreter = Interpreter::new(contract.clone());
        for (method, expected) in [("mint", 5), ("mint", 10), ("burn", 8)] {
            let outcome = interpreter.call(method, &[], &caller).unwrap();
            assert_eq!(outcome.events[0].data, vec![Value::UInt(expected)]);
        }

        // Minting outside a matching role guard does not compile, and the
        // generated exports' names are reserved.
        let mut unguarded = token_contract();
        unguarded.handlers[0].by = CallerSpec::Anyone;
        assert!(compile_core_contract(&unguarded)
            .unwrap_err()
            .contains("Cap<Minter>"));
        let mut clash = token_contract();
        clash.handlers[2].name = "init".to_string();
        assert!(compile_core_contract(&clash)
            .unwrap_err()
            .contains("refuses handler named `init`"));
    }

    #[test]
    fn revert_records_reason_and_stops_execution() {
        let contract = contract_with(
            vec![map("storage", CoreType::UInt { bits: 128 })],
            vec![
                constant(0, Literal::UInt(5)),
                put("storage", "k", var(0)),
                Stmt::Emit {
                    event: "BeforeRevert".to_string(),
                    data: vec![],
                },
                Stmt::Revert {
                    reason: "stopped".to_string(),
                },
                constant(1, Literal::UInt(9)),
                put("storage", "k", var(1)),
            ],
        );
        let error = simulate(&contract).unwrap_err();
        assert!(
            error.contains(&format!(
                "Execution reverted: 0x{}",
                hex::encode(b"stopped")
            )),
            "{error}"
        );
    }

    #[test]
    fn storage_take_and_asset_merge_update_amount_maps() {
        let contract = CoreContract::new("Test")
            .with_assets(vec![AssetDecl {
                name: "Coin".to_string(),
                kind: AssetKind::Coin,
            }])
            .with_storage(vec![map("balances", CoreType::Asset("Coin".to_string()))])
            .with_handler(handler(vec![
                constant(0, Literal::UInt(10)),
                put("balances", "alice", var(0)),
                Stmt::Bind {
                    result: ValueId(1),
                    linear: true,
                    expr: ExprKind::StorageTake {
                        map: "balances".to_string(),
                        key: Operand::Lit(Literal::Text("alice".to_string())),
                        amount: Operand::Lit(Literal::UInt(4)),
                    },
                },
                constant(2, Literal::UInt(2)),
                Stmt::Bind {
                    result: ValueId(3),
                    linear: true,
                    expr: ExprKind::AssetMerge {
                        asset: "Coin".to_string(),
                        left: var(1),
                        right: var(2),
                    },
                },
                put("balances", "bob", var(3)),
                Stmt::Bind {
                    result: ValueId(4),
                    linear: true,
                    expr: ExprKind::StorageTake {
                        map: "balances".to_string(),
                        key: Operand::Lit(Literal::Text("alice".to_string())),
                        amount: Operand::Lit(Literal::UInt(6)),
                    },
                },
                put("balances", "carol", var(4)),
                Stmt::Emit {
                    event: RESULT_EVENT.to_string(),
                    data: vec![var(3)],
                },
            ]));
        let module = compile_core_contract(&contract).unwrap();
        assert_eq!(
            module.imports,
            vec![
                "env.baals_storage_read".to_string(),
                "env.baals_storage_write".to_string(),
                "env.baals_storage_remove".to_string(),
                "env.baals_emit_event".to_string(),
            ]
        );
        let result = simulate(&contract).unwrap();
        assert_eq!(result.output["result"].as_i64(), Some(6));
        assert!(!result
            .env_storage
            .contains_key(b"balances\0alice".as_slice()));
        for key in ["balances\0bob", "balances\0carol"] {
            let stored = result.env_storage.get(key.as_bytes()).unwrap();
            assert_eq!(
                u128::from_le_bytes(stored.as_slice().try_into().unwrap()),
                6,
                "{key}"
            );
        }

        let partial = contract_with(
            vec![map("storage", CoreType::UInt { bits: 128 })],
            vec![
                constant(0, Literal::UInt(5)),
                put("storage", "k", var(0)),
                Stmt::Bind {
                    result: ValueId(1),
                    linear: true,
                    expr: ExprKind::StorageTake {
                        map: "storage".to_string(),
                        key: Operand::Lit(Literal::Text("k".to_string())),
                        amount: Operand::Lit(Literal::UInt(2)),
                    },
                },
                get(2, "storage", "k"),
                Stmt::Emit {
                    event: RESULT_EVENT.to_string(),
                    data: vec![var(2)],
                },
            ],
        );
        let result = simulate(&partial).unwrap();
        assert_eq!(result.output["result"].as_i64(), Some(3));
        let stored = result.env_storage.get(b"storage\0k".as_slice()).unwrap();
        assert_eq!(
            u128::from_le_bytes(stored.as_slice().try_into().unwrap()),
            3
        );

        // Taking more than the stored balance traps instead of wrapping.
        let insufficient = contract_with(
            vec![map("storage", CoreType::UInt { bits: 128 })],
            vec![
                constant(0, Literal::UInt(5)),
                put("storage", "k", var(0)),
                bind(
                    1,
                    ExprKind::StorageTake {
                        map: "storage".to_string(),
                        key: Operand::Lit(Literal::Text("k".to_string())),
                        amount: Operand::Lit(Literal::UInt(6)),
                    },
                ),
            ],
        );
        assert!(simulate(&insufficient).is_err());

        let scalar_take = contract_with(
            vec![map("texts", CoreType::Text)],
            vec![bind(
                0,
                ExprKind::StorageTake {
                    map: "texts".to_string(),
                    key: Operand::Lit(Literal::Text("k".to_string())),
                    amount: Operand::Lit(Literal::UInt(1)),
                },
            )],
        );
        assert!(compile_core_contract(&scalar_take)
            .unwrap_err()
            .contains("requires an amount map"));

        let undeclared_merge = contract_with(
            vec![],
            vec![bind(
                0,
                ExprKind::AssetMerge {
                    asset: "Coin".to_string(),
                    left: Operand::Lit(Literal::UInt(1)),
                    right: Operand::Lit(Literal::UInt(1)),
                },
            )],
        );
        assert!(compile_core_contract(&undeclared_merge)
            .unwrap_err()
            .contains("undeclared asset"));
    }

    #[test]
    fn multiple_handlers_dispatch_by_export_name_with_fail_closed_main() {
        let result_event = |value: u128| Stmt::Emit {
            event: RESULT_EVENT.to_string(),
            data: vec![Operand::Lit(Literal::UInt(value))],
        };
        let contract = CoreContract::new("Multi")
            .with_handler(named_handler("ping", vec![result_event(11)]))
            .with_handler(named_handler("pong", vec![result_event(22)]))
            .with_handler(named_handler("_hidden", vec![result_event(33)]));

        let module = compile_core_contract(&contract).unwrap();
        for expected in ["ping", "pong", "_hidden", "main", "memory"] {
            assert!(
                module.exports.iter().any(|export| export == expected),
                "missing export {expected}: {:?}",
                module.exports
            );
        }
        let mut sorted = module.exports.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(module.exports, sorted);

        assert_eq!(
            call(&contract, "ping", &[]).unwrap().output["result"].as_i64(),
            Some(11)
        );
        assert_eq!(
            call(&contract, "pong", &[]).unwrap().output["result"].as_i64(),
            Some(22)
        );
        // BaaLS resolves `_method` after `method`.
        assert_eq!(
            call(&contract, "hidden", &[]).unwrap().output["result"].as_i64(),
            Some(33)
        );
        // Unknown methods fall back to `main`; without a `main` handler that
        // export must trap instead of running another handler.
        assert!(call(&contract, "missing", &[]).is_err());
        assert!(call(&contract, "main", &[]).is_err());
    }

    #[test]
    fn multi_handler_contract_with_main_handler_runs_its_real_body() {
        let result_event = |value: u128| Stmt::Emit {
            event: RESULT_EVENT.to_string(),
            data: vec![Operand::Lit(Literal::UInt(value))],
        };
        let contract = CoreContract::new("Multi")
            .with_handler(named_handler("main", vec![result_event(5)]))
            .with_handler(named_handler("other", vec![result_event(6)]));
        let module = compile_core_contract(&contract).unwrap();
        assert_eq!(module.exports, vec!["main", "memory", "other"]);
        assert_eq!(
            simulate(&contract).unwrap().output["result"].as_i64(),
            Some(5)
        );
        assert_eq!(
            call(&contract, "other", &[]).unwrap().output["result"].as_i64(),
            Some(6)
        );
    }

    #[test]
    fn single_handler_without_main_name_exports_a_fail_closed_main() {
        let contract = CoreContract::new("Solo").with_handler(named_handler(
            "run",
            vec![Stmt::Emit {
                event: RESULT_EVENT.to_string(),
                data: vec![Operand::Lit(Literal::UInt(4))],
            }],
        ));
        let module = compile_core_contract(&contract).unwrap();
        assert_eq!(module.exports, vec!["main", "memory", "run"]);
        assert_eq!(
            call(&contract, "run", &[]).unwrap().output["result"].as_i64(),
            Some(4)
        );
        assert!(call(&contract, "main", &[]).is_err());
    }

    #[test]
    fn handler_parameters_decode_canonical_bytes_and_roundtrip() {
        let uint128 = CoreType::UInt { bits: 128 };
        let contract = CoreContract::new("Params")
            .with_storage(vec![
                map("amounts", uint128.clone()),
                map("flags", CoreType::Bool),
                map("labels", CoreType::Text),
                map("raw", CoreType::Bytes),
            ])
            .with_handler(Handler {
                name: "ingest".to_string(),
                by: CallerSpec::Anyone,
                uses: vec![
                    crate::core::Effect::Read("amounts".to_string()),
                    crate::core::Effect::Write("amounts".to_string()),
                    crate::core::Effect::Read("flags".to_string()),
                    crate::core::Effect::Write("flags".to_string()),
                    crate::core::Effect::Read("labels".to_string()),
                    crate::core::Effect::Write("labels".to_string()),
                    crate::core::Effect::Read("raw".to_string()),
                    crate::core::Effect::Write("raw".to_string()),
                ],
                in_state: None,
                next_state: None,
                params: vec![
                    Param {
                        name: "amount".to_string(),
                        ty: uint128,
                    },
                    Param {
                        name: "flag".to_string(),
                        ty: CoreType::Bool,
                    },
                    Param {
                        name: "label".to_string(),
                        ty: CoreType::Text,
                    },
                    Param {
                        name: "addr".to_string(),
                        ty: CoreType::Address { chain: None },
                    },
                    Param {
                        name: "payload".to_string(),
                        ty: CoreType::Bytes,
                    },
                ],
                body: vec![
                    bind(0, ExprKind::Param { index: 0 }),
                    Stmt::PutStorage {
                        map: "amounts".to_string(),
                        key: Operand::Lit(Literal::Text("amount".to_string())),
                        value: var(0),
                    },
                    bind(1, ExprKind::Param { index: 1 }),
                    Stmt::PutStorage {
                        map: "flags".to_string(),
                        key: Operand::Lit(Literal::Text("flag".to_string())),
                        value: var(1),
                    },
                    bind(2, ExprKind::Param { index: 2 }),
                    Stmt::PutStorage {
                        map: "labels".to_string(),
                        key: Operand::Lit(Literal::Text("label".to_string())),
                        value: var(2),
                    },
                    bind(3, ExprKind::Param { index: 3 }),
                    Stmt::PutStorage {
                        map: "labels".to_string(),
                        key: Operand::Lit(Literal::Text("addr".to_string())),
                        value: var(3),
                    },
                    bind(4, ExprKind::Param { index: 4 }),
                    Stmt::PutStorage {
                        map: "raw".to_string(),
                        key: Operand::Lit(Literal::Text("payload".to_string())),
                        value: var(4),
                    },
                    get(5, "amounts", "amount"),
                    Stmt::Emit {
                        event: RESULT_EVENT.to_string(),
                        data: vec![var(5)],
                    },
                ],
                sends: vec![],
            });

        let module = compile_core_contract(&contract).unwrap();
        assert_eq!(module.exports, vec!["ingest", "main", "memory"]);
        let args = vec![
            raw_uint(42),
            vec![1],
            b"alice".to_vec(),
            b"0xabc".to_vec(),
            vec![0x00, 0xff, 0x7f],
        ];
        let result = call(&contract, "ingest", &args).unwrap();
        assert_eq!(result.output["result"].as_i64(), Some(42));
        assert_eq!(
            result
                .env_storage
                .get(b"amounts\0amount".as_slice())
                .unwrap(),
            &raw_uint(42)
        );
        assert_eq!(
            result.env_storage.get(b"flags\0flag".as_slice()).unwrap(),
            &vec![1]
        );
        assert_eq!(
            result.env_storage.get(b"labels\0label".as_slice()).unwrap(),
            b"alice"
        );
        assert_eq!(
            result.env_storage.get(b"labels\0addr".as_slice()).unwrap(),
            b"0xabc"
        );
        assert_eq!(
            result.env_storage.get(b"raw\0payload".as_slice()).unwrap(),
            &vec![0x00, 0xff, 0x7f]
        );

        // Wrong arity, wrong uint width, wrong bool encoding, and calling
        // through the fail-closed main export all trap.
        assert!(call(&contract, "ingest", &args[..4]).is_err());
        let mut too_many = args.clone();
        too_many.push(Vec::new());
        assert!(call(&contract, "ingest", &too_many).is_err());
        let mut short_uint = args.clone();
        short_uint[0] = vec![1; 15];
        assert!(call(&contract, "ingest", &short_uint).is_err());
        let mut bad_bool = args.clone();
        bad_bool[1] = vec![2];
        assert!(call(&contract, "ingest", &bad_bool).is_err());
        let mut long_bool = args.clone();
        long_bool[1] = vec![1, 0];
        assert!(call(&contract, "ingest", &long_bool).is_err());
        assert!(call(&contract, "main", &args).is_err());

        // Empty text/bytes parameters are accepted.
        let empty = vec![raw_uint(1), vec![0], Vec::new(), Vec::new(), Vec::new()];
        let result = call(&contract, "ingest", &empty).unwrap();
        assert_eq!(
            result
                .env_storage
                .get(b"labels\0label".as_slice())
                .map(Vec::as_slice),
            Some(b"".as_slice())
        );
        assert_eq!(
            result
                .env_storage
                .get(b"raw\0payload".as_slice())
                .map(Vec::as_slice),
            Some(b"".as_slice())
        );
    }

    #[test]
    fn single_main_handler_with_parameters_runs_through_main_export() {
        let contract = CoreContract::new("ParamMain")
            .with_storage(vec![map("amounts", CoreType::UInt { bits: 128 })])
            .with_handler(Handler {
                name: "main".to_string(),
                by: CallerSpec::Anyone,
                uses: vec![
                    crate::core::Effect::Read("amounts".to_string()),
                    crate::core::Effect::Write("amounts".to_string()),
                ],
                in_state: None,
                next_state: None,
                params: vec![Param {
                    name: "amount".to_string(),
                    ty: CoreType::UInt { bits: 128 },
                }],
                body: vec![
                    bind(0, ExprKind::Param { index: 0 }),
                    Stmt::PutStorage {
                        map: "amounts".to_string(),
                        key: Operand::Lit(Literal::Text("amount".to_string())),
                        value: var(0),
                    },
                    get(1, "amounts", "amount"),
                    Stmt::Emit {
                        event: RESULT_EVENT.to_string(),
                        data: vec![var(1)],
                    },
                ],
                sends: vec![],
            });
        let module = compile_core_contract(&contract).unwrap();
        assert_eq!(module.exports, vec!["main", "memory"]);
        // simulate() passes no arguments, so a parameterized handler traps.
        assert!(simulate(&contract).is_err());
        let result = call(&contract, "main", &[raw_uint(99)]).unwrap();
        assert_eq!(result.output["result"].as_i64(), Some(99));
    }

    #[test]
    fn signed_int_literals_arithmetic_storage_and_events() {
        let int128 = || CoreType::Int { bits: 128 };
        let int_contract = |expr: ExprKind| {
            contract_with(
                vec![map("storage", int128())],
                vec![
                    bind(0, expr),
                    put("storage", "out", var(0)),
                    get(1, "storage", "out"),
                    Stmt::Emit {
                        event: RESULT_EVENT.to_string(),
                        data: vec![var(1)],
                    },
                ],
            )
        };
        let run = |expr: ExprKind| -> Result<(i128, Option<i64>), String> {
            let result = simulate(&int_contract(expr))?;
            let stored = result
                .env_storage
                .get(b"storage\0out".as_slice())
                .ok_or_else(|| "missing stored int".to_string())?;
            if stored.len() != 16 {
                return Err(format!("stored int has {} bytes", stored.len()));
            }
            let value = i128::from_le_bytes(stored.as_slice().try_into().unwrap());
            Ok((value, result.output["result"].as_i64()))
        };
        let lit = |value: i128| Operand::Lit(Literal::Int(value));
        let op = |op, a, b| ExprKind::CheckedBinOp {
            op,
            left: lit(a),
            right: lit(b),
        };
        for (expr, expected) in [
            (
                ExprKind::Const {
                    value: Literal::Int(-5),
                },
                -5,
            ),
            (op(BinaryOp::Add, -5, 7), 2),
            (op(BinaryOp::Sub, 3, 10), -7),
            (op(BinaryOp::Mul, -6, 7), -42),
            (op(BinaryOp::Div, -7, 2), -3),
            (op(BinaryOp::Div, 7, -2), -3),
            (op(BinaryOp::Div, -7, -2), 3),
            (op(BinaryOp::Rem, -7, 2), -1),
            (op(BinaryOp::Rem, 7, -2), 1),
            (
                ExprKind::CheckedBinOp {
                    op: BinaryOp::Add,
                    left: lit(i128::MAX),
                    right: lit(i128::MIN),
                },
                -1,
            ),
            (
                ExprKind::CheckedBinOp {
                    op: BinaryOp::Mul,
                    left: lit(i128::MIN),
                    right: lit(1),
                },
                i128::MIN,
            ),
        ] {
            let (value, result) = run(expr).unwrap();
            assert_eq!(value, expected);
            if let Ok(expected_i64) = i64::try_from(expected) {
                assert_eq!(result, Some(expected_i64));
            }
        }
        for expr in [
            op(BinaryOp::Add, i128::MAX, 1),
            op(BinaryOp::Sub, i128::MIN, 1),
            op(BinaryOp::Mul, i128::MAX, 2),
            op(BinaryOp::Mul, i128::MIN, -1),
            op(BinaryOp::Div, 1, 0),
            op(BinaryOp::Rem, 1, 0),
            op(BinaryOp::Div, i128::MIN, -1),
            op(BinaryOp::Rem, i128::MIN, -1),
        ] {
            assert!(run(expr).is_err(), "expected signed arithmetic trap");
        }
    }

    #[test]
    fn signed_int_params_compare_storage_keys_and_events() {
        let int128 = || CoreType::Int { bits: 128 };
        let compare_contract = |op| {
            let mut compare = named_handler(
                "cmp",
                vec![
                    bind(0, ExprKind::Param { index: 0 }),
                    bind(1, ExprKind::Param { index: 1 }),
                    bind(
                        2,
                        ExprKind::Compare {
                            op,
                            left: var(0),
                            right: var(1),
                        },
                    ),
                    Stmt::Emit {
                        event: RESULT_EVENT.to_string(),
                        data: vec![var(2)],
                    },
                ],
            );
            compare.params = vec![
                Param {
                    name: "a".to_string(),
                    ty: int128(),
                },
                Param {
                    name: "b".to_string(),
                    ty: int128(),
                },
            ];
            CoreContract::new("Cmp").with_handler(compare)
        };
        for (op, a, b, expected) in [
            (super::super::CompareOp::Eq, -1i128, -1i128, true),
            (super::super::CompareOp::Eq, -1, 1, false),
            (super::super::CompareOp::Ne, -1, 1, true),
            (super::super::CompareOp::Lt, -2, 1, true),
            (super::super::CompareOp::Lt, 1, -2, false),
            (super::super::CompareOp::Le, -2, -2, true),
            (super::super::CompareOp::Gt, i128::MAX, i128::MIN, true),
            (super::super::CompareOp::Ge, i128::MAX, i128::MAX, true),
        ] {
            let contract = compare_contract(op);
            let result = call(
                &contract,
                "cmp",
                &[a.to_le_bytes().to_vec(), b.to_le_bytes().to_vec()],
            )
            .unwrap();
            assert_eq!(
                result.output["result"].as_i64(),
                Some(i64::from(expected)),
                "{op:?}({a}, {b})"
            );
        }
        let mixed_order = contract_with(
            vec![],
            vec![bind(
                0,
                ExprKind::Compare {
                    op: super::super::CompareOp::Lt,
                    left: Operand::Lit(Literal::Int(-1)),
                    right: Operand::Lit(Literal::UInt(1)),
                },
            )],
        );
        assert!(simulate(&mixed_order).is_err());
        let mixed_eq = contract_with(
            vec![],
            vec![bind(
                0,
                ExprKind::Compare {
                    op: super::super::CompareOp::Eq,
                    left: Operand::Lit(Literal::Int(1)),
                    right: Operand::Lit(Literal::UInt(1)),
                },
            )],
        );
        let result = simulate(&mixed_eq).unwrap();
        assert_eq!(result.output["result"].as_i64(), Some(0));

        let mut signed = named_handler(
            "signed",
            vec![
                bind(0, ExprKind::Param { index: 0 }),
                Stmt::PutStorage {
                    map: "values".to_string(),
                    key: Operand::Lit(Literal::Text("delta".to_string())),
                    value: var(0),
                },
                Stmt::PutStorage {
                    map: "by_int".to_string(),
                    key: Operand::Lit(Literal::Int(-2)),
                    value: Operand::Lit(Literal::Int(-9)),
                },
                bind(
                    1,
                    ExprKind::StorageGet {
                        map: "by_int".to_string(),
                        key: Operand::Lit(Literal::Int(-2)),
                    },
                ),
                Stmt::PutStorage {
                    map: "values".to_string(),
                    key: Operand::Lit(Literal::Text("read".to_string())),
                    value: var(1),
                },
                Stmt::Emit {
                    event: "Signed".to_string(),
                    data: vec![var(0), var(1)],
                },
                Stmt::Emit {
                    event: RESULT_EVENT.to_string(),
                    data: vec![var(1)],
                },
            ],
        );
        signed.params = vec![Param {
            name: "delta".to_string(),
            ty: int128(),
        }];
        let contract = CoreContract::new("Signed")
            .with_storage(vec![
                map("values", int128()),
                StorageField {
                    name: "by_int".to_string(),
                    ty: CoreType::Map {
                        key: Box::new(int128()),
                        value: Box::new(int128()),
                        max_entries: None,
                    },
                },
            ])
            .with_handler(signed);
        let result = call(&contract, "signed", &[(-42i128).to_le_bytes().to_vec()]).unwrap();
        assert_eq!(result.output["result"].as_i64(), Some(-9));
        assert_eq!(
            result.env_storage.get(b"values\0delta".as_slice()).unwrap(),
            &(-42i128).to_le_bytes()
        );
        assert_eq!(
            result.env_storage.get(b"values\0read".as_slice()).unwrap(),
            &(-9i128).to_le_bytes()
        );
        let mut int_key = b"by_int\0".to_vec();
        int_key.extend_from_slice(&(-2i128).to_le_bytes());
        assert_eq!(
            result.env_storage.get(&int_key).unwrap(),
            &(-9i128).to_le_bytes()
        );
        let mut expected_event = vec![TAG_INT as u8];
        expected_event.extend_from_slice(&(-42i128).to_le_bytes());
        expected_event.push(TAG_INT as u8);
        expected_event.extend_from_slice(&(-9i128).to_le_bytes());
        assert_eq!(
            result.events[0].name,
            format!("0x{}", hex::encode(b"Signed"))
        );
        assert_eq!(event_data(&result, 0), expected_event);

        assert!(call(&contract, "signed", &[vec![0u8; 15]]).is_err());
        let wrong_value = contract_with(
            vec![map("storage", int128())],
            vec![put("storage", "out", Operand::Lit(Literal::UInt(1)))],
        );
        assert!(simulate(&wrong_value).is_err());
        let wrong_amount = contract_with(
            vec![map("storage", CoreType::UInt { bits: 128 })],
            vec![put("storage", "out", Operand::Lit(Literal::Int(-1)))],
        );
        assert!(simulate(&wrong_amount).is_err());
    }

    #[test]
    fn unit_literals_compare_storage_and_events() {
        let contract = CoreContract::new("Unit")
            .with_storage(vec![StorageField {
                name: "marks".to_string(),
                ty: CoreType::Map {
                    key: Box::new(CoreType::Text),
                    value: Box::new(CoreType::Unit),
                    max_entries: None,
                },
            }])
            .with_handler(handler(vec![
                constant(0, Literal::Unit),
                put("marks", "here", var(0)),
                get(1, "marks", "here"),
                constant(2, Literal::Unit),
                bind(
                    3,
                    ExprKind::Compare {
                        op: super::super::CompareOp::Eq,
                        left: var(1),
                        right: var(2),
                    },
                ),
                bind(
                    4,
                    ExprKind::Compare {
                        op: super::super::CompareOp::Eq,
                        left: var(1),
                        right: Operand::Lit(Literal::Bool(false)),
                    },
                ),
                Stmt::Emit {
                    event: "Marked".to_string(),
                    data: vec![var(1)],
                },
                Stmt::Emit {
                    event: RESULT_EVENT.to_string(),
                    data: vec![var(3)],
                },
            ]));
        let result = simulate(&contract).unwrap();
        assert_eq!(result.output["result"].as_i64(), Some(1));
        assert_eq!(
            result
                .env_storage
                .get(b"marks\0here".as_slice())
                .map(Vec::as_slice),
            Some(b"".as_slice())
        );
        assert_eq!(
            result.events[0].name,
            format!("0x{}", hex::encode(b"Marked"))
        );
        assert_eq!(event_data(&result, 0), vec![TAG_UNIT as u8]);

        let ordered = contract_with(
            vec![],
            vec![bind(
                0,
                ExprKind::Compare {
                    op: super::super::CompareOp::Lt,
                    left: Operand::Lit(Literal::Unit),
                    right: Operand::Lit(Literal::Unit),
                },
            )],
        );
        assert!(simulate(&ordered).is_err());
        let wrong_type = contract_with(
            vec![map("storage", CoreType::Text)],
            vec![put("storage", "k", Operand::Lit(Literal::Unit))],
        );
        assert!(simulate(&wrong_type).is_err());
    }

    #[test]
    fn bounded_maps_enforce_capacity_across_puts_updates_and_takes() {
        let contract = CoreContract::new("BoundedWasm")
            .with_storage(vec![
                bounded_map("amounts", CoreType::UInt { bits: 128 }, 2),
                bounded_map("labels", CoreType::Text, 1),
            ])
            .with_handler(named_handler(
                "seed",
                vec![
                    constant(0, Literal::UInt(1)),
                    put("amounts", "k1", var(0)),
                    constant(1, Literal::UInt(2)),
                    put("amounts", "k2", var(1)),
                    constant(2, Literal::Text(String::new())),
                    put("labels", "x", var(2)),
                ],
            ))
            .with_handler(named_handler(
                "overflow_amount",
                vec![constant(0, Literal::UInt(3)), put("amounts", "k3", var(0))],
            ))
            .with_handler(named_handler(
                "overflow_label",
                vec![
                    constant(0, Literal::Text("second".to_string())),
                    put("labels", "y", var(0)),
                ],
            ))
            .with_handler(named_handler(
                "update_existing",
                vec![
                    constant(0, Literal::UInt(4)),
                    put("amounts", "k1", var(0)),
                    constant(1, Literal::UInt(7)),
                    put("amounts", "k1", var(1)),
                    constant(2, Literal::Text("updated".to_string())),
                    put("labels", "x", var(2)),
                ],
            ))
            .with_handler(named_handler(
                "take_k1",
                vec![
                    Stmt::Bind {
                        result: ValueId(0),
                        linear: true,
                        expr: ExprKind::StorageTake {
                            map: "amounts".to_string(),
                            key: Operand::Lit(Literal::Text("k1".to_string())),
                            amount: Operand::Lit(Literal::UInt(12)),
                        },
                    },
                    Stmt::Emit {
                        event: "Taken".to_string(),
                        data: vec![var(0)],
                    },
                ],
            ))
            .with_handler(named_handler(
                "take_missing_zero",
                vec![Stmt::Bind {
                    result: ValueId(0),
                    linear: true,
                    expr: ExprKind::StorageTake {
                        map: "amounts".to_string(),
                        key: Operand::Lit(Literal::Text("missing".to_string())),
                        amount: Operand::Lit(Literal::UInt(0)),
                    },
                }],
            ))
            .with_handler(named_handler(
                "insert_k3_after_take",
                vec![constant(0, Literal::UInt(3)), put("amounts", "k3", var(0))],
            ));

        let empty = BTreeMap::new();
        let seeded = call_with_storage(&contract, "seed", &[], &empty).unwrap();
        assert_eq!(map_count(&seeded.env_storage, "amounts"), 2);
        assert_eq!(map_count(&seeded.env_storage, "labels"), 1);
        assert!(
            seeded
                .env_storage
                .contains_key(&map_present_key("amounts", "k1")),
            "missing expected marker; stored keys: {:?}",
            seeded
                .env_storage
                .keys()
                .map(|key| String::from_utf8_lossy(key))
                .collect::<Vec<_>>()
        );
        assert!(seeded
            .env_storage
            .contains_key(&map_present_key("amounts", "k2")));
        // An empty scalar value still occupies a bounded-map entry.
        assert_eq!(
            seeded
                .env_storage
                .get(b"labels\0x".as_slice())
                .unwrap()
                .len(),
            0
        );
        assert!(seeded
            .env_storage
            .contains_key(&map_present_key("labels", "x")));

        // A new key at capacity fails closed; existing keys remain updatable.
        assert!(call_with_storage(&contract, "overflow_amount", &[], &seeded.env_storage).is_err());
        assert!(call_with_storage(&contract, "overflow_label", &[], &seeded.env_storage).is_err());
        let updated =
            call_with_storage(&contract, "update_existing", &[], &seeded.env_storage).unwrap();
        assert_eq!(map_count(&updated.env_storage, "amounts"), 2);
        assert_eq!(map_count(&updated.env_storage, "labels"), 1);
        let amount = updated
            .env_storage
            .get(b"amounts\0k1".as_slice())
            .expect("updated amount");
        assert_eq!(
            u128::from_le_bytes(amount.as_slice().try_into().unwrap()),
            12
        );
        assert_eq!(
            updated.env_storage.get(b"labels\0x".as_slice()).unwrap(),
            b"updated"
        );

        let taken = call_with_storage(&contract, "take_k1", &[], &updated.env_storage).unwrap();
        assert_eq!(taken.events.len(), 1);
        let payload = event_data(&taken, 0);
        assert_eq!(payload[0], TAG_UINT as u8);
        assert_eq!(u128::from_le_bytes(payload[1..17].try_into().unwrap()), 12);
        assert!(!taken.env_storage.contains_key(b"amounts\0k1".as_slice()));
        assert!(!taken
            .env_storage
            .contains_key(&map_present_key("amounts", "k1")));
        assert_eq!(map_count(&taken.env_storage, "amounts"), 1);

        // Taking zero from a missing key must not decrement the count or
        // remove another entry; freeing a key makes room again.
        let unchanged =
            call_with_storage(&contract, "take_missing_zero", &[], &taken.env_storage).unwrap();
        assert_eq!(unchanged.env_storage, taken.env_storage);
        let refilled = call_with_storage(
            &contract,
            "insert_k3_after_take",
            &[],
            &unchanged.env_storage,
        )
        .unwrap();
        assert_eq!(map_count(&refilled.env_storage, "amounts"), 2);
        assert!(refilled
            .env_storage
            .contains_key(&map_present_key("amounts", "k3")));
        let amount = refilled
            .env_storage
            .get(b"amounts\0k3".as_slice())
            .expect("inserted amount");
        assert_eq!(
            u128::from_le_bytes(amount.as_slice().try_into().unwrap()),
            3
        );
    }

    #[test]
    fn bounded_zero_entries_count_until_taken_and_zero_capacity_refuses_inserts() {
        let contract = CoreContract::new("BoundedZero")
            .with_storage(vec![
                bounded_map("amounts", CoreType::UInt { bits: 128 }, 1),
                bounded_map("never", CoreType::Text, 0),
            ])
            .with_handler(named_handler(
                "put_zero",
                vec![constant(0, Literal::UInt(0)), put("amounts", "k", var(0))],
            ))
            .with_handler(named_handler(
                "take_zero",
                vec![Stmt::Bind {
                    result: ValueId(0),
                    linear: true,
                    expr: ExprKind::StorageTake {
                        map: "amounts".to_string(),
                        key: Operand::Lit(Literal::Text("k".to_string())),
                        amount: Operand::Lit(Literal::UInt(0)),
                    },
                }],
            ))
            .with_handler(named_handler(
                "put_other",
                vec![
                    constant(0, Literal::UInt(9)),
                    put("amounts", "other", var(0)),
                ],
            ))
            .with_handler(named_handler(
                "put_never",
                vec![
                    constant(0, Literal::Text("x".to_string())),
                    put("never", "x", var(0)),
                ],
            ));

        let empty = BTreeMap::new();
        assert!(call_with_storage(&contract, "put_never", &[], &empty).is_err());
        // `put(k, 0)` still inserts an entry in the reference interpreter, so
        // it fills this one-entry map until a zero take removes it.
        let zero = call_with_storage(&contract, "put_zero", &[], &empty).unwrap();
        assert_eq!(map_count(&zero.env_storage, "amounts"), 1);
        assert_eq!(
            zero.env_storage.get(b"amounts\0k".as_slice()).unwrap(),
            &[0u8; 16]
        );
        assert!(call_with_storage(&contract, "put_other", &[], &zero.env_storage).is_err());
        let removed = call_with_storage(&contract, "take_zero", &[], &zero.env_storage).unwrap();
        assert!(!removed.env_storage.contains_key(b"amounts\0k".as_slice()));
        assert!(!removed
            .env_storage
            .contains_key(&map_present_key("amounts", "k")));
        assert_eq!(map_count(&removed.env_storage, "amounts"), 0);
        let room = call_with_storage(&contract, "put_other", &[], &removed.env_storage).unwrap();
        assert_eq!(map_count(&room.env_storage, "amounts"), 1);
        let other = room.env_storage.get(b"amounts\0other".as_slice()).unwrap();
        assert_eq!(u128::from_le_bytes(other.as_slice().try_into().unwrap()), 9);

        // Declaring a bounded map without touching it must not emit dangling
        // helper references or require storage imports.
        let unused = CoreContract::new("UnusedBounded")
            .with_storage(vec![bounded_map("m", CoreType::Text, 4)])
            .with_handler(handler(vec![]));
        let unused_module = compile_core_contract(&unused).unwrap();
        assert!(
            unused_module.imports.is_empty(),
            "{:?}",
            unused_module.imports
        );
    }

    #[test]
    fn unsupported_coreir_forms_are_refused_with_reasons() {
        let base = || CoreContract::new("Test").with_handler(handler(vec![]));

        let empty = CoreContract::new("Test");
        assert!(compile_core_contract(&empty)
            .unwrap_err()
            .contains("at least one handler"));

        let mut duplicate = base();
        duplicate.handlers.push(handler(vec![]));
        assert!(compile_core_contract(&duplicate)
            .unwrap_err()
            .contains("duplicate handler name"));

        let reserved = CoreContract::new("Test").with_handler(named_handler("memory", vec![]));
        assert!(compile_core_contract(&reserved)
            .unwrap_err()
            .contains("named `memory`"));

        let mut bad_param = base();
        bad_param.handlers[0].params.push(Param {
            name: "price".to_string(),
            ty: CoreType::Decimal { digits: 18 },
        });
        assert!(compile_core_contract(&bad_param)
            .unwrap_err()
            .contains("does not support handler parameter type"));

        let mut undeclared = base();
        undeclared.handlers[0].by = CallerSpec::Role("Owner".to_string());
        assert!(compile_core_contract(&undeclared)
            .unwrap_err()
            .contains("undeclared role `Owner`"));

        let mut sending = base();
        sending.handlers[0].sends.push(SendMessage {
            args: vec![],
            route: "ping".to_string(),
            recipient: Operand::Lit(Literal::Text("0xabc".to_string())),
            value: Some(AssetTransfer {
                asset: "Coin".to_string(),
                amount: Operand::Lit(Literal::UInt(1)),
            }),
        });
        assert!(compile_core_contract(&sending)
            .unwrap_err()
            .contains("can only send the chain's `Native` asset"));

        let mint = contract_with(
            vec![],
            vec![bind(
                0,
                ExprKind::AssetMint {
                    asset: "Coin".to_string(),
                    cap: "Minter".to_string(),
                    amount: Operand::Lit(Literal::UInt(1)),
                },
            )],
        );
        assert!(compile_core_contract(&mint)
            .unwrap_err()
            .contains("undeclared asset `Coin`"));

        // Payment reads the BaaLS call value (zero in local simulation).
        let payment = contract_with(
            vec![],
            vec![
                bind(0, ExprKind::Payment),
                Stmt::Emit {
                    event: RESULT_EVENT.to_string(),
                    data: vec![var(0)],
                },
            ],
        );
        let module = compile_core_contract(&payment).unwrap();
        assert!(module
            .imports
            .contains(&"env.baals_get_call_value".to_string()));
        let mut zero = vec![TAG_UINT as u8];
        zero.extend_from_slice(&0u128.to_le_bytes());
        assert_eq!(event_data(&simulate(&payment).unwrap(), 0), zero);

        let burn = CoreContract::new("Test")
            .with_assets(vec![AssetDecl {
                name: "Coin".to_string(),
                kind: AssetKind::Coin,
            }])
            .with_roles(&["Minter"])
            .with_handler(named_handler(
                "burn",
                vec![bind(
                    0,
                    ExprKind::AssetBurn {
                        asset: "Coin".to_string(),
                        cap: "Minter".to_string(),
                        value: Operand::Lit(Literal::UInt(1)),
                    },
                )],
            ));
        assert!(compile_core_contract(&burn)
            .unwrap_err()
            .contains("needs capability Cap<Minter>"));

        let unsupported_key = CoreContract::new("Test")
            .with_storage(vec![StorageField {
                name: "storage".to_string(),
                ty: CoreType::Map {
                    key: Box::new(CoreType::Decimal { digits: 18 }),
                    value: Box::new(CoreType::UInt { bits: 128 }),
                    max_entries: None,
                },
            }])
            .with_handler(handler(vec![]));
        assert!(compile_core_contract(&unsupported_key)
            .unwrap_err()
            .contains("does not support storage key type"));

        let scalar = CoreContract::new("Test")
            .with_storage(vec![StorageField {
                name: "storage".to_string(),
                ty: CoreType::Bool,
            }])
            .with_handler(handler(vec![]));
        assert!(compile_core_contract(&scalar)
            .unwrap_err()
            .contains("only supports Map storage fields"));

        let decimal_map = contract_with(
            vec![map("storage", CoreType::Decimal { digits: 18 })],
            vec![],
        );
        assert!(compile_core_contract(&decimal_map)
            .unwrap_err()
            .contains("does not support storage value type"));

        let undeclared = contract_with(
            vec![],
            vec![put("missing", "k", Operand::Lit(Literal::UInt(1)))],
        );
        assert!(compile_core_contract(&undeclared)
            .unwrap_err()
            .contains("undeclared storage map"));
    }
}
