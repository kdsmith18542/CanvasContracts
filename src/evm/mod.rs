//! Conservative CoreIR to Solidity prototype for EVM.
//!
//! This is intentionally a narrow first slice: arithmetic (`uint128`/`int128`),
//! boolean logic, comparisons, parameters, `CallerAddress`, block height/time,
//! unbounded typed storage maps, `StorageTake` on amount maps, `Emit`, `Revert`
//! and run-time `If`. Unsupported CoreIR forms are refused with a reason rather
//! than translated approximately. The generated source targets Solidity
//! `0.8.30` and is compiled with `solc` in the integration tests.

use crate::artifact::hash::canonical_graph_hash;
use crate::compiler::Compiler;
use crate::config::Config;
use crate::core::{
    graph_lowering::{lower_graph, RESULT_EVENT},
    BinaryOp, CallerSpec, CompareOp, CoreContract, CoreType, Effect, ExprKind, Handler, Literal,
    Operand, Stmt, ValueId,
};
use crate::error::{CanvasError, CanvasResult};
use crate::types::VisualGraph;
use std::collections::{BTreeMap, BTreeSet};

mod artifact;
pub use artifact::{
    package_evm_artifact, prepare_evm_artifact, read_evm_artifact_manifest, verify_evm_artifact,
    write_evm_artifact, EvmArtifactInput, EvmArtifactManifest, EvmArtifactVerifyReport,
    PreparedEvmArtifact, EVM_ARTIFACT_CORE_CBOR_FILE, EVM_ARTIFACT_CORE_JSON_FILE,
    EVM_ARTIFACT_MANIFEST_FILE, EVM_ARTIFACT_NOTES, EVM_ARTIFACT_SCHEMA, EVM_ARTIFACT_SOURCE_FILE,
    EVM_ARTIFACT_VERIFY_SCHEMA,
};

mod build;
pub use build::{
    build_evm_artifact, default_evm_solc_script, evm_build_manifest_sha256,
    evm_build_signing_payload, read_evm_build_manifest, sign_evm_build, verify_evm_build,
    verify_evm_build_signatures, verify_evm_build_with_trust, EvmBuildManifest,
    EvmBuildSignatureFile, EvmBuildVerifyReport, EvmCompilerSettings, EvmSolcCompiler,
    EvmSolcOutput, EvmSolidityCompiler, EVM_BUILD_ABI_FILE, EVM_BUILD_BYTECODE_FILE,
    EVM_BUILD_EVM_VERSION, EVM_BUILD_MANIFEST_FILE, EVM_BUILD_NOTES, EVM_BUILD_OPTIMIZER_RUNS,
    EVM_BUILD_REPORT_SCHEMA, EVM_BUILD_RUNTIME_BYTECODE_FILE, EVM_BUILD_SCHEMA, EVM_BUILD_SIG_FILE,
    EVM_BUILD_SIG_SCHEMA, EVM_BUILD_VERIFY_SCHEMA, EVM_NODE_ENV, EVM_SOLC_SCRIPT_ENV,
    EVM_SOLC_VERSION_PREFIX,
};

mod plan;
pub use plan::{
    default_evm_harness_script, plan_evm_deployment, EvmDeploymentPlan, EVM_HARNESS_SCRIPT_ENV,
    EVM_PLAN_DEFAULT_DEPLOYER, EVM_PLAN_HARDFORK, EVM_PLAN_NETWORK, EVM_PLAN_NOTES,
    EVM_PLAN_SCHEMA,
};

mod deploy;
pub use deploy::{
    default_evm_tx_script, deploy_evm_artifact, parse_wei_amount, EvmDeployOptions,
    EvmDeploymentReceipt, EvmDeploymentReport, EVM_DEPLOY_DEFAULT_CONFIRMATIONS,
    EVM_DEPLOY_DEFAULT_TIMEOUT_SECS, EVM_DEPLOY_MAX_CHAIN_ID, EVM_DEPLOY_NOTES,
    EVM_DEPLOY_PRIVATE_KEY_ENV, EVM_DEPLOY_RECEIPT_FILE, EVM_DEPLOY_RECEIPT_POLL_MS,
    EVM_DEPLOY_RECEIPT_SCHEMA, EVM_DEPLOY_REPORT_SCHEMA, EVM_DEPLOY_RPC_URL_ENV,
    EVM_DEPLOY_TX_SCRIPT_ENV,
};

mod receipt;
pub use receipt::{
    evm_deployment_receipt_sha256, evm_deployment_receipt_signing_payload,
    sign_evm_deployment_receipt, verify_evm_deployment_receipt,
    verify_evm_deployment_receipt_signatures, EvmDeploymentReceiptSignatureFile,
    EvmReceiptRpcCheck, EvmReceiptVerifyOptions, EvmReceiptVerifyReport, EVM_RECEIPT_SIG_FILE,
    EVM_RECEIPT_SIG_SCHEMA, EVM_RECEIPT_VERIFY_NOTES, EVM_RECEIPT_VERIFY_SCHEMA,
};

/// Schema identifier recorded by callers that emit EVM backend results.
pub const EVM_BACKEND_SCHEMA: &str = "canvas.evm-solidity.v1";
/// Pinned Solidity language/compiler compatibility for generated source.
pub const SOLIDITY_PRAGMA: &str = "^0.8.30";
/// Domain prefix used to map CoreIR `by actor` names onto AccessControl roles.
pub const ACTOR_ROLE_PREFIX: &str = "canvas.actor:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvmCompilation {
    pub schema_version: String,
    pub contract_name: String,
    pub source: String,
}

/// Result of validating/lowering a visual graph and generating prototype Solidity.
#[derive(Debug, Clone)]
pub struct EvmGraphCompilation {
    pub core: CoreContract,
    pub compiled: EvmCompilation,
    pub graph_hash: String,
    pub core_ir_hash: String,
    pub lowering_notes: Vec<String>,
}

