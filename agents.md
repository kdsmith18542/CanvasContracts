# Contributor & Agent Quick Reference

Short, current orientation for working in this repository. For product status
see [`plan.md`](plan.md); for direction see the
[CanvasContracts plan](docs/plan/CANVASCONTRACTS_PLAN.md) and
[language core design](docs/plan/LANGUAGE_CORE_DESIGN.md); for user-facing
commands see [`docs/reference/cli.md`](docs/reference/cli.md).

## Repository Map

```
src/
  types.rs              VisualGraph, VisualNode, Connection, ExecutionContext, ABI types
  compiler/             graph_ir -> ast -> validator -> wasm_gen (baals-wasm-v1) + executor
  nodes/                39 built-in NodeDefinitions + implementations, custom node registry
  proof.rs              DormancyProof JSON parser (DecodeProof), full ChronoNode
                        DormancyProof/block-proof verification, SP1 public values
  release.rs            canvas.release.v1 signed release manifests + verify/trust
  fuzz.rs               cargo-fuzz target bodies (smoke-tested by cargo test)
  node_packs/           canvas.nodepack.v1 manifests, registry validation, lock resolver
  core/                 CoreIR v1: typed contract/handler model (incl. typed
                        storage maps, eager And/Or/Not, HashSha256, run-time
                        Stmt::If and queued sends), deterministic CBOR + SHA-256 hash,
                        executable Rust reference interpreter, differential
                        harness + Lean checker client, graph→CoreIR lowering
                        (arithmetic, logic, storage, If,
                        GetSender/GetContractId/GetBlockHeight/
                        GetBlockTimestamp/HashSha256/VerifySignature/
                        DecodeProof/CalculateDormancyScore/
                        NormalizeDeadCoinRisk/EmitDormancyOracleResult/
                        EmitEvent/Revert/CallContract/TransferValue;
                        docs/reference/graph-migration.md), and the CoreIR→WASM
                        back end (wasm_backend.rs: WAT via `wat`, baals-wasm-v1,
                        multi-handler + typed params + typestate + storage subset)
  ccl/                  CCL text syntax: lexer/parser, canonical formatter +
                        text_hash, lowering to CoreIR, CoreIR->text printer
                        (from_core.rs), graph->CCL migration (migrate.rs)
                        (docs/reference/ccl-text.md)
  artifact/             build/verify/sign/keygen, manifest, canonical JSON hashing,
                        CoreIR emission (core.cbor) + Lean checker sidecar
                        (core-check.json bound by validation.core_check_hash)
  abi/                  WIT package generation/validation/hashing
  wasm/                 wasmtime runtime, fuel metering, BaaLS env host functions
  baals/                BaalsClient trait, MockBaalsClient, HttpBaalsClient
  adapter/              LedgerAdapter, ChronoNode client + mocks
  chrononode/           POST /v1/artifacts submit + content-hash validation
  validation/           baals-wasm-v1 profile, import/export whitelist, WAT/inspect
  debugger/             DebugSession, breakpoints, trace, performance analysis
  ai/ deployment/ monitoring/ sdk/ marketplace/ community/ optimization/
                        library modules with unit tests (no CLI subcommands yet)
  main.rs               clap CLI
frontend/               React + Vite + Tailwind + @xyflow/react
frontend/src-tauri/     Tauri 1.8 desktop shell (invoke handlers)
lean/                   Lean 4 (4.36.0) CoreIR spec, reference interpreter,
                        Token/Escrow `#guard` examples and `core_cli` scenario
                        runner for Rust↔Lean differential tests (`lake build`)
node-packs/             Official node-pack manifests (embedded via include_str!)
wit/baals-contract-v1/  Canonical WIT ABI files (LF only; hashed byte-for-byte)
docs/                   Guides, specs, reference docs
tests/                  Integration tests + fixtures + golden artifact hashes
fuzz/                   cargo-fuzz crate (targets wrap src/fuzz.rs; see fuzz/README.md)
```

## Build / Test / Run

```bash
cargo build
cargo test --jobs 2
cargo fmt --all -- --check
cargo clippy --jobs 2 --all-targets --all-features -- -D warnings

cd frontend
npm ci
npm run build            # tsc + vite production build
npm run tauri dev        # desktop app (Vite on :1420 + Tauri debug build)

# Lean 4 CoreIR spec (requires elan; toolchain pinned in lean/lean-toolchain)
cd lean
lake build               # also builds .lake/build/bin/core_cli

# Rust ↔ Lean differential tests (run after lake build; skip without a Lean
# runner unless CANVAS_REQUIRE_LEAN=1)
cargo test --test lean_differential_tests -- --nocapture

# Per-build Lean checker over canonical CoreIR CBOR
cargo test --test lean_checker_tests -- --nocapture
lean/.lake/build/bin/core_cli check core.cbor   # JSON report; exit 0/1

# Hardening: parser/mutation properties and malicious WASM corpus
cargo test --test hardening_property_tests -- --nocapture
cargo test --test malicious_wasm_tests -- --nocapture

# CCL text <-> CoreIR round-trip and graph -> CCL migration
cargo test --test ccl_text_tests -- --nocapture
cargo test --test ccl_migration_tests -- --nocapture
canvas-contracts ccl migrate --input tests/fixtures/storage_rw.json

# Artifact CoreIR emission + Lean per-build checker sidecar/verification
cargo test --test artifact_coreir_tests -- --nocapture

