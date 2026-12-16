# Library API Reference

This page documents the actual `canvas-contracts` crate API. Follow
[`plan.md`](../../plan.md) for which modules are production paths versus
library-only prototypes.

## Quick Start

```rust
use canvas_contracts::{
    config::Config,
    types::VisualGraph,
    Compiler, WasmRuntime,
};

fn main() -> canvas_contracts::CanvasResult<()> {
    let config = Config::default();
    let graph: VisualGraph = serde_json::from_str(include_str!(
        "../tests/fixtures/simple_arithmetic.json"
    ))?;

    let compiler = Compiler::new(&config)?;
    let validation = compiler.validate(&graph)?;
    assert!(validation.is_valid);

    let compiled = compiler.compile(&graph)?;
    println!("WASM bytes: {}", compiled.wasm_bytes.len());

    let runtime = WasmRuntime::new(&config)?;
    runtime.validate_module(&compiled.wasm_bytes)?;
    let sim = runtime.simulate(&compiled.wasm_bytes, serde_json::Value::Null, 1_000_000)?;
    println!("gas used: {}", sim.gas_used);

    Ok(())
}
```

All fallible APIs return `CanvasResult<T>` = `Result<T, CanvasError>`.

## Core Types (`canvas_contracts::types`)

- `VisualGraph`: `id`, `name`, `description`, `schema_version`
  (`canvas.graph.v1`), `nodes: Vec<VisualNode>`, `connections: Vec<Connection>`,
  `metadata`.
- `VisualNode`: UUID id, `node_type`, `position`, `size`, typed `inputs` /
  `outputs` (`Port`), `properties: HashMap<String, serde_json::Value>`,
  `metadata`.
- `ValueType`: Flow, I64, Boolean, String, Any, Bytes, Address, Hash, etc.
- `ExecutionContext`: gas budget, storage overlay, events, variables.
- `CompilationResult`: `wasm_bytes`, `abi: ContractABI`, `gas_estimate`,
  `warnings`, `metadata`.
- `ExecutionTrace` / `ExecutionStep`: per-node gas, duration, inputs/outputs,
  errors, total gas and success flag.

## Graph Validation & Simulation (`canvas_contracts::compiler`)

- `Compiler::new(&Config) -> CanvasResult<Compiler>`
- `Compiler::validate(&VisualGraph) -> CanvasResult<ValidationResult>` — cycle,
  port type, required input and reachability checks.
- `Compiler::compile(&VisualGraph) -> CanvasResult<CompilationResult>` — Graph IR
  → AST → `baals-wasm-v1` WASM via `wasm-encoder`, validated with wasmtime.
- `Compiler::compile_with_coreir(&VisualGraph) -> CanvasResult<CompilationResult>` —
  uses `core::graph_lowering::lower_graph` + `core::wasm_backend::compile_core_contract`
  when the graph lowers to CoreIR (`metadata.backend = "coreir"`,
  `metadata.core_ir_hash`), and falls back to `compile` for graphs outside the
  lowering subset (`metadata.backend = "legacy"`). The CLI `compile` command
  uses this selection.
- `GraphExecutor::new(NodeRegistry)` and
  `GraphExecutor::execute(&VisualGraph, ExecutionContext) -> CanvasResult<(ExecutionTrace, ExecutionContext)>`
  — toposort data-flow simulation used by `simulate --graph`.

`VerifySignature` is lowered to `env.baals_verify_signature`: byte operands are
i64 descriptors `(ptr << 32) | len` pointing at data segments (static
properties) or other byte outputs. `DecodeProof` folds its constant
`proof_json` property into `chain_id`, `address` and `dormant_since_block`
output expressions (both in the legacy compiler and as CoreIR `Const` binds in
graph lowering; connected/dynamic proof JSON is refused). Graphs using nodes
without a BaaLS host function (ChronoNode, Resurgence, CallContract,
TransferValue, dynamic `proof_json`) fail the legacy path with a message naming
the unsupported import; they still execute through `GraphExecutor`.

## WASM Runtime (`canvas_contracts::wasm`)

- `WasmRuntime::new(&Config) -> CanvasResult<WasmRuntime>`
- `simulate(&self, wasm_bytes, input: serde_json::Value, gas_limit: u64) -> CanvasResult<SimulationResult>`
  (`output`, `gas_used`, `events`, `execution_time`, `env_storage`) — runs the
  contract with fuel metering and an in-memory BaaLS `env` host implementation
  (including `env.baals_verify_signature`).
- `simulate_with_storage(&self, wasm_bytes, input, gas_limit, &BTreeMap<Vec<u8>, Vec<u8>>)`
  - same, with pre-seeded contract storage for multi-call flows such as
  typestate transitions.
- `call(&self, wasm_bytes, method, args: &[Vec<u8>], gas_limit)` and
  `call_with_storage(..., &BTreeMap<Vec<u8>, Vec<u8>>)` - call an exported
  handler using BaaLS dispatch (`method`, then `_method`, then `main`) with raw
  argument bytes encoded as bincode `Vec<Vec<u8>>` (16-byte LE uint/int,
  1-byte bool, raw UTF-8 text/address, raw bytes per parameter type).