/// Validate a visual graph, lower it to CoreIR and generate Solidity source.
///
/// This is the shared graph-input path used by the CLI and desktop EVM preview:
/// validation failures report all graph errors, lowering/backend refusals keep
/// their reasons, and the returned hashes bind the exact graph/CoreIR inputs.
pub fn compile_graph_to_solidity(
    graph: &VisualGraph,
    config: &Config,
) -> CanvasResult<EvmGraphCompilation> {
    let compiler = Compiler::new(config)?;
    let validation = compiler.validator()?.validate(graph)?;
    if !validation.is_valid {
        return Err(CanvasError::Validation(format!(
            "Graph validation failed with {} error(s): {}",
            validation.errors.len(),
            validation.errors.join("; ")
        )));
    }
    let graph_hash = canonical_graph_hash(graph)?;
    let lowered = lower_graph(graph)
        .map_err(|error| CanvasError::Validation(format!("Graph lowering failed: {error}")))?;
    let core_ir_hash = lowered
        .contract
        .core_ir_hash()
        .map_err(|error| CanvasError::Validation(format!("CoreIR hashing failed: {error}")))?;
    let compiled = compile_core_to_solidity(&lowered.contract)?;
    Ok(EvmGraphCompilation {
        core: lowered.contract,
        compiled,
        graph_hash,
        core_ir_hash,
        lowering_notes: lowered.notes,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SolType {
    Uint128,
    Int128,
    Bool,
    Address,
    String,
    Bytes,
    Unit,
}

impl SolType {
    fn base(self) -> &'static str {
        match self {
            SolType::Uint128 => "uint128",
            SolType::Int128 => "int128",
            SolType::Bool => "bool",
            SolType::Address => "address",
            SolType::String => "string",
            SolType::Bytes => "bytes",
            SolType::Unit => "uint8",
        }
    }

    fn variable(self) -> String {
        match self {
            SolType::String | SolType::Bytes => format!("{} memory", self.base()),
            _ => self.base().to_string(),
        }
    }
}

fn reject<T>(message: impl Into<String>) -> CanvasResult<T> {
    Err(CanvasError::Validation(format!(
        "EVM Solidity back end: {}",
        message.into()
    )))
}

fn solidity_type(ty: &CoreType) -> CanvasResult<SolType> {
    match ty {
        CoreType::UInt { bits: 128 } => Ok(SolType::Uint128),
        CoreType::Int { bits: 128 } => Ok(SolType::Int128),
        CoreType::Bool => Ok(SolType::Bool),
        CoreType::Address { .. } => Ok(SolType::Address),
        CoreType::Text => Ok(SolType::String),
        CoreType::Bytes => Ok(SolType::Bytes),
        CoreType::Unit => Ok(SolType::Unit),
        CoreType::Asset(_) => Ok(SolType::Uint128),
        other => reject(format!(
            "does not support type {} in the current prototype",
            type_label(other)
        )),
    }
}

fn type_label(ty: &CoreType) -> String {
    match ty {
        CoreType::Unit => "unit".to_string(),
        CoreType::Bool => "bool".to_string(),
        CoreType::UInt { bits } => format!("u{bits}"),
        CoreType::Int { bits } => format!("i{bits}"),
        CoreType::Decimal { digits } => format!("Decimal<{digits}>"),
        CoreType::Bytes => "bytes".to_string(),
        CoreType::Text => "text".to_string(),
        CoreType::Address { chain: Some(chain) } => format!("Address@{chain}"),
        CoreType::Address { chain: None } => "Address".to_string(),
        CoreType::Asset(name) => format!("asset {name}"),
        CoreType::Vault(inner) => format!("Vault<{}>", type_label(inner)),
        CoreType::Cap(role) => format!("Cap<{role}>"),
        CoreType::Map { .. } => "Map".to_string(),
        CoreType::BoundedVec { .. } => "BoundedVec".to_string(),
        CoreType::Option(inner) => format!("Option<{}>", type_label(inner)),
        CoreType::Result(ok, err) => {
            format!("Result<{}, {}>", type_label(ok), type_label(err))
        }
    }
}

fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(first) if first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn is_solidity_reserved(name: &str) -> bool {
    matches!(
        name,
        "abstract"
            | "anonymous"
            | "as"
            | "assembly"
            | "break"
            | "calldata"
            | "catch"
            | "constant"
            | "constructor"
            | "continue"
            | "contract"
            | "delete"
            | "do"
            | "else"
            | "emit"
            | "enum"
            | "event"
            | "external"
            | "fallback"
            | "false"
            | "for"
            | "function"
            | "if"
            | "immutable"
            | "import"
            | "indexed"
            | "interface"
            | "internal"
            | "is"
            | "library"
            | "mapping"
            | "memory"
            | "modifier"
            | "new"
            | "override"
            | "payable"
            | "pragma"
            | "private"
            | "public"
            | "pure"
            | "receive"
            | "return"
            | "returns"
            | "revert"
            | "storage"
            | "struct"
            | "true"
            | "try"
            | "type"
            | "unchecked"
            | "using"
            | "view"
            | "virtual"
            | "while"
    )
}

fn check_identifier(name: &str, what: &str) -> CanvasResult<()> {
    if !is_identifier(name) || is_solidity_reserved(name) {
        return reject(format!(
            "{what} `{name}` is not a usable Solidity identifier; rename it before EVM compilation"
        ));
    }
    Ok(())
}

fn contract_identifier(name: &str) -> String {
    let mut identifier = String::from("Canvas");
    let mut previous_underscore = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            identifier.push(ch);
            previous_underscore = false;
        } else if !previous_underscore {
            identifier.push('_');
            previous_underscore = true;
        }
    }
    while identifier.ends_with('_') {
        identifier.pop();
    }
    if identifier.len() == "Canvas".len() {
        identifier.push_str("Contract");
    }
    identifier
}

fn sol_string_literal(text: &str) -> String {
    let mut literal = String::from("\"");
    for byte in text.as_bytes() {
        match byte {
            b'\\' => literal.push_str("\\\\"),
            b'"' => literal.push_str("\\\""),
            b'\n' => literal.push_str("\\n"),
            b'\r' => literal.push_str("\\r"),
            b'\t' => literal.push_str("\\t"),
            0x20..=0x7e => literal.push(*byte as char),
            other => literal.push_str(&format!("\\x{other:02x}")),
        }
    }
    literal.push('"');
    literal
}

#[derive(Clone)]
struct MapInfo {
    name: String,
    key: SolType,
    value: SolType,
    amount: bool,
    max_entries: Option<u32>,
    presence: Option<String>,
    count: Option<String>,
}

struct HandlerContext<'a> {
    handler: &'a Handler,
    value_types: BTreeMap<ValueId, SolType>,
    maps: &'a BTreeMap<String, MapInfo>,
    typestate: &'a TypestateInfo,
    declared_assets: &'a BTreeSet<String>,
}

struct TypestateInfo {
    ids: BTreeMap<String, usize>,
    initial: usize,
}

impl TypestateInfo {
    fn from_contract(contract: &CoreContract) -> CanvasResult<Self> {
        let mut ids = BTreeMap::new();
        for (index, state) in contract.states.iter().enumerate() {
            if ids.insert(state.clone(), index).is_some() {
                return reject(format!("duplicate state name `{state}`"));
            }
        }
        let initial = match &contract.initial_state {
            Some(state) => *ids.get(state).ok_or_else(|| {
                CanvasError::Validation(format!(
                    "EVM Solidity back end: initial_state references undeclared state `{state}`"
                ))
            })?,
            None => 0,
        };
        Ok(Self { ids, initial })
    }