# Signed release manifests + cargo-fuzz targets
cargo test --test release_tests -- --nocapture
cargo check --manifest-path fuzz/Cargo.toml
# cargo +nightly fuzz run graph_json   # requires nightly + cargo-fuzz
```

Low-spec machines: initial Rust compile takes ~4 minutes (wasmtime); use
`--jobs 2` to keep the desktop responsive. For the Tauri crate, reuse the root
target dir with `CARGO_TARGET_DIR=<repo>/target` to avoid rebuilding wasmtime
and the library.

### Windows

Prerequisites: Rust MSVC toolchain, Visual Studio Build Tools (MSVC + Windows
SDK), WebView2 runtime, Node.js, Git, and `gh` (optional). If PowerShell blocks
`npm.ps1`, run `Set-ExecutionPolicy -Scope CurrentUser RemoteSigned` or use
`npm.cmd`. Text files are checked out LF through `.gitattributes`; don't commit
CRLF changes to WIT files or golden fixtures.

## CLI Cheat Sheet

```bash
canvas-contracts validate --input tests/fixtures/simple_arithmetic.json
canvas-contracts simulate --graph tests/fixtures/dormancy_oracle.json
canvas-contracts compile --input tests/fixtures/simple_arithmetic.json --output out.wasm
canvas-contracts artifact build --input tests/fixtures/storage_rw.json --out dist/StorageRW
canvas-contracts artifact verify --manifest dist/StorageRW/canvas.contract.json
canvas-contracts nodepack list --json
canvas-contracts nodepack lock --input tests/fixtures/storage_rw.json
canvas-contracts ccl migrate --input tests/fixtures/storage_rw.json --out storage_rw.ccl
canvas-contracts ccl format --input storage_rw.ccl
canvas-contracts ccl compile --input storage_rw.ccl --out storage_rw.wasm --check --json
canvas-contracts simulate --contract storage_rw.wasm --method main --arg '"key"' --json
canvas-contracts release manifest --version 0.1.0 --out dist/release.json --file dist/canvas-contracts --file dist/README.md
canvas-contracts release sign --manifest dist/release.json --key-file keys/ed25519.key --pq-key-file keys/ml-dsa-65.key
canvas-contracts release verify --manifest dist/release.json --trusted-signers keys/signer.json
canvas-contracts wasm validate --wasm dist/StorageRW/contract.wasm
canvas-contracts wit validate --wit dist/StorageRW/wit
```

`artifact keygen` writes private keys as hex seeds; `artifact sign` supports
`--key-file`/`--key-env` and `--pq-key-file`/`--pq-key-env`; `--classical-only`
signatures never satisfy `--trusted-signers`.

## Invariants & Conventions

- **WASM ABI** is fixed by `baals-wasm-v1`: only `env.baals_*` host imports,
  exports `memory` and `main(i32, i32) -> i32`. `VerifySignature` lowers to
  `env.baals_verify_signature` via an in-module helper that unpacks i64 byte
  descriptors `(ptr << 32) | len`; static bytes live in data segments after the
  scratch page. `DecodeProof` folds its constant `proof_json` property at
  compile time (dynamic proof JSON is refused). Nodes without a host function
  (ChronoNode/network Resurgence nodes, CallContract, TransferValue, dynamic
  proof decoding) validate/simulate but are refused by compiler/artifact build;
  local Resurgence nodes (`CalculateDormancyScore`, constant/default
  `NormalizeDeadCoinRisk`, `EmitDormancyOracleResult`) lower to CoreIR without
  new host functions.
- **Byte descriptors**: an AST expression is either an integer or, for
  byte-typed ports, a packed `(ptr << 32) | len` span. Empty bytes are `0`.
- **Hashing**: canonical JSON sorts object keys recursively (`artifact::hash`);
  WIT source files/hashes are LF-normalized; do not add path- or
  platform-dependent data to hashed artifacts.
- **Node packs**: every built-in node must belong to exactly one official pack;
  packs must match compiler category and gas cost and only use real BaaLS host
  imports. Update `node-packs/*.json` + `OFFICIAL_NODE_PACKS` together; tests
  enforce coverage and the golden `node_pack_lock_hash` may change intentionally.
- **Signing payload** excludes `signatures`, `deployment`, `archive`; deploy and
  archive receipts don't invalidate signatures. `artifact sign` signs both the
  manifest and `safety-report.json` (`safety-report.sig.json`); trusted
  verification requires both signatures from a listed signer.
- **TLS**: reqwest uses rustls with no built-in provider; always install the
  aws-lc-rs provider via `tls::ensure_crypto_provider()` (or use
  `tls::blocking_client()` / `tls::async_client()`) so HTTPS gets hybrid
  X25519MLKEM768 key exchange.
- **ChronoNode API key**: `archive submit` reads `CHRONONODE_API_KEY` and sends
  it as `X-API-Key` when non-empty. Its URL is optional on the CLI and resolves
  `--chrononode-url` > `CANVAS_CHRONONODE_URL` > `[chrononode] api_url`
  (`resolve_archive_chrononode_url`), erroring when absent and rejecting
  `"mock"`; it never falls back to `baals.node_url`. The library
  `ChronoNodeClient` takes an explicit API key for protected calls
  (`get_dormancy_proof`, `submit_attestation`, `get_sp1_proof`,
  `verify_sp1_proof`); `HttpChronoNodeClient` reports non-2xx errors,
  URL-encodes path/query segments, unwraps `{ "proof": ... }` envelopes, and
  covers chains, blocks by hash, checkpoint anchors, attestations, SP1 proofs/
  verification and dormancy/evidence endpoints (`list_attestations` needs
  `chain_id`).
  `create_chrononode_client` uses `[chrononode] api_url` /
  `CANVAS_CHRONONODE_URL` when set, falling back to `baals.node_url` for legacy
  configs; `"mock"` is explicit.
- **ChronoNode/Resurgence graph nodes**: fetch nodes (`FetchChronoBlock`,
  `FetchCheckpoint`) require a ChronoNode client (`GraphExecutor::
  with_chrononode_client`; CLI `simulate --graph` attaches one for an explicit
  non-mock URL) and fail closed otherwise. `VerifyChronoProof`/
  `VerifyArchiveRange` verify proofs locally with `proof.rs` (leaf hash, Merkle
  path, optional checkpoint ed25519 signature over the root; `data` must match
  the block hash). Network/external Resurgence nodes are input-driven (missing
  inputs/invalid ranges error); local Resurgence nodes keep CoreIR-compatible
  defaults (80/70/60 with fixed 4/3/3; default `raw_score` 50; token `0x0`,
  empty `DormancyOracleResult`).
- **BaaLS env host parity**: the local `WasmRuntime` links
  `env.baals_get_input_data` (CLI `--input`: strings as UTF-8, other JSON as
  compact JSON, `null` as empty), `env.baals_memory_grow`, and fail-closed
  `env.baals_call_contract`/`env.baals_read_call_result` stubs alongside the
  storage/context/signature/hash/event/revert host functions.
- **BaaLS HTTP client**: `get_contract_state`, `read_storage`,
  `get_transaction_status` and `get_block_info` all go through
  `read_json_response` (non-2xx becomes `CanvasError::Baals` with the node's
  `error` field). `get_block_info` keeps the node's already-hex block `hash`
  verbatim and extracts transaction hashes from objects or strings; backend
  hashes have been 64-char hex strings, so never `hex::encode` them again.
- **Mock BaaLS** is only active when explicitly configured; never write mock
  results into manifests as receipts.
- **Golden artifacts**: `CANVAS_UPDATE_GOLDEN=1 cargo test --test
  artifact_golden_tests` regenerates hashes; review the diff.
- **Signed releases**: `canvas.release.v1` (`src/release.rs`) stores
  POSIX-relative paths inside the manifest directory (`..`, absolute paths,
  `\` and drive separators are refused), sizes and `sha256:` hashes; signing
  uses the canonical manifest without `signatures` under the
  `canvas.release.sig.v1` domain and `canvas-release-v1` ML-DSA context so
  release signatures cannot be replayed as artifact/safety-report signatures.
  `release verify --trusted-signers` requires a valid hybrid signature;
  `--classical-only` never satisfies trust.
- **Fuzzing**: cargo-fuzz targets live in `fuzz/fuzz_targets/` and call
  `canvas_contracts::fuzz::fuzz_*` in `src/fuzz.rs` (compiled and smoke-tested
  by normal `cargo test`); keep target bodies in `src/fuzz.rs` so CI covers them.
- **Typed storage**: CoreIR storage maps store typed runtime values. `uint`
  and `asset` maps are amount maps (missing = 0, `put` adds with overflow
  check, `take` subtracts with insufficient-balance abort); scalar maps
  (`text`, `bool`, `bytes`, `int`, `unit`, `address`) overwrite on `put`,
  return typed defaults on `get` and abort with `type_mismatch` on wrong types.
  Keep Rust `src/core/interp.rs`, Lean `CanvasCore/Semantics.lean` and
  differential snapshots (`EntrySnapshot { key_hex, value }`) in lockstep.
  Graph lowering picks one `storage: Map<text, V>` value type per graph
  (`u128`/`text`/`bool`) and refuses mixed types. `WriteStorage` keys may be a
  constant string property or a connected dynamic `text` value for scalar
  `text`/`bool` maps; dynamic amount-map writes and non-text keys are refused,
  and `ReadStorage` accepts a connected dynamic `text` key only when the same
  runtime key operand was definitely written earlier on every path reaching
  the read (an outer dominating scalar `WriteStorage`, a write earlier in the
  same dynamic branch, or both arms writing the same key before a shared-tail
  read), otherwise it is refused to avoid `null`-vs-typed-default drift.
  Constant- and dynamic-key definite-write tracking is
  path-sensitive across dynamic branches (a key is definite after a merge only
  if both arms wrote it); repeated amount-map writes are refused using
  may-write (union) tracking so a shared-tail second write after a one-arm
  write is rejected. A map with `max_entries:
  Some(N)` aborts `PutStorage` of a new key with `MapFull { map, max }` / JSON
  `map_full` once it holds `N` entries; existing-key updates and inserts after
  `StorageTake` frees a key still work. CCL spells bounded maps
  `Map<K, V, N>`; Rust and Lean interpreters enforce capacity in lockstep and
  the WASM back end traps on a new-key insert at capacity using reserved
  `\0canvas.map_count\0<map>` (4-byte LE count) and
  `\0canvas.map_present\0<map> 0x00 <encoded key>` (1-byte presence marker)
  keys. Markers keep empty scalar values distinct from missing keys;
  `StorageTake` removing an entry also deletes its marker and decrements the
  count, and existing-key updates do not increment it.
- **Lean proofs**: `lean/CanvasCore/Proofs.lean` (imported by
  `CanvasCore.lean`, checked by `lake build`) proves capability provenance for
  `authorize` (`by role` only; `anyone`/actor grant none), declared-asset and
  granted-capability requirements for successful `AssetMint`/`AssetBurn`,
  `AssetBurn` returning `unit`, checked-amount bounds/conservation
  (`checkedAddU*`, `checkedSubU*`, `checkedMulU_le_max`,
  `evalExpr_assetMint_result`, `evalExpr_assetMerge_result`), linear-use
  consumption/abort behavior (`evalOperand_var_*`, literal linear
  preservation), typestate/guard and handler rules (`runCall_*`,
  `runHandlerBody_*`, `Interpreter_call_unknown_handler`), that
  `evalOperand`/`execSend`/`execSends` preserve storage, typestate, events,
  capabilities and the contract, and messages-after-commit
  (`execSend_appends_sends`, `execSends_appends_sends`,
  `runHandlerBody_messages_after_commit`). It also imports
  `CanvasCore.Checker` and proves rule-violation lemmas:
  `useOperand_preserves_violations`, `useOperand_linear_reuse_violation`,
  `checkStorageRead_undeclared_map`, `checkStorageRead_missing_read_effect`
  and `checkExpr_now_missing_effect`. Expression-level honest-effects
  preservation is proved by `PreservesWorld` with
  `evalOperand_preserves_world_fields` and
  `evalExpr_preserves_world_fields` (no expression changes contract,
  capabilities, typestate, sends or events; only `StorageTake` changes
  storage). Bounded execution is proved structurally: `execStmt` and
  `execStatements` are total well-founded definitions on `sizeOf` (no
  `partial`), with `ite_branch_size_lt`, `execStatements_nil`,
  `execStatements_cons_ok` and `execStmt_ite_ok` showing loop-free execution
  and single-branch `If` semantics. Statement-level effect preservation is
  proved by `Meta` with `evalOperands_preserves_world_fields`,
  `execStmt_preserves_meta` and `execStatements_preserves_meta`: successful
  statements never change contract, capabilities or queued sends (only
  storage, typestate, events, env and linear bookkeeping may change).
  Checker completeness is proved for top-level contract rules
  (`checkContract_rejects_unsupported_schema`,
  `checkContract_rejects_undeclared_initial_state`,
  `checkContract_rejects_storage_undeclared_asset`, `checkCoreType` made
  total); `checkStmt`/`checkStmts` are total well-founded definitions with
  handler-body effect violation lemmas (`checkStmt_putStorage_*`,
  `checkStmt_setState_undeclared`, `checkStmt_emit_missing_effect`,
  `foldl_useOperand_preserves_violations`). Violation-preservation soundness
  is proved for `checkExpr`, `checkStmt`/`checkStmts`, `checkSend` and their
  fold helpers, with `foldl_addViolation_preserves_violations` and
  `linearDropped_mem_foldl` covering linear-drop violation accumulation.
  Checker state invariants show `checkExpr`/`checkStmt`/`checkSend` preserve
  contract and handler; `checkHandler` is factored into `handlerStart`,
  `handlerAfterBody`, `handlerAfterSends` and `finalizeHandlerCheck` with
  handler-level completeness for unknown roles, undeclared in/next states,
  linear drops, send effects and undeclared send assets, lifted to
  `checkContract` via `checkContract_rejects_handler_violation`.
  `stmtBindIds`/`stmtBindIdsList` are total; duplicate-binding completeness
  shows two bind locations sharing a value ID yield `duplicateBinding`
  (`duplicateNatIds_mem_of_occurs_twice`,
  `checkHandler_duplicate_binding_of_two_binds`,
  `checkContract_rejects_handler_duplicate_binding`). Branch linear-balance
  completeness shows a then/else branch failing `branchOuterBalanced` yields
  `unbalancedBranchLinear` (`branchOuterLinearLive`/`_Consumed`,
  `branchLinearViolations`, `checkStmt_ite_unbalanced_then`/`_else`,
  `checkHandler_ite_unbalanced_then`/`_else`,
  `checkContract_rejects_ite_unbalanced_then`/`_else`). Branch-local linear
  drops are similarly complete via `branchLocalIds`,
  `mem_branchLinearViolations_dropped`, and
  `checkStmt`/`checkHandler`/`checkContract_rejects_ite_local_linear_dropped_*`.
  Acceptance soundness (`checkContract contract = []`) is proved for schema,
  initial state, storage assets, handler acceptance, role/typestate, linear
  drop, send effect/asset, duplicate-binding, branch balance/local drop and
  body-step invariants, with aggregates `checkContract_accepts_core_invariants`
  and `checkContract_accepts_handler_invariants`. Duplicate
  handler/storage-name checking is proved complete and sound
  (`duplicateNames_mem_of_occurs_twice`, `duplicateNames_sound`,
  `checkContract_rejects_duplicate_handler_names`/`_storage_field_names`, and
  acceptance uniqueness theorems). Expression/operand completeness covers
  param range, missing values and assetMint/Burn/Merge undeclared-asset and
  capability violations (`useOperand_param_out_of_range`,
  `useOperand_missing_value*`, `checkExpr_assetMint_*`,
  `checkExpr_assetMerge_undeclared_asset`, `checkExpr_assetBurn_*`).
- **Signed arithmetic lockstep**: Lean `checkedRemI` rejects `i128::MIN % -1`
  with `overflow` like Rust `checked_rem` and the WASM `$i128_divrem` trap;
  `tests/lean_differential_tests.rs` toolbox scenario includes `int_rem` calls
  for truncation, `MIN % -1` overflow and divide-by-zero.
- **Conditionals**: `Stmt::If { condition, then_body, else_body }` evaluates a
  bool operand (non-bool aborts `type_mismatch`); branch-local binds/names are
  scoped to the branch and value IDs stay sequential across then/else in both
  direction (Rust interp, Lean `Semantics.execStmt`, CCL lower/from_core). The
  Lean checker requires branch-local linear values consumed inside their
  branch and outer linear state unchanged (`unbalanced_branch_linear`), and
  checks duplicate bind IDs across branches. CCL syntax is
  `if <expr> { ... } else { ... }`; sends inside branches are refused. Graph
  lowering nests `Stmt::If` bodies for dynamic boolean `If` nodes; a shared
  merge node and its tail lower once after the `If`. Branch-local
  value-producing nodes lower inside the branch when branch values do not
  escape through data connections: a shared-tail value-producing node supplies
  the final `GraphResult` when present, otherwise each branch appends a
  conditional branch-local `GraphResult` with its last value (or the prior
  outer last value if it produces none). Branch-specific nodes after a merge,
  escaping branch values, and branch value nodes with a later non-shared
  result node are refused.
- **Logic connectives**: `ExprKind::And { left, right }`, `Or { left, right }`
  and `Not { operand }` evaluate operands eagerly (both `And`/`Or` operands
  are evaluated and consumed; no short-circuiting) and abort with
  `type_mismatch` (`expected: "bool"`, left checked before right) on non-bool
  operands. CCL `&&`/`||` map to them with precedence `||` < `&&` < comparisons
  < `+ -` < `* / %` < unary `!`; `core_to_text` round-trips them. Graph
  lowering converts `And`/`Or`/`Not` from bool properties or connected bool
  values to `CoreType::Bool` binds and refuses non-bool/missing inputs; logic
  nodes inside dynamic branches follow branch-local value rules (allowed when
  branch-local, with shared-tail or conditional branch-local `GraphResult`
  final results).
- **SHA-256 (`HashSha256`)**: `ExprKind::HashSha256 { input }` hashes raw
  `Bytes` or the UTF-8 bytes of `Text` and returns the 32-byte digest as
  `Bytes`; other runtime values abort `type_mismatch` (`expected: "bytes or
  text"`). Rust uses `sha2`; Lean `Semantics.sha256Bytes` is a pure Lean
  implementation (keep both in lockstep via the differential `hash` scenario).
  CCL built-in `sha256(expr)` prints/parses/lowers; graph lowering accepts a
  string `input` property or connected bytes/text/address value and notes that
  GraphExecutor returns hex text while CoreIR stores typed bytes.
- **Ed25519 (`VerifySignature`)**: `ExprKind::VerifySignature { message,
  signature, public_key }` (CBOR/JSON `verify_signature`) accepts a `Bytes` or
  UTF-8 `Text` message and `Bytes` signature/public key (`type_mismatch`
  otherwise), returning `Bool`; malformed signature/key bytes verify as
  `false`. Rust verifies with `ed25519-dalek`; Lean models verification as a
  host oracle via `Caller.verifiedSignatures`, and differential scenario JSON
  carries `CallerJson.verified_signatures` (valid triples) so both interpreters
  agree. CCL built-in `verify_signature(message, signature, public_key)`
  prints/parses/lowers and `from_core` round-trips it. Graph lowering accepts a
  UTF-8 string `message` property or connected bytes/text/address value and
  hex string `signature`/`public_key` properties (or connected `bytes`),
  defaulting missing inputs to empty bytes (false), setting the result port as
  value-producing and `last_value`; bad hex/types are refused. The CoreIR WASM
  back end emits `env.baals_verify_signature` with
  `(pubkey_ptr, pubkey_len, msg_ptr, msg_len, sig_ptr, sig_len) -> i32` and
  treats only result `1` as true. Legacy graph->AST WASM keeps its byte
  descriptor helper for the legacy path.
- **DecodeProof (`DormancyProof` JSON)**: the node and compiler share
  `proof::parse_dormancy_proof` / `parse_dormancy_proof_node`. Graph lowering
  folds a constant `proof_json` property into `ExprKind::Const` binds for
  `chain_id`/`address` (text) and `dormant_since_block` (`u128`) and flows
  through `flow_out`; connected `proof_json`, missing/non-string properties and
  malformed/missing proof fields are refused. Runtime proof JSON decoding still
  needs a BaaLS host function.
- **Local Resurgence nodes**: graph lowering handles `CalculateDormancyScore`
  as checked `u128` `CheckedBinOp` arithmetic for
  `(age_score * 4 + liquidity_score * 3 + governance_score * 3) / 10` (fixed
  4/3/3 weights, missing inputs default to 80/70/60, inputs are non-negative
  integer properties or connected `u128` values, no `last_value`/`GraphResult`
  because the legacy output port is `dormancy_score`); `NormalizeDeadCoinRisk`
  as two `ExprKind::Const` binds for `normalized_score = raw.min(100)` and
  `risk_label` (`>80` `"Abandoned"`, `>50` `"Dormant"`, else `"Active"`) using a
  constant `raw_score` property or default `50` (connected/dynamic `raw_score`
  is refused because CoreIR v1 has no value-producing branch); and
  `EmitDormancyOracleResult` as an empty `DormancyOracleResult` event with
  `Effect::Emit` and a `token` text output mirroring `token_address`
  (default `"0x0"`). Remaining ChronoNode/network Resurgence nodes and dynamic
  `DecodeProof` stay refused.
- **Events and revert**: `Stmt::Revert { reason }` aborts the call atomically
  (`AbortReason::Reverted(reason)` / JSON `reverted`), discarding storage,
  state, events and sends; Rust/Lean interpreters, Lean checker, CCL
  `revert "<reason>"` (string literal, no statements after revert in a block)
  and `from_core` round-trip it. Graph lowering converts `EmitEvent` to
  `Stmt::Emit` with a constant identifier event name, empty payload and
  `Effect::Emit` (refusing dynamic/non-identifier names, connected `event_data`
  or non-empty payload properties) and `Revert` to `Stmt::Revert` with
  unreachable flow skipped (refusing connected reasons and missing/non-string
  properties).
- **Environment**: `ExprKind::ContractId`, `BlockHeight`, `Now` and `Payment`
  read `Caller.contract_id` (text), `Caller.block_height` (uint),
  `Caller.block_timestamp` (uint) and `Caller.payment` (uint, linear `Native`
  payment in CCL); missing values abort `MissingEnv(name)` / JSON
  `missing_env`. `CallerJson`/Lean `Differential` carry the same fields
  (heights/timestamps/payment as decimal strings). `Now` requires
  `Effect::Now` (`uses now`) in the Lean checker and CCL. CCL expressions add
  reserved words `contract_id`, `block_height`, `now` and `payment` (linear,
  bound lazily on first use, exactly-once consumed, refused in specs/guards
  and by the WASM backend until BaaLS has a call-value host function); graph
  lowering converts
  `GetContractId`/`GetBlockHeight`/`GetBlockTimestamp` with fallback notes
  (zero address / 0 / wall clock), adds `Effect::Now`, and refuses legacy
  `contract_id`/`height` property overrides.
- **Messages and sender**: `GetSender` lowers to `ExprKind::CallerAddress`
  (`CoreType::Address`; CoreIR aborts `unauthorized` without a caller address
  while legacy `GraphExecutor` returns the zero address). `CallContract`
  lowers to a value-less `SendMessage` with a constant identifier method route
  and `contract_address` recipient (string or connected text/address) plus
  `Effect::Send(route)`; it refuses dynamic/connected/non-identifier methods,
  connected or non-empty `arguments` and messages inside dynamic branches.
  `TransferValue` lowers to route `native` with `AssetTransfer { asset:
  "Native", amount }` (amount from `resolve_int_input`, recipient from
  `resolve_text_input`, `Native` declared as a `Coin`) plus
  `Effect::Send("native")`. CCL supports `send route to recipient` (no value),
  `send route(args) to recipient`, `send route to recipient asset Asset(amount)`
  and the linear `<-` form, with
  `sender`/identifier/text-literal recipients and empty `uses` for pure
  handlers; `core_to_text` round-trips all variants.
- **CoreIR WASM back end**: `src/core/wasm_backend.rs` compiles the lowerable
  CoreIR subset to deterministic `baals-wasm-v1` WASM (WAT via `wat::parse_str`):
  one or more uniquely named handlers (`memory` reserved), `by anyone`, no
  sends; handler params `uint`/`int`/`bool`/`text`/`address`/`bytes`; storage
  maps with `text`/`address` (UTF-8), `bytes` (raw), `u128`/`int` (16-byte LE;
  `int` keys two's complement) or `bool` (one byte) keys and `u128 | asset |
  int | text | address | bool | bytes | unit` values, including bounded maps
  with `max_entries` (`$bounded_put`/`$bounded_storage_take` plus reserved
  count/presence keys; unbounded-map code paths and golden WASM stay
  unchanged);
  signed `int` helpers (`$i128_add`/`sub`/`mul`/`divrem`/`cmp`) check i128
  overflow/underflow/div-by-zero/`MIN op -1`; unit values have tag 0 and only
  support equality; handler typestate (`states`/`initial_state`/`in_state`/
  `next_state`/`SetState`) persisted under the reserved NUL-prefixed key
  `b"\0canvas.typestate"` with wrong/undeclared states trapping; constants,
  `Param` binds, checked u128 and signed i128 binops, `Compare` (equality
  across supported types, ordering on matching uint/int/text, unit equality),
  `And`/`Or`/`Not`, `CallerAddress`/
  `ContractId`/`BlockHeight`/`Now`, `HashSha256`, `VerifySignature`,
  `StorageGet`, `StorageTake`, `AssetMerge` and linear binds, `PutStorage`,
  `Emit`, `Revert`, run-time `If`.
  `Payment` (no BaaLS call-value host function) and `AssetBurn`/`AssetMint` (no
  capability host function) are refused with reasons.
  Each handler is exported under its CoreIR name with BaaLS's
  `(args_ptr, args_len) -> i32` ABI; arguments are bincode `Vec<Vec<u8>>`
  (u64 LE count, then u64 LE length + raw bytes per arg) with canonical per-param
  bytes: 16-byte LE uint/int, 1-byte bool (0/1), raw UTF-8 text/address, raw bytes.
  The decoder traps on wrong arity, wrong width, non-0/1 bools, trailing bytes,
  overflow or args overlapping static data, and copies text/bytes payloads out
  of the argument buffer before the handler runs. A single parameterless `main`
  handler keeps the legacy `$main_impl` bytes; contracts without a `main`
  handler export a fail-closed trapping `main` so BaaLS fallback dispatch for
  unknown methods cannot run another handler. Values are 24-byte slots (16-byte
  payload + tag) in linear memory with a bump allocator and 16-page cap.
  Storage keys are `<map name> 0x00 <encoded key>` (`$build_key` for text,
  `$build_key_typed` emitted only when non-text keys are used); amount maps
  read-modify-write with checked add, `StorageTake` subtracts with checked
  underflow and removes zero balances with `env.baals_storage_remove`, scalars
  overwrite/default; values encode as 16-byte LE u128, 1-byte bool, or raw
  text/bytes. `WasmRuntime::call`/`call_with_storage` dispatch method → `_method`
  → `main` with raw BaaLS args; `simulate`/`simulate_with_storage` call `main`
  with no args. Events use the UTF-8 name as topic and tag-prefixed operands as
  data (`tag`, 16-byte uint, 1-byte bool, or 4-byte LE length + raw bytes).
  `Revert` calls `env.baals_revert` then returns (do not trap, or the runtime
  loses the reason). Each handler writes the last top-level `GraphResult`
  uint/bool low limb (else 0) as 8-byte LE i64 at offset 0 and returns 8;
  address reads hex-encode the 32 host bytes to 64 chars. Unsupported forms are
  refused with reasons; artifact build does not fall back to legacy WASM once
  CoreIR lowering succeeds.
- **CCL statements/literals and `take_all`**: `let` of a literal or parameter
  lowers to an explicit CoreIR `Bind` (`Const`/`Param`) and `core_to_text`
  round-trips it (all literals included: `()` = `Literal::Unit`, negative
  literals and non-negative `int(N)` = `Literal::Int`); explicit typestate is
  `state <- <State>` (`Stmt::SetState`, state must be declared; a storage map
  named `state` still parses `state.put(...)`); `map.take_all(key)` is sugar
  lowering to `StorageGet` + linear `StorageTake` (prints back as the
  equivalent `get`+`take`, so CoreIR round-trips exactly). Optional handler
  guards use `when <expr>` (printed after `uses`): lowering emits a leading
  `Not` bind plus `if !guard { revert "when guard failed" } else { }`, so a
  false guard aborts atomically before the body/`next_state` and a non-boolean
  guard aborts with `type_mismatch`; guards cannot consume linear values and
  `now` in a guard still requires `uses now`. Repeatable `requires` clauses
  lower before the body and `ensures` clauses after the body as the same
  `Not`+`if`+`Revert` checks (`"requires failed"`/`"ensures failed"`), aborting
  atomically before `next_state`/sends; specs reject linear values (including
  consumed locals and linear values nested inside larger expressions) and
  still require `uses` effects. Repeatable contract-level `invariant <expr>`
  clauses (printed after the `storage` block) append the same post-body checks
  to every handler with `Reverted("invariant failed")`, require every handler
  to declare the effects they read, and refuse handler parameter/local
  references (`Expr::Ident`) at contract lowering. Repeatable
  `limit <expr> <= <bound> per call|day` clauses run before the body:
  `per call` checks `value <= bound`; `per day` requires `uses now`, adds a
  generated `__limit_<handler>_<limit>: Map<u128, u128>` storage field keyed by
  `now / 86_400` with automatic read/write `uses`, checks `current + value <=
  bound` via checked add and stores `value` in the day bucket on success;
  failures revert with `Reverted("limit exceeded")` atomically. Limits reject
  signed int literals and static constant violations, and are non-linear.
  `payment` lowers lazily to a linear `ExprKind::Payment` bind (implicit
  `Native` asset), refuses double use/drop/spec use and reserved parameter or
  local names, and is accepted by Rust/Lean/CoreIR but refused by the WASM
  backend (no BaaLS call-value host). `Asset.burn(cap, value)` consumes a live
  linear value of the named asset under a `by role <Role>` handler, lowers to
  a non-linear `Bind` of `ExprKind::AssetBurn { asset, cap, value }`, refuses
  missing capability, wrong asset, non-linear/dropped/reused values, and is
  accepted by Rust/Lean/CoreIR/CCL but refused by the WASM backend (no
  capability host function). `ensures` supports pre-handler
  `old(<expr>)` snapshots: lowering rewrites
  each occurrence to a pre-body `Expr` snapshot lowered after pre-body checks
  and before the body, stores it under an internal placeholder local, and uses
  it in the postcondition; nested `old`, `old` outside `ensures`, body locals
  in `old`, linear values, and undeclared effects are refused. Static spec
  checking is wired as `ccl prove` / `ccl::analyze_specs`: a conservative
  built-in linear-arithmetic symbolic checker (Fourier-Motzkin over rationals)
  proves/refutes constant/linear `requires`/`ensures`/`invariant` clauses plus
  products of known unsigned nonnegative expressions compared against
  constants (sign abstraction; signed operands and general nonlinear clauses
  stay `unproven`), and reports everything outside that fragment `unproven`
  (`canvas.ccl-spec.v1`);
  unproven `ensures`/`invariant` clauses additionally get a bounded
  model-checking pass using the CoreIR `Interpreter` over deterministic
  parameter samples (isolated clause via cloned contract), attaching a
  concrete `SpecCounterexample` witness and marking them `refuted` when found.
  Full external SMT (nonlinear/bit-vector/real model generation) remains
  unsupported. General value-flow analysis is implemented in `ccl analyze`.
- **Storage schema compatibility**: `src/core/schema.rs`
  (`check_schema_compatibility(&old, &new)`) compares lowered CoreIR contracts
  and allows only appended storage fields and states while preserving order,
  names, types, effective initial state and uniqueness; violations are
  deterministic messages. CLI `ccl check-upgrade --old <old.ccl> --new
  <new.ccl> [--json]` lowers and checks both files, prints added fields/states
  or `incompatible:` lines, emits `canvas.schema-compat.v1` JSON with both
  CoreIR hashes, and exits non-zero on violations. Generated per-day limit
  counter maps are real lowered storage fields and participate in the layout.
  `artifact::verify_artifact_manifest_upgrade` (CLI `artifact verify
  --upgrade-from <previous>`) verifies the new bundle, loads lowered CoreIR
  from both bundles (directories or packed archives, checking graph hash,
  safety-report hash, `core_ir_hash`, `cbor_size_bytes` and `core.cbor` bytes
  against the graph), runs the same compatibility check, refuses incompatible
  upgrades with joined violation messages, and records the compatible
  `SchemaCompatibility` in `ArtifactVerifyOutput.schema_compatibility`.
- **Static value-flow analysis**: `src/core/value_flow.rs`
  (`analyze_value_flow(&CoreContract)`) runs a conservative interval abstract
  interpreter over handler bodies and queues: params/storage/env reads are
  `[0, u128::MAX]`, checked arithmetic uses saturating interval ops, `If`
  branches join unless the condition is a constant bool, `StorageTake` /
  `AssetMint` inherit the `amount` interval, `AssetMerge` adds intervals, and
  sends are bounded per message plus summed per asset (`AssetFlowTotal.max =
  None` on >u128 sum overflow). `src/ccl/value_flow.rs`
  (`analyze_value_flow(&Contract)`) attaches each handler's `limit ... per
  call|day` clauses against statically constant u128 bounds with statuses
  `within_limit` / `exceeds_limit` / `unproven` (dynamic bounds and straddling
  intervals are unproven; `per day` compares one call's outgoing total while
  the runtime counter enforces the daily cap). CLI `ccl analyze --input
  <file> [--json]` emits text or `canvas.ccl-value-flow.v1` JSON with decimal
  string u128 bounds. CoreIR-lowered artifact builds embed the deterministic
  `value_flow` report (`canvas.value-flow.v1`) in `safety-report.json` (so it
  is covered by the signed report hash); `artifact verify` recomputes
  `analyze_value_flow(&lowered.contract)` and rejects missing/tampered
  sections, while `not_lowerable` reports must omit `value_flow`. The
  `storage_rw` golden `safety_report_hash` was regenerated intentionally for
  this field; WASM/WIT/ABI/graph hashes and `dormancy_oracle` are unchanged.
- **`ccl compile`**: CLI parses CCL, lowers to CoreIR, compiles through the
  CoreIR WASM back end, validates against `baals-wasm-v1`, writes `--out`, and
  with `--check` requires `core_cli` to accept canonical CoreIR; `--json`
  reports hashes/imports/exports/size/`lean_checked`; back-end refusals fail
  without writing WASM.
- **Compiler CLI backend**: `Compiler::compile_with_coreir` (used by CLI
  `compile`, `monitor profile`, `deployment plan`, staged rollout deployment,
  the Tauri `compile_contract`/`monitor_compile_profile` commands, deployment
  managers and `sdk` graph compilation) lowers the graph with
  `graph_lowering::lower_graph` and compiles
  with `core::wasm_backend::compile_core_contract` when lowerable, recording
  `metadata.backend = "coreir"` + `core_ir_hash`; non-lowerable graphs fall back
  to legacy `Compiler::compile` (`backend = "legacy"`). Lowerable graphs the
  WASM back end refuses fail with the back-end reason (no silent fallback).
- **EVM Solidity prototype**: `src/evm/mod.rs`
  (`compile_core_to_solidity`, schema `canvas.evm-solidity.v1`, pragma
  `^0.8.30`) emits Solidity for a narrow CoreIR subset: `by anyone` handlers,
  `by role <Role>` handlers and `by actor <Actor>` handlers, native `Native`
  sends and value-less `CallContract` route calls with locked write handlers,
  typed contract typestate (declared states indexed into
  `uint256 _canvasState`, constructor initial state, `in_state` require,
  `next_state` post-body assignment, `SetState` assignment; undeclared states
  refused), u128/i128/bool/address/text/bytes/asset values,
  scalar maps (amount maps use checked `+=`/`take` subtraction, scalar maps
  overwrite), including bounded maps (`max_entries: Some(N)`: `_canvasPresent_s_<name>`/
  `_canvasCount_s_<name>` markers/counts, `"map full"` on new key at capacity,
  existing-key updates allowed, zero values present, bounded take clears/
  decrements at zero). Checked arithmetic, comparisons, logic,
  `CallerAddress`, `ContractId` (`address(this)`, Solidity `address`), checked
  block height/time conversion via `_toU128(block.number)` / `_toU128(block.timestamp)`,
  `AssetMerge`, OpenZeppelin `AccessControl` role guards (`onlyRole(keccak256(bytes("<role>")))`,
  constructor grants `DEFAULT_ADMIN_ROLE`, admin uses inherited `grantRole`/
  `revokeRole`/`hasRole`; inherited function names refused),
  capability-gated `AssetMint { asset, cap, amount }` only when the asset is
  declared and handler guard is exactly `by role <cap>` (onlyRole enforces
  membership; expression lowers to checked uint128 amount, no supply tracking),
  `AssetBurn { asset, cap, value }` under matching `by role <cap>` and declared
  asset with a uint128 value operand (returns unit), `by actor <Actor>` mapped
  to dedicated AccessControl roles `keccak256("canvas.actor:<Actor>")` with
  onlyRole guards and admin grant/revoke/rebind (collision with a declared or
  used CoreIR role name `canvas.actor:<Actor>` is refused), `unit` represented as
  Solidity `uint8(0)` for literals/binds/event payloads with equality/inequality
  supported (ordering on unit/bool refused), `Payment` as `_toU128(msg.value)`
  with all handlers of a payment-using contract generated `payable` (zero-value
  calls map to `Some(0)`; missing-payment distinction is not representable in
  EVM), native `SendMessage` route `"native"` with declared `Native` asset,
  address recipient and uint128 amount executed after body/next_state via
  `_canvasSendNative` (recipient failure reverts `"native send failed"`);
  contracts with sends add `_canvasNonReentrant` to write/send/next_state/
  PutStorage/SetState handlers (lock slot keccak256("canvas.reentrancy.lock");
  read-only open); value-less non-native route calls use
  `_canvasCallRoute(recipient, bytes4(keccak256("<route>()")))` (address
  recipient/identifier route no-arg selector, `"call failed"` on failure, same
  lock); custom routes with value, invalid routes, text recipients/amounts,
  value-less native messages or non-Native assets refused,
  `HashSha256` for text/bytes via `_canvasSha256(bytes memory)` calling EVM
  `sha256` precompile -> 32-byte `bytes` (address operands refused),
  `StorageGet`/`StorageTake`/`PutStorage`, events, `Revert`, branch-local
  codegen and run-time `If`. `StorageTake` checks affordability, subtracts
  requested, reverts `"insufficient balance"` if short, binds actual removed
  amount. It is available from the library and
  `canvas-contracts evm compile --input <graph.json|file.ccl> --out <file.sol>
  [--ccl] [--json]` (graph validation + CoreIR lowering, optional CCL parse/
  lower, JSON report `canvas.evm-compile-report.v1`; refusals do not write
  output). `src/evm/artifact.rs` adds `canvas.evm-artifact.v1` packaging:
  `evm package --input ... --out <DIR> [--ccl] [--json]` writes `contract.sol`,
  lossless `core.json`, canonical `core.cbor` and `canvas.evm-artifact.json`
  into a non-existent/empty directory (report
  `canvas.evm-package-report.v1`), and `evm verify --manifest <FILE> [--json]`
  recomputes fixed file names, sizes/hashes, parses `core.json` as
  `CoreContract`, checks canonical CoreIR bytes/`core_ir_hash`, contract/
  handlers, and byte-for-byte Solidity regeneration from `core.json` (report
  `canvas.evm-artifact-verify.v1`, seven checks). Recorded graph/CCL provenance
  hashes are shape-checked only because original input is not bundled; the
  source artifact is unsigned and contains no solc bytecode/ABI or deployment
  receipts. Library API: `evm::{package_evm_artifact, prepare_evm_artifact,
  write_evm_artifact, verify_evm_artifact, read_evm_artifact_manifest}`.
  `src/evm/build.rs` adds pinned-solc build packaging:
  `evm build --input ... --out <DIR> [--ccl] [--solc-script <FILE>] [--json]`
  writes the source artifact plus canonical `contract.abi.json`,
  `contract.bytecode.hex`, `contract.runtime.hex` and `canvas.evm-build.json`
  (`canvas.evm-build.v1`, report `canvas.evm-build-report.v1`), using Node
  helper `frontend/scripts/evm_solc.cjs` with pinned solc 0.8.30, optimizer
  disabled/runs 200, evmVersion cancun and recursive OpenZeppelin import
  resolution; helper override `--solc-script`/`CANVAS_EVM_SOLC_SCRIPT`, Node
  `CANVAS_NODE`. Builds compile before writing, refuse non-empty output without
  modifying existing files, and clean up only build-owned directories.
  `evm verify-build --manifest <FILE> [--trusted-signers FILE] [--json]`
  (report `canvas.evm-build-verify.v1`, 10 checks) verifies source/files/settings
  and recompiles to require byte-identical ABI/creation/runtime bytecode;
  `evm sign-build` writes/appends a detached hybrid Ed25519+ML-DSA-65
  `canvas.evm-build.sig.json` (canonical-manifest domain
  `canvas.evm.build.sig.v1`, bound manifest/contract/source/bytecode/runtime
  hashes, refuses mixing builds). Trust requires a listed hybrid signer
  (classical-only never satisfies; unsigned reports omit `signature`); signing
  does not recompile or broadcast. Bundles remain unsigned by default, carry no
  deployment receipt and do not embed imports; verification requires Node/solc/OZ.
  Library API: `evm::{build_evm_artifact, verify_evm_build,
  verify_evm_build_with_trust, sign_evm_build, verify_evm_build_signatures,
  read_evm_build_manifest, EvmSolcCompiler, EvmSolidityCompiler,
  EvmBuildSignatureFile}`.
  `evm::compile_graph_to_solidity(&graph, &Config)` / `EvmGraphCompilation`
  is the shared graph-input helper (validation errors, lowering/backend
  refusals, canonical graph hash, CoreIR hash, lowering notes, source) used by
  CLI graph commands and desktop preview.
  Desktop preview: Tauri `evm_compile_graph` in `frontend/src-tauri/src/main.rs`
  calls that helper and returns contract name/source/size/`sha256:` hash/CoreIR/
  graph hashes/backend schema/pragma/notes (no files); `TauriService.
  evmCompileGraph` backs **EvmPanel** opened by toolbar **Solidity** (copy,
  download `.sol`, graph-change clear, refusal `role="alert"`).
  Desktop source-artifact packaging/verification: `evm_package_graph` (shared
  helper + `package_evm_artifact`, returns `{artifact_dir, manifest_path, files,
  manifest}`, refuses non-empty output), `evm_verify_artifact` (seven-check
  report) and `evm_default_artifact_dir(contract_name)` (Downloads/
  `<sanitized>.evm`, ASCII/`_`/`-`, empty -> `contract.evm`) are registered;
  `TauriService.{evmPackageGraph, evmVerifyArtifact, evmDefaultArtifactDir}`
  back panel **Artifact folder** (prefilled/editable), **Package & verify**
  (contract/manifest/files/core hash card; failures role=alert) and **Manifest
  path**/**Verify manifest**; graph change resets artifact state. Tauri unit
  tests (7) cover
  compile success + `dormancy_oracle` refusal, package→verify round-trip,
  non-empty output preservation, tamper/default-folder checks, dry-run and async
  mock-RPC deploy plus offline/online receipt verification and receipt
  signing/trusted verification (commands use `block_on`).
  Desktop build: Tauri `evm_build_graph` (shared helper + `build_evm_artifact` +
  `EvmSolcCompiler::resolve(None)`; same 8 files as CLI),
  `evm_verify_build_command` (10-check report), `evm_default_build_dir`
  (Downloads/`<sanitized>.build`) + `TauriService.{evmBuildGraph,
  evmVerifyBuild, evmDefaultBuildDir}` back panel **Bytecode build (pinned
  solc)** (Build folder, Build ABI & bytecode & verify, Build manifest path,
  Verify build; role=alert errors/graph reset). Needs local Node + frontend
  pinned solc 0.8.30/OZ; not bundled. Tauri build test (skips if Node/solc
  unavailable)
  covers build→verify round-trip and ABI tamper rejection.
  Desktop dry-run: Tauri `evm_plan_command(manifest, deployer?)` + panel
  optional **Deployer address**/**Dry-run local deployment** show local
  address/gas/runtime match/`broadcast: false`; invalid deployer alerts/clears.
  Local dry-run: `evm plan --manifest <build>/canvas.evm-build.json
  [--deployer <ADDR>] [--solc-script FILE] [--harness-script FILE] [--json]`
  runs verify-build, deploys recorded bytecode via prebuilt-mode ethereumjs
  harness on ephemeral Cancun EVM, requires runtime == `contract.runtime.hex`,
  emits `canvas.evm-deployment-plan.v1` (local network/hardfork,
  `broadcast: false`, address/gas/hashes, notes); no signing/broadcast/receipt.
  `src/evm/plan.rs`, CLI `evm plan`.
  RPC deploy: `evm deploy` runs verify-build (+`--trusted-signers`), signs an
  EIP-1559 creation tx locally (`frontend/scripts/evm_tx.cjs`,
  `@ethereumjs/tx`), broadcasts over JSON-RPC, derives chain/nonce/fee/estimate
  unless overridden, polls the receipt, requires status 1 + expected sender+
  nonce contractAddress, optional `--confirmations N`/`--finalized` waits
  (`eth_blockNumber`, finalized block, canonical receipt-block hash;
  `--finality-timeout-seconds`), then `eth_getCode` == runtime and writes
  `canvas.evm-deployment-receipt.v1` (`confirmations`, `required_confirmations`,
  `finalized`, optional finalized block number/hash; no key/raw tx/RPC URL
  stored; legacy receipts default to 1 confirmation/unfinalized; failures write
  no receipt; existing receipts refused pre-RPC). 7 tests in
  `tests/evm_deploy_tests.rs` (4 deploy + 2 verify-receipt + 1 sign-receipt) use
  `evm_mock_rpc.cjs` (head/finalized/canonical/finalized-history simulation);
  `src/evm/deploy.rs`.
  Desktop deploy: Tauri `evm_deploy_command(EvmDeployRequest)` runs the blocking
  deploy body on `spawn_blocking` (camelCase request; key only env/file refs;
  `parse_wei_amount`, `TrustedSigners::load`) + `TauriService.evmDeploy` + panel
  **Network deployment (JSON-RPC)** (RPC URL/chain/timeout, key env/file,
  trusted signers; advanced nonce/gas/fees/receipt-out/confirmations/finality
  timeout/finalized) with receipt card (confirmations/finalized/block) and
  role=alert errors, reset on graph/build. CDP verified wrong-chain alert,
  finality receipt card/capture; Vite watcher ignores `src-tauri/**`. Automatic
  retry/replacement and deeper reorg monitoring remain unimplemented
  (CLI/desktop `evm deploy` are real RPC paths); value-bearing non-native
  routes, typed cross-contract arguments/returns, composite types and
  `VerifySignature` are refused with reasons.
  Receipt verify: `evm verify-receipt --receipt FILE [--manifest FILE]
  [--rpc-url URL] [--chain-id N] [--confirmations N] [--finalized]
  [--finality-timeout-seconds N] [--trusted-signers FILE] [--json]` (no
  key/broadcast) re-verifies build + manifest sha256, receipt invariants and
  deployer+nonce address (`evm_tx.cjs` contract-address); explicit RPC (no env
  fallback) also checks chainId, tx receipt, `eth_getCode` at receipt block,
  canonical receipt/recorded finalized blocks and finality. Report
  `canvas.evm-receipt-verify.v1` (`mode`, 4 offline/11 online checks, receipt,
  optional rpc/signature status/counts/trusted signers, 3 notes); unsigned by
  default. Tauri
  `evm_verify_receipt_command` (spawn_blocking, optional `trustedSigners`) +
  `TauriService.evmVerifyReceipt` + panel **Verify deployment receipt**
  (prefills deploy fields; blank RPC = offline; card/alert).
  Receipt sign: `evm sign-receipt --receipt FILE (--key-file|--key-env)
  [--pq-key-file|--pq-key-env] [--classical-only]` (no RPC/deploy key) writes/
  updates sibling `canvas.evm-deployment-receipt.sig.json`
  (`canvas.evm-receipt.sig.v1`: receipt sha256 + bindings + hybrid Ed25519+
  ML-DSA-65 entries; domain `canvas.evm.receipt.sig.v1\n`, ML-DSA context
  `canvas-evm-receipt-v1`); never modifies receipt, appends for same receipt
  and refuses mixing. Present sidecars validated; `--trusted-signers`
  requires listed hybrid (Ed25519-only never counts). Tauri
  `evm_sign_receipt_command` (env/file refs; snake_case
  `{receipt, signature_path, entry}`) + `TauriService.evmSignReceipt` + panel
  **Sign deployment receipt** (env/file refs, classical-only, result card/no
  seeds/RPC). 7 evm_deploy tests; CDP signed card, `valid_untrusted` offline,
  trusted online 11 checks.
  `frontend/package.json` pins dev dependencies `solc@0.8.30`,
  `@ethereumjs/{evm,common,statemanager,tx,util,block}@10.1.3`,
  `@noble/hashes@2.5.0` and `@openzeppelin/contracts@5.6.1`;
  `tests/evm_backend_tests.rs` (11 tests) compiles fixtures/token/typestate/
  bounded-map contracts; refusal/source tests cover unsupported storage/types/
  states/signature, guards/assets/Payment, actor roles, native send/lock/routes
  and shared graph helper hashes/notes/refusals.
  `tests/evm_execution_tests.rs` (16 tests) runs pinned-solc bytecode on local
  ethereumjs Cancun via `frontend/scripts/evm_harness.cjs`, comparing events,
  storage, revert atomicity/typestate and environment with CoreIR across
  fixture/token/payment/escrow, guards, typestate, bounded maps, hashing,
  environment, reentrancy and value-less `CallContract` scenarios. See
  `docs/reference/evm-backend.md`.
  The test-only harness covers ABI words/indexed topics, headers, OZ imports,
  values, raw map slots/balances, optional aux contract, prebuilt bytecode+abi
  and deployGasUsed/deployedCode.
  `tests/evm_cli_tests.rs` (9 tests) covers `evm compile`/`evm package` reports
  and tamper/refusal paths, and `evm build`/`evm verify-build` with ABI,
  creation/runtime bytecode, `canvas.evm-build.v1` + 10 checks, missing-helper/
  non-empty refusal, tamper detection plus self-consistent rewrite recompilation
  checks, `evm sign-build` hybrid/trust refusal and `evm plan` local dry-run
  schema/parity/custom-invalid deployer/tampered-build refusal (skips without
  solc/Node). See `docs/reference/evm-backend.md`.
- **Artifact CoreIR/checker**: `artifact build` writes `core.cbor`, a
  deterministic `safety-report.core_ir` section, and (when lowering succeeds)
  `contract.wasm` via the CoreIR WASM back end with a back-end note; unsupported
  graphs record `not_lowerable` + reason and keep the legacy graph→AST→WASM
  path. The Lean `core_cli` checker is mandatory for lowerable builds: located
  via `CANVAS_LEAN_CORE_CLI`, next to the `canvas-contracts` executable (release
  archives ship `core_cli(.exe)` there), or `lean/.lake/build/bin/core_cli`
  under the crate source directory (never the current working directory, so a
  checked-out project cannot supply its own checker); missing/refused/error
  fails the build. `artifact verify` re-runs the checker on the canonical
  CoreIR and fails closed if it is missing or refuses: the stored
  `core-check.json` is never trusted on its own. It writes `core-check.json` including
  `checker_sha256` (binary SHA-256), and its canonical hash is bound in
  `manifest.validation.core_check_hash`; it stays outside the reproducible
  safety report. Never put checker availability in the safety report;
  `artifact verify` re-derives `core.cbor` and validates the bound sidecar
  (including a well-formed `checker_sha256`). Verification also requires
  `graph.canonical.json` to match `graph.json`, recompiles `contract.wasm` and
  the ABI deterministically from the graph, checks `node-pack.lock` against
  the graph, cross-checks safety-report/manifest status (`pass`), warnings/
  errors, WASM metrics and graph counts, requires `core_check_hash` for
  lowered bundles, and accepts `not_lowerable` only when lowering fails with
  the recorded `reason` and no lowered metadata/notes/`core.cbor` remain.
  `safety-report.json` includes a deterministic sorted `trust_assumptions`
  array derived from crypto graph nodes/WASM imports (`VerifySignature`/
  `env.baals_verify_signature` → `Ed25519 signature verification (classical)`,
  `HashSha256`/`env.baals_hash_sha256` → `SHA-256 hashing`); verify requires
  the field and rejects any mismatch with the derived list.
- **Frontend hooks**: keep route-level components separate when they use
  different hook sets (React hook-order rule). `EditorApp` and `RegistryLayout`
  in `App.tsx` are separate for this reason.
- **Frontend → Tauri graph shape**: the canvas store holds React Flow style
  nodes/edges; `tauriService.toBackendGraph` converts them to
  `canvas.graph.v1` (UUID node ids, `node_type`, `connections`) before calling
  `analyze_patterns`, `validate_graph`, `compile_contract` or `debug_start`.
- **Artifact registry / archive commands**: Tauri `AppState.registry` stores
  real `ArtifactRecord`s built by `export_audit_bundle`; `list_artifacts`,
  `get_artifact` (matches id/wasm/graph/manifest/safety-report hash or WIT
  package) and `archive_artifact(graphHash)` (packs/submits via ChronoNode
  `submit_artifact_bundle`, never fabricates mock archive receipts) back the
  Registry pages in `RegistryPages.tsx` (Projects, Graph, Artifact, Manifest,
  WIT Interface, Security Report). The UI has loading/empty/error states and
  archive action; no static mock project/artifact/WIT/safety content remains.
- **Windows line endings**: `.gitattributes` enforces `* text=auto eol=lf`.

## Testing the Desktop App

`npm run tauri dev` from `frontend/` builds `frontend/src-tauri` and opens the
window. WebView content is not exposed through Windows UI Automation by default;
for automated checks, launch with
`WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9222` and attach
via CDP to `http://127.0.0.1:9222/json/list`, or take screenshots with
PowerShell (`System.Drawing`). The Registry is reachable from the editor's
**Registry** toolbar button.

## Known Gaps (see plan.md)

- ChronoNode nodes, network/external Resurgence nodes and dynamic `DecodeProof`
  inputs still lack BaaLS host functions, so graphs using them are
  simulation-only. ChronoNode fetch/verify and Resurgence simulation nodes are
  client-backed/input-driven and verify block/dormancy proofs locally via
  `src/proof.rs`; local Resurgence nodes (`CalculateDormancyScore`,
  constant/default `NormalizeDeadCoinRisk`, `EmitDormancyOracleResult`) lower
  and build through the CoreIR back end; connected/dynamic `raw_score` is
  refused.
- The desktop AI panel runs the local rule-based `analyze_patterns` pre-audit
  (advisory, not part of the signed safety report); there is no external LLM
  integration.
- Coverage-guided cargo-fuzz targets require nightly + `cargo install
  cargo-fuzz` to run; their bodies are smoke-tested in normal CI. Deterministic
  parser/WASM hardening lives in `tests/hardening_property_tests.rs` (proptest
  + mutation fuzz) and `tests/malicious_wasm_tests.rs` (hostile WASM corpus
  against `baals-wasm-v1`). Signed release manifests are implemented
  (`docs/reference/releases.md`).
- `artifact build` emits WASM via the CoreIR back end for CoreIR-lowerable
  graphs (arithmetic, logic `And`/`Or`/`Not`, constant/run-time `If`,
  `Map<text, u128 | asset | text | address | bool | bytes>` storage, linear
  `StorageTake`/`AssetMerge` amount operations, `GetSender`/`GetContractId`/
  `GetBlockHeight`/`GetBlockTimestamp`, `HashSha256`, `VerifySignature`,
  constant `DecodeProof` folding, local Resurgence nodes
  (`CalculateDormancyScore`, constant/default `NormalizeDeadCoinRisk`,
  `EmitDormancyOracleResult`), `EmitEvent`/`Revert`) and
  keeps the legacy graph → AST → WASM path for non-lowerable graphs
  (`mixed_storage`; `DormancyOracle` now lowers through CoreIR). Graphs that
  lower only to CoreIR forms the WASM back end
  refuses (e.g. `CallContract`/`TransferValue` queued sends, since
  `baals-wasm-v1` has no send/transfer host function; `AssetMint`,
  non-`anyone` guards, unsupported parameter types and decimal keys/values are
  also refused) fail artifact build with a back-end
  reason. Handler parameters and multiple handlers are supported by the CoreIR
  WASM backend and `ccl compile`; `int`/`unit` values, literals, keys,
  parameters and signed arithmetic are supported too. `core_cli` is not
  embedded in the artifact bundle or the `canvas-contracts` binary; release
  archives must ship `core_cli(.exe)`
  alongside `canvas-contracts` (or set `CANVAS_LEAN_CORE_CLI`). Legacy
  `GraphExecutor` still refuses `CallContract`/`TransferValue` locally and
  falls back for environment nodes.
- Remaining graph node families (ChronoNode nodes, network/external Resurgence
  nodes and dynamic `DecodeProof`) are still refused by graph lowering (and
  lack BaaLS host functions); non-`End` merges and branch-local value nodes
  (under a shared-tail result or with conditional branch-local `GraphResult`
  events) lower, and scalar `WriteStorage` accepts connected dynamic text keys.
  `ReadStorage` accepts the same connected dynamic key after a definitely
  written matching key (outer dominating write, same-branch write, or both
  arms writing the key before a shared-tail read); unmatched or one-arm-only
  dynamic reads after a merge are refused.
  Constant `DecodeProof`, `VerifySignature` and local Resurgence graphs lower
  now (`DormancyOracle` included); dynamic `proof_json` and dynamic
  `NormalizeDeadCoinRisk.raw_score` remain refused.
- `canvas-contracts editor` only logs a placeholder message; use
  `npm run tauri dev` (or `npm run dev` in `frontend/`) for the UI.
- Deployment/monitoring are wired into CLI (`deployment plan` emits a local
  compile-backed plan with no receipt; `monitor profile` reports measured
  compile duration/memory/CPU/gas) and Tauri (`deployment_plan`,
  `monitor_compile_profile`, `monitor_contract_state` plus TS service wrappers).
  The desktop **Monitor** panel (`ContractMonitor.tsx`) is a real dashboard:
  editable replica bounds run the compile-backed plan, measured profile cards
  show duration/memory/CPU/gas/metadata, and deployed-contract refresh queries
  BaaLS state and explicitly marks mock-client results `MOCK`.
  `src/deployment/rollout.rs` adds the real `RolloutManager` +
  `BaalsRolloutBackend`: staged `blue`/`green` or `stable`/`canary` slots compile
  the graph through `Compiler::compile_with_coreir` (CoreIR back end for
  lowerable graphs with no silent fallback on back-end refusal; legacy fallback
  only when lowering is unsupported), deploy through `BaalsClient` (`POST /api/v1/contracts/deploy` over
  HTTP), and record only the backend's real result in `canvas.rollout-receipt.v1`
  receipts (contract id, tx hash/block when reported, gas, WASM hash/size,
  optional `compiler_backend` and canonical `core_ir_hash`; older receipts
  without these fields stay loadable and state validation rejects mismatched
  or malformed compiler metadata);
  failed deploys record nothing and the in-memory mock client is refused.
  `activate_slot`/`rollback` switch the active slot pointer and canary
  `update_canary_split` validates recorded split metadata (routing enforcement
  is external; BaaLS has no weighted router). CLI `deployment rollout
  create/deploy/list/show/activate/rollback/split` loads and validates a
  persistent `canvas.rollout-state.v1` JSON file (default `rollout-state.json`),
  performs one action and saves only on success; state contains rollout
  definitions, routing metadata and real backend receipts, never the deploy
  private key. Mutating CLI commands hold an exclusive OS advisory lock on the
  adjacent `<state>.lock` file across load/action/save (read-only commands do
  not take it), so concurrent invocations cannot clobber each other's
  receipts; the lock file is retained and the OS releases the lock on guard
  drop/process exit. Tauri exposes the session-local manager through
  `list_rollouts`/`get_rollout`/`create_rollout`/
  `deploy_rollout_slot`/`activate_rollout_slot`/`rollback_rollout`/
  `update_rollout_split`, with typed `TauriService` wrappers. The Monitor
  panel's `RolloutPanel.tsx` exposes create/deploy/activate/rollback/split
  controls, prompts for the deploy key per deployment without storing it, and
  disables mock-backend deploys. The legacy
  `BlueGreenDeploymentManager`/`CanaryDeploymentManager` remain in-memory
  abstractions; no generic cloud/IaC apply backend exists; SDK and marketplace
  modules still have no CLI/Tauri wiring.