- `validate_module(&self, wasm_bytes)` — structural + wasmtime validation.
- `execute_function(&self, wasm_bytes, name, args)` — call an exported function
  directly in tests/tools.
- `get_exports` / `get_imports` — module introspection.

## Runtime Profile & Inspection (`canvas_contracts::validation`)

- `baals_wasm_v1_profile() -> RuntimeProfile`
- `validate_wasm_against_profile(&[u8], &RuntimeProfile) -> CanvasResult<WasmValidationReport>`
  — import whitelist with exact host signatures, required exports (`memory`,
  `main`), memory limits, and forbidden features (WASI, threads, multi-memory,
  memory64, floats in bodies/types/locals/globals, start functions).
- `inspect_wasm`, `print_wat`, `baals_host_function_imports()`.

## Artifact Pipeline (`canvas_contracts::artifact`)

- `build_artifact_bundle(&VisualGraph, &Config, &Path) -> CanvasResult<ArtifactBuildOutput>`
  — writes `graph.json`, `graph.canonical.json`, `node-pack.lock`,
  `contract.wasm`, `abi.json`, `safety-report.json`, `canvas.contract.json`,
  `wit/*.wit`; for CoreIR-lowerable graphs also `core.cbor` and a deterministic
  `safety-report.core_ir` section, and when Lean `core_cli` is available
  `core-check.json` (bound in `manifest.validation.core_check_hash`).
- `verify_artifact_manifest(&Path) -> CanvasResult<ArtifactVerifyOutput>` and
  `verify_artifact_manifest_with_trust(&Path, Option<&TrustedSigners>)` —
  recompute hashes, re-derive and validate `core.cbor`/`core-check.json` when
  present, validate node-pack lock against the registry, validate WIT and WASM
  profile, verify all signatures and optionally enforce trust.
- `CoreIrReport`, `CoreCheckReport`, `CORE_CHECK_SCHEMA` (`canvas.core-check.v1`).
- `SafetyReport::trust_assumptions` - deterministic, sorted assumptions
  derived from crypto graph nodes and WASM imports (`Ed25519 signature
  verification (classical)`, `SHA-256 hashing`); `verify_artifact_manifest`
  requires the field and rejects any list that does not match the graph/WASM.
- `inspect_artifact_manifest(&Path) -> CanvasResult<ContractManifest>`
- `sign_artifact_bundle(&Path, ed_hex, Option<pq_seed_hex>)` — hybrid signs the
  manifest and writes `safety-report.sig.json`; `sign_artifact_manifest` and
  `sign_artifact_safety_report` sign one file each.
- `verify_safety_report_signatures(&serde_json::Value, &ContractManifest, base_dir, Option<&TrustedSigners>)`
  — verifies the standalone safety-report signature bound to manifest hashes.
- `SafetyReportSignatureFile` (`canvas.safety-report.sig.v1`),
  `safety_report_signing_payload`, `generate_signer`, `manifest_signing_payload`.
- `hash` module: `canonical_graph_value/json/hash`,
  `canonicalize_json_value`, `hash_bytes_prefixed`, `hash_value_prefixed`
  (`canvas-json-c14n-v1`).

## Signed Releases (`canvas_contracts::release`)

- `ReleaseManifest`, `ReleaseFile`, `RELEASE_MANIFEST_SCHEMA` (`canvas.release.v1`)
  — files inside the manifest directory with `size_bytes` and `sha256:`,
  signatures embedded as artifact-style `SignatureEntry` values.
- `build_release_manifest(&Path, name, version, target, &[PathBuf])`
  — canonicalizes and confines files to the manifest directory, hashes/sorts
  them and leaves the manifest unsigned.
- `validate_release_manifest`, `release_signing_payload` — schema/name/version/
  target/path/duplicate checks and the domain-separated canonical payload.
- `sign_release_manifest`, `sign_release_manifest_file` — hybrid Ed25519 +
  ML-DSA-65 signing over the release payload.
- `verify_release_manifest`, `verify_release_manifest_with_trust`,
  `ReleaseVerifyOutput` — re-hash files, verify all signatures and enforce
  trusted signers (hybrid required).
- Fuzz entry points (`canvas_contracts::fuzz`): `fuzz_graph_json`,
  `fuzz_proof_json`, `fuzz_wasm`, `fuzz_ccl_source`, `fuzz_core_json`; the
  `libfuzzer-sys` wrappers live in [`fuzz/`](../../fuzz/README.md).

## Node-Pack Registry (`canvas_contracts::node_packs`)

- `NodePackRegistry::official() -> CanvasResult<NodePackRegistry>` — the 8
  embedded official packs, validated against built-in node definitions.
- `NodePackManifest::from_path` / `from_json_str` / `validate` —
  `canvas.nodepack.v1`.