    fn id_for(&self, state: &str, context: &str) -> CanvasResult<usize> {
        self.ids.get(state).copied().ok_or_else(|| {
            CanvasError::Validation(format!(
                "EVM Solidity back end: {context} references undeclared state `{state}`"
            ))
        })
    }
}

impl HandlerContext<'_> {
    fn param_type(&self, index: u32) -> CanvasResult<SolType> {
        self.handler
            .params
            .get(index as usize)
            .map(|param| solidity_type(&param.ty))
            .unwrap_or_else(|| reject(format!("parameter index {index} is out of range")))
    }

    fn operand(&self, operand: &Operand) -> CanvasResult<(String, SolType)> {
        match operand {
            Operand::Var(id) => {
                let ty = self.value_types.get(id).copied().ok_or_else(|| {
                    CanvasError::Validation(format!(
                        "EVM Solidity back end: value v{} is used before it is bound",
                        id.0
                    ))
                })?;
                Ok((format!("v{}", id.0), ty))
            }
            Operand::Param(index) => Ok((format!("p{index}"), self.param_type(*index)?)),
            Operand::Lit(literal) => literal_code(literal),
        }
    }
}

fn literal_code(literal: &Literal) -> CanvasResult<(String, SolType)> {
    match literal {
        Literal::UInt(value) => Ok((format!("uint128({value})"), SolType::Uint128)),
        Literal::Int(value) => Ok((format!("int128({value})"), SolType::Int128)),
        Literal::Bool(value) => Ok((value.to_string(), SolType::Bool)),
        Literal::Text(value) => Ok((sol_string_literal(value), SolType::String)),
        Literal::Bytes(value) => Ok((format!("hex\"{}\"", hex::encode(value)), SolType::Bytes)),
        Literal::Unit => Ok(("uint8(0)".to_string(), SolType::Unit)),
    }
}

fn map_info(field: &crate::core::StorageField) -> CanvasResult<MapInfo> {
    let CoreType::Map {
        key,
        value,
        max_entries,
    } = &field.ty
    else {
        return reject(format!(
            "storage field `{}` is not a Map; only map storage is supported",
            field.name
        ));
    };
    if !is_identifier(&field.name) {
        return reject(format!(
            "storage map `{}` is not a usable Solidity identifier suffix",
            field.name
        ));
    }
    let key = solidity_type(key).map_err(|error| {
        CanvasError::Validation(format!("storage map `{}` key: {error}", field.name))
    })?;
    let amount = matches!(**value, CoreType::UInt { .. } | CoreType::Asset(_));
    let value = solidity_type(value).map_err(|error| {
        CanvasError::Validation(format!("storage map `{}` value: {error}", field.name))
    })?;
    let name = format!("s_{}", field.name);
    let (presence, count) = if max_entries.is_some() {
        (
            Some(format!("_canvasPresent_{name}")),
            Some(format!("_canvasCount_{name}")),
        )
    } else {
        (None, None)
    };
    Ok(MapInfo {
        name,
        key,
        value,
        amount,
        max_entries: *max_entries,
        presence,
        count,
    })
}

fn binary_symbol(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Add => "+",
        BinaryOp::Sub => "-",
        BinaryOp::Mul => "*",
        BinaryOp::Div => "/",
        BinaryOp::Rem => "%",
    }
}

fn compare_symbol(op: CompareOp) -> &'static str {
    match op {
        CompareOp::Eq => "==",
        CompareOp::Ne => "!=",
        CompareOp::Lt => "<",
        CompareOp::Le => "<=",
        CompareOp::Gt => ">",
        CompareOp::Ge => ">=",
    }
}

struct Generator {
    events: BTreeMap<String, Vec<SolType>>,
    /// Result types read through `ContractView` (selects the helpers).
    views: BTreeSet<SolType>,
}

impl Generator {
    fn new() -> Self {
        Self {
            events: BTreeMap::new(),
            views: BTreeSet::new(),
        }
    }

    fn expression(
        &mut self,
        ctx: &HandlerContext<'_>,
        expr: &ExprKind,
    ) -> CanvasResult<(String, SolType)> {
        match expr {
            ExprKind::Const { value } => literal_code(value),
            ExprKind::Param { index } => Ok((format!("p{index}"), ctx.param_type(*index)?)),
            ExprKind::CallerAddress => Ok(("msg.sender".to_string(), SolType::Address)),
            ExprKind::ContractId => Ok(("address(this)".to_string(), SolType::Address)),
            ExprKind::BlockHeight => Ok(("_toU128(block.number)".to_string(), SolType::Uint128)),
            ExprKind::Now => Ok(("_toU128(block.timestamp)".to_string(), SolType::Uint128)),
            ExprKind::Payment => Ok(("_toU128(msg.value)".to_string(), SolType::Uint128)),
            ExprKind::CheckedBinOp { op, left, right } => {
                let (left_code, left_ty) = ctx.operand(left)?;
                let (right_code, right_ty) = ctx.operand(right)?;
                if left_ty != right_ty || !matches!(left_ty, SolType::Uint128 | SolType::Int128) {
                    return reject(format!(
                        "checked arithmetic requires matching uint128 or int128 operands, found {} and {}",
                        left_ty.base(),
                        right_ty.base()
                    ));
                }
                Ok((
                    format!("({left_code} {} {right_code})", binary_symbol(*op)),
                    left_ty,
                ))
            }
            ExprKind::Compare { op, left, right } => {
                let (left_code, left_ty) = ctx.operand(left)?;
                let (right_code, right_ty) = ctx.operand(right)?;
                if left_ty != right_ty {
                    return reject(format!(
                        "comparison operands have different Solidity types {} and {}",
                        left_ty.base(),
                        right_ty.base()
                    ));
                }
                if matches!(left_ty, SolType::String | SolType::Bytes) {
                    if !matches!(op, CompareOp::Eq | CompareOp::Ne) {
                        return reject(
                            "ordering comparisons on text/bytes are not supported by Solidity",
                        );
                    }
                    let eq = format!(
                        "(keccak256(abi.encodePacked({left_code})) == keccak256(abi.encodePacked({right_code})))"
                    );
                    let code = if matches!(op, CompareOp::Eq) {
                        eq
                    } else {
                        format!("(!{eq})")
                    };
                    return Ok((code, SolType::Bool));
                }
                if matches!(left_ty, SolType::Bool | SolType::Unit)
                    && !matches!(op, CompareOp::Eq | CompareOp::Ne)
                {
                    return reject(format!(
                        "ordering comparisons on {} are not supported by Solidity",
                        left_ty.base()
                    ));
                }
                Ok((
                    format!("({left_code} {} {right_code})", compare_symbol(*op)),
                    SolType::Bool,
                ))
            }
            ExprKind::And { left, right } => {
                let (left_code, left_ty) = ctx.operand(left)?;
                let (right_code, right_ty) = ctx.operand(right)?;
                if left_ty != SolType::Bool || right_ty != SolType::Bool {
                    return reject("logical And requires bool operands");
                }
                Ok((format!("({left_code} && {right_code})"), SolType::Bool))
            }
            ExprKind::Or { left, right } => {
                let (left_code, left_ty) = ctx.operand(left)?;
                let (right_code, right_ty) = ctx.operand(right)?;
                if left_ty != SolType::Bool || right_ty != SolType::Bool {
                    return reject("logical Or requires bool operands");
                }
                Ok((format!("({left_code} || {right_code})"), SolType::Bool))
            }
            ExprKind::Not { operand } => {
                let (code, ty) = ctx.operand(operand)?;
                if ty != SolType::Bool {
                    return reject("logical Not requires a bool operand");
                }
                Ok((format!("(!{code})"), SolType::Bool))
            }
            ExprKind::HashSha256 { input } => {
                let (input_code, input_ty) = ctx.operand(input)?;
                let data = match input_ty {
                    SolType::String => format!("abi.encodePacked({input_code})"),
                    SolType::Bytes => input_code,
                    other => {
                        return reject(format!(
                            "HashSha256 accepts text or bytes input, found {} (address-to-hex text conversion is not generated)",
                            other.base()
                        ))
                    }
                };
                Ok((format!("_canvasSha256({data})"), SolType::Bytes))
            }
            ExprKind::VerifySignature { .. } => reject(
                "ExprKind::VerifySignature is not supported yet (Ed25519 has no EVM precompile)",
            ),
            ExprKind::ChronoQuery { .. } => reject(
                "ExprKind::ChronoQuery (ChronoNode proofs and JSON reads) needs the BaaLS host functions; the EVM has no equivalent",
            ),
            ExprKind::ContractView {
                contract,
                method,
                args,
                returns,
            } => {
                let returns = view_return_type(returns)?;
                let (target, target_ty) = ctx.operand(contract)?;
                if target_ty != SolType::Address {
                    return reject(format!(
                        "ContractView target must be address-typed, found {}",
                        target_ty.base()
                    ));
                }
                check_identifier(method, "view method")?;
                let mut codes = Vec::with_capacity(args.len());
                let mut types = Vec::with_capacity(args.len());
                for arg in args {
                    let (code, ty) = ctx.operand(arg)?;
                    if ty == SolType::Unit {
                        return reject("ContractView arguments cannot be unit");
                    }
                    codes.push(code);
                    types.push(ty.base());
                }
                let selector = format!(
                    "bytes4(keccak256({}))",
                    sol_string_literal(&format!("{method}({})", types.join(",")))
                );
                let call_data = if codes.is_empty() {
                    format!("abi.encodeWithSelector({selector})")
                } else {
                    format!("abi.encodeWithSelector({selector}, {})", codes.join(", "))
                };
                self.views.insert(returns);
                Ok((
                    format!("{}({target}, {call_data})", view_helper(returns)),
                    returns,
                ))
            }
            ExprKind::StorageGet { map, key } => {
                let info = ctx.maps.get(map).ok_or_else(|| {
                    CanvasError::Validation(format!(
                        "EVM Solidity back end: StorageGet targets undeclared map `{map}`"
                    ))
                })?;
                let (key_code, key_ty) = ctx.operand(key)?;
                if key_ty != info.key {
                    return reject(format!(
                        "map `{map}` key type is {} but operand is {}",
                        info.key.base(),
                        key_ty.base()
                    ));
                }
                Ok((format!("{0}[{key_code}]", info.name), info.value))
            }
            ExprKind::StorageTake { .. } => {
                reject("internal error: StorageTake must be emitted as a Bind statement")
            }
            ExprKind::AssetMerge { asset, left, right } => {
                let _ = asset;
                let (left_code, left_ty) = ctx.operand(left)?;
                let (right_code, right_ty) = ctx.operand(right)?;
                if left_ty != SolType::Uint128 || right_ty != SolType::Uint128 {
                    return reject("AssetMerge requires two uint128 operands");
                }
                Ok((format!("({left_code} + {right_code})"), SolType::Uint128))
            }
            ExprKind::AssetMint { asset, cap, amount } => {
                if !ctx.declared_assets.contains(asset) {
                    return reject(format!("AssetMint references undeclared asset `{asset}`"));
                }
                let allowed = matches!(&ctx.handler.by, CallerSpec::Role(role) if role == cap);
                if !allowed {
                    return reject(format!(
                        "AssetMint with capability `{cap}` is only allowed in a handler guarded by `by role {cap}`"
                    ));
                }
                let (amount_code, amount_ty) = ctx.operand(amount)?;
                if amount_ty != SolType::Uint128 {
                    return reject("AssetMint requires a uint128 amount operand");
                }
                Ok((amount_code, SolType::Uint128))
            }
            ExprKind::AssetBurn { asset, cap, value } => {
                if !ctx.declared_assets.contains(asset) {
                    return reject(format!("AssetBurn references undeclared asset `{asset}`"));
                }
                let allowed = matches!(&ctx.handler.by, CallerSpec::Role(role) if role == cap);
                if !allowed {
                    return reject(format!(
                        "AssetBurn with capability `{cap}` is only allowed in a handler guarded by `by role {cap}`"
                    ));
                }
                let (_, value_ty) = ctx.operand(value)?;
                if value_ty != SolType::Uint128 {
                    return reject("AssetBurn requires a uint128 value operand");
                }
                Ok(("uint8(0)".to_string(), SolType::Unit))
            }
        }
    }