- `resolve_lock(&VisualGraph, &NodePackRegistry)` /
  `resolve_lock_for_graph(&VisualGraph) -> CanvasResult<NodePackLock>`.
- `NodePackRegistry::validate_lock(&NodePackLock)` and
  `NodePackLock::hash()`.

See [Node Packs](../reference/node-packs.md) for formats and rules.

## WIT ABI (`canvas_contracts::abi`)

- `generate_wit_package(out_dir)` — copies the canonical `wit/baals-contract-v1`
  files with LF normalization.
- `generate_wit_package_from_graph(&VisualGraph, out_dir)` — adds a graph
  metadata header to `contract.wit`.
- `validate_wit_package(dir) -> CanvasResult<WitValidationReport>`
- `hash_wit_package(dir)` — SHA-256 over sorted name/length/content records.

## BaaLS Client (`canvas_contracts::baals`)

- `create_client(&Config) -> CanvasResult<Box<dyn BaalsClient>>` — returns
  `HttpBaalsClient` unless `baals.node_url == "mock"` or
  `development.mock_baals = true`.
- `BaalsClient` trait: `deploy_contract`, `call_contract`, `get_contract_state`,
  `read_storage`, `get_transaction_status`, `get_block_info`, `is_mock`.
- `sign_payload(private_key_hex, payload)` — Ed25519 signing helper.
- HTTP endpoints: `/api/v1/auth/token`, `/api/v1/contracts/deploy`,
  `/api/v1/contracts/invoke`, `/api/v1/contracts/{id}/state`,
  `/api/v1/proofs/contract/{id}/storage/{key}`,
  `/api/v1/transactions/{hash}/finality`, `/api/v1/blocks/{n}`. All read
  endpoints fail on non-2xx responses with the node's `error` message;
  `get_block_info` keeps the node's hex block hash verbatim and extracts
  transaction hashes from both object entries (`{"hash": ...}`) and string
  entries.

## ChronoNode Client (`canvas_contracts::chrononode` & `adapter`)

- `submit_artifact_bundle(bundle_path, chrononode_url) -> CanvasResult<ArchiveSubmitResult>`
  — `POST {url}/v1/artifacts` with `application/octet-stream`; sends
  `X-API-Key` from `CHRONONODE_API_KEY` when set; returns `storage_pointer`,
  `content_hash`, optional `checkpoint_id`. `submit_artifact_bundle_with_api_key`
  takes the key explicitly.
- `validate_content_hash_format(&str)` — `sha256:<64 hex>`.
- `resolve_archive_chrononode_url(cli_url, config_url, env_url) -> CanvasResult<String>`
  — CLI `archive submit` URL resolution: explicit `--chrononode-url`, then
  `CANVAS_CHRONONODE_URL`, then `config.chrononode.api_url`; errors when none
  is set and rejects `"mock"` for archive uploads.
- `adapter::{LedgerAdapter, BaaLSAdapter, ChronoNodeClient, MockChronoNodeClient,
  HttpChronoNodeClient}` — chain adapter / history query interfaces.

## Debugger (`canvas_contracts::debugger`)

- `DebugSession::new(VisualGraph, NodeRegistry)`.
- `add_breakpoint`, `remove_breakpoint`, `start_debug(&DebugConfig)`,
  `step_next`, `continue_execution`, `get_state`, `get_trace`,
  `get_breakpoints`, `get_variables`.
- `DebuggerUtils::analyze_performance(&[ExecutionStep])`.

## TLS (`canvas_contracts::tls`)

- `ensure_crypto_provider()` — installs rustls' aws-lc-rs provider once per
  process (TLS 1.3 with hybrid X25519MLKEM768 preferred).
- `blocking_client()` / `async_client()` — reqwest clients with the provider
  installed; `canvas_contracts::init()` also installs it.

## Partially Wired / Library-Only Modules

These modules compile and are covered by unit tests but are not exposed through
the CLI or fully wired into the desktop UI yet (wired pieces are noted below);
treat the remaining APIs as unstable:

- `ai` — pattern recognition, validation and optimization helpers.
- `deployment` — deployment planning/monitoring helpers and legacy in-memory
  blue-green/canary simulations; the real `RolloutManager`/`BaalsRolloutBackend`
  staged BaaLS path with `canvas.rollout-receipt.v1` receipts is wired through
  CLI `deployment rollout ...`, Tauri rollout commands/TS wrappers and the
  desktop Monitor **Staged Rollouts** panel.
- `monitoring` — health checker, metrics, circuit breaker, load balancer,
  profiler.
- `sdk` — graph builder, plugin registry, template builder.
- `marketplace`, `community`, `optimization`.

## Error Handling

`CanvasError` variants include `Compilation`, `Wasm`, `Validation`, `Config`,
`Baals`, `Network`, `Io`, `Serialization`, `ExecutionError`,
`PermissionDenied`, `Timeout`, `NotFound`, `InvalidState`, and `Internal`.
`CanvasError::is_fatal()` / `is_recoverable()` classify failures for callers.