    fn emit_statement(
        &mut self,
        ctx: &HandlerContext<'_>,
        stmt: &Stmt,
        indent: usize,
        out: &mut String,
    ) -> CanvasResult<()> {
        let pad = " ".repeat(indent);
        match stmt {
            Stmt::Bind { result, expr, .. } => {
                if let ExprKind::StorageTake { map, key, amount } = expr {
                    let info = ctx.maps.get(map).ok_or_else(|| {
                        CanvasError::Validation(format!(
                            "EVM Solidity back end: StorageTake targets undeclared map `{map}`"
                        ))
                    })?;
                    if !info.amount {
                        return reject(format!(
                            "StorageTake requires an amount map (map `{map}` holds scalar values)"
                        ));
                    }
                    let (key_code, key_ty) = ctx.operand(key)?;
                    let (amount_code, amount_ty) = ctx.operand(amount)?;
                    if key_ty != info.key || amount_ty != SolType::Uint128 {
                        return reject(format!(
                            "StorageTake on `{map}` needs matching key type and uint128 amount"
                        ));
                    }
                    let recorded = ctx.value_types.get(result).copied().ok_or_else(|| {
                        CanvasError::Validation(format!(
                            "EVM Solidity back end: internal error: type for v{} was not recorded",
                            result.0
                        ))
                    })?;
                    if recorded != SolType::Uint128 {
                        return reject(format!(
                            "internal error: StorageTake v{} must have type uint128",
                            result.0
                        ));
                    }
                    if info.max_entries.is_some() {
                        let presence = info.presence.as_deref().ok_or_else(|| {
                            CanvasError::Validation(format!(
                                "EVM Solidity back end: bounded map `{map}` is missing its presence table"
                            ))
                        })?;
                        let count = info.count.as_deref().ok_or_else(|| {
                            CanvasError::Validation(format!(
                                "EVM Solidity back end: bounded map `{map}` is missing its entry count"
                            ))
                        })?;
                        out.push_str(&format!(
                            "{pad}uint128 v{id} = {amount_code};\n{pad}{{\n{pad}    uint128 _canvasAvailable = {map_name}[{key_code}];\n{pad}    if (_canvasAvailable < v{id}) {{\n{pad}        revert(\"insufficient balance\");\n{pad}    }}\n{pad}    if ({presence}[{key_code}] && _canvasAvailable == v{id}) {{\n{pad}        delete {presence}[{key_code}];\n{pad}        {count} -= 1;\n{pad}    }}\n{pad}    {map_name}[{key_code}] = _canvasAvailable - v{id};\n{pad}}}\n",
                            id = result.0,
                            map_name = info.name
                        ));
                    } else {
                        out.push_str(&format!(
                            "{pad}if ({map_name}[{key_code}] < {amount_code}) {{\n{pad}    revert(\"insufficient balance\");\n{pad}}}\n{pad}{map_name}[{key_code}] -= {amount_code};\n{pad}uint128 v{id} = {amount_code};\n",
                            id = result.0,
                            map_name = info.name
                        ));
                    }
                    return Ok(());
                }
                let (code, ty) = self.expression(ctx, expr)?;
                ctx.value_types.get(result).copied().ok_or_else(|| {
                    CanvasError::Validation(format!(
                        "EVM Solidity back end: internal error: type for v{} was not recorded",
                        result.0
                    ))
                })?;
                if ty != ctx.value_types[result] {
                    return reject(format!(
                        "internal error: type mismatch for v{} ({} vs {})",
                        result.0,
                        ty.base(),
                        ctx.value_types[result].base()
                    ));
                }
                out.push_str(&format!("{pad}{} v{} = {code};\n", ty.variable(), result.0));
            }
            Stmt::PutStorage { map, key, value } => {
                let info = ctx.maps.get(map).ok_or_else(|| {
                    CanvasError::Validation(format!(
                        "EVM Solidity back end: PutStorage targets undeclared map `{map}`"
                    ))
                })?;
                let (key_code, key_ty) = ctx.operand(key)?;
                let (value_code, value_ty) = ctx.operand(value)?;
                if key_ty != info.key {
                    return reject(format!(
                        "map `{map}` key type is {} but operand is {}",
                        info.key.base(),
                        key_ty.base()
                    ));
                }
                if value_ty != info.value {
                    return reject(format!(
                        "map `{map}` value type is {} but operand is {}",
                        info.value.base(),
                        value_ty.base()
                    ));
                }
                if let Some(max) = info.max_entries {
                    let presence = info.presence.as_deref().ok_or_else(|| {
                        CanvasError::Validation(format!(
                            "EVM Solidity back end: bounded map `{map}` is missing its presence table"
                        ))
                    })?;
                    let count = info.count.as_deref().ok_or_else(|| {
                        CanvasError::Validation(format!(
                            "EVM Solidity back end: bounded map `{map}` is missing its entry count"
                        ))
                    })?;
                    out.push_str(&format!(
                        "{pad}if (!{presence}[{key_code}]) {{\n{pad}    require({count} < {max}, \"map full\");\n{pad}    {presence}[{key_code}] = true;\n{pad}    {count} += 1;\n{pad}}}\n"
                    ));
                }
                if info.amount {
                    out.push_str(&format!(
                        "{pad}{0}[{key_code}] += {value_code};\n",
                        info.name
                    ));
                } else {
                    out.push_str(&format!(
                        "{pad}{0}[{key_code}] = {value_code};\n",
                        info.name
                    ));
                }
            }
            Stmt::Emit { event, data } => {
                check_identifier(event, "event")?;
                let mut codes = Vec::new();
                let mut types = Vec::new();
                for operand in data {
                    let (code, ty) = ctx.operand(operand)?;
                    codes.push(code);
                    types.push(ty);
                }
                if let Some(existing) = self.events.get(event) {
                    if existing != &types {
                        return reject(format!(
                            "event `{event}` is emitted with conflicting Solidity signatures"
                        ));
                    }
                } else {
                    self.events.insert(event.clone(), types);
                }
                out.push_str(&format!("{pad}emit {event}({});\n", codes.join(", ")));
            }
            Stmt::Revert { reason } => {
                out.push_str(&format!("{pad}revert({});\n", sol_string_literal(reason)));
            }
            Stmt::SetState { state } => {
                let id = ctx.typestate.id_for(state, "Stmt::SetState")?;
                out.push_str(&format!("{pad}_canvasState = {id};\n"));
            }
            Stmt::If {
                condition,
                then_body,
                else_body,
            } => {
                let (condition_code, condition_ty) = ctx.operand(condition)?;
                if condition_ty != SolType::Bool {
                    return reject("If condition must be bool");
                }
                out.push_str(&format!("{pad}if ({condition_code}) {{\n"));
                for inner in then_body {
                    self.emit_statement(ctx, inner, indent + 4, out)?;
                }
                out.push_str(&format!("{pad}}} else {{\n"));
                for inner in else_body {
                    self.emit_statement(ctx, inner, indent + 4, out)?;
                }
                out.push_str(&format!("{pad}}}\n"));
            }
        }
        Ok(())
    }
}

fn record_bind_types(
    ctx: &mut HandlerContext<'_>,
    stmts: &[Stmt],
    maps: &BTreeMap<String, MapInfo>,
) -> CanvasResult<()> {
    for stmt in stmts {
        match stmt {
            Stmt::Bind { result, expr, .. } => {
                let ty = infer_expr_type(ctx, expr, maps)?;
                if ctx.value_types.insert(*result, ty).is_some() {
                    return reject(format!("duplicate bind result v{}", result.0));
                }
            }
            Stmt::If {
                then_body,
                else_body,
                ..
            } => {
                record_bind_types(ctx, then_body, maps)?;
                record_bind_types(ctx, else_body, maps)?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn infer_operand_type(ctx: &HandlerContext<'_>, operand: &Operand) -> CanvasResult<SolType> {
    Ok(ctx.operand(operand)?.1)
}

fn infer_expr_type(
    ctx: &HandlerContext<'_>,
    expr: &ExprKind,
    maps: &BTreeMap<String, MapInfo>,
) -> CanvasResult<SolType> {
    match expr {
        ExprKind::Const { value } => literal_code(value).map(|(_, ty)| ty),
        ExprKind::Param { index } => ctx.param_type(*index),
        ExprKind::CallerAddress => Ok(SolType::Address),
        ExprKind::BlockHeight | ExprKind::Now => Ok(SolType::Uint128),
        ExprKind::HashSha256 { .. } => Ok(SolType::Bytes),
        ExprKind::ChronoQuery { .. } => {
            reject("ExprKind::ChronoQuery needs the BaaLS host functions")
        }
        ExprKind::ContractView { returns, .. } => view_return_type(returns),
        ExprKind::CheckedBinOp { left, right, .. } | ExprKind::AssetMerge { left, right, .. } => {
            let left = infer_operand_type(ctx, left)?;
            let right = infer_operand_type(ctx, right)?;
            if left != right {
                return reject("binary expression operands have different Solidity types");
            }
            Ok(left)
        }
        ExprKind::Compare { .. }
        | ExprKind::And { .. }
        | ExprKind::Or { .. }
        | ExprKind::Not { .. } => Ok(SolType::Bool),
        ExprKind::StorageGet { map, .. } => maps.get(map).map(|info| info.value).ok_or_else(|| {
            CanvasError::Validation(format!(
                "EVM Solidity back end: StorageGet targets undeclared map `{map}`"
            ))
        }),
        ExprKind::StorageTake { map, .. } => {
            let info = maps.get(map).ok_or_else(|| {
                CanvasError::Validation(format!(
                    "EVM Solidity back end: StorageTake targets undeclared map `{map}`"
                ))
            })?;
            if !info.amount {
                return reject(format!(
                    "StorageTake requires an amount map (map `{map}` holds scalar values)"
                ));
            }
            Ok(SolType::Uint128)
        }
        ExprKind::ContractId
        | ExprKind::Payment
        | ExprKind::VerifySignature { .. }
        | ExprKind::AssetMint { .. }
        | ExprKind::AssetBurn { .. } => {
            let mut generator = Generator::new();
            generator.expression(ctx, expr).map(|(_, ty)| ty)
        }
    }
}

fn emit_handler(
    generator: &mut Generator,
    handler: &Handler,
    maps: &BTreeMap<String, MapInfo>,
    typestate: &TypestateInfo,
    declared_assets: &BTreeSet<String>,
    payable_contract: bool,
    uses_sends: bool,
) -> CanvasResult<String> {
    let access_modifier = match &handler.by {
        CallerSpec::Anyone => String::new(),
        CallerSpec::Role(role) => {
            format!(" onlyRole(keccak256(bytes({})))", sol_string_literal(role))
        }
        CallerSpec::Actor(actor) => {
            let actor_role = format!("{ACTOR_ROLE_PREFIX}{actor}");
            format!(
                " onlyRole(keccak256(bytes({})))",
                sol_string_literal(&actor_role)
            )
        }
    };
    check_identifier(&handler.name, "handler")?;
    let mut prologue = String::new();
    if let Some(expected) = &handler.in_state {
        let id = typestate.id_for(expected, &format!("handler `{}` in_state", handler.name))?;
        prologue.push_str(&format!(
            "        require(_canvasState == {id}, \"wrong state\");\n"
        ));
    }
    let next_state = match &handler.next_state {
        Some(next) => {
            Some(typestate.id_for(next, &format!("handler `{}` next_state", handler.name))?)
        }
        None => None,
    };
    let mut params = Vec::new();
    for (index, param) in handler.params.iter().enumerate() {
        let ty = solidity_type(&param.ty).map_err(|error| {
            CanvasError::Validation(format!(
                "handler `{}` parameter `{}`: {error}",
                handler.name, param.name
            ))
        })?;
        params.push(format!("{} p{index}", ty.variable()));
    }
    let mut ctx = HandlerContext {
        handler,
        value_types: BTreeMap::new(),
        maps,
        typestate,
        declared_assets,
    };
    record_bind_types(&mut ctx, &handler.body, maps)?;
    // A uint/int/bool result (CCL `return`) is the function's return value.
    // A handler that is otherwise read-only becomes a Solidity `view`
    // function and returns the result without logging it, so other
    // contracts can read it through `staticcall`; other handlers also emit
    // the result event.
    let result_index = handler.body.iter().rposition(|stmt| {
        matches!(stmt, Stmt::Emit { event, data } if event == RESULT_EVENT && data.len() == 1)
    });
    let result = match handler.result_operand() {
        Some(operand) => {
            let (code, ty) = ctx.operand(operand)?;
            matches!(ty, SolType::Uint128 | SolType::Int128 | SolType::Bool).then_some((code, ty))
        }
        None => None,
    };
    let read_only = result.is_some()
        && handler.sends.is_empty()
        && handler.next_state.is_none()
        && handler
            .body
            .iter()
            .enumerate()
            .all(|(index, stmt)| Some(index) == result_index || stmt_is_read_only(stmt));
    let mut body = prologue;
    for (index, stmt) in handler.body.iter().enumerate() {
        if read_only && Some(index) == result_index {
            continue;
        }
        generator.emit_statement(&ctx, stmt, 8, &mut body)?;
    }
    if let Some(next) = next_state {
        body.push_str(&format!("        _canvasState = {next};\n"));
    }
    for send in &handler.sends {
        if send.route == "native" {
            if !send.args.is_empty() {
                return reject(format!(
                    "handler `{}` sends arguments with a native payment; the `native` route pays a wallet, not a contract handler",
                    handler.name
                ));
            }
            let Some(transfer) = &send.value else {
                return reject(format!(
                    "handler `{}` sends a value-less native message; EVM native sends require a `Native` asset amount",
                    handler.name
                ));
            };
            if transfer.asset != "Native" {
                return reject(format!(
                    "handler `{}` sends asset `{}` on the native route; EVM queued sends support only the `Native` asset",
                    handler.name, transfer.asset
                ));
            }
            if !declared_assets.contains("Native") {
                return reject(format!(
                    "handler `{}` sends `Native`; the contract must declare a `Native` asset",
                    handler.name
                ));
            }
            let (recipient_code, recipient_ty) = ctx.operand(&send.recipient)?;
            if recipient_ty != SolType::Address {
                return reject(format!(
                    "handler `{}` native send recipient must be address-typed, found {}",
                    handler.name,
                    recipient_ty.base()
                ));
            }
            let (amount_code, amount_ty) = ctx.operand(&transfer.amount)?;
            if amount_ty != SolType::Uint128 {
                return reject(format!(
                    "handler `{}` native send amount must be uint128, found {}",
                    handler.name,
                    amount_ty.base()
                ));
            }
            body.push_str(&format!(
                "        _canvasSendNative({recipient_code}, {amount_code});\n"
            ));
        } else {
            if send.value.is_some() {
                return reject(format!(
                    "handler `{}` sends route `{}` with a value; only the `native` route supports value transfers",
                    handler.name, send.route
                ));
            }
            check_identifier(&send.route, "send route")?;
            let (recipient_code, recipient_ty) = ctx.operand(&send.recipient)?;
            if recipient_ty != SolType::Address {
                return reject(format!(
                    "handler `{}` route call recipient must be address-typed, found {}",
                    handler.name,
                    recipient_ty.base()
                ));
            }
            if send.args.is_empty() {
                body.push_str(&format!(
                    "        _canvasCallRoute({recipient_code}, bytes4(keccak256({})));\n",
                    sol_string_literal(&format!("{}()", send.route))
                ));
            } else {
                let mut argument_codes = Vec::with_capacity(send.args.len());
                let mut argument_types = Vec::with_capacity(send.args.len());
                for argument in &send.args {
                    let (argument_code, argument_ty) = ctx.operand(argument)?;
                    argument_codes.push(argument_code);
                    argument_types.push(argument_ty.base().to_string());
                }
                let signature = format!("{}({})", send.route, argument_types.join(","));
                body.push_str(&format!(
                    "        _canvasCallRouteWithArgs({recipient_code}, abi.encodeWithSelector(bytes4(keccak256({})), {}));\n",
                    sol_string_literal(&signature),
                    argument_codes.join(", ")
                ));
            }
        }
    }
    let mut returns = String::new();
    if let Some((code, ty)) = &result {
        body.push_str(&format!("        return {code};\n"));
        returns = format!(" returns ({})", ty.base());
    }
    let payable = if payable_contract {
        " payable"
    } else if read_only {
        " view"
    } else {
        ""
    };
    let lock = if uses_sends && handler_needs_reentrancy_lock(handler) {
        " _canvasNonReentrant"
    } else {
        ""
    };
    Ok(format!(
        "    function {}({}) external{payable}{access_modifier}{lock}{returns} {{\n{body}    }}\n",
        handler.name,
        params.join(", ")
    ))
}

fn stmt_uses_payment(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Bind {
            expr: ExprKind::Payment,
            ..
        } => true,
        Stmt::If {
            then_body,
            else_body,
            ..
        } => then_body.iter().any(stmt_uses_payment) || else_body.iter().any(stmt_uses_payment),
        _ => false,
    }
}

fn contract_uses_payment(contract: &CoreContract) -> bool {
    contract
        .handlers
        .iter()
        .any(|handler| handler.body.iter().any(stmt_uses_payment))
}

fn stmt_writes_state(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::PutStorage { .. } | Stmt::SetState { .. } => true,
        Stmt::If {
            then_body,
            else_body,
            ..
        } => then_body.iter().any(stmt_writes_state) || else_body.iter().any(stmt_writes_state),
        _ => false,
    }
}

/// Result type of a `ContractView` on the EVM: the callee's 32-byte ABI word.
fn view_return_type(ty: &CoreType) -> CanvasResult<SolType> {
    match solidity_type(ty)? {
        ty @ (SolType::Uint128 | SolType::Int128 | SolType::Bool) => Ok(ty),
        other => reject(format!(
            "ContractView must return uint128, int128 or bool, not {}",
            other.base()
        )),
    }
}

fn view_helper(ty: SolType) -> &'static str {
    match ty {
        SolType::Uint128 => "_canvasViewU128",
        SolType::Int128 => "_canvasViewI128",
        _ => "_canvasViewBool",
    }
}

/// `staticcall` helpers for `ContractView`. A failed call, a result that is
/// not one 32-byte word, or a value outside the declared type reverts with
/// `VIEW_FAILED`, like the reference interpreter.
fn view_helpers_source(views: &BTreeSet<SolType>) -> String {
    if views.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "\n    function _canvasViewWord(address target, bytes memory callData) internal view returns (uint256) {\n        (bool ok, bytes memory out) = target.staticcall(callData);\n        require(ok && out.length == 32, \"VIEW_FAILED\");\n        return abi.decode(out, (uint256));\n    }\n",
    );
    if views.contains(&SolType::Uint128) {
        out.push_str("\n    function _canvasViewU128(address target, bytes memory callData) internal view returns (uint128) {\n        uint256 word = _canvasViewWord(target, callData);\n        require(word <= type(uint128).max, \"VIEW_FAILED\");\n        return uint128(word);\n    }\n");
    }
    if views.contains(&SolType::Int128) {
        out.push_str("\n    function _canvasViewI128(address target, bytes memory callData) internal view returns (int128) {\n        int256 word = int256(_canvasViewWord(target, callData));\n        require(word >= type(int128).min && word <= type(int128).max, \"VIEW_FAILED\");\n        return int128(word);\n    }\n");
    }
    if views.contains(&SolType::Bool) {
        out.push_str("\n    function _canvasViewBool(address target, bytes memory callData) internal view returns (bool) {\n        uint256 word = _canvasViewWord(target, callData);\n        require(word <= 1, \"VIEW_FAILED\");\n        return word == 1;\n    }\n");
    }
    out
}

/// Whether a statement leaves contract state, logs and value untouched.
fn stmt_is_read_only(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Bind { expr, .. } => !matches!(
            expr,
            ExprKind::Payment
                | ExprKind::StorageTake { .. }
                | ExprKind::AssetMint { .. }
                | ExprKind::AssetBurn { .. }
        ),
        Stmt::Emit { .. } => false,
        Stmt::PutStorage { .. } | Stmt::SetState { .. } => false,
        Stmt::If {
            then_body,
            else_body,
            ..
        } => then_body.iter().chain(else_body).all(stmt_is_read_only),
        _ => true,
    }
}

fn handler_needs_reentrancy_lock(handler: &Handler) -> bool {
    !handler.sends.is_empty()
        || handler.next_state.is_some()
        || handler
            .uses
            .iter()
            .any(|effect| matches!(effect, Effect::Write(_) | Effect::Send(_)))
        || handler.body.iter().any(stmt_writes_state)
}

/// Compile a CoreIR contract into a Solidity source file.
pub fn compile_core_to_solidity(contract: &CoreContract) -> CanvasResult<EvmCompilation> {
    if contract.handlers.is_empty() {
        return reject("contract has no handlers");
    }
    let contract_name = contract_identifier(&contract.name);
    let typestate = TypestateInfo::from_contract(contract)?;
    let declared_assets: BTreeSet<String> = contract
        .assets
        .iter()
        .map(|asset| asset.name.clone())
        .collect();
    let uses_roles = contract
        .handlers
        .iter()
        .any(|handler| matches!(handler.by, CallerSpec::Role(_)));
    let mut actor_names = BTreeSet::new();
    for handler in &contract.handlers {
        if let CallerSpec::Actor(actor) = &handler.by {
            let actor_role = format!("{ACTOR_ROLE_PREFIX}{actor}");
            let collides = contract.roles.iter().any(|role| role == &actor_role)
                || contract.handlers.iter().any(|candidate| {
                    matches!(&candidate.by, CallerSpec::Role(role) if role == &actor_role)
                });
            if collides {
                return reject(format!(
                    "actor `{actor}` maps to AccessControl role name `{actor_role}`; rename the actor or the colliding role"
                ));
            }
            actor_names.insert(actor.clone());
        }
    }
    let uses_access_control = uses_roles || !actor_names.is_empty();
    if uses_access_control {
        for handler in &contract.handlers {
            if matches!(
                handler.name.as_str(),
                "hasRole"
                    | "getRoleAdmin"
                    | "grantRole"
                    | "revokeRole"
                    | "renounceRole"
                    | "supportsInterface"
            ) {
                return reject(format!(
                    "handler `{}` collides with an inherited OpenZeppelin AccessControl function; rename it before AccessControl-guarded EVM compilation",
                    handler.name
                ));
            }
        }
    }
    let mut maps = BTreeMap::new();
    let mut storage_lines = Vec::new();
    for field in &contract.storage {
        let info = map_info(field)?;
        storage_lines.push(format!(
            "    mapping({} => {}) {};",
            info.key.base(),
            info.value.base(),
            info.name
        ));
        if info.max_entries.is_some() {
            let (Some(presence), Some(count)) = (&info.presence, &info.count) else {
                return reject(format!(
                    "bounded map `{}` is missing generated bookkeeping names",
                    field.name
                ));
            };
            storage_lines.push(format!(
                "    mapping({} => bool) {};",
                info.key.base(),
                presence
            ));
            storage_lines.push(format!("    uint256 private {};", count));
        }
        maps.insert(field.name.clone(), info);
    }
    let mut generator = Generator::new();
    let mut functions = String::new();
    let payable_contract = contract_uses_payment(contract);
    let uses_sends = contract
        .handlers
        .iter()
        .any(|handler| !handler.sends.is_empty());
    let uses_native_sends = contract
        .handlers
        .iter()
        .any(|handler| handler.sends.iter().any(|send| send.route == "native"));
    let uses_route_calls = contract
        .handlers
        .iter()
        .any(|handler| handler.sends.iter().any(|send| send.route != "native"));
    let uses_route_call_args = contract.handlers.iter().any(|handler| {
        handler
            .sends
            .iter()
            .any(|send| send.route != "native" && !send.args.is_empty())
    });
    for handler in &contract.handlers {
        functions.push_str(&emit_handler(
            &mut generator,
            handler,
            &maps,
            &typestate,
            &declared_assets,
            payable_contract,
            uses_sends,
        )?);
    }
    let mut events = String::new();
    for (name, types) in &generator.events {
        let params = types
            .iter()
            .enumerate()
            .map(|(index, ty)| format!("{} arg{index}", ty.base()))
            .collect::<Vec<_>>()
            .join(", ");
        events.push_str(&format!("    event {name}({params});\n"));
    }
    let mut source = String::new();
    source.push_str("// SPDX-License-Identifier: MIT\n");
    source.push_str("// Generated by CanvasContracts prototype back end canvas.evm-solidity.v1.\n");
    source.push_str(&format!("pragma solidity {SOLIDITY_PRAGMA};\n\n"));
    if uses_access_control {
        source.push_str("import \"@openzeppelin/contracts/access/AccessControl.sol\";\n\n");
    }
    source.push_str(&format!(
        "contract {contract_name}{} {{\n",
        if uses_access_control {
            " is AccessControl"
        } else {
            ""
        }
    ));
    if !events.is_empty() {
        source.push_str(&events);
        source.push('\n');
    }
    if !typestate.ids.is_empty() {
        source.push_str("    uint256 private _canvasState;\n");
        if storage_lines.is_empty() {
            source.push('\n');
        }
    }
    if !storage_lines.is_empty() {
        source.push_str(&storage_lines.join("\n"));
        source.push('\n');
    }
    let mut constructor_lines = Vec::new();
    if !typestate.ids.is_empty() {
        constructor_lines.push(format!("_canvasState = {};", typestate.initial));
    }
    if uses_access_control {
        constructor_lines.push("_grantRole(DEFAULT_ADMIN_ROLE, msg.sender);".to_string());
    }
    if !constructor_lines.is_empty() {
        source.push_str("\n    constructor() {\n");
        for line in &constructor_lines {
            source.push_str(&format!("        {line}\n"));
        }
        source.push_str("    }\n\n");
    } else if !functions.is_empty() && (!events.is_empty() || !storage_lines.is_empty()) {
        source.push('\n');
    }
    if uses_sends {
        source.push_str(
            "\n    modifier _canvasNonReentrant() {\n        bytes32 slot = keccak256(\"canvas.reentrancy.lock\");\n        uint256 locked;\n        assembly {\n            locked := sload(slot)\n        }\n        require(locked == 0, \"reentrant call\");\n        assembly {\n            sstore(slot, 1)\n        }\n        _;\n        assembly {\n            sstore(slot, 0)\n        }\n    }\n\n",
        );
    }
    source.push_str(&functions);
    if uses_native_sends {
        source.push_str(
            "\n    function _canvasSendNative(address recipient, uint128 amount) internal {\n        (bool ok, ) = payable(recipient).call{value: uint256(amount)}(\"\");\n        require(ok, \"native send failed\");\n    }\n",
        );
    }
    if uses_route_calls {
        source.push_str(
            "\n    function _canvasCallRoute(address recipient, bytes4 selector) internal {\n        (bool ok, ) = recipient.call(abi.encodePacked(selector));\n        require(ok, \"call failed\");\n    }\n",
        );
    }
    source.push_str(&view_helpers_source(&generator.views));
    if uses_route_call_args {
        source.push_str(
            "\n    function _canvasCallRouteWithArgs(address recipient, bytes memory callData) internal {\n        (bool ok, ) = recipient.call(callData);\n        require(ok, \"call failed\");\n    }\n",
        );
    }
    source.push_str(
        "\n    function _toU128(uint256 value) internal pure returns (uint128) {\n        require(value <= type(uint128).max, \"u128 overflow\");\n        return uint128(value);\n    }\n",
    );
    source.push_str(
        "\n    function _canvasSha256(bytes memory data) internal pure returns (bytes memory) {\n        return abi.encodePacked(sha256(data));\n    }\n",
    );
    source.push_str("}\n");
    Ok(EvmCompilation {
        schema_version: EVM_BACKEND_SCHEMA.to_string(),
        contract_name,
        source,
    })
}
