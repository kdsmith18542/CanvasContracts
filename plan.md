# Canvas Contracts — Development Plan & Status

> Last updated: 2026-12-16. This file tracks current capabilities and delivery
> status. Product direction lives in
> [`docs/plan/CANVASCONTRACTS_PLAN.md`](docs/plan/CANVASCONTRACTS_PLAN.md)
> (audit-ready in days, own language, chain order) and
> [`docs/plan/LANGUAGE_CORE_DESIGN.md`](docs/plan/LANGUAGE_CORE_DESIGN.md)
> (CCL language core, Lean 4 meaning, back ends, milestones). Product specs
> under [`docs/`](docs/) are historical design documents unless they match this file.

## Current State

Canvas Contracts is a visual smart-contract builder: graphs of built-in nodes
compile to WASM for the BaaLS runtime, with verifiable artifact bundles and a
Tauri desktop editor.

| Area | Status |
|------|--------|
| Graph model, validation, simulation | ✅ 39 built-in node types, cycle/type/reachability checks, toposort executor |
| WASM compilation | ✅ `wasm-encoder` output targeting `baals-wasm-v1` (`env` host imports, `main(args_ptr, args_len) -> i32`), wasmtime-validated; byte values travel as `(ptr << 32) | len` descriptors backed by data segments |
| BaaLS runtime | ✅ wasmtime with fuel metering; `env` host shims for storage, sender/contract/block context, `baals_get_input_data`, `baals_memory_grow`, fail-closed call/read-result stubs, events, revert, SHA-256, Ed25519 signature verification |
| BaaLS HTTP client | ✅ JWT auth + `/api/v1/contracts/deploy`, state, proofs, finality; state-changing calls are signed `ContractCall` transactions (`src/baals/tx.rs`, `POST /api/v1/transactions`, nonce retry, receipt polling) so storage writes persist; typed call arguments (`src/baals/args.rs`); read-only view calls (`/api/v1/contracts/call`), gas estimates and the WebSocket chain-event stream (`src/baals/events.rs`); mock only when `baals.node_url = "mock"` or `development.mock_baals = true`; `tests/baals_local_node.rs` covers deploy, persisted transaction writes, view calls, contract-to-contract sends and block events against a real `baalsd` |
| Artifact pipeline | ✅ `artifact build/verify/sign/inspect/keygen`; canonical graph hash, WIT hash, signed safety report, deterministic `node-pack.lock`; CoreIR-lowerable graphs emit `core.cbor`, a deterministic `core_ir` safety-report section, and `contract.wasm` via the CoreIR WASM back end, require the Lean `core_cli` checker (`core-check.json` with `checker_sha256` bound by `manifest.validation.core_check_hash`), `artifact verify` re-derives CoreIR, validates both files, checks canonical graph parity, deterministically rebuilds and compares `contract.wasm`/ABI/gas, validates the node-pack lock against the graph, requires `core_check_hash` for lowered bundles, rejects relabelled `not_lowerable` graphs or stale reasons, and cross-checks safety-report/manifest status, metrics, counts, and graph/WASM-derived trust assumptions; unsupported graphs record `not_lowerable` + reason and use the legacy graph → AST → WASM path |
| Language core (CoreIR) | 🚧 CoreIR v1 data model, deterministic CBOR + SHA-256 hash and Rust reference interpreter in `src/core/`; Lean 4 reference semantics + Token/Escrow `#guard` scenarios + `CanvasCore.Proofs` rule lemmas (capability provenance, mint/burn checks, checked-amount bounds/conservation, linear-use consumption/abort, typestate/handler rules, message isolation, messages-after-commit, checker violation lemmas) and arithmetic facts in `lean/` (Lean 4.36.0, `lake build`); Rust ↔ Lean differential harness agrees across Token/Escrow/linear/toolbox/signature/etc. scenarios (105+ calls); per-build Lean checker decodes canonical CBOR (`CanvasCore.Cbor`/`Checker`, `core_cli check`, `core::lean_checker`) and refuses 24 corrupted core forms + non-canonical CBOR; typed storage maps (`uint`/`asset` amount maps accumulate; `text`/`bool`/`bytes`/`int` scalar maps overwrite and return typed defaults; bounded `Map<K, V, N>` maps abort new-key inserts with `map_full`) across Rust interpreter, Lean semantics, differential snapshots, CCL (`Map<K, V, N>`) and graph lowering, with the CoreIR WASM back end enforcing `max_entries` atomically through reserved count/presence keys (existing-key updates, zero-value entries, free-after-take and zero-capacity refusal tested); CCL text syntax (`src/ccl/`: lexer/parser, canonical formatter + `text_hash`, lowering to CoreIR with source-level linear/capability/effect rules; `docs/reference/ccl-text.md`) lowers Token, Escrow, `AllTypes`, `StorageValues`, `Branch` (`if`/`else`), `Messaging` (value-less and inline-asset sends), `Logic` (`&&`/`||`/`!`), `System` (`contract_id`/`block_height`/`now`, linear `payment`, capability-gated `Asset.burn`), `Halt` (`revert`), `Hash` (`sha256`), explicit typestate `state <- <State>`, unit/signed literals `()`/`int(N)`, `when` guards, runtime-checked `requires`/`ensures` specs with `old(...)` pre-state snapshots, contract-level `invariant` post-handler checks and `limit ... per call|day` checks with generated daily counter maps that pass the Lean checker; eager boolean `And`/`Or`/`Not` across Rust/Lean interpreter, Lean checker, differential, CCL expressions and graph lowering; environment reads `ContractId`/`BlockHeight`/`Now`/`Payment` across Rust/Lean interpreter, Lean checker `now` effect rules, differential, CCL and graph lowering; capability-gated `AssetBurn` across Rust/Lean interpreters, Lean checker, differential, CCL and `core_to_text`; events and `Stmt::Revert` across Rust/Lean interpreter, Lean checker, differential, CCL (`emit`/`revert`) and graph lowering; `HashSha256` (pure Lean SHA-256 checked against Rust `sha2`) across interpreter, checker, differential, CCL `sha256` and graph lowering; `VerifySignature` (Ed25519 in Rust `ed25519-dalek`, host-oracle `Caller.verifiedSignatures` in Lean, `env.baals_verify_signature` in the CoreIR WASM back end) across interpreter, checker, differential, CCL `verify_signature` and graph lowering (so `DormancyOracle` lowers end to end and migrates to CCL); run-time `Stmt::If` across Rust/Lean interpreter, Lean checker branch rules, differential, CCL and graph lowering; graph → CoreIR lowering (`src/core/graph_lowering.rs`, `docs/reference/graph-migration.md`) converts `simple_arithmetic`, `multi_arithmetic`, `storage_rw`, `branching_true`, `branching_false` and synthetic constant-`If`/read-add/scalar-storage/dynamic-boolean-`If`/shared-tail-merge/connected-text-write-key/dynamic-read-after-write-key/path-sensitive-branch-writes/branch-local-value-node/branch-final-result/boolean-logic-`And`/`Or`/`Not` graphs with GraphExecutor fidelity and Lean checker acceptance, plus `GetSender`/`GetContractId`/`GetBlockHeight`/`GetBlockTimestamp` environment graphs, `HashSha256` digest graphs, constant-`DecodeProof` folding graphs, local Resurgence graphs (`CalculateDormancyScore`, constant/default `NormalizeDeadCoinRisk`, `EmitDormancyOracleResult`), `EmitEvent`/`Revert` event/abort graphs and `CallContract`/`TransferValue` message graphs verified through GraphExecutor/interpreter semantics, Lean checker and CCL round-trip, and refuses unsupported fixtures/nodes with reasons; CoreIR WASM back end (`src/core/wasm_backend.rs`) emits deterministic `baals-wasm-v1` WASM from the lowerable CoreIR subset (typed storage with text/address/bytes/uint/int/bool keys and int/unit values, typestate guards/transitions, checked u128 and signed i128 arithmetic, linear `StorageTake`/`AssetMerge` amount operations, capability-gated `AssetMint`/`AssetBurn` with `by role`/`by actor` guards, `Payment` via `baals_get_call_value`, sends with typed arguments, ChronoNode proof checks and JSON reads (`baals_chrono_verify_proof`/`_range`, `baals_json_query`), read-only contract views (`baals_view_contract`) and 8- or 16-byte typed handler results, `Compare`, logic, run-time `If`, environment reads, `HashSha256`, constant `DecodeProof` folding, events, revert, multiple uniquely named handlers exported by name with a fail-closed `main` fallback, and handler parameters (`uint`/`int`/`bool`/`text`/`address`/`bytes` decoded from BaaLS bincode args); `WasmRuntime::call`/`call_with_storage` dispatch by method name and CLI `simulate` exposes `--method`, typed `--arg`, `--storage` and `--json`; `artifact build`/verify record and cross-check deterministic `trust_assumptions` (`Ed25519 signature verification (classical)`, `SHA-256 hashing`); CLI `ccl compile` parses/lowers CCL and emits validated WASM with optional `--check` Lean verification; `artifact build` and CLI `compile` use it for lowerable graphs with the Lean checker required on artifact builds; CoreIR → canonical CCL text printing (`ccl::core_to_text`, self-checked parse/lower equals the original CoreIR) and graph → CCL migration (`ccl::graph_to_ccl`, CLI `ccl format`/`ccl migrate`) accept every migrated fixture and refuse non-representable CoreIR/unsupported graphs with reasons; `artifact build` emits `core.cbor` and `contract.wasm` for lowerable graphs, requires the Lean checker, and validates both through `artifact verify` (items 11 and 21); storage-schema upgrade compatibility check (`core::schema::check_schema_compatibility`, CLI `ccl check-upgrade`, `artifact verify --upgrade-from`) enforces append-only fields/states and stable initial state; conservative CoreIR interval value-flow analysis (`core::value_flow`) and CCL `limit` comparisons (`ccl::value_flow`, CLI `ccl analyze`) report outgoing send bounds with `within_limit`/`exceeds_limit`/`unproven`, with lowered bundle `value_flow` reports embedded in signed `safety-report.json` and cross-checked by `artifact verify`; conservative linear-arithmetic spec checking (`ccl prove` / `ccl::spec`, proven/refuted/unproven) plus bounded interpreter counterexample search for unproven ensures/invariants is implemented; an EVM/Solidity prototype (`src/evm/mod.rs`, `canvas.evm-solidity.v1`) lowers a conservative arithmetic/typed-storage/typestate/hash/environment-payment/role-actor-access/asset-mint-burn/native-send-locked/call-route/call-route-args/contract-view-staticcall/typed-return/solc-built/build-signed/artifact-verified/desktop-preview/desktop-packaged/desktop-built/desktop-dryrun/deployment-plan/rpc-deploy/confirmations-finality/receipt-verify/receipt-signing/desktop-rpc-deploy/event subset and is validated by pinned solc 0.8.30 (`evm compile`, `evm package`, `evm verify`, `evm build`, `evm verify-build`, `evm sign-build`, `evm deploy`, `evm verify-receipt`, `evm sign-receipt` and `evm plan` CLI commands are available (graph/CCL input + JSON reports, verifiable `canvas.evm-artifact.v1` source bundles, pinned-solc `canvas.evm-build.v1` ABI/creation/runtime bytecode bundles with 10-check recompilation verification plus optional detached hybrid `canvas.evm-build.sig.json` signatures/`--trusted-signers` policy verification, local deployment dry-run `canvas.evm-deployment-plan.v1` with `broadcast:false`, local address/gas and runtime-code parity—no signing/broadcast/receipt—and EIP-1559 JSON-RPC deployment via `evm deploy` that signs locally, broadcasts, verifies the returned receipt and expected contract address plus on-chain runtime-code parity, with opt-in `--confirmations N`/`--finalized` waits that poll `eth_blockNumber`/the finalized block and re-check the canonical receipt-block hash (receipt records `confirmations`, `required_confirmations`, `finalized`, optional finalized block number/hash; legacy receipts default; timeout/reorg/unsupported finality write no receipt), before writing `canvas.evm-deployment-receipt.v1`, without persisting the key/raw tx/RPC URL and without writing any receipt on failure; **independent receipt verification** via `evm verify-receipt` (no key/broadcast) re-verifies the build + canonical build-manifest SHA-256, receipt invariants and deployer+nonce address offline (4 checks), and with an explicit `--rpc-url` (no env fallback) re-queries chain id, transaction receipt, `eth_getCode` at the receipt block, canonical receipt/recorded finalized blocks and confirmations/finality (11 checks; report `canvas.evm-receipt-verify.v1`; receipts unsigned by default and offline cannot recompute the tx hash); **signed receipt attestation** via `evm sign-receipt` or the desktop **Sign deployment receipt** form writes/appends a detached hybrid Ed25519+ML-DSA-65 sidecar (`canvas.evm-deployment-receipt.sig.json`, schema `canvas.evm-receipt.sig.v1`, canonical receipt SHA-256 + contract/tx/block/build bindings, own `canvas.evm.receipt.sig.v1` domain and `canvas-evm-receipt-v1` ML-DSA context; no RPC/deploy key, no receipt modification, refuses mixing different receipts), and `evm verify-receipt --trusted-signers` or Tauri `trustedSigners` requires a listed hybrid signature while always validating a present sidecar (optional `signature` status/counts/trusted signers; `valid_untrusted`/`trusted`; Ed25519-only never counts); desktop **Network deployment (JSON-RPC)** via Tauri `evm_deploy_command` (`spawn_blocking` around the blocking RPC client; camelCase `EvmDeployRequest` with keys only as env-var name/file path, `parse_wei_amount`/`TrustedSigners::load`), `TauriService.evmDeploy` and the panel form/receipt card/role=alert with resets, plus Vite watcher ignores `src-tauri/**`), and desktop receipt verification via Tauri `evm_verify_receipt_command`/`TauriService.evmVerifyReceipt` and the panel **Verify deployment receipt** section (prefilled after successful deploy, blank RPC = offline, trusted signers policy, result card/role=alert), and desktop receipt signing via Tauri `evm_sign_receipt_command`/`TauriService.evmSignReceipt` plus the panel **Sign deployment receipt** block (Ed25519/ML-DSA-65 env/file refs, classical-only, sidecar path/public keys, no seeds over IPC); local ethereumjs EVM execution-parity tests cover fixtures, token transfer with role-gated mint/burn, payment as msg.value, role and actor access guards, Escrow native release with write-handler lock and adversarial reentrancy callback, value-less CallContract route dispatch by selector, CCL contract views through `staticcall` with typed returns, typestate and environment; desktop Solidity preview, source artifact packaging/verification and local pinned-solc ABI/creation/runtime bytecode build + 10-check recompilation verification via Tauri `evm_compile_graph`/`evm_package_graph`/`evm_verify_artifact`/`evm_build_graph`/`evm_verify_build_command`/`evm_default_*_dir`, `TauriService` wrappers and the **Solidity** sidebar panel using the shared `compile_graph_to_solidity` helper (desktop build requires local Node + frontend pinned solc/OZ); desktop local deployment dry-run via `evm_plan_command`/panel **Dry-run local deployment** shows local address/gas/runtime parity with `broadcast:false`; `evm plan` and the desktop dry-run are local-only; CLI and desktop `evm deploy` are the real RPC broadcast/receipt paths, while receipt signing is explicit/optional (unsigned by default, no automatic deploy-key-to-receipt binding) and verification is point-in-time, and automatic retry/replacement transactions, deeper reorg monitoring and real-chain smoke tests still pending), the `ReadCallResult` graph node, full external SMT/nonlinear solving and full Lean rule/checker proofs not completed (capability, mint/burn, checked-amount conservation, linear-use, typestate/handler and message-isolation lemmas proved in `CanvasCore.Proofs`) |
| Signing | ✅ Hybrid Ed25519 + ML-DSA-65 over the manifest and `safety-report.json` (`safety-report.sig.json` bound to manifest hashes); `--trusted-signers` requires both from a listed signer |
| Signed releases | ✅ `canvas.release.v1` manifests (`src/release.rs`, `docs/reference/releases.md`): files under the release directory hashed (size + `sha256:`), sorted, POSIX-relative path confinement, hybrid Ed25519 + ML-DSA-65 signatures with release domain/context separation (`canvas.release.sig.v1`), trusted-signer verification, CLI `release manifest/sign/verify/inspect`; `tests/release_tests.rs` (4 tests incl. CLI round trip and tamper/trust refusal) |
| Transport security | ✅ Outbound HTTPS (BaaLS, ChronoNode, marketplace, monitoring) uses rustls + aws-lc-rs with hybrid X25519MLKEM768 preferred |
| WIT ABI | ✅ `wit/baals-contract-v1/*.wit`; `wit generate/validate`; LF-normalized hashing |
| Node-pack registry | ✅ 8 official `canvas.nodepack.v1` packs covering all 39 nodes; per-graph lock file verified against the registry |
| ChronoNode archive | ✅ `archive submit/verify` sends `X-API-Key` from `CHRONONODE_API_KEY` when set, updates manifest archive fields with content hash/pointer |
| Desktop editor | ✅ React + `@xyflow/react` + Tauri 1.8; toolbar compile/validate/simulate/deploy, save/load, undo/redo, Registry pages backed by real session-built artifact records (`list_artifacts`/`get_artifact`) with WIT ABI, safety-report/value-flow and ChronoNode archive panels (`archive_artifact`); restrictive CSP and user-directory-only fs scope |
| Debugger | ✅ `DebugSession` breakpoints/step/continue/trace; frontend Debug panel |
| AI assistant | ✅ Library module (`src/ai/`) with tests and serialized `PatternAnalysis`; Tauri `analyze_patterns` wired to the desktop AI panel (opt-in, local rule-based pre-audit, advisory and outside the signed safety report); `tauriService.toBackendGraph` converts the canvas graph shape to `canvas.graph.v1` for the AI, validate, compile and debug commands |
| Deployment blue-green/canary/monitoring | ⚠️ Library modules compile and have unit tests; CLI `deployment plan` validates scaling + compiles a real graph to a local `canvas.deployment-plan.v1` (no receipt/manifest) and `monitor profile` reports real measured compile timing/memory/CPU/gas via `PerformanceProfiler`; Tauri `deployment_plan`/`monitor_compile_profile`/`monitor_contract_state` commands and TS wrappers are wired; desktop **Monitor** dashboard shows the real compile-backed plan (editable replica bounds), measured compile profile and refreshed BaaLS contract state (mock results explicitly labelled `MOCK`); `RolloutManager`/`BaalsRolloutBackend` provides real staged blue-green/canary BaaLS deployments compiling via `Compiler::compile_with_coreir` with `canvas.rollout-receipt.v1` receipts recording compiler backend/CoreIR hash metadata and mock refusal; CLI `deployment rollout create/deploy/list/show/activate/rollback/split` persists validated `canvas.rollout-state.v1` state, and Tauri commands + TS wrappers expose the session manager, and the desktop Monitor **Staged Rollouts** panel (`RolloutPanel.tsx`) provides create/deploy/activate/rollback/split controls with mock-deploy refusal (canary split is routing metadata; legacy managers remain in-memory; no generic cloud/IaC apply backend) |
| DormancyOracle | ✅ Validates, simulates, lowers end to end to CoreIR (`ExprKind::VerifySignature` -> `env.baals_verify_signature`, constant `DecodeProof` folding, dynamic `If` guarding `WriteStorage`), migrates to CCL (`verify_signature(...)`), builds a verified artifact (`tests/golden/dormancy_oracle/`) through the CoreIR WASM back end and deployed to a local BaaLS node. Local Resurgence nodes (`CalculateDormancyScore`, constant/default `NormalizeDeadCoinRisk`, `EmitDormancyOracleResult`) lower and build through CoreIR; ChronoNode/network Resurgence simulation is client-backed/input-driven with local block-proof/DormancyProof/SP1 verification in `proof.rs`; ChronoNode proofs, Resurgence checks and dynamic proof JSON lower on-chain to BaaLS host functions with the ChronoNode data passed as call arguments (item 125); signed and deployed to the public testnet with an archive receipt (item 6) |
| Hardening | 🚧 Property/fuzz tests for graph and proof JSON parsing (`tests/hardening_property_tests.rs`: proptest roundtrips, arbitrary JSON/text robustness, fixture prefix/mutation fuzz, arbitrary-byte WASM validation, compiled-WASM mutation fuzz) and a malicious WASM corpus (`tests/malicious_wasm_tests.rs`: 7 tests covering forbidden imports/exports/signatures, memory limits, WASI, multi-memory, memory64, threads, start sections, oversize, floats in bodies/types/locals/globals, plus hostile profile-valid modules failing closed under fuel). Validation now stats float types/locals/global initializers, detects `wasi_snapshot_preview1`/`wasi_unstable`, and rejects start sections; `proof::parse_dormancy_proof` is shared by the node and compiler. Coverage-guided `cargo-fuzz` targets live in `fuzz/` (`graph_json`, `proof_json`, `wasm_validate`, `ccl_parse`, `core_json`) wrapping shared entry points in `src/fuzz.rs` (smoke-tested by `cargo test`; `cargo check --manifest-path fuzz/Cargo.toml` compiles on stable); signed release manifests are tracked in the Signed releases row |

## Verified Commands (2026-12-14, Windows + Linux CI)

```bash
cargo fmt --all -- --check
cargo clippy --jobs 2 --all-targets --all-features -- -D warnings
cargo test --jobs 2                 # 483 tests passing (13 ignored)
cargo test --test hardening_property_tests   # proptest + deterministic mutation fuzz
cargo test --test malicious_wasm_tests       # malicious WASM corpus
cargo test --test artifact_coreir_tests      # artifact CoreIR emission + Lean checker/verify
cargo test --test release_tests              # signed release manifests + CLI
cargo check --manifest-path fuzz/Cargo.toml  # cargo-fuzz crate (targets in src/fuzz.rs)
# cargo +nightly fuzz run graph_json         # coverage-guided targets (see fuzz/README.md)
cd lean && lake build               # Lean 4.36.0 CoreIR spec, examples, proofs + core_cli
CANVAS_REQUIRE_LEAN=1 cargo test --test lean_differential_tests   # Rust ↔ Lean outcomes agree
CANVAS_REQUIRE_LEAN=1 cargo test --test lean_checker_tests        # per-build checker accepts/refuses
cargo test --test ccl_text_tests --test ccl_migration_tests       # CCL round-trip + graph migration
canvas-contracts ccl migrate --input tests/fixtures/storage_rw.json --json
cd frontend && npm run build        # tsc + vite build
cd frontend && npm run tauri dev    # desktop app
cd frontend && npm run tauri -- build --debug --bundles none   # hardened exe
```

Desktop build verified via CDP (`--remote-debugging-port=9222`): editor renders,
Registry → Node Packs loads through `get_node_packs`, production CSP blocks an
injected inline script, no console errors. The AI panel was also checked via
CDP: dragging `Add` and `Write Storage` onto the canvas and clicking Analyze
invokes `analyze_patterns` and renders the backend findings (`Unchecked
Arithmetic`, `Missing Access Control`, `Integer Overflow` / CVE-2018-10299,
`Access Control Bypass`, suggestions); Analyze on an empty graph shows the
inline `role="alert"` message.

## Milestones

### Verifiable BaaLS WASM Artifacts spec

| Phase | Scope | Status |
|-------|-------|--------|
| 1 | Manifest, graph canonicalization, runtime profile, `artifact build/verify` | ✅ Done |
| 2 | `wasmparser` validation, WAT/inspect, forbidden feature checks, `safety-report.json` | ✅ Done |
| 3 | WIT ABI package, WIT hash in manifest, `wit generate/validate` | ✅ Done (WIT panel/component metadata embedding not started) |
| 4 | ChronoNode archive submit, content-hash verification, manifest writeback | ✅ Done |
| 5 | BaaLS live deploy hardening: key derivation, hybrid signing, receipts, trusted signers | ✅ Core done; JWT refresh and finality polling in CLI not wired |
| 6 | Node-pack registry: manifests, lock file, dependency validation, official packs | ✅ Done (2026-12-14) |
| 7 | zk proof prototype for graph → WASM compilation | ⬜ Not started |

### Integrated BaaLS / ChronoNode / Resurgence roadmap

| Phase | Scope | Status |
|-------|-------|--------|
| 0 | Freeze adapter, ChronoNode, manifest and DormancyOracle schemas | ✅ Interfaces in `src/adapter`, `src/artifact/manifest.rs`, `wit/` |
| 1 | BaaLS reference integration (deploy, query state, events, monitor, gas visualizer) | ⚠️ Partial: deploy, persisted contract-call transactions, view calls, gas estimates, state/finality HTTP methods and WebSocket block/transaction/mempool events, verified against a local `baalsd` (`tests/baals_local_node.rs`) + real Monitor dashboard (compile-backed plan/profile, BaaLS contract-state refresh) and GasVisualizer UI; contract-emitted events need BaaLS to broadcast its `ContractEvent` (defined but never sent upstream) |
| 2 | ChronoNode proof/history integration | ⚠️ Partial: archive submit (`X-API-Key`), history panel, client-backed chain/block/hash/range/proof/checkpoint/anchor/tx/event/address/attestation/SP1 endpoints with envelope unwrapping, local block-proof + DormancyProof signature + SP1 public-value verification (`src/proof.rs`), live read-only API tests passing against `chrono.resurge.cc`; on-chain proof checks and JSON reads through BaaLS host functions and CCL `chrono_*`/`json_*` built-ins (items 125, 129); testnet archive receipt recorded 2026-12-17 (item 6) but not yet anchored in a ChronoNode checkpoint |
| 3 | Resurgence DormancyOracle pack | ⚠️ Partial: DormancyOracle template lowers end to end through CoreIR (`VerifySignature` -> `env.baals_verify_signature`, constant-folded `DecodeProof`, dynamic `If`), builds, verifies, migrates to CCL and deploys to a local BaaLS node; local Resurgence nodes (`CalculateDormancyScore`, constant/default `NormalizeDeadCoinRisk`, `EmitDormancyOracleResult`) lower/build; Resurgence/ChronoNode simulation is input-driven/client-backed with local proof checks; runtime proof JSON, ChronoNode proofs and Resurgence checks lower on-chain through BaaLS host functions (item 125); deployed and archived on the public testnet (item 6). Still limited: a connected dormancy score output is refused and `GenerateDormancyProof` folds only constant inputs |
| 4 | Hardening and release (malicious WASM tests, fuzzing, versioned schemas, signed releases) | ✅ Done: malicious-WASM corpus, deterministic property/mutation fuzz, cargo-fuzz targets (`fuzz/`), versioned schemas, signed release manifests (`canvas.release.v1`), signature-tamper and CSP/allowlist hardening |

## Near-Term Next Steps

Phase 1 ("Finish the base", gate: DormancyOracle deploys to a local BaaLS node)
of the [CanvasContracts plan](docs/plan/CANVASCONTRACTS_PLAN.md) is complete:
items 1–6 below are done. Phase 2 has started with item 7; remaining next steps
are the rest of the language core and items 8–10.

1. ✅ **DormancyOracle on BaaLS** — `VerifySignature` lowers to
   `env.baals_verify_signature` through an in-module helper that unpacks byte
   descriptors `(ptr << 32) | len`; static operands live in data segments.
   `DecodeProof` folds its constant `proof_json` property at compile time into
   `chain_id`/`address`/`dormant_since_block`. The fixture validates, simulates
   and builds (`tests/golden/dormancy_oracle/expected_hashes.json`), and
   deployed to a local `baalsd` (BaaLS `master`, port 18080); invoking `main`
   returned `1` through the node's signature host function. Local Resurgence
   nodes (`CalculateDormancyScore`, constant/default `NormalizeDeadCoinRisk`,
   `EmitDormancyOracleResult`) lower and build through CoreIR; runtime proof
   JSON, ChronoNode proofs and Resurgence checks now lower on-chain through
   BaaLS host functions (item 125).
2. ✅ **Post-quantum connections** — reqwest/rustls uses the `aws-lc-rs`
   provider, so HTTPS to BaaLS/ChronoNode prefers hybrid X25519MLKEM768
   (`src/tls.rs`, test confirms the hybrid group is offered).
3. ✅ **Sign safety reports** — `artifact sign` writes
   `safety-report.sig.json` (hybrid Ed25519 + ML-DSA-65 over the canonical
   report bound to manifest hashes); `--trusted-signers` requires it.
4. ✅ **Desktop hardening** — Tauri allowlist no longer grants `http`, `path`,
   or broad `fs`; fs scope is limited to user directories; production `csp`
   (plus `devCsp` for Vite HMR) is set. Keys never enter frontend state.
5. ✅ **ChronoNode API key support** — `archive submit` sends `X-API-Key` from
   `CHRONONODE_API_KEY` when set; mock-server tests cover both cases.
6. ✅ **Live BaaLS deploy test** — passes against a real `baalsd`
   (`tests/baals_local_node.rs`): deploy, a signed contract-call transaction
   whose storage write persists and is read back by a view call, a
   contract-to-contract send, and a WebSocket block event (see item 122).
   ✅ Signed testnet deploy receipt recorded (2026-12-17): DormancyOracle,
   signed Ed25519 + ML-DSA-65 and deployed with `--trusted-signers` to
   `https://baals.resurge.cc` as contract
   `bbf57da0388ce7180d85957c2d48913c0d0ef533f1573fa08622b8e7fbad861c`, tx
   `e7e70757…db55`, block 2; the on-chain WASM hash matches the manifest's
   `wasm_hash` (`sha256:a728b8d9…1fdf`). The manifest and public trust list are
   in `docs/receipts/testnet/2026-12-17-dormancy-oracle/`. The deploy key was
   a fresh key funded on the node by its operator key, which never left the
   server. The packed bundle (`sha256:ffa4d911…b97f`) was archived to
   `https://chrono.resurge.cc` with `archive submit` and the node's API key
   (read into the process environment only); the manifest's `archive` section
   records pointer `local_fs:ffa4d911…`, the public `GET /v1/artifacts/<hash>`
   resolves it, and the stored file hashes to the bundle. `checkpoint_id` is
   still null: the archive is not yet anchored in a ChronoNode checkpoint.
7. 🚧 **Language core kickoff (Phase 2)** — CoreIR v1 landed in `src/core/`
   (see [`docs/reference/core-ir.md`](docs/reference/core-ir.md)): typed
   contract/handler model in A-normal form, deterministic CBOR (RFC 8949 core
   deterministic encoding) with `core_ir_hash()`, and a Rust reference
   interpreter enforcing `by` guards, checked arithmetic, linear-use counting,
   capability-gated minting, typestate and atomic queued sends, tested with the
   design doc's Token and Escrow examples. The Lean 4 reference semantics and
   interpreter are in `lean/` (pinned to Lean 4.36.0, `lake build`):
   `CanvasCore.Types` mirrors CoreIR, `CanvasCore.Semantics` implements
   the executable rules with proved facts (`maxU128_add_one_overflows`,
   `checkedSubU_underflow`, `call_keeps_contract`), and `CanvasCore.Examples`
   runs the same Token/Escrow scenarios through `#guard` during `lake build`.
   The Rust ↔ Lean differential harness landed: `src/core/differential.rs`
   emits scenario JSON (`contract`, `initial_balances`, `calls`) and normalized
   outcomes (`results`, final `state`, storage snapshot with hex tagged keys);
   `lean/CanvasCore/Differential.lean` decodes the same JSON, executes it on
   the Lean interpreter and `core_cli` prints the same outcome shape. Six
   integration tests in `tests/lean_differential_tests.rs` compare Rust and
   Lean outcomes over 46 calls (Token, Escrow, linear-use rules, and a Toolbox
   contract covering every `CoreType`, every expression form, all abort
   reasons, `u128`/`i128` edge cases and bytes/text/bool/int keys); they skip
   when no Lean runner exists unless `CANVAS_REQUIRE_LEAN=1`.

   The per-build Lean checker over canonical CBOR landed: `CanvasCore.Cbor`
   decodes the deterministic CBOR subset and refuses non-minimal arguments,
   indefinite lengths, unsorted/duplicate map keys, invalid UTF-8, tags,
   trailing bytes and truncation; `CanvasCore.Checker` decodes `CoreContract`
   and checks roles/capabilities, declared assets, storage maps and `uses`
   effects (`read`/`write`/`send`/`emit`), states and initial state, parameter
   bounds, bound-once values and exactly-once linear use, unique names and the
   schema. `core_cli check <core.cbor>` prints a JSON report (exit 0 accepted,
   1 refused) and `core::lean_checker::run_lean_checker` wraps it for Rust.
   `tests/lean_checker_tests.rs` accepts Token, Escrow and an `AllTypes`
   contract, refuses 22 corrupted core forms with expected codes and refuses
   non-canonical CBOR.

   The first CCL text front end landed in `src/ccl/` (documented in
   `docs/reference/ccl-text.md`): a lexer with line/column errors, a
   recursive-descent parser for contracts/assets/roles/states/initial/storage/
   handlers/`by`/`uses`/bodies, a canonical formatter whose `text_hash()` is
   stable across comments and whitespace, and lowering to CoreIR with
   source-level refusals for dropped/reused/copied linear assets, missing role
   capabilities, undeclared assets/types/maps/states/roles, missing effects,
   statements after `send` and non-linear sends. `tests/ccl_text_tests.rs`
   parses Token and Escrow from the design doc to the same CoreIR as the
   hand-written fixtures, runs them on the interpreter, and has the Lean
   checker accept their canonical CBOR (plus an `AllTypes` contract covering
   every type, literal and expression form). SMT proving/general value-flow
   analysis and scalar actor storage shorthand are not implemented yet;
   `take_all`, explicit `state <- <State>`, unit `()`, signed `int(N)`
   literals, `when` guards, runtime `requires`/`ensures` checks (with
   `old(...)` pre-state snapshots), contract-level `invariant` post-handler
   checks, `limit ... per call|day` checks and linear `payment` call values
   are now supported (items 40, 43, 44, 47, 48, 49, 50, 51, 54).

   Graph → CoreIR lowering landed in `src/core/graph_lowering.rs` (documented
   in `docs/reference/graph-migration.md`): supported nodes are arithmetic,
   constant-condition `If` (active branch only), `ReadStorage`/`WriteStorage`
   on one `storage: Map<text, u128>` map and `Start`/`End`, lowered to one
   `main` handler with the final value in a `GraphResult` event and migration
   notes (checked u128 arithmetic, missing access-control guard). Fidelity
   tests (`tests/graph_lowering_tests.rs`) compare `GraphExecutor` with the
   CoreIR interpreter over `simple_arithmetic`, `multi_arithmetic`,
   `storage_rw` and synthetic graphs (constant branches, read → add, no-op),
   and the Lean checker accepts every lowered contract's canonical CBOR.
   Unsupported fixtures/nodes (`branching_*` string storage, `dormancy_oracle`
   `DecodeProof`/`VerifySignature`, dynamic `If`, negative integers, repeated
   writes, read-before-write, non-integer storage) are refused with reasons.

   CoreIR → CCL text printing landed in `src/ccl/from_core.rs`:
   `core_to_text(&CoreContract)` reconstructs the CCL syntax tree, prints the
   canonical form, and self-checks that parsing and lowering give back exactly
   the same CoreIR (refusing rather than silently changing a contract's hash).
   Token, Escrow, `AllTypes`, a precedence-heavy contract and every supported
   migrated graph round-trip to the identical CoreIR hash and pass the Lean
   checker. Non-representable CoreIR forms (constant or parameter `Bind`s are
   now supported too; remaining: `vault` assets, sends with literal recipients
   or undeclared assets, non-identifier names) are refused with reasons. Graph → CCL
   migration (`src/ccl/migrate.rs`, `graph_to_ccl(&VisualGraph)` and CLI
   `ccl migrate --input <graph> [--out] [--json]`) composes lowering and
   printing, sanitizes non-identifier graph titles with a note, preserves
   lowering notes, and refuses unsupported fixtures with their lowering
   reasons; `ccl format` prints canonical CCL from a file.
   `tests/ccl_text_tests.rs` (9 tests) and `tests/ccl_migration_tests.rs`
   (5 tests) cover round-trips, refusals, fidelity and the CLI.
   `artifact build` now emits `core.cbor` and runs the Lean checker for
   lowerable graphs (item 11). Still to do: convert remaining graph node
   types, remaining text rules/type checker, replace the legacy graph → WASM
   path with the CoreIR back end, keeping all existing test graphs green
   through the new core.
8. ✅ **Wire the AI assistant panel** — `AiAssistant`'s `PatternAnalysis` and
   nested types serialize to JSON; the Tauri command `analyze_patterns` runs
   the library `AiAssistant` on the graph and is registered in
   `generate_handler!`. `AiAssistant.tsx` calls
   `TauriService.analyzePatterns`, shows inline `role="alert"` errors instead
   of placeholders, and labels the pre-audit as advisory and outside the signed
   safety report (opt-in button; nothing leaves the app).
   `tauriService.toBackendGraph` converts the canvas graph (React Flow node ids
   / labels / `edges`) into `canvas.graph.v1` with deterministic UUIDs for
   `analyze_patterns`, `validate_graph`, `compile_contract` and `debug_start`.
   Verified end-to-end via CDP on the Tauri debug exe.
9. 🚧 **Hardening** — property/fuzz and malicious-WASM tests landed:
   - `src/proof.rs`: shared `parse_dormancy_proof` / `ProofJsonError` used by
     the `DecodeProof` node and compiler folding (typed errors, object root,
     strict field types, extra fields ignored).
   - `tests/hardening_property_tests.rs` (10 tests): proptest roundtrips for
     graphs (JSON + canonical hash) and proofs; arbitrary JSON values and
     arbitrary text never panic the graph/proof parsers; every prefix and
     byte mutation of the fixtures is handled safely; arbitrary byte strings
     never panic WASM validation; mutated compiled `storage_rw` modules that
     still pass the profile simulate under bounded fuel without panicking.
   - `tests/malicious_wasm_tests.rs` (7 tests, ~30 hostile modules): refused
     modules for garbage/truncated bytes, missing/wrong `main`/`memory`
     exports, memory without maximum, memory over the node or profile limit,
     non-whitelisted/WASI/imported-memory imports, wrong host signatures,
     floats in body operators, signature types, locals and global
     initializers, shared memory, multi-memory, memory64, start sections and
     >1 MiB modules; hostile profile-valid modules (infinite loop, wrong
     result length, unreachable trap, out-of-bounds load, `baals_revert`,
     unlinked host import) fail closed under fuel.
   - Validation fixes found by the corpus: float types/locals/global
     initializers now count toward `float_operator_count`; WASI detection
     covers `wasi_snapshot_preview1.` and `wasi_unstable.`; start sections are
     an error in the `baals-wasm-v1` profile (they run on instantiation before
     `main`).
   Signed release manifests and the cargo-fuzz targets are covered in item 12.
10. **Canvas ↔ text round-trip and graph migration** — done for CoreIR v1
    contracts the text front end can express: `ccl::core_to_text`
    (CoreIR → canonical CCL with self-checked round-trip/refusals),
    `ccl::graph_to_ccl` (graph → CoreIR → CCL with notes, identifier
    sanitization and refusal reasons), and CLI `ccl format` / `ccl migrate`
    (`--out`, `--json`). Remaining: dynamic editing/layout file mapping
    between canvas tree ids and text (source-of-truth UI integration) and
    converting the graph nodes CoreIR v1 still lacks.
11. **Artifact CoreIR + Lean per-build checker + CoreIR WASM back end** – done
    for graphs CoreIR v1 can lower: `artifact build` writes canonical
    `core.cbor`, adds a deterministic `core_ir` section to `safety-report.json`
    (`status: "lowered"`, contract, handler, `core_ir_hash`,
    `cbor_size_bytes`, notes including the CoreIR back-end note; or
    `status: "not_lowerable"` with the lowering reason and no CoreIR files),
    and emits `contract.wasm` through `core::wasm_backend` for lowerable graphs
    (non-lowerable graphs such as `mixed_storage` keep the legacy graph → AST
    → WASM path). The Lean `core_cli` checker is required for lowerable builds:
    it is located via `CANVAS_LEAN_CORE_CLI`, next to the `canvas-contracts`
    executable (release archives ship `core_cli(.exe)` beside it), or at
    `lean/.lake/build/bin/core_cli`; the build fails if it is missing, refuses,
    or cannot run, writes `core-check.json` (`canvas.core-check.v1`:
    `core_ir_hash`, `checker`, `checker_sha256`, `accepted`, `exit_code`,
    `violations`, `error`), and binds its canonical hash in
    `manifest.validation.core_check_hash` (covered by manifest signing).
    `safety-report.json` stays reproducible across machines; checker identity
    is recorded by `checker_sha256` rather than copying `core_cli` into each
    bundle. `artifact verify` re-derives the graph's CoreIR, compares
    `core.cbor` byte for byte, validates the checker sidecar
    hash/schema/CoreIR-hash/`checker_sha256`/acceptance, and returns
    `core_ir_hash` + `core_check_hash`. Golden `storage_rw` hashes (WASM, ABI,
    safety report, imports, size) were intentionally regenerated;
    `dormancy_oracle` is unchanged. Tests:
    `tests/artifact_coreir_tests.rs` (10 tests: emitted CoreIR/checker binding
    and checker binary hash, built WASM execution for `storage_rw`/
    `branching_true`/`simple_arithmetic`, unsupported graph report,
    tampered/missing CoreIR, tampered/missing checker report, foreign CoreIR
    hash, malformed/missing checker binary hash, non-lowerable binding, CLI
    build/verify). Remaining: require the checker for graphs whose nodes still
    do not lower (legacy path) and retire the legacy graph → WASM path.
12. **Signed release manifests and cargo-fuzz targets** — done:
    - `src/release.rs`: `ReleaseManifest` (`canvas.release.v1`) lists files
      under the manifest directory with byte sizes and `sha256:` hashes, sorted
      and duplicate-free; paths must be relative POSIX paths inside the release
      directory (no absolute paths, `..`, `.`, empty components, `\` or drive
      separators). `build_release_manifest` canonicalizes/enforces confinement;
      `validate_release_manifest` checks schema/name/version/target/files.
    - Signing payload is the canonical manifest without `signatures` prefixed
      with `canvas.release.sig.v1\n`, with ML-DSA-65 context
      `canvas-release-v1`, signed by the same hybrid Ed25519 + ML-DSA-65
      helpers as artifacts (separate domain/context). `sign_release_manifest` /
      `sign_release_manifest_file`; `verify_release_manifest_with_trust`
      re-hashes every file, verifies every signature, and with trusted signers
      requires a valid hybrid signature from a listed signer (`--classical-only`
      and unsigned releases never satisfy trust).
    - CLI `release manifest --version <V> --out <FILE> --file <PATH>...`,
      `release sign --manifest <FILE> ...` (same key sources as `artifact sign`),
      `release verify --manifest <FILE> [--trusted-signers <FILE>]`, and
      `release inspect --manifest <FILE> [--json]`.
    - `fuzz/` cargo-fuzz crate with targets `graph_json`, `proof_json`,
      `wasm_validate`, `ccl_parse`, `core_json`; target bodies live in
      `src/fuzz.rs` and are smoke-tested by `cargo test`.
    - Tests: `tests/release_tests.rs` (4 tests) and a `fuzz::tests` unit smoke
      test. Docs: `docs/reference/releases.md`, `fuzz/README.md`, CLI/API docs.
13. **Typed storage maps (string/bool storage)** — done across CoreIR, Lean
    and graph/CCL lowering:
    - Rust `Interpreter` and Lean `Semantics` store typed `Value`s per map.
      `uint`/`asset` maps keep amount semantics (default 0, checked adding
      `put`, subtracting `take` with insufficient-balance abort; overflow
      aborts); scalar `text`/`bool`/`bytes`/`int`/`unit`/`address` maps
      overwrite on `put`, return typed defaults on `get` (`false`, `""`, empty
      bytes, 0) and abort with `type_mismatch` on wrong-typed puts or `take`.
      Differential storage snapshots now carry typed `value` objects; the
      `typed_storage` scenario (12 calls) agrees between Rust and Lean.
    - Graph lowering: `WriteStorage` supports `u128` number, string and bool
      properties (and connected typed values); the `storage` map value type is
      chosen per graph and mixed types are refused; scalar maps allow repeated
      overwrites (matching GraphExecutor), amount maps still refuse repeated
      keys; `ReadStorage` propagates the typed value. `branching_true` /
      `branching_false` now lower and migrate to `storage: Map<text, text>`
      with `storage.put("branch_result", "true_path" | "false_path")`.
    - CCL `StorageValues` contract (`Map<text, text>`, `Map<text, bool>`)
      parses, lowers, round-trips through `core_to_text` with the same CoreIR
      hash and passes the Lean checker; interpreter tests cover defaults,
      overwrites and atomic type-mismatch aborts. Artifact build emits
      `core.cbor` for `branching_true`.
    - Tests: `tests/graph_lowering_tests.rs` (18), `tests/ccl_text_tests.rs`
      (10), `tests/ccl_migration_tests.rs` (5), `tests/lean_differential_tests.rs`
      (8), `tests/artifact_coreir_tests.rs` (8); `lake build` clean.
    Remaining: the other graph node families (VerifySignature/DecodeProof,
    Chrono/Resurgence).
14. **Run-time conditional branching (`Stmt::If`)** — done:
    - CoreIR `Stmt::If { condition, then_body, else_body }` serialized as tag
      `if` in JSON and canonical CBOR (`condition`, `then_body`, `else_body`);
      Rust interpreter evaluates the boolean condition (non-bool aborts
      `type_mismatch`) and executes one branch in the same frame; Lean
      `Semantics` mirrors it via mutually partial `execStmt`/`execStatements`.
    - Lean `Checker` decodes nested `if` CBOR, checks both branches from the
      same state (effects, declared names, operand uses), enforces branch-local
      linear consumption, rejects outer linear changes
      (`unbalanced_branch_linear`), and detects duplicate bind IDs across
      branches. CCL `if <expr> { ... } else { ... }` parses/formats/lowers;
      `core_to_text` prints nested branches and round-trips the CoreIR hash;
      branch-local names are scoped, sends inside branches and outer linear
      consumption are refused, branch-local linear values must be consumed.
    - Graph lowering: dynamic `If` with a connected boolean condition (e.g.
      `ReadStorage` of `Map<text, bool>`) lowers both flow regions to nested
      `Stmt::If` bodies; shared `End` nodes and true/false runtime outcomes are
      covered with GraphExecutor fidelity, Lean checker acceptance and CCL
      migration (`if v0 { ... } else { ... }`). Non-boolean conditions, merges
      at non-`End` nodes and value-producing branch nodes are refused.
    - Differential `conditional` scenario (4 calls; 62 total before item 15)
      agrees between Rust and Lean; tests: `lean_differential_tests` (20),
      `ccl_text_tests` (19), `graph_lowering_tests` (33), `lean_checker_tests`
      (4); `lake build` clean. Remaining: merging branches with value results
      and the VerifySignature/DecodeProof/Chrono/Resurgence graph node
      families.
15. **Message node family (`GetSender`, `CallContract`, `TransferValue`)** — done:
    - `GetSender` lowers to `bind vN = CallerAddress` with CoreType `Address`;
      a note records that GraphExecutor falls back to the zero address while
      CoreIR requires a caller address (aborting `unauthorized` without one).
    - `CallContract` lowers to a value-less `SendMessage` whose route is a
      constant method identifier and recipient is `contract_address` (string
      property or connected text/address value) plus `Effect::Send(route)`;
      connected/dynamic/non-identifier methods, connected or non-empty
      `arguments` (CoreIR has no send payload) and message nodes inside dynamic
      branches are refused. `TransferValue` lowers to route `native` with
      `AssetTransfer { asset: "Native", amount }`, declares `Native` as a
      `Coin`, adds `Effect::Send("native")`, resolves `amount` from a
      non-negative property or connected `u128` value and `recipient` from a
      string or connected text/address value, and refuses branches/bad inputs.
    - CCL send syntax supports `send route to recipient` (no value),
      `send route to recipient <- linear` and `send route to recipient asset
      Asset(amount)`, with `sender`/identifier/string-literal recipients and
      empty `uses` for pure handlers; parser/printer/lower and `from_core`
      round-trip all variants, multiple sends, and inline amounts while keeping
      linear sends unchanged; `core_to_text` round-trips `Messaging`.
    - Differential `messages` scenario (`ping`, `pay`, `pay_sender`, `bad_pay`;
      4 calls, 66 total at that point) agrees between Rust and Lean, including
      atomic abort on a send amount type mismatch. Tests:
      `lean_differential_tests` (20), `ccl_text_tests` (19),
      `graph_lowering_tests` (33); 361 tests total. Remaining:
      VerifySignature/DecodeProof/Chrono/Resurgence nodes and
      merging/value-producing dynamic branches.
16. **Logic node family (`And`, `Or`, `Not`)** — done:
    - CoreIR `ExprKind::And { left, right }` / `Or { left, right }` (CBOR tags
      `and`/`or`, JSON `"and"`/`"or"`) alongside `Not`; Rust interpreter and
      Lean `Semantics` evaluate both operands eagerly, combine booleans, and
      abort with `type_mismatch` (`expected: "bool"`, left checked before
      right) on non-boolean operands. Lean `Checker`/`Differential` decode the
      new CBOR/JSON forms and count operand uses; `Logic` contract is accepted
      by the Lean checker.
    - CCL expressions add `&&` and `||` with precedence `||` < `&&` <
      comparisons < `+ -` < `* / %` < unary `!` (left-associative, canonical
      parentheses, `core_to_text` self-checked round-trip); `AllTypes` and
      `Logic` contracts cover truth tables, precedence, eager right-operand
      type abort and non-boolean `type_mismatch` aborts.
    - Graph lowering converts `And`/`Or`/`Not` from boolean properties or
      connected boolean values (`ReadStorage` of `Map<text, bool>`, logic
      chains, dynamic `If` conditions) to eager `ExprKind::And`/`Or`/`Not`
      binds with `CoreType::Bool`, GraphExecutor fidelity, Lean checker
      acceptance and CCL migration; non-boolean/string/missing inputs and logic
      nodes inside dynamic branches are refused with reasons.
    - Differential `logic` scenario (8 calls: `ops` truth table, `bad_and`,
      `bad_or`, `bad_not`, `eager_or`; 74 total at that point) agrees between
      Rust and Lean.
      Tests: `lean_differential_tests` (20), `ccl_text_tests` (19),
      `graph_lowering_tests` (33), `lean_checker_tests` (4); 361 total.
      Remaining: VerifySignature/DecodeProof/Chrono/Resurgence nodes,
      merging/value-producing dynamic branches, specs/limits, Lean rule proofs
      and extending the CoreIR WASM back end to the rest of CoreIR.
17. **System environment access (`GetContractId`, `GetBlockHeight`,
    `GetBlockTimestamp`)** — done:
    - CoreIR `ExprKind::ContractId`, `BlockHeight` and `Now` (CBOR tags
      `contract_id`/`block_height`/`now`, JSON snake_case) plus `Caller`
      environment fields `contract_id`, `block_height`, `block_timestamp` and
      builder methods; missing values abort with `missing_env` (`name` =
      `contract_id`/`block_height`/`now`) in Rust, Lean and differential JSON.
      Lean `Checker`/`Differential` decode the forms and require `Effect::Now`
      for every `Now` expression (`missing_effect` `now` when absent).
    - CCL expressions add `contract_id`, `block_height` and `now` (reserved
      words, `now` requires `uses now`); parser/printer/lower/`from_core`
      round-trip them, `System` contract passes the Lean checker and runtime
      tests cover environment reads, missing environment aborts and missing
      `now` effect refusals.
    - Graph lowering converts `GetContractId`/`GetBlockHeight`/
      `GetBlockTimestamp` to environment reads with fallback notes (`zero
      address`, `0`, wall clock), `Effect::Now`, CCL migration (`uses now`,
      `let v0 = now`), interpreter environment checks and legacy
      `contract_id`/`height` property-override refusals.
    - Differential `environment` scenario (6 calls: env reads, environment
      branching, `missing_env` aborts for each field; 80 total) agrees between
      Rust and Lean; `lean_checker_tests` accepts `Environment` and refuses a
      missing `now` effect (22 corrupted forms).
      Tests: `lean_differential_tests` (20), `ccl_text_tests` (19),
      `graph_lowering_tests` (33), `lean_checker_tests` (4); 361 total.
      Remaining: VerifySignature/DecodeProof/Chrono/Resurgence nodes,
      merging/value-producing dynamic branches, specs/limits, Lean rule proofs
      and extending the CoreIR WASM back end to the rest of CoreIR.
18. **Events and revert (`EmitEvent`, `Revert`)** — done:
    - CoreIR `Stmt::Revert { reason }` (CBOR kind `revert`, JSON field
      `reason`) executes as an explicit atomic abort: Rust and Lean
      interpreters return `Reverted(reason)` / `reverted` JSON and discard
      storage, state, events and sends; Lean Checker/Differential decode and
      check the statement; `Events` contract accepted by the Lean checker.
    - CCL statement `revert "<reason>"` with a string literal reason; parser,
      printer, lower and `from_core` round-trip it, `Halt` contract covers
      nested branch reverts, atomic abort and statements-after-revert/non-string
      reason refusals.
    - Graph lowering converts `EmitEvent` to `Stmt::Emit` with a constant event
      identifier, empty payload and `Effect::Emit` (refusing connected/dynamic
      or non-identifier names, connected `event_data` and non-empty payload
      properties), and `Revert` to `Stmt::Revert` with unreachable subsequent
      flow skipped (refusing connected reasons and missing/non-string reason
      properties). Event/revert graphs are verified against GraphExecutor
      trace behaviour, the CoreIR interpreter, the Lean checker and CCL
      migration round-trips.
    - Differential `events` scenario (5 calls: empty/operand event payloads,
      revert after a storage write leaving storage untouched, branch revert and
      non-reverting branch; 85 total) agrees between Rust and Lean.
      Tests: `lean_differential_tests` (20), `ccl_text_tests` (19),
      `graph_lowering_tests` (33), `lean_checker_tests` (4); 361 total.
      Remaining: VerifySignature/DecodeProof and Chrono/Resurgence nodes,
      merging/value-producing dynamic branches, specs/limits, Lean rule proofs
      and extending the CoreIR WASM back end to the rest of CoreIR.
19. **SHA-256 hash expression (`HashSha256`, CCL `sha256`)** — done:
    - CoreIR `ExprKind::HashSha256 { input }` (CBOR/JSON tag `hash_sha256`)
      hashes `Bytes` raw or `Text` as UTF-8 and returns the 32-byte digest as
      `Bytes`; non-bytes/text operands abort `type_mismatch` (`expected:
      "bytes or text"`). Rust uses `sha2`; Lean `Semantics` ships a pure Lean
      SHA-256 implementation (`sha256Bytes`) cross-checked against Rust on
      text, empty bytes, parameter bytes and a 64-byte multi-block message.
      Lean Checker/Differential decode and check the expression.
    - CCL built-in `sha256(expr)` parses/formats/lowers and `from_core` prints
      it; `Hash` contract covers text/bytes/nested digests, non-hashable abort
      and arity refusals and passes the Lean checker.
    - Graph lowering converts `HashSha256` from a string property (UTF-8) or
      connected bytes/text/address value to `CoreType::Bytes` with a note
      recording GraphExecutor's hex-string representation; `Map<text, bytes>`
      storage, `sha256("abc")` CCL migration, GraphExecutor hex vs CoreIR
      `Bytes` digest comparison and missing/non-hashable input refusals are
      tested.
    - Differential `hash` scenario (5 calls; 90 total) agrees between Rust and
      Lean; `lean_checker_tests` accepts `Hashing`.
      Tests: `lean_differential_tests` (20), `ccl_text_tests` (19),
      `graph_lowering_tests` (33), `lean_checker_tests` (4); 361 total.
      Remaining: VerifySignature/DecodeProof and Chrono/Resurgence nodes,
      merging/value-producing dynamic branches, specs/limits, Lean rule proofs
      and extending the CoreIR WASM back end to the rest of CoreIR.
20. **Frontend UX** - finish WIT ABI/Archive/Safety report panels from the spec.
21. **CoreIR → WASM back end (`baals-wasm-v1`)** - done for the lowerable CoreIR
    subset:
    - `src/core/wasm_backend.rs` generates deterministic WAT (compiled with the
      `wat` crate, already in the dependency graph via wasmtime) and returns
      `CoreWasmModule` bytes/imports/exports. Scope: one handler, no params,
      `by anyone`, no typestate, no sends; `Map<text, u128 | asset | text |
      address | bool | bytes>` storage (no `max_entries`); `Const`
      (`bool`/`uint`/`text`/`bytes`), `CheckedBinOp`, `Compare` (equality
      across supported types, ordering on matching `uint`/`text`),
      `And`/`Or`/`Not`, `CallerAddress`, `ContractId`, `BlockHeight`, `Now`,
      `HashSha256`, `StorageGet`, `StorageTake`, `AssetMerge` (linear binds),
      `PutStorage`, `Emit`, `Revert`, run-time `If`.
    - 24-byte value slots (16-byte payload + tag) in linear memory, fixed
      buffers (`HOST_OUT`, `TEMP_SLOT`, `READ_BUF`, `KEY_BUF`, `EVENT_BUF`),
      bump allocator, 16-page memory cap. Checked u128 add/sub/mul/div/rem
      helpers trap on overflow/underflow/division by zero/type mismatch.
    - Storage host encoding: keys `<map name> 0x00 <UTF-8 key>`; amount maps
      read-modify-write with checked add, `StorageTake` subtracts with checked
      underflow, removes zero entries via `env.baals_storage_remove` and yields
      the taken amount, scalar maps overwrite and return typed defaults; values encode as 16-byte LE u128, 1-byte bool, or raw
      text/bytes. Event host encoding: UTF-8 event name as topic, data operands
      encoded as tag byte + payload (16-byte uint, 1-byte bool, 4-byte LE
      length + raw bytes for text/bytes). `Revert` calls `env.baals_revert` and
      returns so the runtime reports the recorded reason. `main` writes the last
      top-level `GraphResult` uint/bool low limb (else 0) as 8-byte LE i64 at
      offset 0 and returns 8; address reads hex-encode 32 host bytes to 64
      chars.
    - `artifact build` uses `compile_core_contract` for lowerable graphs and
      keeps the legacy path for non-lowerable graphs; the Lean checker is now
      mandatory for lowerable builds (locatable via `CANVAS_LEAN_CORE_CLI`,
      next to the `canvas-contracts` executable, or
      `lean/.lake/build/bin/core_cli`) and `core-check.json` records
      `checker_sha256`. `artifact verify` rejects missing/malformed
      `checker_sha256`. Unsupported CoreIR forms (params, `AssetMint`,
      `SetState`, multi-handler, guards, typestate, sends, non-text keys,
      `max_entries`, unit/int literals) are refused with reasons; graph-lowered
      message sends are refused because `baals-wasm-v1` has no
      queued-send/transfer host function.
    - Linear amount operations: `StorageTake` emits `$storage_take` (checked
      subtract against the existing balance, deletes the key with
      `env.baals_storage_remove` when zero, writes the remainder otherwise, and
      yields the taken amount), `AssetMerge` emits checked u128 addition, and
      `linear: true` binds are accepted; the helper and host import are emitted
      only when `StorageTake` is used so other WASM hashes stay unchanged.
      `AssetMint` is still refused (no capability host function).
    - Tests: 14 unit tests in `core::wasm_backend` (storage, arithmetic and
      failure traps, amount accumulation/overflow, scalar text/bool/bytes
      round-trips/defaults, `If`, logic, `Compare`, environment reads,
      `HashSha256`, event payloads, revert, linear `StorageTake`/`AssetMerge`
      full/partial/underflow/refusal cases, unsupported refusals, deterministic
      compilation) + artifact CoreIR tests (10) + golden hashes (`storage_rw`
      regenerated, `dormancy_oracle` unchanged) + built-WASM execution checks;
      381 tests total with `CANVAS_REQUIRE_LEAN=1`. Remaining: parameters,
      capability minting (`AssetMint`), sends/transfer, typestate, multiple
      handlers, and retiring the legacy graph → AST → WASM path.
22. **ChronoNode live API alignment** - done:
    - `HttpChronoNodeClient` now wraps `/v1/proofs/verify` requests as
      `{ "proof_json": <proof> }`, surfaces non-2xx responses with the HTTP
      status/body, and trims trailing slashes from the base URL.
    - Added adapter methods for checkpoints (`/v1/checkpoints/{id}`), address
      last-seen/dormancy/evidence, attestations (`/v1/attestations`), and the
      API-key-protected dormancy proof endpoint (with optional `evm_wallet`
      query and explicit `api_key`), all matched to the current ChronoNode
      routes; mock client implements them for tests.
    - New `[chrononode] api_url` config (`CANVAS_CHRONONODE_URL` override,
      validated URL or `"mock"`); `create_chrononode_client` prefers it and
      keeps the legacy `baals.node_url` fallback. Tests cover config
      defaults/legacy TOML, request wrapping, API-key header, HTTP error
      reporting and client routing (`tests/adapter_tests.rs`, config tests);
      380 tests total with `CANVAS_REQUIRE_LEAN=1`.
23. **Compiler CLI CoreIR backend** - done:
    - `Compiler::compile_with_coreir` lowers graphs with
      `graph_lowering::lower_graph` and compiles through
      `core::wasm_backend::compile_core_contract`, recording
      `metadata.backend = "coreir"` and `core_ir_hash`; graphs outside the
      lowering subset fall back to legacy `Compiler::compile`
      (`backend = "legacy"`). CLI `compile` uses it; lowerable graphs the WASM
      back end refuses fail with the back-end reason instead of falling back.
    - `tests/compiler_coreir_tests.rs` (2 tests): `storage_rw` compiles
      byte-identically to `compile_core_contract` via both the library helper
      and CLI, and `dormancy_oracle` keeps the legacy fallback; 383 tests total
      with `CANVAS_REQUIRE_LEAN=1`.
24. **`archive submit` ChronoNode URL resolution** - done:
    - `--chrononode-url` is now optional; `resolve_archive_chrononode_url`
      resolves the explicit flag, then `CANVAS_CHRONONODE_URL`, then
      `[chrononode] api_url` from config, fails when none is configured (no
      `baals.node_url` fallback), and rejects `"mock"` for archive uploads.
      `archive_submit` receives the loaded config; unit tests cover precedence,
      blank values, missing URL and mock refusal; CLI/endpoint docs updated;
      384 tests total.
25. **BaaLS HTTP client API fixes** - done:
    - `get_block_info` keeps the node's already-hex block hash verbatim
      (fixes double hex encoding) and extracts transaction hashes from both
      object entries (`{"hash": ...}`) and string entries.
    - `get_contract_state`, `read_storage`, `get_transaction_status` and
      `get_block_info` route through `read_json_response`, turning non-2xx
      responses into `CanvasError::Baals` errors carrying the node's `error`
      message. Local one-shot HTTP server tests cover all four error paths,
      block parsing, state/storage/finality success responses; 386 tests total.
26. **Constant `DecodeProof` lowering** - done:
    - `DecodeProof` added to `SUPPORTED_NODES`; a constant string `proof_json`
      property is parsed with `proof::parse_dormancy_proof_node` and lowered to
      `ExprKind::Const` binds for `chain_id`/`address` (text) and
      `dormant_since_block` (`u128`), with `values`/`value_types`/`flow_out`
      set and a migration note. Connected `proof_json`, missing/non-string
      properties and malformed/missing proof fields are refused.
    - `tests/graph_lowering_tests.rs` adds constant proof fidelity tests (text
      outputs written to storage and `dormant_since_block` feeding `Add`, with
      exact CoreIR body shape and Lean checker acceptance) plus refusal tests;
      `DormancyOracle` lowering/artifact/CCL migration reasons now list only
      `VerifySignature`, and its golden `safety_report_hash` was regenerated for
      that reason text (WASM/WIT/ABI hashes unchanged); 388 tests total with
      `CANVAS_REQUIRE_LEAN=1`.
      Remaining graph nodes: `VerifySignature`, ChronoNode/Resurgence and
      dynamic proof JSON.
27. **Artifact verify CoreIR/checker binding consistency** - done:
    - A graph that lowers is rejected if the safety report relabels it
      `not_lowerable`; lowered bundles must bind
      `manifest.validation.core_check_hash`; `not_lowerable` reports must carry
      the exact lowering error as `reason`, no lowered metadata/notes and no
      `core.cbor`; lowered reports check `cbor_size_bytes` and exact lowering
      notes plus the backend note.
    - Three tamper tests in `tests/artifact_coreir_tests.rs` cover relabelled
      lowerable graphs, stripped checker bindings and tampered reasons/stray
      `core.cbor`; 391 tests total with `CANVAS_REQUIRE_LEAN=1`.
28. **Artifact verify reproducible rebuild and report consistency** - done:
    - `artifact verify` requires `graph.canonical.json` to match the canonical
      form of `graph.json`, rebuilds `contract.wasm` through
      `Compiler::compile_with_coreir` and compares bytes, recomputes the ABI
      canonical hash and gas estimate, and requires `node-pack.lock` to match
      the graph's node packs.
    - It also checks safety-report/manifest status (`pass`), warnings/errors
      equality, target profile/runtime limits, WASM size/imports/exports/
      memory pages/forbidden features and graph summary counts. Four tamper
      tests cover WASM, ABI, `graph.json` and failing status; 395 tests total.
29. **WASM back end typestate support** - done:
    - `in_state`, `next_state` and `Stmt::SetState` compile to
      `$state_check`/`$state_set` helpers using the reserved storage key
      `\0canvas.typestate` (UTF-8 state names) with `initial_state`/first
      declared state fallback; wrong or undeclared states trap. Helpers/imports
      are emitted only for typestate contracts so existing hashes are unchanged.
    - `WasmRuntime::simulate_with_storage` seeds contract storage for
      multi-call flows; two backend tests cover Open→Released persistence,
      wrong-state rejection, initial/next overrides and SetState updates; 397
      tests total.
30. **WASM back end typed storage keys** - done:
    - Storage maps accept `text`/`address` (UTF-8), `bytes` (raw), `u128`
      (16-byte little-endian) and `bool` (one-byte) keys via a `$build_key_typed`
      helper emitted only when non-text keys exist; chunked key layout remains
      `<map name> 0x00 <encoded key>`. Wrong key tags trap.
    - A round-trip test covers uint amount maps, bool flag maps, bytes maps,
      event payloads and key-tag mismatch; 398 tests total.
31. **Bounded storage maps (`max_entries`)** - done:
    - CCL accepts and prints `Map<K, V, N>` (third numeric argument =
      `max_entries`) and round-trips bounded maps through `core_to_text`.
    - Rust interpreter and Lean semantics every `PutStorage` of a new key
      against the map's `max_entries`, aborting with
      `MapFull { map, max }` / JSON `map_full` at capacity while allowing
      existing-key updates and inserts after `StorageTake` frees an entry;
      Lean `Differential.lean` emits the same abort JSON and a new
      `bounded_maps` scenario (9 calls) agrees across interpreters.
    - Tests add interpreter capacity/update and differential agreement cases;
      400 tests total with `CANVAS_REQUIRE_LEAN=1`. At that point the WASM
      back end still refused `max_entries`; this is implemented in item 84.
32. **Multi-handler WASM modules** - done:
    - `compile_core_contract` accepts one or more uniquely named handlers
      (`memory` reserved, duplicates refused), each `by anyone` with no
      queued sends, and exports each handler under its CoreIR name with the
      BaaLS `(args_ptr, args_len) -> i32` entry ABI.
    - A single parameterless handler named `main` keeps the exact legacy
      `$main_impl` WAT bytes (golden `storage_rw`/`dormancy_oracle` WASM hashes
      unchanged). Contracts without a `main` handler export a fail-closed
      `main` that traps, so BaaLS fallback dispatch for unknown methods cannot
      run an unrelated handler; a handler named `main` exports its real body.
    - `src/core/wasm_backend.rs` unit tests cover multi-handler export lists,
      name dispatch, `_method` fallback, the fail-closed `main`, and a
      multi-handler contract with a real `main` handler (22 wasm_backend tests
      total).
33. **Handler parameter ABI** - done:
    - Handlers accept `uint`, `bool`, `text`, `address` or `bytes` parameters
      (unsupported types are refused with reasons). Each parameterized handler
      decodes BaaLS's bincode `Vec<Vec<u8>>` arguments from
      `(args_ptr, args_len)`: little-endian `u64` count, then `u64` length +
      raw bytes per argument, with canonical per-parameter bytes (16-byte LE
      uint, 1-byte `0`/`1` bool, raw UTF-8 text/address, raw bytes).
    - The decoder traps on wrong arity, wrong widths, non-`0`/`1` bools,
      trailing bytes, integer/bounds overflow, or arguments overlapping the
      static data region; `text`/`bytes` payloads are copied to the bump heap
      before the handler body runs. `ExprKind::Param`/`Operand::Param` compile
      to param-slot copies; a parameterized single handler named `main` uses a
      distinct `$handler_0_impl` (never the legacy no-param shape).
    - Tests exercise all five parameter types in one call, empty values, wrong
      arity, short uint, bad/long bool, unknown methods and a parameterized
      `main` handler through the `main` export.
34. **Named-call/raw-arg simulation API** - done:
    - `WasmRuntime::call(wasm, method, args, gas_limit)` and
      `call_with_storage(...)` encode raw argument bytes as bincode
      `Vec<Vec<u8>>`, write them at offset 0 (matching BaaLS's
      `execute_wasm_contract`), pass `(0, args_len)`, dispatch
      `method` → `_method` → `main`, and return the 8-byte little-endian i64
      result read from offset 0. Legacy non-BaaLS `main() -> i64` remains
      supported only for method `"main"` with no args.
    - `simulate`/`simulate_with_storage` delegate to
      `call_with_storage("main", &[], ...)`; non-BaaLS entries reject
      non-`main` methods or non-empty args with a clear error.
35. **Safety-report trust assumptions** - done:
    - `SafetyReport` gains a deterministic, sorted `trust_assumptions` array
      derived from graph nodes and compiled WASM imports:
      `Ed25519 signature verification (classical)` for
      `VerifySignature`/`env.baals_verify_signature`, `SHA-256 hashing` for
      `HashSha256`/`env.baals_hash_sha256`; duplicates collapse.
    - `artifact verify` requires the array to be present and to equal the
      list derived from `graph.json` and the WASM imports (so tampered,
      unsorted, missing or extra assumptions are rejected even with a matching
      report hash and manifest binding). Golden safety-report hashes for
      `storage_rw` (empty list) and `dormancy_oracle` (Ed25519 assumption) were
      regenerated intentionally; WASM/WIT/ABI/graph hashes are unchanged.
    - Tests cover derivation/order/dedup in `artifact` unit tests, report
      contents for `storage_rw`, `dormancy_oracle` and a synthetic `HashSha256`
      graph, and tamper/missing-field refusals (`tests/artifact_coreir_tests.rs`
      now 19 tests).
36. **`ccl compile` CLI** - done:
    - `canvas-contracts ccl compile --input <file> --out <file> [--check]
      [--json]` parses CCL, lowers to CoreIR, compiles via
      `compile_core_contract`, validates the result against
      `baals-wasm-v1`, and writes the WASM file. `--check` locates `core_cli`
      like `artifact build` and fails unless it accepts canonical CoreIR;
      `--json` emits a report with contract/handlers/text hash/CoreIR hash/
      WASM hash/size/path/imports/exports/`lean_checked`.
    - Lowering and back-end refusals fail with their reasons (back-end errors
      are prefixed `CoreIR WASM back end failed:`) and never write a partial
      WASM file. An end-to-end test compiles a two-handler typestate CCL
      contract with typed parameters, executes both handlers on the emitted
      WASM, checks `--check` when Lean is available and a role-guard refusal.
      Remaining WASM back-end refusals at that point: `AssetMint`,
      non-`anyone` guards, queued sends, `max_entries`, unsupported parameter
      types and int/unit literals (int and unit support landed in items 37-38).
37. **WASM back end signed `int` support** - done:
    - `CoreIR` `Literal::Int(i128)` and `CoreType::Int` are supported in the
      WASM back end: 128-bit two's-complement slots (tag `3`, 16-byte LE),
      signed scalar storage values (overwrite, default 0, type checks), signed
      map keys (`KEY_INT`, 16-byte LE two's complement), signed handler
      parameters (`int` canonical args, wrong width traps), signed event
      payloads (`tag`, 16 bytes) and int `GraphResult` low limb.
    - `CheckedBinOp` dispatches dynamically to generated `$i128_add`,
      `$i128_sub`, `$i128_mul`, `$i128_divrem` helpers with i128
      overflow/underflow/div-by-zero/`MIN op -1` traps (matching the Rust
      interpreter); `Compare` uses `$i128_cmp` for signed ordering and `$u128_cmp`
      for equality; mixed signed/unsigned ordering traps and equality is false.
      Helper/WAT changes are conditional on int/unit use so existing golden WASM
      hashes stay unchanged. `core::wasm_backend` unit tests (now 25) cover
      arithmetic edges, params, int keys/values, comparisons, events and errors.
38. **WASM back end `unit` support** - done:
    - `Literal::Unit` and `CoreType::Unit` scalar map values use tag `0` with a
      zero payload; storage stores empty bytes and rejects non-empty values on
      read; equality compares unit==unit (ordering traps); events encode unit as
      just the tag byte. `unit` map storage put/get and wrong-type traps tested.
39. **CCL constant/parameter bind round-trip** - done:
    - CCL `let` of a literal (including negative `int`) or parameter now lowers
      to explicit CoreIR `Bind` (`Const`/`Param`) instead of inlining the
      operand; `from_core` prints them back as `let vN = <literal|param>` so
      `core_to_text` round-trips those CoreIR forms hash-for-hash.
    - New CCL test covers bind order, print/parse round-trip, Lean checker
      acceptance and interpreter execution; `tests/ccl_text_tests.rs` now 21
      tests. Other existing contracts without such `let`s are unchanged.
40. **CCL `take_all()`** - done:
    - `map.take_all(key)` parses/prints as a method call and desugars to
      `StorageGet` as a non-linear bind followed by a linear `StorageTake` of
      that value, preserving linear-asset rules (dropping/duplicating errors).
      `core_to_text` prints the equivalent `get`+`take` CoreIR and round-trips
      it exactly; interpreter tests cover deposit/sweep, empty vaults and
      argument/linearity refusals; docs remove `take_all` from "not in CoreIR
      v1 yet".
41. **CLI `simulate` named handlers/typed args/storage/JSON** - done:
    - `simulate --contract` now supports `--method` (BaaLS method dispatch),
      repeatable `--arg` JSON values encoded to canonical handler parameter
      bytes (strings/bools/integers plus `{"type":"uint"|"int"|"bool"|"text"|
      "address"|"bytes","value":...}`), `--storage <file>` seeding storage from
      a hex key/value JSON object, and `--json` output
      `{ method, output, gas_used, events, storage }` (hex keys/values).
      Contract-only options are rejected with `--graph`.
    - CLI tests drive `ccl compile` -> `simulate` across a two-handler
      typestate contract, feed emitted storage into a second call, and check
      typed-arg rejection; unit tests cover all arg encodings and storage
      parsing. `tests/ccl_migration_tests.rs` now 7 tests; **417 tests total**
      with `CANVAS_REQUIRE_LEAN=1`.
42. **Lean signed remainder overflow lockstep** - done:
    - `CanvasCore.Semantics.checkedRemI` now returns `.error .overflow` for
      `i128::MIN % -1`, matching Rust's `checked_rem` and the WASM
      `$i128_divrem` trap (previously Lean returned `ok 0`); proved as
      `checkedRemI_min_neg_one_overflows`.
    - Differential toolbox scenario adds an `int_rem` handler and calls for
      `-7 % 2 == -1`, `MIN % -1` overflow and `5 % 0` divide-by-zero; the
      scenario now agrees on 34 calls and the differential suite on 102.
43. **CCL explicit `SetState` round-trip** - done:
    - CCL adds `state <- <State>` (`ast::Stmt::SetState`, printed canonically);
      lowering validates the target against `states` and emits
      `CoreStmt::SetState`, and `core_to_text` prints it back. A storage map
      named `state` still parses `state.put(...)` (checked by looking ahead for
      `.`), so existing contracts are unchanged.
    - Tests cover canonical printing, lowering shape, CoreIR round-trip,
      interpreter typestate change/wrong-state abort, Lean checker acceptance,
      undeclared-state refusal and malformed syntax.
44. **CCL unit and signed `int` literals** - done:
    - CCL adds `()` (`Expr::Unit` -> `Literal::Unit`) and `int(<integer>)`
      (`Expr::Int(i128)` for non-negative signed literals; negative literals
      still lower to `Literal::Int`). Range/negative-zero/type errors are
      reported with positions; printing uses `()` and `int(N)` for
      non-negative ints and `-N` for negative ints.
    - `from_core` now prints `Literal::Unit` and all `Literal::Int` values
      without refusal; tests cover storage/events/round-trip/interpreter and
      compiler range errors, plus Lean checker acceptance.
45. **Graph lowering shared-tail dynamic branch merges** - done:
    - Dynamic `If` nodes now lower branch-exclusive regions inside `Stmt::If`
      and leave shared merge nodes plus their tail for the outer topological
      pass, so branches may merge at a non-`End` node and the shared tail is
      emitted once. Branch-specific nodes after a merge remain refused.
    - Tests cover both true/false outcomes with a merged `WriteStorage` tail,
      GraphExecutor/interpreter fidelity, single tail emission and CCL
      migration round-trip.
46. **Graph lowering connected dynamic write keys** - done:
    - `WriteStorage` accepts a connected `text` key operand for scalar
      `text`/`bool` maps (overwriting in both GraphExecutor and CoreIR), records
      a dynamic-key note and still enforces mixed-type and access-control
      notes. Connected keys on `u128` amount maps and non-text keys (such as
      `GetSender` addresses) are refused; `ReadStorage` keeps requiring a
      constant key.
    - Tests cover a read-then-dynamic-write scalar graph with GraphExecutor
      fidelity/CCL round-trip and refusals for dynamic amount-map and address
      keys. `tests/graph_lowering_tests.rs` is now 38 tests; **422 tests
      total** with `CANVAS_REQUIRE_LEAN=1`.
47. **CCL `when` handler guards** - done:
    - Optional `when <expr>` clauses parse before/after `by`/`uses` (duplicate
      refused), print canonically after `uses`, and lower before the handler
      body as a leading `Not` bind plus `if !guard { revert "when guard
      failed" } else { }`. A false guard aborts atomically before body effects
      or `next_state`; a non-boolean guard aborts with `type_mismatch` before
      the body. Guards reject linear values, and `now` still requires
      `uses now`.
    - Tests cover canonical printing, exact CoreIR shape, round-trip, Lean
      checker acceptance, false/true/non-boolean runtime behavior, missing
      `now` effect, linear-guard refusal and duplicate clause errors.
      `tests/ccl_text_tests.rs` is now 24 tests; **423 tests total** with
      `CANVAS_REQUIRE_LEAN=1`.
48. **CCL `requires`/`ensures` runtime spec checks** - done:
    - Repeatable `requires <expr>` and `ensures <expr>` handler clauses parse
      in the clause loop, print canonically after `when` in declaration order,
      and lower to `Not` + `if` + `Revert` checks before/after the handler
      body. False preconditions abort with `Reverted("requires failed")`
      before body effects; false postconditions abort with
      `Reverted("ensures failed")` after body writes but before
      `next_state`/sends commit, rolling back atomically. Non-boolean checks
      abort with `type_mismatch`.
    - Specs reject live or consumed linear values and require `uses` effects
      for `now`/storage reads; specs are runtime-enforced (no SMT solver yet).
      `core_to_text` round-trips the equivalent CoreIR `if`/`revert` checks;
      parser tests still refuse handler `invariant`/`limit` clauses.
    - Tests cover clause order, check placement around the body, CoreIR/CCL
      round-trip, Lean checker acceptance, atomic abort/rollback of storage and
      typestate, linear/consumed-linear refusals and effect checks.
      `tests/ccl_text_tests.rs` is now 25 tests; **424 tests total** with
      `CANVAS_REQUIRE_LEAN=1`.
49. **CCL contract-level storage invariants** - done:
    - Contract-level `invariant <expr>` items parse (repeatable, anywhere in
      the contract item list) and print canonically after the `storage` block
      before handlers. Lowering rejects any `Expr::Ident` in an invariant
      (handler parameters/locals are not in scope), validates effects per
      handler, and appends `Not` + `if` + `Revert` checks after the body and
      `ensures` in every handler before `next_state`/sends commit.
    - A false invariant aborts atomically with
      `Reverted("invariant failed")`; non-boolean invariants abort with
      `type_mismatch`. `lower_guard_check` now also detects linear values
      created/consumed anywhere inside nested spec expressions (not only the
      final operand), strengthening `when`/`requires`/`ensures`/`invariant`
      linearity checks.
    - Tests cover canonical placement, CoreIR/CCL round-trip, Lean checker
      acceptance, post-handler checking in every handler, atomic storage and
      typestate rollback, missing-effect refusal, parameter/local reference
      refusal, and nested-linear refusal. `tests/ccl_text_tests.rs` is now 26
      tests; **425 tests total** with `CANVAS_REQUIRE_LEAN=1`.
50. **CCL `limit ... per call|day` clauses** - done:
    - Handler clause loop parses repeatable `limit <expr> <= <bound> per
      call|day` (`<=` expression, period token with positioned errors) and
      canonical printing emits them after `ensures`; parser tests cover
      malformed forms and unknown periods.
    - Lowering evaluates limits before the body (after `when`/`requires`) via
      `lower_spec_operand` (linearity/effects preserved). `per call` emits a
      checked `value <= bound` comparison that reverts with
      `Reverted("limit exceeded")` before body effects. `per day` requires
      `uses now`, divides `now / 86_400` into a day bucket, and uses a
      generated collision-free `__limit_<handlerIndex>_<limitIndex>:
      Map<u128, u128>` hidden storage field (auto-added read/write effects)
      to check `current + value <= bound` via checked add and store `value`
      on success; failed calls roll back the counter atomically with storage
      and typestate.
    - Static checks reject signed int literals and constant violations
      (`limit 11 <= 10 per call`); malformed syntax and linear/effect
      violations are refused. Hidden maps/body checks round-trip through
      `core_to_text` and pass the Lean checker.
    - Tests cover per-call success/failure/rollback, per-day accumulation,
      day rollover, bound edges, counter rollback, missing `now` effect,
      hidden-map collision avoidance, canonical/CoreIR/CCL round-trip,
      malformed clauses, signed/static limits and linear limits.
      `tests/ccl_text_tests.rs` is now 27 tests; **426 tests total** with
      `CANVAS_REQUIRE_LEAN=1`.
51. **CCL `old(...)` postcondition snapshots** - done:
    - Added `Expr::Old` parsing/printing for `old(<expr>)`. Lowering rewrites
      each `old` occurrence in `ensures` into an internal placeholder and
      lowers/snapshots the inner expression before the handler body (after
      `when`/`requires`/`limit` checks), storing the operand in a
      NUL-prefixed internal local that only the lowered postcondition can
      reference. Body mutations therefore cannot affect `old(...)` values;
      postconditions compare post-state with pre-body storage/environment/
      parameter values.
    - `old` is refused outside `ensures` (via `lower_expr`), nested `old` is
      refused by the rewriter, and snapshots obey existing effect/linearity
      rules (undeclared storage/now effects, linear values rejected). Body
      locals are not in scope during snapshot evaluation. `core_to_text`
      prints expanded pre-body `let` bindings/checks and round-trips to the
      same CoreIR; canonical source keeps `old(...)`.
    - Tests cover canonical printing, exact pre-body snapshot/core shape,
      interpreter snapshot updates across calls, old-state failure rollback,
      CoreIR/CCL round-trip, Lean checker acceptance, and
      outside-ensures/nested/linear/effect refusals.
      `tests/ccl_text_tests.rs` is now 28 tests; **427 tests total** with
      `CANVAS_REQUIRE_LEAN=1`.
52. **Graph lowering branch-local value nodes with shared-tail result** - done:
    - Dynamic `If` branches may now contain value-producing nodes
      (arithmetic/logic/`ReadStorage`) when a shared-tail value-producing node
      supplies the final `GraphResult`; branch-local binds are lowered inside
      the branch and branch `last_value` is restored after the branch so the
      shared tail determines the handler result (matching GraphExecutor trace
      order).
    - Data connections from branch nodes to targets outside the branch are
      refused with a clear escape error instead of emitting branch-local value
      IDs outside their `If` scope. Branches whose value nodes would be the
      final result without a shared-tail value node keep the existing
      refusal (`dynamic branches with result values are not lowered yet`).
    - Tests cover true/false branch-local arithmetic/`ReadStorage` values
      feeding branch writes under a shared-tail read result (GraphExecutor/
      interpreter fidelity, CCL/Lean round-trip) and branch-value escape
      refusal. `tests/graph_lowering_tests.rs` is now 40 tests; **429 tests
      total** with `CANVAS_REQUIRE_LEAN=1`.
53. **Graph lowering final-result-producing dynamic branches** - done:
    - `lower_branch_nodes` now returns each branch's effective last value.
      When branch arms contain the final value-producing nodes and no
      shared-tail or later outer result node exists, `lower_dynamic_if` emits a
      conditional `GraphResult` inside each branch using that branch's last
      value (or the prior outer last value when the branch adds none), adds
      `Effect::Emit(GraphResult)`, and clears the outer `last_value` so no
      duplicate top-level event is emitted. Branch values under a shared-tail
      result continue to defer to the shared tail.
    - Tests cover true/false final-result arithmetic branches and a
      value-producing `Not` branch with conditional `GraphResult` events,
      GraphExecutor/interpreter result+storage fidelity, Lean checker
      acceptance and CCL migration round-trip; updated graph-migration docs
      and removed the old logic-branch refusal assertion.
      `tests/graph_lowering_tests.rs` is now 41 tests; **430 tests total** with
      `CANVAS_REQUIRE_LEAN=1`.
54. **CCL/core `payment` call value** - done:
    - CoreIR adds `ExprKind::Payment` (CBOR/JSON tag `payment`) reading
      `Caller.payment`; Rust `Caller`/`CallerJson`, Lean `Caller`/Differential
      and `Caller` builder `with_payment` carry the optional decimal payment
      amount, and missing payment aborts `missing_env` (`payment`) in lockstep.
    - CCL adds reserved expression word `payment` (`Expr::Payment`), printed
      canonically and lowered lazily on first use to a linear
      `Bind { linear: true, expr: Payment }` with implicit `Native` asset. A
      single hidden `payment_binding` prevents duplicate evaluation/double
      spend; drop, reuse, spec/guard/limit/invariant/old use, parameter/local
      names and payment inside branches follow existing linear rules. Payment
      can be stored via amount/asset map `put`, sent with `send ... <- payment`
      (Native asset), or merged when `Native` is declared. `core_to_text`
      prints the linear `let vN = payment` binding and round-trips CoreIR.
    - Differential toolbox adds a `pay` handler and two calls (paid 25 and
      missing payment) agreeing on 36 toolbox calls / 104 differential calls;
      Lean checker `AllTypes` includes a linear Payment handler. WASM backend
      refuses `Payment` with a clear reason until BaaLS exposes a call-value
      host function; WASM unsupported-forms test covers it.
    - Tests cover CCL canonical/CoreIR/CCL round-trip, storage/send execution,
      missing-payment abort, dropped/double-use/spec/reserved-name refusals
      (`tests/ccl_text_tests.rs` now 29 tests; **431 tests total** with
      `CANVAS_REQUIRE_LEAN=1`).
55. **Capability-gated `AssetBurn`** - done:
    - CoreIR adds `ExprKind::AssetBurn { asset, cap, value }` (CBOR tag
      `asset_burn`, JSON `asset_burn`): it checks the asset is declared and the
      role capability `cap` is granted by the handler's `by role` guard,
      consumes `value` as a `uint` operand (so linear bindings are consumed
      exactly once), and returns `unit`. Rust/Lean interpreters abort with
      `missing_capability`, `type_mismatch` (undeclared asset or non-uint) and
      linear-use errors in lockstep; Lean checker decodes and statically checks
      declared asset, capability and linear use.
    - CCL `Asset.burn(cap, value)` (e.g. `let burned = Coin.burn(cap, c)`)
      requires a declared asset, `cap` in scope from `by role <Role>`, and a
      live linear value of the matching asset; it consumes the value and lowers
      to a non-linear `Bind` of `AssetBurn`. Missing cap, non-linear value,
      wrong-asset burn, double burn and dropped/misused linear values are
      refused with handler-named errors; `core_to_text` prints and round-trips
      the call, refusing CoreIR `AssetBurn` of non-linear or wrong-asset
      values.
    - Differential toolbox adds a `burn` handler and two calls (authorized burn
      succeeds, unauthorized call aborts) agreeing on 38 toolbox calls / 106
      differential calls; Lean checker `AllTypes` adds a burn handler and 2
      corrupted forms (24 total). WASM backend refuses `AssetBurn` with a clear
      reason until BaaLS exposes a capability host function; WASM
      unsupported-forms test and Rust interpreter unit tests cover it.
    - Tests cover CCL canonical/CoreIR/CCL round-trip, interpreter balance
      reduction/unauthorized abort, missing-cap/non-linear/wrong-asset/double-
      burn refusals and non-linear CoreIR refusal (`tests/ccl_text_tests.rs`
      now 30 tests, lib tests 251; **433 tests total** with
      `CANVAS_REQUIRE_LEAN=1`).
56. **Lean core-rule proof lemmas (`CanvasCore.Proofs`)** - done:
    - Added `lean/CanvasCore/Proofs.lean` (imported by `CanvasCore.lean`, so
      `lake build` checks every proof) with access-control lemmas:
      `authorize_anyone_caps`, `authorize_role_caps`,
      `authorize_role_unauthorized`, `authorize_anyone_caps_empty`,
      `authorize_actor_caps_empty` and `authorize_capabilities_sound` (every
      capability returned by a successful `authorize` is the handler's
      `by role` name; `anyone` and actor guards grant none).
    - Token capability lemmas: successful `AssetMint`/`AssetBurn` expressions
      imply the named asset is declared and the role capability is in
      `frame.capabilities`; successful `AssetBurn` always returns `Value.unit`.
    - Message-evaluation isolation: `evalOperand_preserves_world` shows
      operand evaluation preserves contract, capabilities, storage, typestate,
      events and sends; `execSend_preserves_world` and the induction
      `execSends_preserves_world` show evaluating outgoing sends never changes
      storage, typestate, events, capabilities or the contract.
    - Updated `lean/README.md`, `docs/reference/core-ir.md` and `agents.md`
      (and corrected stale toolbox/checker/not-yet-done notes in
      `lean/README.md`). `lake build` passes cleanly (27 jobs, no warnings).
      Full proofs of the remaining six core rules (asset conservation, honest
      effects, typestate/bounded execution) and checker soundness remain
      future work. These are Lean build-time proofs, so no Rust test count
      changes (full suite after the latest origin pull: **457 passed, 13
      ignored live-node/ChronoNode tests, 0 failed** with
      `CANVAS_REQUIRE_LEAN=1`).
57. **Storage-schema upgrade compatibility check** - done:
    - Added `src/core/schema.rs`: deterministic
      `check_schema_compatibility(&old, &new) -> SchemaCompatibility` plus
      CCL-style `describe_core_type`; rejects removed/reordered/renamed/retyped
      storage fields, removed/reordered/duplicate states, duplicate new fields
      and effective initial-state changes, while allowing new fields and states
      appended at the end. Provides `SchemaCompatibility` fields `compatible`,
      field counts, `added_fields`, `added_states` and `violations`.
    - CLI `ccl check-upgrade --old <old.ccl> --new <new.ccl> [--json]` parses
      and lowers both contracts, prints compatible text or `incompatible:`
      lines on stderr, emits `canvas.schema-compat.v1` JSON with old/new
      contract names and CoreIR hashes, and exits non-zero on violations.
    - Unit tests in `src/core/schema.rs` (6 tests) cover identity, append-only
      compatibility, field reorder/rename/retype/removal, state
      reorder/removal/duplication, initial-state equivalence/change and type
      descriptions. CLI integration coverage added to
      `tests/ccl_migration_tests.rs` (now 8 tests) for compatible JSON/text
      runs and incompatible JSON/stderr/non-zero runs.
    - Docs updated (`docs/reference/ccl-text.md`, `cli.md`, `core-ir.md`,
      `agents.md`, `README.md`). Full verification with
      `CANVAS_REQUIRE_LEAN=1`: **464 tests passed, 0 failed, 13 ignored**
      (`lib` 262, `main` 6, `ccl_migration_tests` 8, all other suites green).
58. **Artifact verify storage-upgrade hook** - done:
    - `artifact::verify_artifact_manifest_upgrade(new, previous, trust)`
      verifies the new bundle, loads lowered CoreIR from both bundles
      (directories or packed `.canvasbundle.tar.zst`) after checking graph hash,
      safety-report hash, `core_ir_hash`, `cbor_size_bytes` and `core.cbor`
      bytes against each graph, runs `check_schema_compatibility`, refuses
      incompatible upgrades with the joined violation messages, and stores the
      compatible report in `ArtifactVerifyOutput.schema_compatibility`.
    - CLI `artifact verify --upgrade-from <PREVIOUS>` wires the hook, logs
      `Upgrade compatibility: compatible (...)`, added storage fields/states,
      and accepts a previous packed bundle. Non-lowered (`not_lowerable`)
      bundles on either side are refused with a clear message.
    - `tests/artifact_coreir_tests.rs` adds one integration test (now 20 tests)
      covering compatible identical layouts (library + CLI + previous packed
      archive), incompatible `Map<text, u128>` vs `Map<text, text>` retype
      (library + CLI non-zero exit), and `not_lowerable` previous/new refusal.
    - Docs updated (`docs/reference/cli.md`, `ccl-text.md`, `core-ir.md`,
      `agents.md`, `README.md`). Full verification with
      `CANVAS_REQUIRE_LEAN=1`: **465 tests passed, 0 failed, 13 ignored**
      (`lib` 262, `main` 6, `artifact_coreir_tests` 20, `ccl_migration_tests`
      8, all other suites green).
59. **Static value-flow analysis for outgoing sends and limits** - done:
    - Added `src/core/value_flow.rs`: conservative interval abstract
      interpreter over CoreIR handlers (`Interval` with decimal-string JSON
      bounds, saturating checked add/sub/mul/div/rem, `If` branch joining with
      constant-bool pruning, `StorageTake`/`AssetMint` amount intervals,
      `AssetMerge` interval addition, parameters/storage/env reads as
      `[0, u128::MAX]`), per-send `SendFlow` bounds and per-asset per-call
      `AssetFlowTotal` sums (`max = None` when sums can exceed `u128::MAX`),
      `HandlerFlow::min_outgoing`/`max_outgoing`, report schema
      `canvas.value-flow.v1`.
    - Added `src/ccl/value_flow.rs`: `analyze_value_flow(&Contract)` lowers the
      CCL contract, attaches `LimitFlow` comparisons for every `limit ... per
      call|day` clause using statically evaluated constant u128 bounds
      (`constant_bound`, checked arithmetic only), with `LimitStatus` values
      `within_limit`, `exceeds_limit`, `unproven`; dynamic bounds and
      `u128::MAX`/straddling intervals stay `unproven`, never silently passed.
      Report schema `canvas.ccl-value-flow.v1` with text/CoreIR hashes and
      decimal-string u128 bounds.
    - Added CLI `ccl analyze --input <file> [--json]` with text output for
      sends, per-asset totals and limit statuses plus JSON output.
    - Unit tests in `src/core/value_flow.rs` (5) and
      `src/ccl/value_flow.rs` (2), CCL integration test in
      `tests/ccl_text_tests.rs` (now 31) and CLI test in
      `tests/ccl_migration_tests.rs` (now 9). Docs updated (`ccl-text.md`,
      `cli.md`, `core-ir.md`, `agents.md`, `README.md`).
    - Full verification with `CANVAS_REQUIRE_LEAN=1`: **474 tests passed,
      0 failed, 13 ignored** (`lib` 269, `main` 6, `ccl_text_tests` 31,
      `ccl_migration_tests` 9, all other suites green).
60. **Value-flow report in signed safety report** - done:
    - `SafetyReport` adds `value_flow: Option<ValueFlowReport>` (skipped when
      absent). `artifact build` embeds `core::value_flow::analyze_value_flow`
      of the lowered CoreIR in `safety-report.json`, covering it with the
      existing safety-report hash/signature; `not_lowerable` bundles omit it.
    - `artifact verify` recomputes the expected report from the graph's
      canonical CoreIR and rejects missing, tampered or stray `value_flow`
      data (`Safety report is missing the value_flow section...`,
      `...value_flow does not match...`, `...not_lowerable but carries
      value_flow data`). `SchemaCompatibility` upgrade verification also sees
      the updated reports.
    - Tests: `tests/artifact_coreir_tests.rs` asserts the embedded report on
      `storage_rw` and adds a tamper/missing-section test (now 21 tests); the
      `storage_rw` golden `safety_report_hash` was regenerated intentionally
      (`sha256:908f30613911f416947f2822e7bf25838f29ef24fc8810528cf3f6657004df94`);
      WASM/WIT/ABI/graph hashes and `dormancy_oracle` golden hashes are
      unchanged.
    - Docs updated (`docs/reference/core-ir.md`, `cli.md`, `ccl-text.md`,
      `agents.md`, `README.md`). Full verification with
      `CANVAS_REQUIRE_LEAN=1`: **475 tests passed, 0 failed, 13 ignored**
      (`lib` 269, `main` 6, `artifact_coreir_tests` 21, `ccl_text_tests` 31,
      `ccl_migration_tests` 9, all other suites green).
61. **Desktop artifact registry, WIT/Archive/Safety panels wired to real data** - done:
    - Tauri `AppState` now keeps an in-memory artifact registry built from real
      `build_artifact_bundle` outputs. `export_audit_bundle` builds the bundle,
      packs the deterministic `.canvasbundle.tar.zst` archive path, stores the
      record, and returns it. New commands `list_artifacts`, `get_artifact`
      (match by id/wasm/graph/manifest/safety-report hash or WIT package) and
      `archive_artifact(graphHash)` (real ChronoNode `submit_artifact_bundle`
      using configured URL/API key, updates archive status/pointer/content
      hash/checkpoint id, errors propagate without mock receipts) are registered
      in `generate_handler!`.
    - `frontend/src/services/tauriService.ts` adds typed `ArtifactSummary`,
      `ArtifactRecord`, `ArchiveInfo`, `WitFileEntry` and methods
      `listArtifacts`, `getArtifact`, `archiveArtifact`; `AuditExport` gains a
      real ChronoNode archive action and checkpoint display.
    - `frontend/src/components/RegistryPages.tsx` removes static mock registry
      content: Projects/Graph/Artifact/Manifest/WIT Interface/Security Report
      pages now load real session artifacts (real hashes, canonical graph
      nodes, manifest fields, ABI method schemas, generated WIT files, safety
      report metrics/warnings/trust assumptions/CoreIR/value-flow and archive
      status) with loading/empty/error states and an archive button.
    - Verified: `cd frontend && npm run build` (tsc + vite, 1442 modules) passes;
      `cargo check --manifest-path frontend/src-tauri/Cargo.toml` passes.
    - Docs updated (`docs/user-guide/visual-editor.md`, `agents.md`,
      `README.md`). Full core verification retained: **475 Rust tests passed,
      0 failed, 13 ignored** with `CANVAS_REQUIRE_LEAN=1`.
62. **`VerifySignature` in CoreIR/CCL/WASM + DormancyOracle end-to-end CoreIR lowering** - done:
    - Added `ExprKind::VerifySignature { message, signature, public_key }`
      (CBOR/JSON tag `verify_signature`) across Rust CoreIR, Lean
      `Types`/`Semantics`/`Checker`/`Differential` and CCL
      `verify_signature(message, signature, public_key)` (parser, printer,
      lowering, `from_core`). Rust evaluates real Ed25519 with
      `ed25519-dalek`; Lean models verification as a host oracle
      (`Caller.verifiedSignatures`, with optional JSON `verified_signatures`
      triples in `CallerJson` for differential scenarios). Type mismatches
      abort (`message` expects bytes or text; signature/public key expect
      bytes); malformed signature/key bytes verify as false.
    - Graph lowering supports `VerifySignature` (`message` UTF-8 string
      property or connected bytes/text/address, hex-decoded
      `signature`/`public_key` properties or connected `bytes`, empty defaults
      verifying false, invalid hex/types refused, value-producing result and
      `last_value`). `DormancyOracle` now lowers end to end: constant
      `DecodeProof` binds, `VerifySignature` bind, dynamic `If` with the
      attestation write branch, and `GraphResult` emit; it also migrates to
      canonical CCL (`verify_signature(...)`, guarded `storage.put`,
      `emit GraphResult`).
    - The CoreIR WASM back end emits `env.baals_verify_signature`
      (`pubkey_ptr, pubkey_len, msg_ptr, msg_len, sig_ptr, sig_len -> i32`,
      only result 1 is true) with text/bytes message and bytes key/signature
      tag checks; legacy WASM generation is unchanged. Regenerated the
      `dormancy_oracle` golden hashes (WASM `sha256:c104fc0144938b2853b143213d653d1288f8445df2a45f8ec76960a3d5e94d12`,
      safety report `sha256:8aebbfa5c957808417e554aaff6402857dcd34a3321480d896b7d8e3fcc6b4dd`,
      ABI `sha256:7c582eab44a3f9f16282cdb24cd97ba34ceeb4287d061c046514911d12c03405`,
      3928 bytes, imports emit/storage_read/storage_write/verify_signature);
      `storage_rw` golden hashes are unchanged.
    - Added `tests/fixtures/mixed_storage.json` as a genuine `not_lowerable`
      graph (mixed `u128`/`text` values in one map) that still compiles through
      the legacy graph → AST → WASM pipeline; artifact/migration/compiler tests
      now use it for `not_lowerable` and legacy-fallback coverage.
    - Tests: new interpreter unit test, WASM backend unit test, CCL
      `verify_signature` round-trip/execution test, Lean checker valid +
      missing-operand tests, `signature` differential scenario (6 calls; 105
      across all differential scenarios), graph-lowering `DormancyOracle`
      fidelity/refusal tests, artifact lowered-Dormancy value-flow/trust test,
      and updated golden/migration/compiler tests.
    - Docs updated (`docs/reference/core-ir.md`, `graph-migration.md`,
      `ccl-text.md`, `cli.md`, `lean/README.md`, `README.md`, `agents.md`).
    - Verified with `CANVAS_REQUIRE_LEAN=1`: **483 Rust tests passed, 0
      failed, 13 ignored**; `lake build` clean; `cargo fmt --all -- --check`,
      `cargo clippy --jobs 2 --all-targets --all-features -- -D warnings`,
      `cargo check --manifest-path fuzz/Cargo.toml`, markdown link check and
      `git diff --check` clean.

63. **Lean core-rule proof lemmas: checked amounts, linear use, typestate and handler rules** - done:
    - Extended `lean/CanvasCore/Proofs.lean` (imported by `CanvasCore.lean`,
      checked by `lake build`) with:
      - checked-amount bounds/conservation: `checkedAddU_le_max`,
        `checkedAddU_ge_left`, `checkedAddU_ge_right`, `checkedSubU_conserves`,
        `checkedSubU_le_left`, `checkedMulU_le_max`,
        `evalExpr_assetMint_result` (a successful mint returns exactly the
        amount operand it was given with the same frame) and
        `evalExpr_assetMerge_result` (a successful merge returns
        `checkedAddU a b` over the two uint operands);
      - linear-use lemmas: `evalOperand_var_linear_consumes_once` (reading a
        live linear var removes it from `linearLive`, records it in
        `linearConsumed` and leaves it non-live), `_consumed_aborts`
        (`LinearUsedTwice`), `_not_consumed_missing` (`MissingValue`) and
        `evalOperand_lit_preserves_linear`;
      - typestate/guard and handler lemmas: `runCall_wrong_state`,
        `runCall_ok_in_state`, `runCall_in_state_matches`,
        `runHandlerBody_unauthorized`, `runHandlerBody_arity_mismatch`,
        `runHandlerBody_linear_dropped_of_body` (body+sends leaving a live
        linear id aborts with `LinearDropped`),
        `runHandlerBody_ok_next_state` (declared next state is applied and
        reported in the outcome), `runHandlerBody_ok_no_next_state`,
        `runHandlerBody_ok_unknown_next_state` (undeclared next state cannot
        succeed), `runCall_ok_next_state` and
        `Interpreter_call_unknown_handler`.
    - Updated `docs/reference/core-ir.md`, `lean/README.md`, `agents.md` and
      `plan.md`. Remaining proof work: honest effects, no write after send,
      bounded execution and checker soundness/completeness.
    - Verified with `lake build` (27 jobs) and full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`: **483 Rust tests passed,
      0 failed, 13 ignored**; `cargo fmt --all -- --check`,
      `cargo clippy --jobs 2 --all-targets --all-features -- -D warnings`,
      `cargo check --manifest-path fuzz/Cargo.toml`, markdown links and
      `git diff --check` clean.

64. **Lean proof lemmas: messages-after-commit and checker effect/linear violations** - done:
    - Extended `lean/CanvasCore/Proofs.lean` (now importing
      `CanvasCore.Checker`, checked by `lake build`):
      - `execSend_appends_sends` / `execSends_appends_sends`: successful sends
        only append to `frame.sends` (there is an `extra` list such that
        `frame'.sends = frame.sends ++ extra`).
      - `runHandlerBody_messages_after_commit`: on a successful handler call
        with `nextState = none` and all linear values consumed after the body,
        the returned storage and state equal the post-body frame's storage and
        state, `outcome.events` equals the post-body events, the send phase
        leaves `frame.storage`/`frame.events` unchanged, `outcome.sends` is the
        post-send queue, and that queue is the original handler sends plus
        appended messages (no write after a message leaves).
      - Checker rule-violation lemmas: `useOperand_preserves_violations`
        (violations already recorded survive operand checks),
        `useOperand_linear_reuse_violation` (a bound linear value not live but
        already consumed produces `Violation.linearUsedTwice`),
        `checkStorageRead_undeclared_map`,
        `checkStorageRead_missing_read_effect` (missing `read(map)`/`write(map)`
        effect produces `.missingEffect ... "read(map)"`) and
        `checkExpr_now_missing_effect` (`now` without `uses now` produces
        `.missingEffect ... "now"`).
    - Updated `docs/reference/core-ir.md`, `lean/README.md`, `agents.md` and
      `plan.md`. Remaining proof work: statement-level honest-effects
      preservation, bounded execution and checker soundness/completeness.
    - Verified with `lake build` (27 jobs) and full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`: **483 Rust tests passed,
      0 failed, 13 ignored**; `cargo fmt --all -- --check`,
      `cargo clippy --jobs 2 --all-targets --all-features -- -D warnings`,
      `cargo check --manifest-path fuzz/Cargo.toml`, markdown links and
      `git diff --check` clean.

65. **Lean proof lemmas: expression-level honest-effects preservation** - done:
    - Extended `lean/CanvasCore/Proofs.lean` with `PreservesWorld frame
      frame'` (contract, capabilities, typestate, queued sends and emitted
      events unchanged), `PreservesWorld.refl`/`trans`,
      `evalOperand_preserves_world_fields` and
      `evalExpr_preserves_world_fields`: every CoreIR expression (constants,
      parameters, caller/contract/block/time/payment reads, checked arithmetic,
      comparisons, eager logic, hashing, Ed25519 verification, storage get/take,
      mint/merge/burn) preserves those world fields on success; only
      `StorageTake` changes storage, and operand reads only change linear
      bookkeeping. This closes expression-level honest effects while keeping
      storage changes confined to an explicit expression form.
    - Updated `docs/reference/core-ir.md`, `lean/README.md`, `agents.md` and
      `plan.md`. Remaining proof work: statement-level effect preservation,
      bounded execution and checker soundness/completeness.
    - Verified with `lake build` (27 jobs) and full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`: **483 Rust tests passed,
      0 failed, 13 ignored**; `cargo fmt --all -- --check`,
      `cargo clippy --jobs 2 --all-targets --all-features -- -D warnings`,
      `cargo check --manifest-path fuzz/Cargo.toml`, markdown links and
      `git diff --check` clean.

66. **Lean bounded-execution proofs: total statement semantics** - done:
    - Replaced `partial def execStmt` / `execStatements` in
      `lean/CanvasCore/Semantics.lean` with total definitions by well-founded
      recursion on `sizeOf` (`termination_by sizeOf stmt` / `sizeOf
      statements`; `decreasing_by cases taken <;> simp_all <;> omega` for the
      `If` branch). CoreIR's loop-free statement trees therefore always
      terminate in the kernel-checked semantics, not just operationally.
    - Added `lean/CanvasCore/Proofs.lean` bounded-execution lemmas:
      `ite_branch_size_lt` (the chosen `If` branch is strictly smaller than the
      `Stmt.ite` node), `execStatements_nil`, `execStatements_cons_ok`
      (successful list execution evaluates the first statement then the rest)
      and `execStmt_ite_ok` (a successful `If` evaluates a boolean condition
      and executes exactly one branch).
    - Updated `docs/reference/core-ir.md`, `lean/README.md`, `agents.md` and
      `plan.md`. Remaining proof work: statement-level effect preservation and
      checker soundness/completeness.
    - Verified with `lake build` (27 jobs) and full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`: **483 Rust tests passed,
      0 failed, 13 ignored**; `cargo fmt --all -- --check`,
      `cargo clippy --jobs 2 --all-targets --all-features -- -D warnings`,
      `cargo check --manifest-path fuzz/Cargo.toml`, markdown links and
      `git diff --check` clean.

67. **Lean statement-level effect preservation (`Meta`) proofs** - done:
    - Extended `lean/CanvasCore/Proofs.lean` with `Meta frame frame'`
      (contract, capabilities and queued sends unchanged),
      `PreservesWorld.toMeta`/`Meta.refl`/`Meta.trans`, and
      `evalOperands_preserves_world_fields`.
    - Proved mutually recursive `execStmt_preserves_meta` and
      `execStatements_preserves_meta` (by well-founded termination on
      `sizeOf`, covering bind, putStorage, setState, emit, revert and run-time
      `If`): any successful statement or statement list preserves the
      contract, granted capabilities and queued sends, leaving only storage,
      typestate, events, env and linear bookkeeping mutable. Combined with
      expression-level `PreservesWorld` and messages-after-commit, effectful
      fields are confined to explicit statement forms.
    - Updated `docs/reference/core-ir.md`, `lean/README.md`, `agents.md` and
      `plan.md`. Remaining proof work: full checker soundness/completeness.
    - Verified with `lake build` (27 jobs) and full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`: **483 Rust tests passed,
      0 failed, 13 ignored**; `cargo fmt --all -- --check`,
      `cargo clippy --jobs 2 --all-targets --all-features -- -D warnings`,
      `cargo check --manifest-path fuzz/Cargo.toml`, markdown links and
      `git diff --check` clean.

68. **Lean checker completeness slice: top-level contract rules** - done:
    - Made `checkCoreType` a total structural definition in
      `lean/CanvasCore/Checker.lean`.
    - Added `lean/CanvasCore/Proofs.lean` lemmas:
      `mem_foldl_append_of_mem`, `checkCoreType_undeclared_asset`,
      `checkContract_rejects_unsupported_schema`,
      `checkContract_rejects_undeclared_initial_state` and
      `checkContract_rejects_storage_undeclared_asset` (a storage field whose
      type is an undeclared `asset` yields
      `Violation.undeclaredStorageAsset` in `checkContract`).
    - Updated `docs/reference/core-ir.md`, `lean/README.md`, `agents.md` and
      `plan.md`. Remaining checker work: handler-body effect/linear-use
      soundness/completeness.
    - Verified with `lake build` (27 jobs) and full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`: **483 Rust tests passed,
      0 failed, 13 ignored**; `cargo fmt --all -- --check`,
      `cargo clippy --jobs 2 --all-targets --all-features -- -D warnings`,
      `cargo check --manifest-path fuzz/Cargo.toml`, markdown links and
      `git diff --check` clean.

69. **Lean checker slice: total `checkStmt` and handler-body effect violations** - done:
    - Converted `checkStmt` in `lean/CanvasCore/Checker.lean` to total
      well-founded mutual recursion with `checkStmts` on `sizeOf` (branch
      bodies use `checkStmts`), keeping checker behavior unchanged.
    - Added `lean/CanvasCore/Proofs.lean` lemmas:
      `foldl_useOperand_preserves_violations` and handler-body violation
      lemmas `checkStmt_putStorage_undeclared_map`,
      `checkStmt_putStorage_missing_write_effect`,
      `checkStmt_setState_undeclared`, `checkStmt_emit_missing_effect`.
    - Updated `docs/reference/core-ir.md`, `lean/README.md`, `agents.md` and
      `plan.md`. Remaining checker work: linear-use handler soundness and
      general checker soundness/completeness.
    - Verified with `lake build` (27 jobs) and full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`: **483 Rust tests passed,
      0 failed, 13 ignored**; `cargo fmt --all -- --check`,
      `cargo clippy --jobs 2 --all-targets --all-features -- -D warnings`,
      `cargo check --manifest-path fuzz/Cargo.toml`, markdown links and
      `git diff --check` clean.

70. **Lean checker soundness: violation preservation and linear-drop accumulation** - done:
    - Added `lean/CanvasCore/Proofs.lean` violation-preservation lemmas:
      `mem_addViolation`, `checkStorageRead_preserves_violations`,
      `checkExpr_preserves_violations`, `checkStmt_preserves_violations`,
      `checkStmts_preserves_violations`, `checkSend_preserves_violations`,
      `foldl_checkStmt_preserves_violations` and
      `foldl_checkSend_preserves_violations`: any violation already recorded
      in a `HandlerCheck` survives expression checking, statement checking
      (including nested branches), send checking and their list folds.
    - Added linear-drop accumulation lemmas:
      `foldl_addViolation_preserves_violations` and
      `linearDropped_mem_foldl` (every id remaining in `linearLive` yields a
      `Violation.linearDropped` in the handler's final linear-check fold).
    - Updated `docs/reference/core-ir.md`, `lean/README.md`, `agents.md` and
      `plan.md`. Remaining checker work: connecting all checkHandler passes to
      end-to-end soundness/completeness.
    - Verified with `lake build` (27 jobs) and full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`: **483 Rust tests passed,
      0 failed, 13 ignored**; `cargo fmt --all -- --check`,
      `cargo clippy --jobs 2 --all-targets --all-features -- -D warnings`,
      `cargo check --manifest-path fuzz/Cargo.toml`, markdown links and
      `git diff --check` clean.

71. **Lean checker soundness: state invariants and handler-level completeness** - done:
    - Factored `checkHandler` in `lean/CanvasCore/Checker.lean` into
      `handlerStart`, `handlerAfterBody`, `handlerAfterSends` and
      `finalizeHandlerCheck` with identical checker behavior.
    - Added `lean/CanvasCore/Proofs.lean` state-invariant lemmas showing
      `useOperand`, `checkStorageRead`, `checkExpr`, `checkStmt`, `checkStmts`,
      `checkSend` and their list folds preserve checked contract and handler
      (e.g. `checkStmt_contract`, `checkStmt_handler`, `checkSend_contract`,
      `foldl_checkSend_handler`).
    - Added handler-level completeness lemmas: `checkHandler_unknown_role`,
      `checkHandler_undeclared_in_state`, `checkHandler_undeclared_next_state`,
      `checkHandler_linear_dropped` (live linear ID after body+sends produces
      `Violation.linearDropped`), `checkHandler_send_missing_effect` and
      `checkHandler_send_undeclared_asset`, backed by send-fold lemmas
      (`checkSend_missing_effect`, `foldl_checkSend_missing_effect`,
      `checkSend_undeclared_asset`, `foldl_checkSend_undeclared_asset`).
    - Lifted handler violations to contracts with
      `checkContract_rejects_handler_violation` plus corollaries for
      unknown-role, linear-drop and send-missing-effect violations.
    - Updated `docs/reference/core-ir.md`, `lean/README.md`, `agents.md` and
      `plan.md`. Remaining checker work: branch linear-balance and
      duplicate-binding completeness, and acceptance soundness.
    - Verified with `lake build` (27 jobs, 0 warnings) and full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`: **483 Rust tests passed,
      0 failed, 13 ignored**; `cargo fmt --all -- --check`,
      `cargo clippy --jobs 2 --all-targets --all-features -- -D warnings`,
      `cargo check --manifest-path fuzz/Cargo.toml`, markdown links
      (107 checked, 0 bad) and `git diff --check` clean.

72. **Lean checker completeness: duplicate bindings across handler bodies** - done:
    - Made `stmtBindIds`/`stmtBindIdsList` total well-founded definitions on
      `sizeOf` in `lean/CanvasCore/Checker.lean` (same left-to-right ID order).
    - Added `lean/CanvasCore/Proofs.lean` bind-ID list lemmas
      (`mem_stmtBindIds_bind`, `mem_stmtBindIds_ite_then`/`_else`,
      `stmtBindIdsList_append`, `stmtBindIdsList_cons`,
      `stmtBindIdsList_foldl`, `mem_stmtBindIdsList_of_mem_stmt`).
    - Proved `duplicateNatIds` completeness:
      `duplicateNatIds_mem_of_occurs_twice` (with private `dupStep` fold
      invariants) and `duplicateBinding_mem_foldl`.
    - Added handler/contract duplicate-binding completeness:
      `finalizeHandlerCheck_duplicateBinding`,
      `checkHandler_duplicate_binding_of_allBindIds`,
      `checkHandler_duplicate_binding_of_two_stmts` (including ids from nested
      branch bodies), `checkHandler_duplicate_binding_of_two_binds` and
      `checkContract_rejects_handler_duplicate_binding`.
    - Updated `docs/reference/core-ir.md`, `lean/README.md`, `agents.md` and
      `plan.md`. Remaining checker work: branch linear-balance completeness
      and acceptance soundness.
    - Verified with `lake build` (27 jobs, 0 warnings) and full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`: **483 Rust tests passed,
      0 failed, 13 ignored**; `cargo fmt --all -- --check`,
      `cargo clippy --jobs 2 --all-targets --all-features -- -D warnings`,
      `cargo check --manifest-path fuzz/Cargo.toml`, markdown links
      (107 checked, 0 bad) and `git diff --check` clean.

73. **Lean checker completeness: branch linear-balance violations** - done:
    - Factored branch checking in `lean/CanvasCore/Checker.lean` into
      `branchOuterIds`, `branchOuterLinearLive`/`branchOuterLinearConsumed`,
      `branchOuterBalanced` and `branchLinearViolations`, with identical
      `Stmt.ite` behavior.
    - Added `lean/CanvasCore/Proofs.lean` branch-balance lemmas:
      `branchOuterBalanced_eq_false_of_live`/`_of_consumed`,
      `mem_branchLinearViolations_unbalanced`,
      `mem_checkStmt_ite_thenExtra`/`_elseExtra`,
      `checkStmt_ite_unbalanced_then`/`_else`,
      `checkHandler_of_body_step_violation`,
      `checkHandler_ite_unbalanced_then`/`_else`, and contract-level
      `checkContract_rejects_ite_unbalanced_then`/`_else`.
    - Updated `docs/reference/core-ir.md`, `lean/README.md`, `agents.md` and
      `plan.md`. Remaining checker work: branch-local linear-drop completeness
      and acceptance soundness.
    - Verified with `lake build` (27 jobs, 0 warnings) and full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`: **483 Rust tests passed,
      0 failed, 13 ignored**; `cargo fmt --all -- --check`,
      `cargo clippy --jobs 2 --all-targets --all-features -- -D warnings`,
      `cargo check --manifest-path fuzz/Cargo.toml`, markdown links
      (107 checked, 0 bad) and `git diff --check` clean.

74. **Lean checker completeness: branch-local linear-drop violations** - done:
    - Factored local branch IDs into `branchLocalIds` in
      `lean/CanvasCore/Checker.lean` with identical branch checking behavior.
    - Added `lean/CanvasCore/Proofs.lean` lemmas:
      `mem_branchLinearViolations_dropped` (a branch-local bound ID still in
      `linearLive` yields `Violation.linearDropped` in
      `branchLinearViolations`),
      `checkStmt_ite_local_linear_dropped_then`/`_else`,
      `checkHandler_ite_local_linear_dropped_then`/`_else`, and
      `checkContract_rejects_ite_local_linear_dropped_then`/`_else`.
    - Updated `docs/reference/core-ir.md`, `lean/README.md`, `agents.md` and
      `plan.md`. Remaining checker work: acceptance soundness; remaining plan
      gaps: SMT proving, ChronoNode/Resurgence/dynamic `DecodeProof` lowering,
      CLI/Tauri deployment and monitoring wiring.
    - Verified with `lake build` (27 jobs, 0 warnings) and full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`: **483 Rust tests passed,
      0 failed, 13 ignored**; `cargo fmt --all -- --check`,
      `cargo clippy --jobs 2 --all-targets --all-features -- -D warnings`,
      `cargo check --manifest-path fuzz/Cargo.toml`, markdown links
      (107 checked, 0 bad) and `git diff --check` clean.

75. **Lean checker acceptance soundness** - done:
    - Added `lean/CanvasCore/Proofs.lean` acceptance lemmas: if
      `checkContract contract = []` then `checkContract_accepts_schema`,
      `checkContract_accepts_initial_state`,
      `checkContract_accepts_storage_asset`, `checkContract_accepts_handler`
      (handler list empty) and `checkContract_accepts_no_handler_violation`.
    - Added handler-acceptance lemmas for roles, in/next state, linear live
      IDs empty, send effects, declared send assets, duplicate bindings empty,
      then/else branch balance, branch-local linear drops, and arbitrary body
      step violations (`checkContract_accepts_no_body_step_violation`).
    - Added aggregates `checkContract_accepts_core_invariants` and
      `checkContract_accepts_handler_invariants`.
    - Updated `docs/reference/core-ir.md`, `lean/README.md`, `agents.md` and
      `plan.md`. Remaining checker work: duplicate handler/storage-name
      completeness; remaining plan gaps: SMT proving,
      ChronoNode/Resurgence/dynamic `DecodeProof` lowering, CLI/Tauri
      deployment and monitoring wiring.
    - Verified with `lake build` (27 jobs, 0 warnings) and full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`: **483 Rust tests passed,
      0 failed, 13 ignored**; `cargo fmt --all -- --check`,
      `cargo clippy --jobs 2 --all-targets --all-features -- -D warnings`,
      `cargo check --manifest-path fuzz/Cargo.toml`, markdown links
      (107 checked, 0 bad) and `git diff --check` clean.

76. **Lean checker completeness/soundness: duplicate handler/storage names** - done:
    - Added `lean/CanvasCore/Proofs.lean` duplicate-string fold invariants and
      `duplicateNames_mem_of_occurs_twice` / `duplicateNames_sound` (membership
      in `duplicateNames` iff the list decomposes around two occurrences).
    - Added contract rejection lemmas
      `checkContract_rejects_duplicate_handler_name_in_names`,
      `checkContract_rejects_duplicate_handler_names`,
      `checkContract_rejects_duplicate_storage_name_in_names` and
      `checkContract_rejects_duplicate_storage_field_names`.
    - Added acceptance uniqueness:
      `checkContract_accepts_no_duplicate_handler_names`,
      `checkContract_accepts_no_duplicate_storage_names`,
      `checkContract_accepts_handler_names_distinct` and
      `checkContract_accepts_storage_names_distinct`.
    - Updated `docs/reference/core-ir.md`, `lean/README.md`, `agents.md` and
      `plan.md`. Remaining checker polish: standalone completeness lemmas for
      some expression-level operand violations; remaining plan gaps: SMT
      proving, ChronoNode/Resurgence/dynamic `DecodeProof` lowering,
      CLI/Tauri deployment and monitoring wiring.
    - Verified with `lake build` (27 jobs, 0 warnings) and full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`: **483 Rust tests passed,
      0 failed, 13 ignored**; `cargo fmt --all -- --check`,
      `cargo clippy --jobs 2 --all-targets --all-features -- -D warnings`,
      `cargo check --manifest-path fuzz/Cargo.toml`, markdown links
      (107 checked, 0 bad) and `git diff --check` clean.

77. **Lean checker completeness: expression/operand violation rules** - done:
    - Added `lean/CanvasCore/Proofs.lean` lemmas
      `useOperand_param_out_of_range`, `useOperand_missing_value` and
      `useOperand_missing_value_linear`, plus
      `checkExpr_param_out_of_range`.
    - Added asset/capability expression completeness:
      `checkExpr_assetMint_undeclared_asset`,
      `checkExpr_assetMint_capability_not_granted`,
      `checkExpr_assetMerge_undeclared_asset`,
      `checkExpr_assetBurn_undeclared_asset` and
      `checkExpr_assetBurn_capability_not_granted`.
    - Updated `docs/reference/core-ir.md`, `lean/README.md`, `agents.md` and
      `plan.md`. Remaining plan gaps: SMT proving,
      ChronoNode/Resurgence/dynamic `DecodeProof` lowering, CLI/Tauri
      deployment and monitoring wiring.
    - Verified with `lake build` (27 jobs, 0 warnings) and full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`: **483 Rust tests passed,
      0 failed, 13 ignored**; `cargo fmt --all -- --check`,
      `cargo clippy --jobs 2 --all-targets --all-features -- -D warnings`,
      `cargo check --manifest-path fuzz/Cargo.toml`, markdown links
      (107 checked, 0 bad) and `git diff --check` clean.

78. **CLI/Tauri wiring: local deployment plans and compile profiling** - done:
    - `src/deployment/mod.rs`: added `DeploymentPlan` (`canvas.deployment-plan.v1`),
      `DeploymentConfig::for_replicas`, `validate_deployment_config` and
      `build_deployment_plan` / `DeploymentManager::plan_deployment`; the plan
      validates scaling bounds, runs optimization passes and compiles the graph
      with the real `Compiler`, returning WASM hash/size/gas and optimization
      names without registering a deployment or writing any manifest/receipt.
    - `src/monitoring/mod.rs`: added JSON-friendly `ProfileSummary` and
      `ProfileData::summary` over measured profiler fields.
    - `src/main.rs`: added `deployment plan` and `monitor profile` CLI commands
      (JSON/text output); `monitor profile` wraps a real compile in
      `PerformanceProfiler`, records the actual gas estimate and WASM metadata,
      and reports measured duration/memory/CPU.
    - `frontend/src-tauri/src/main.rs` + `frontend/src/services/tauriService.ts`:
      added `deployment_plan` and `monitor_compile_profile` Tauri commands and
      `deploymentPlan` / `monitorCompileProfile` TypeScript wrappers.
    - Tests: deployment/monitoring unit tests (plan compiles real WASM, rejects
      bad scaling/name, does not register a deployment, profile summary fields)
      and `tests/deployment_monitoring_tests.rs` CLI tests (plan JSON matches
      real compile and writes only config, invalid scaling fails, profile JSON
      reports real compile metadata, invalid graph fails).
    - Updated `docs/reference/cli.md`, `agents.md`, `plan.md`. Remaining plan
      gaps: SMT proving, ChronoNode/Resurgence/dynamic `DecodeProof` lowering,
      dashboards/cloud rollout backends.
    - Verified with `lake build` (27 jobs, 0 warnings), full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`: **491 Rust tests passed,
      0 failed, 13 ignored**; `cargo fmt --all -- --check`,
      `cargo clippy --jobs 2 --all-targets --all-features -- -D warnings`,
      `cargo check --manifest-path fuzz/Cargo.toml`, markdown links
      (107 checked, 0 bad), `git diff --check`, `cd frontend && npm run build`,
      and Tauri crate `cargo fmt --check`, `cargo check`,
      `cargo clippy --all-targets --all-features -- -D warnings`.

79. **CCL spec checking: conservative linear-arithmetic solver** - done:
    - Added `src/ccl/spec.rs` (`analyze_specs` / `CclSpecReport`,
      `canvas.ccl-spec.v1`) with symbolic execution over loop-free handler
      bodies: numeric params/locals, storage reads/writes (amount maps add,
      scalar maps overwrite), `if` path splitting with assumptions, `old(...)`
      pre-state snapshots, and both `requires`/`ensures`/contract `invariant`
      clauses.
    - Implemented an exact linear-expression and rational Fourier-Motzkin
      satisfiability checker over DNF clauses (with checked arithmetic and
      sound `unproven` fallback on overflow/caps/unsupported expressions);
      statuses are `proven`, `refuted` (goal unsatisfiable) and `unproven`.
    - Added CLI `ccl prove --input <file> [--json]`, exported through
      `ccl::{analyze_specs, CclSpecReport, SpecCheck, SpecStatus}`; CLI exits
      non-zero on refuted clauses and never treats `unproven` as a pass.
    - Tests: 4 unit tests in `ccl::spec` (solver implications/contradictions,
      requires+storage postcondition proof, unproven vs refuted, old equality
      and contract invariant) and 3 CLI tests in `tests/ccl_spec_tests.rs`
      (JSON report, refuted failure, invalid CCL refusal).
    - Updated `docs/reference/ccl-text.md`, `docs/reference/cli.md`,
      `agents.md` and `plan.md`. Remaining plan gaps: full external
      SMT/nonlinear/bit-vector solving, ChronoNode/Resurgence/dynamic
      `DecodeProof` lowering, dashboards/cloud rollout backends.
    - Verified with `lake build` (27 jobs, 0 warnings), full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`: **498 Rust tests passed,
      0 failed, 13 ignored**; `cargo fmt --all -- --check`,
      `cargo clippy --jobs 2 --all-targets --all-features -- -D warnings`,
      `cargo check --manifest-path fuzz/Cargo.toml`, markdown links
      (107 checked, 0 bad) and `git diff --check` clean.

80. **CCL spec checking: bounded model checking with concrete counterexamples** - done:
    - Added `SpecCounterexample` (`handler`, `args`, `caller_roles`,
      `abort_reason`) to `SpecCheck` (`canvas.ccl-spec.v1`).
    - For each `unproven` `ensures`/`invariant` clause, `analyze_specs` now
      clones the contract keeping only that clause, lowers it to CoreIR, and
      runs the reference `Interpreter` over deterministic bounded parameter
      samples (role callers for `by role` handlers, standard env/storage
      defaults), ignoring inputs stopped earlier by `when`/`requires`/other
      aborts. Reaching the isolated clause with its failure revert reason marks
      it `refuted` with the concrete witness; `requires` is never sampled as
      a failure goal, and body `revert` reasons matching reserved clause
      reasons disable BMC for that kind to avoid misattribution.
    - CLI `ccl prove` prints witnesses in text mode and includes them in JSON;
      refuted clauses still exit non-zero, unproven clauses stay successful
      (never treated as pass).
    - Tests: added unit tests for concrete ensures and invariant witnesses,
      plus nonlinear unfalsified `unproven` stability; `tests/ccl_spec_tests.rs`
      adds JSON witness and unproven-nonfailure CLI tests.
    - Updated `docs/reference/ccl-text.md`, `docs/reference/cli.md`,
      `agents.md` and `plan.md`. Remaining plan gaps: full external
      SMT/nonlinear/bit-vector solving, ChronoNode/Resurgence/dynamic
      `DecodeProof` lowering, dashboards/cloud rollout backends.
    - Verified with `lake build` (27 jobs, 0 warnings), full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`: **502 Rust tests passed,
      0 failed, 13 ignored**; `cargo fmt --all -- --check`,
      `cargo clippy --jobs 2 --all-targets --all-features -- -D warnings`,
      `cargo check --manifest-path fuzz/Cargo.toml`, markdown links
      (107 checked, 0 bad) and `git diff --check` clean.

81. **Local Resurgence node lowering (`CalculateDormancyScore`, constant/default `NormalizeDeadCoinRisk`, `EmitDormancyOracleResult`)** - done:
    - Added the three local Resurgence nodes to `SUPPORTED_NODES` and
      `src/core/graph_lowering.rs`:
      - `CalculateDormancyScore` lowers to checked `u128` `CheckedBinOp`
        statements for `(age_score * 4 + liquidity_score * 3 +
        governance_score * 3) / 10` with defaults `80`/`70`/`60` for missing
        inputs, non-negative integer properties or connected `u128` values,
        fixed legacy 4/3/3 weights, and the `dormancy_score` output port.
      - `NormalizeDeadCoinRisk` folds a constant integer `raw_score` property
        (or default `50`) at compile time into two `ExprKind::Const` binds:
        `normalized_score = raw.min(100)` and `risk_label`
        (`>80` `"Abandoned"`, `>50` `"Dormant"`, else `"Active"`). Connected
        or dynamic `raw_score` inputs are refused with the node/limitation in
        the error because CoreIR v1 cannot yield clamped score/label values
        from a branch; invalid properties are refused too.
      - `EmitDormancyOracleResult` lowers to an empty `Stmt::Emit`
        `DormancyOracleResult` plus `Effect::Emit`, exposes the `token` text
        output mirroring `token_address` (or default `"0x0"`), and refuses
        non-text token inputs; the legacy score/label/proof_hash inputs are
        not part of the event payload.
    - No new CoreIR op or BaaLS host function was needed: the lowered forms
      use existing checked arithmetic, constants, storage, emit and CCL
      printer/WASM back-end paths (compiled in tests).
    - Tests in `tests/graph_lowering_tests.rs` add GraphExecutor/interpreter
      storage/value/event fidelity, Lean checker acceptance, CCL canonical
      round-trip and WASM compilation for score defaults and connected inputs,
      normalization clamp/threshold/default labels, and default/dynamic
      (`DecodeProof.address`) oracle result tokens; refusal tests cover
      non-`u128` score inputs, connected/invalid `raw_score`, non-text tokens,
      and remaining unsupported ChronoNode/network Resurgence nodes.
    - Updated `docs/reference/graph-migration.md`,
      `docs/user-guide/node-types.md`, `docs/reference/cli.md`,
      `docs/reference/core-ir.md`, `docs/reference/ccl-text.md`, `agents.md`
      and `plan.md` status rows. Remaining plan gaps: ChronoNode and
      network/external Resurgence lowering, dynamic `DecodeProof`/`raw_score`,
      full external SMT/nonlinear/bit-vector solving, and
      dashboards/cloud rollout backends.
    - Verified with `lake build` (27 jobs, 0 warnings), full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`: **508 Rust tests passed,
      0 failed, 13 ignored**; `cargo fmt --all -- --check` (clean),
      `cargo clippy --jobs 2 --all-targets --all-features -- -D warnings`
      (clean), `cargo check --manifest-path fuzz/Cargo.toml` (clean), markdown
      links (107 checked, 0 bad) and `git diff --check` clean.

82. **Desktop deployment & monitoring dashboard** - done:
    - `frontend/src/components/ContractMonitor.tsx` is now a real dashboard
      consuming existing Tauri data: editable replicas/min/max inputs call
      `deployment_plan` for a local compile-backed `canvas.deployment-plan.v1`
      result; `monitor_compile_profile` shows measured duration/memory/CPU/gas
      and compile metadata from `PerformanceProfiler`; both sections display
      errors and warn when the graph changed since the snapshot. Neither is
      presented as a deployment receipt.
    - Added Tauri `monitor_contract_state` command querying
      `BaalsClient::get_contract_state` for the configured BaaLS node and
      returning address/balance/code hash/storage plus `is_mock`; added TS
      `ContractStateSnapshot`/`monitorContractState` wrappers. `DeployResponse`
      now includes `is_mock`, and the dashboard labels mock deployments `MOCK`
      and mock state as not real node data.
    - `frontend/src/App.tsx` wires the dashboard to the current graph and
      replaces the placeholder contract refresh `console.log` with the real
      `monitor_contract_state` call, persisting checked state/balance/storage
      key count/error on each deployed contract card.
    - Updated `docs/deployment/README.md`, `docs/user-guide/visual-editor.md`,
      `docs/README.md`, `agents.md` and `plan.md` status rows. Remaining plan
      gaps: ChronoNode/network Resurgence and dynamic `DecodeProof` lowering
      (BaaLS host functions still absent after inspecting BaaLS source), full
      external SMT/nonlinear/bit-vector solving, and real blue-green/canary
      cloud/IaC rollout backends.
    - Inspected sibling BaaLS/ChronoNode/Resurgence repos and live
      `baals.resurge.cc`/`chrono.resurge.cc` read endpoints; no new BaaLS
      contract host functions exist upstream yet.
    - Verified with `cd frontend && npm run build` (clean, pre-existing
      module-typeless/chunk-size warnings only), Tauri crate
      `cargo fmt --check`, `cargo check` and
      `cargo clippy --all-targets --all-features -- -D warnings`, full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`: **508 Rust tests passed,
      0 failed, 13 ignored**, `lake build` (27 jobs, 0 warnings),
      `cargo fmt --all -- --check`, root `cargo clippy`, fuzz check, markdown
      links (107 checked, 0 bad) and `git diff --check`.

83. **Real BaaLS staged rollout backend** - done:
    - Added `src/deployment/rollout.rs` (re-exported from
      `deployment::{RolloutManager, RolloutBackend, BaalsRolloutBackend,
      RolloutDeployResult, RolloutReceipt, RolloutMode, RolloutSlot,
      StagedRollout, ROLLOUT_SCHEMA, ROLLOUT_RECEIPT_SCHEMA}`).
    - `RolloutBackend` abstracts actual slot deployment; `BaalsRolloutBackend`
      wraps `Arc<dyn BaalsClient>` and, for a real HTTP BaaLS client, calls
      `deploy_contract` (`POST /api/v1/contracts/deploy`) and returns the real
      contract id, transaction hash/block height when reported, and gas used.
      The in-memory mock client is refused both by the backend and by
      `RolloutManager::deploy_slot`, so mock deployments can never become
      rollout receipts.
    - `RolloutManager` supports `blue_green` (`blue`/`green`) and `canary`
      (`stable`/`canary`) modes. `create_rollout` validates id/name/scaling
      config without deploying; `deploy_slot` compiles the graph, deploys
      through the backend, and records a `canvas.rollout-receipt.v1` with
      actual contract id, transaction hash/block height when present, gas,
      WASM hash/size, graph name, backend and timestamp; a backend failure
      records no slot state. `activate_slot`/`rollback` switch the active slot
      pointer (blue/green toggles the other deployed slot; canary returns to
      stable), and `update_canary_split` validates percentages, requires the
      relevant slots to be deployed, and records routing metadata (the caller's
      router enforces the split because BaaLS has no weighted routing
      primitive). Rollout state is explicitly serializable for callers but no
      receipt file is fabricated.
    - Added 4 unit tests covering mock backend/client refusal with no receipt
      recorded, real backend delegation/empty tx/block normalization, full
      blue/green deploy/switch/rollback/failure handling, and canary split
      validation/promotion/rollback.
    - Updated `docs/deployment/README.md`, `docs/api/README.md`, `docs/README.md`,
      `agents.md` and `plan.md` status rows. Remaining plan gaps: ChronoNode/
      network Resurgence and dynamic `DecodeProof` lowering (BaaLS host
      functions still absent upstream), full external SMT/nonlinear/bit-vector
      solving, and generic cloud/IaC rollout backends beyond BaaLS.
    - Verified with `lake build` (27 jobs, 0 warnings), full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`: **512 Rust tests passed,
      0 failed, 13 ignored**; `cargo fmt --all -- --check`,
      `cargo clippy --jobs 2 --all-targets --all-features -- -D warnings`,
      `cargo check --manifest-path fuzz/Cargo.toml`, markdown links
      (107 checked, 0 bad) and `git diff --check` clean.
84. **ChronoNode / Resurgence / BaaLS integration pass** - done (2026-12-15):
    - `ChronoNodeClient` now covers `list_chains`, block by hash, checkpoint
      anchors, attestations list (requires `chain_id`) / submit, protected SP1
      proof fetch and SP1 verification, URL-encodes path/query values, sends
      `X-API-Key`, and unwraps `{ "proof": ... }` envelopes for proof,
      dormancy and SP1 responses. Tauri `query_history` no longer hardcodes
      `baals-local`: it accepts a chain id, uses `CANVAS_CHRONONODE_CHAIN`, or
      picks the first indexed chain; frontend history renders real
      `block_hash`, `tx_hash`/`amount`, and `event_type`/`payload` shapes.
    - `src/proof.rs` adds full `ChronoDormancyProof` parsing and canonical
      ed25519 operator-signature verification
      (`version:chain:address:u64BE*3`), `ChronoBlockProof`
      (`chrononode-proof-v1`) leaf/Merkle/checkpoint-signature verification,
      and v1/v2 Resurgence SP1 public-value ABI encoders with golden vectors.
    - ChronoNode graph nodes no longer fabricate values:
      `FetchChronoBlock`/`FetchCheckpoint` use the configured ChronoNode client
      (CLI `simulate --graph` attaches a non-mock URL;
      `GraphExecutor::with_chrononode_client` for library use);
      `VerifyChronoProof`/`VerifyArchiveRange` verify locally (range coverage
      required, max 1000); extractors filter real arrays. Remote/network
      Resurgence nodes are input-driven; local Resurgence nodes keep their
      CoreIR-lowering-compatible defaults/empty event payload, and
      `GenerateDormancyProof` builds a deterministic canonical manifest
      (defaults token `0x0`, score 50, empty evidence; sorted/deduped
      evidence list).
    - Local `WasmRuntime` adds `env.baals_get_input_data` (CLI `--input` now
      actually reaches contracts), `env.baals_memory_grow`, and fail-closed
      `env.baals_call_contract`/`env.baals_read_call_result` stubs;
      `BaalsNodeManager` kills its child on drop. New ignored local-node test
      deploys/invokes CoreIR `storage_rw` against real `baalsd`; documented that
      BaaLS's direct invoke API does not yet apply storage side effects.
    - Tests: new `tests/chrono_proof_tests.rs` (5), `tests/chrono_resurgence_nodes.rs`
      (8), expanded `tests/adapter_tests.rs` (10), live read-only
      `tests/chrononode_integration.rs` (6, passed against
      `https://chrono.resurge.cc`), local BaaLS smoke (2 ignored, passed with
      `CANVAS_BAALSD_PATH`); full `cargo test`, clippy `-D warnings`, fmt and
      `frontend` `npm ci && npm run build` green.

84. **CoreIR WASM back end: bounded storage maps (`max_entries`)** - done:
    - `src/core/wasm_backend.rs` now accepts `Map<K, V, N>` storage and
      enforces capacity at run time instead of refusing it. `StorageInfo`
      records the bound and each bounded map's reserved count-key location;
      `PutStorage` uses `$bounded_put` and `$bounded_storage_take` handles
      `StorageTake` removal bookkeeping. Unbounded-map code generation is
      byte-for-byte unchanged (artifact golden hashes still pass unchanged).
    - Because BaaLS exposes no map-size or key-existence primitive (and
      `baals_storage_read` returns `0` for both missing and empty values), a
      bounded map keeps a reserved 4-byte little-endian entry count under
      `\0canvas.map_count\0<map>` plus one non-empty 1-byte presence marker per
      occupied entry under
      `\0canvas.map_present\0<map> 0x00 <encoded key>`. A new-key put traps
      before writing when the count is at least the bound, increments the
      count and writes the marker otherwise, and leaves the count unchanged
      for updates; removing a zero-balance entry through `StorageTake`
      removes its marker and decrements the count. Empty scalar text/bytes
      values still occupy an entry; taking zero from a missing key does not
      decrement; zero-value amount puts count as entries and a zero take
      removes an existing zero entry; `max_entries = 0` refuses new inserts.
    - Tests: two new `wasm_backend` unit tests cover capacity across puts,
      updates, empty scalar values, take/refill, missing-key zero takes,
      zero-value entries, zero-capacity refusal and an unused bounded map
      declaration. All 28 `core::wasm_backend` tests pass.
    - Updated `docs/reference/core-ir.md`, `docs/reference/ccl-text.md`,
      `docs/reference/graph-migration.md`, `README.md`, `AGENTS.md` and
      `plan.md` status rows. Remaining plan gaps: full external
      SMT/nonlinear/bit-vector solving, ChronoNode/network Resurgence and
      dynamic `DecodeProof` lowering (BaaLS host functions still absent),
      generic cloud/IaC rollout backends, CLI/Tauri wiring (implemented in
      item 85) and dedicated rollout UI controls (implemented in item 86).
    - Verified with full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`: **514 passed, 0 failed,
      13 ignored**; `cargo fmt --all -- --check`,
      `cargo clippy --jobs 2 --all-targets --all-features -- -D warnings`,
      `cargo check --manifest-path fuzz/Cargo.toml`, Lean `lake build`
      (27 jobs, 0 warnings), and artifact golden hashes unchanged.

85. **CLI and Tauri wiring for staged BaaLS rollouts** - done:
    - `src/deployment/rollout.rs` adds `ROLLOUT_STATE_SCHEMA`
      (`canvas.rollout-state.v1`), `RolloutState`, `RolloutManager::from_config`,
      `export_state` and `load_state`, plus parse/display helpers for modes and
      slots. Loads validate schema, ids, deployment config, mode/slot
      compatibility, receipt schema/rollout/slot identity and completeness,
      and canary split shape/total before replacing the in-memory map; invalid
      loads leave existing state untouched.
    - CLI `deployment rollout create|deploy|list|show|activate|rollback|split`
      (in `src/main.rs`) operates on a persistent JSON state file (default
      `rollout-state.json`). Each invocation loads/validates state, performs
      one action and atomically saves only on success. Deploy compiles the
      graph and uses the real BaaLS HTTP backend with the existing deploy-key
      resolution (`--key`/`--key-env`/`CANVAS_PRIVATE_KEY`/TTY prompt);
      receipts and private keys are never mixed (state contains no key).
      Failed or mock-backend deployments record no receipt and leave the state
      file unchanged. `--json` prints the rollout, receipt or list.
    - Tauri adds `rollouts: Mutex<Option<RolloutManager>>` to `AppState` and
      commands `list_rollouts`, `get_rollout`, `create_rollout`,
      `deploy_rollout_slot`, `activate_rollout_slot`, `rollback_rollout`,
      `update_rollout_split`; `TauriService` has matching typed wrappers and
      rollout interfaces in `frontend/src/services/tauriService.ts`. The
      desktop manager is session-local; dedicated UI controls follow in item 86.
    - Tests: new `rollout_state_roundtrips_and_rejects_corrupt_snapshots_without_clobbering_state`
      unit test (round-trip receipts/config/split, activation after reload,
      reject bad schema/duplicate ids/unknown slot/bad split/mismatched
      receipt without clobbering live state) and 3 new
      `tests/rollout_cli_tests.rs` integration tests (persisted create/list/
      show, invalid switches leave file unchanged, corrupt/nonexistent state
      errors; real HTTP auth+deploy mock server with two slot receipts, hash/
      size/id checks, no key in state, activate/rollback, invalid slot; mock
      backend refusal leaves state unchanged). Test server verifies both auth
      and deploy POSTs and the exact compiled WASM hex.
    - Updated `docs/reference/cli.md`, `docs/deployment/README.md`,
      `docs/api/README.md`, `docs/README.md`, `agents.md` and `plan.md`.
      Remaining plan gaps: full external SMT/nonlinear/bit-vector solving,
      ChronoNode/network Resurgence and dynamic `DecodeProof` lowering (BaaLS
      host functions still absent), generic cloud/IaC rollout backends and
      cross-process rollout state locking (implemented in item 87); dedicated
      rollout UI controls follow in item 86.
    - Verified: full `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`: **518 passed,
      0 failed, 13 ignored**; `cargo fmt --all -- --check`; strict root clippy;
      `cargo check --manifest-path fuzz/Cargo.toml`; Lean `lake build`
      (29 jobs); Tauri `cargo fmt --check`, `cargo check` and strict clippy;
      `cd frontend && npm run build` (tsc + vite); artifact goldens unchanged.

86. **Desktop Monitor staged rollout controls** - done:
    - Added `frontend/src/components/RolloutPanel.tsx` and rendered it in
      `ContractMonitor.tsx`. The panel lists desktop-session rollouts with the
      current backend/mock flag, selects one, and shows mode, active slot,
      replica bounds and per-slot receipts (contract id, WASM hash/size, gas,
      deploy time, optional tx hash/block).
    - Controls create a blue/green or canary rollout using the Monitor's
      current replica bounds, deploy the current canvas graph to either valid
      slot, activate a deployed slot, roll back, and record canary split
      metadata. The deploy key is requested with a one-shot prompt inside each
      deploy handler, passed directly to `TauriService.deployRolloutSlot`, and
      never stored in React state or rollout state; the local is cleared in
      `finally`. Mock backends show an explicit warning and disable deploy
      buttons so mock results cannot be recorded. Errors/notices use
      `role="alert"`/`role="status"` regions, and canary split controls state
      that routing enforcement is external.
    - Updated `docs/user-guide/visual-editor.md`, `docs/deployment/README.md`,
      `docs/README.md`, `agents.md` and `plan.md` status/current-gap rows.
      Remaining plan gaps: full external SMT/nonlinear/bit-vector solving,
      ChronoNode/network Resurgence and dynamic `DecodeProof` lowering (BaaLS
      host functions still absent), generic cloud/IaC rollout backends, and
      cross-process rollout state locking (implemented in item 87).
    - Verified with `cd frontend && npm run build` (`tsc` + Vite production
      build, 1443 modules, clean exit; only pre-existing module-typeless and
      chunk-size warnings). No Rust/Tauri code changed in this increment, so
      the previous round's 518-test, clippy, fuzz, Lean and Tauri checks remain
      the current Rust verification.

87. **Cross-process locking for CLI rollout state** - done:
    - `src/main.rs` adds `RolloutStateLock`/`acquire_rollout_state_lock`: an
      exclusive OS advisory file lock (`std::fs::File::lock`) on the adjacent
      `<state file>.lock` path, creating parent directories and retaining the
      lock file after release. The guard is held across the entire
      load-action-save cycle for all mutating CLI branches (`create`, `deploy`,
      `activate`, `rollback`, `split`), including compilation/network deploy,
      and drops on every success/error path. Read-only `list`/`show` do not
      take the lock and read the last atomically replaced state file.
    - This closes the concurrent deploy receipt-loss race: a second CLI
      invocation now waits, reloads the first invocation's saved state, then
      adds its receipt instead of overwriting it.
    - Tests: new CLI unit test verifies the lock is exclusive across two
      handles, creates nested parent directories and the `.lock` file, and
      unblocks after the first guard drops. New `tests/rollout_cli_tests.rs`
      concurrency test holds the first HTTP deploy response while a second
      deploy process starts; it verifies the second process stays blocked and
      makes no node request until release, then both succeed and the persisted
      state contains both real backend receipts (blue `a…`, green `b…`).
    - Updated `docs/reference/cli.md`, `docs/deployment/README.md`, `agents.md`
      and `plan.md`. Remaining plan gaps: full external
      SMT/nonlinear/bit-vector solving, ChronoNode/network Resurgence and
      dynamic `DecodeProof` lowering (BaaLS host functions still absent), and
      generic cloud/IaC rollout backends.
    - Verified: `cargo test --bin canvas-contracts rollout_state_lock` (1
      passed), `cargo test --test rollout_cli_tests` (4 passed), and full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2` (**520 passed, 0 failed,
      13 ignored**); `cargo fmt --all -- --check`, strict root clippy,
      `cargo check --manifest-path fuzz/Cargo.toml`, and Lean `lake build`.

88. **Rollout deploys through the unified compiler with receipt provenance** -
    done:
    - `RolloutManager::deploy_slot` now calls `Compiler::compile_with_coreir`
      instead of the legacy-only `Compiler::compile`, matching CLI `compile`
      and artifact build: lowerable graphs deploy the CoreIR WASM back-end
      output, lowerable graphs the back end refuses fail closed (no silent
      legacy fallback), and only graphs outside the lowering subset fall back
      to legacy.
    - `RolloutReceipt` adds optional `compiler_backend` and canonical
      `core_ir_hash` fields (serde default/skip-none). New receipts record
      `"coreir"` + `sha256:<64 hex>` or `"legacy"` without a hash. State
      validation accepts old receipts with both fields absent and rejects
      unknown backends, malformed/missing hashes for CoreIR, or a hash attached
      to a legacy backend.
    - CLI receipt output, the rollout summary, and the Monitor rollout panel
      display compiler backend/CoreIR hash when present; TypeScript receipt
      types add the optional fields.
    - Tests: new rollout unit test uses `simple_arithmetic` to assert the
      deployed bytes/hash/size equal `compile_with_coreir` CoreIR output and
      metadata matches, then `mixed_storage` to assert legacy fallback records
      legacy with no CoreIR hash. Existing rollout state test adds corrupt
      backend/hash cases and old-receipt compatibility. CLI HTTP deploy test
      now expects unified compiler output and receipts record `"coreir"` +
      valid CoreIR hash.
    - Updated `docs/reference/cli.md`, `docs/deployment/README.md`, `agents.md`
      and `plan.md`. Remaining plan gaps: full external
      SMT/nonlinear/bit-vector solving, ChronoNode/network Resurgence and
      dynamic `DecodeProof` lowering (BaaLS host functions still absent), and
      generic cloud/IaC rollout backends.
    - Verified: `cargo test --lib deployment::rollout` (6 passed),
      `cargo test --test rollout_cli_tests` (4 passed), `npm run build`,
      full `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2` (**521 passed, 0 failed,
      13 ignored**), `cargo fmt --all -- --check`, strict root clippy,
      `cargo check --manifest-path fuzz/Cargo.toml`, and Lean `lake build`.

89. **Unified CoreIR-first compiler across deployment and desktop compile
    surfaces** - done:
    - Switched `build_deployment_plan`/`DeploymentManager::compile_graph`/
      blue-green and canary deployment manager compilation, CLI `monitor
      profile`, Tauri `compile_contract` and `monitor_compile_profile`, and
      `sdk` graph compilation from the legacy-only `Compiler::compile` to
      `Compiler::compile_with_coreir`. These now all use the same CoreIR-first
      backend selection as CLI `compile`, artifact build and staged rollouts:
      lowerable graphs use the CoreIR WASM back end and fail closed on a
      back-end refusal; legacy is only the fallback for non-lowerable graphs.
    - Added `backend` + `core_ir_hash` to measured profile metadata when
      present, so `monitor profile` reports which compiler pipeline produced
      the measured WASM. Tauri compile response comment corrected to
      hex-encoded (matching the existing `hex::encode` output).
    - Updated `tests/deployment_monitoring_tests.rs` to compare plan/profile
      output against `compile_with_coreir` and assert the fixture reports
      `backend = "coreir"` plus its CoreIR hash; deployment manager unit tests
      compare against unified output as well.
    - Updated `docs/reference/cli.md` and `agents.md`. Remaining plan gaps:
      full external SMT/nonlinear/bit-vector solving, ChronoNode/network
      Resurgence and dynamic `DecodeProof` lowering (BaaLS host functions still
      absent), generic cloud/IaC rollout backends, and live-node rollout
      receipt verification.
    - Verified: `cargo test --lib deployment::` (12 passed),
      `cargo test --test deployment_monitoring_tests --test
      compiler_coreir_tests` (6 passed), Tauri `cargo fmt --check`, `cargo
      check` and strict clippy, full `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`
      (**521 passed, 0 failed, 13 ignored**), `cargo fmt --all -- --check`,
      strict root clippy, `cargo check --manifest-path fuzz/Cargo.toml`, and
      Lean `lake build`.

90. **Graph lowering: connected dynamic `ReadStorage` keys after a dominating
    scalar write** - done:
    - `src/core/graph_lowering.rs` tracks dynamic key operands written by an
      unconditional scalar `WriteStorage` (`dynamic_written_keys`). A connected
      dynamic `ReadStorage` key is now accepted only when the same key operand
      was written earlier on the unconditional path, proving the entry exists
      in both GraphExecutor and CoreIR and avoiding `null`-vs-typed-default
      drift. Constant keys keep the existing `written_keys` requirement;
      non-text keys, never-written/unmatched dynamic keys, and branch-local
      dynamic writes are still refused.
    - The dynamic read lowers to `storage.get(<key operand>)` with a note, and
      graph->CCL migration round-trips it as `storage.get(vN)`. The existing
      connected-write-key fidelity test now appends a dynamic read after the
      dynamic scalar write and verifies GraphExecutor/CoreIR final value and
      storage parity plus Lean checker acceptance.
    - Added a refusal test covering a dynamic key with no prior write and an
      unrelated constant write, both reporting the dominating-write
      requirement.
    - Updated `docs/reference/graph-migration.md` and `agents.md`. Remaining
      graph-lowering gaps: dynamic reads without a dominating write (cannot be
      shown safe because of null-vs-default semantics), dynamic amount-map
      writes/reads, dynamic `NormalizeDeadCoinRisk.raw_score`, dynamic
      `DecodeProof`, and ChronoNode/network Resurgence nodes whose BaaLS host
      functions remain unavailable.
    - Verified: `cargo test --test graph_lowering_tests --jobs 2` (49 passed,
      including Lean checker acceptance), full `CANVAS_REQUIRE_LEAN=1 cargo
      test --jobs 2` (**522 passed, 0 failed, 13 ignored**),
      `cargo fmt --all -- --check`, strict root clippy,
      `cargo check --manifest-path fuzz/Cargo.toml`, and Lean `lake build`.

91. **Graph lowering: path-sensitive definite writes across dynamic branches** -
    done:
    - Fixed a fidelity bug: keys written in only one dynamic branch were
      previously treated as definitely written in the other branch/shared tail,
      allowing `ReadStorage` to lower where GraphExecutor returns `null` but
      CoreIR returns a typed default.
    - `src/core/graph_lowering.rs` now snapshots/restores constant-key,
      possibly-written-key and dynamic-key state around each branch. After the
      dynamic `If`, constant keys definite = outer ∪ (then-added ∩ else-added);
      possible keys = outer ∪ then-added ∪ else-added; dynamic definite keys
      merge by the same intersection on key operands. Branch-local dynamic
      writes are tracked only inside their branch.
    - Amount-map repeated-write refusal checks a separate may-write union
      (`possibly_written_keys`), so a shared-tail second amount write after a
      one-arm write is still refused even though that key is not definite.
    - Tests: new `shared_branch_writes_become_definite_only_when_both_arms_write_the_key`
      builds then/else arms writing the same key and verifies GraphExecutor/CoreIR
      fidelity, Lean checker acceptance, both branch puts and a shared-tail get;
      new `branch_local_write_is_not_definite_for_the_shared_tail` verifies a
      one-arm key read after the merge is refused with the null-vs-default
      reason. Existing dynamic-branch fidelity tests remain green.
    - Follow-up regression coverage: `shared_tail_amount_write_is_refused_when_only_one_branch_wrote_the_key`
      verifies the may-write union refuses a shared-tail second amount write
      after a one-arm write; `branch_local_dynamic_key_reads_and_shared_definite_write_merge_lower_faithfully`
      runs both flag values through GraphExecutor/CoreIR fidelity and Lean
      acceptance for branch-local dynamic writes/reads plus a shared-tail read
      after both arms write the same dynamic key.
    - Updated `docs/reference/graph-migration.md` and `agents.md`. Remaining
      graph-lowering gaps: dynamic reads without a definitely-written matching
      key, dynamic amount-map writes/reads, branch-specific nodes after
      non-`End` merges, dynamic `NormalizeDeadCoinRisk.raw_score`, dynamic
      `DecodeProof`, and ChronoNode/network Resurgence nodes (BaaLS host
      functions unavailable).
    - Verified: `cargo test --test graph_lowering_tests --jobs 2` (53 passed),
      full `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2` (**526 passed, 0 failed,
      13 ignored**), `cargo fmt --all -- --check`, strict root clippy,
      `cargo check --manifest-path fuzz/Cargo.toml`, and Lean `lake build`.

92. **CCL spec checker: nonnegative unsigned-product sign reasoning** - done:
    - Extended `src/ccl/spec.rs` with a conservative `SymValue::NonNegative`
      sign abstraction. `expr_nonnegative` recognizes unsigned integer
      parameters, nonnegative locals (including locals bound to such products),
      nonnegative `old(...)` snapshots, amount-map `get` results, block height/
      timestamp, and signed `+ - * / %` over such expressions (checked u128
      abort paths do not produce negative successful values). Multiplying two
      nonconstant nonnegative expressions yields `NonNegative`.
    - Comparisons of a nonnegative product against a constant are decided
      soundly (for example `amount * amount >= 0` is `proven`,
      `amount * amount < 0` is `refuted`, and both operand orders are
      supported). General nonlinear comparisons such as
      `amount * amount >= amount`, signed squares and other non-constant
      nonlinear bounds still return `unproven`; no full nonlinear or bit-vector
      solver is claimed.
    - Tests: unit
      `nonnegative_unsigned_products_prove_constant_bounds_conservatively`
      covers squares, two different unsigned factors, reversed comparison
      order, refutation, general nonlinear unproven, signed-operand soundness
      (not assumed nonnegative) and a local bound to a product. CLI
      `ccl_prove_nonnegative_unsigned_product_succeeds` verifies both product
      clauses report `proven`; the existing nonlinear-unfalsified test now uses
      `amount * amount >= amount` and remains `unproven`.
    - Updated module docs, `docs/reference/ccl-text.md`,
      `docs/reference/cli.md`, `agents.md` and `plan.md`. Remaining spec-check
      gaps: full external SMT (general nonlinear, bit-vector, real model
      generation), overflow-abort reasoning and dynamic storage keys.
    - Verified: `cargo test --lib ccl::spec` (7 passed),
      `cargo test --test ccl_spec_tests` (6 passed), full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2` (**528 passed, 0 failed,
      13 ignored**), `cargo fmt --all -- --check`, strict root clippy,
      `cargo check --manifest-path fuzz/Cargo.toml`, and Lean `lake build`.

93. **EVM/Solidity prototype backend for a conservative CoreIR subset** - done:
    - Added `src/evm/mod.rs` exported as `canvas_contracts::evm` with
      `compile_core_to_solidity` and `EvmCompilation` (`schema_version =
      "canvas.evm-solidity.v1"`, sanitized contract name, Solidity source).
      Generated source uses `pragma solidity ^0.8.30;` and a sanitized
      `Canvas...` contract identifier.
    - Supported subset: `by anyone` handlers with parameters and locals of
      u128/i128/bool/address/text/bytes/asset (assets map to uint128), no queued
      sends or typestate; unbounded `Map<K, V>` storage with Solidity mappings
      (`s_<name>`), amount maps with checked `+=`/`StorageTake` availability
      checks and scalar maps overwriting, checked uint128/int128 arithmetic via
      Solidity 0.8 operators, comparisons (with dynamic string/bytes equality
      via keccak256 of `abi.encodePacked`), boolean logic, `CallerAddress`
      (`msg.sender`), `BlockHeight`/`Now` via checked `_toU128(uint256)`,
      `AssetMerge`, `StorageGet`/`StorageTake`/`PutStorage`, `Emit` (event
      declarations by signature), `Revert`, `Bind` (StorageTake emitted as
      statements), and run-time `If`. Events are emitted as Solidity events;
      there is no return value on generated functions yet.
    - Refuses with reasons: non-`anyone` guards, queued sends, typestate,
      bounded maps, non-map storage, decimal/unsupported widths/composite
      types, `Payment`, `ContractId`, `HashSha256`, `VerifySignature`,
      `AssetMint`/`AssetBurn`, unit values, and invalid/reserved Solidity
      identifiers.
    - Added frontend dev dependency `solc@0.8.30` (package.json + lockfile).
      `tests/evm_backend_tests.rs` (3 tests) checks generated source shape and
      runs `solc` through Node when `frontend/node_modules/solc` is installed:
      `simple_arithmetic` and `storage_rw` lowered fixtures compile to EVM
      bytecode, a manual typed token-transfer contract (address-keyed amount
      map, `StorageTake`, bool scalar map, params, arithmetic, event) compiles,
      and bounded-map/role-guard/typestate/Payment refusals are covered.
    - Added `docs/reference/evm-backend.md`; updated `docs/README.md`,
      `agents.md` and `plan.md`. Remaining EVM work: EVM execution/differential
      harness, CLI/artifact/Tauri integration, guards/access control, sends,
      typestate, bounded maps, capabilities, hashing/signature/environment
      parity, OpenZeppelin/ERC-7201/proxy layout, and Slither/native-tool
      integration.
    - Verified: `cargo test --test evm_backend_tests` (3 passed, including
      pinned solc semantic compilation), full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2` (**531 passed, 0 failed,
      13 ignored**), `cargo fmt --all -- --check`, strict root clippy,
      `cargo check --manifest-path fuzz/Cargo.toml`, Lean `lake build`, and
      `cd frontend && npm run build`.

94. **EVM compile CLI for graph and CCL inputs** - done:
    - Added `canvas-contracts evm compile --input <FILE> --out <FILE> [--ccl]
      [--json]`. Graph inputs are validated with the compiler validator and
      lowered through `lower_graph`; `--ccl` parses and lowers CCL via
      `parse_contract` + `to_core`. Both paths have `core_ir_hash` in the
      report and fail with the lowering/backend reason without writing the
      Solidity output.
    - `--json` emits `canvas.evm-compile-report.v1` with `backend_schema =
      canvas.evm-solidity.v1`, `input_kind` (`graph`/`ccl`), original contract
      name, sanitized Solidity contract name, handlers, pragma, output path,
      source byte count, `sha256:`-prefixed Solidity hash, CoreIR hash,
      optional graph hash, optional CCL text hash and lowering notes. Non-JSON
      mode logs the Solidity/CoreIR hashes and size. Solidity source is written
      only after successful generation.
    - Added `tests/evm_cli_tests.rs` (3 tests): graph fixture compile + JSON
      report/source checks, CCL asset-transfer compile via `--ccl` (verifies
      `mapping(address => uint128)`, transfer signature and take guard), and
      `dormancy_oracle` refusal identifying the EVM backend with no output
      file written.
    - Updated `docs/reference/cli.md`, `docs/reference/evm-backend.md`,
      `docs/README.md`, `agents.md` and `plan.md`. Remaining EVM gaps:
      artifact/Tauri integration, EVM execution/differential harness, guards,
      sends, typestate, bounded maps, capabilities, hashing/signature/environment
      parity, OpenZeppelin/upgradeable layout and Slither/native tools.
    - Verified: `cargo test --test evm_cli_tests` (3 passed),
      `cargo test --test evm_backend_tests` (3 passed including solc),
      full `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2` (**534 passed, 0 failed,
      13 ignored**), `cargo fmt --all -- --check`, strict root clippy,
      `cargo check --manifest-path fuzz/Cargo.toml`, Lean `lake build`, and
      `cd frontend && npm run build`.

95. **EVM Solidity typestate guards and transitions** - done:
    - Added `TypestateInfo` to `src/evm/mod.rs`: declared contract states are
      indexed in order, `initial_state` resolves by name (default first state),
      duplicate names and undeclared initial states are refused. Contracts with
      states emit `uint256 private _canvasState;` and a constructor assigning
      the initial state index.
    - `Handler.in_state` emits `require(_canvasState == id, "wrong state");`
      before the body; `Handler.next_state` assigns the new state index after
      the body; `Stmt::SetState` assigns the declared state's index in place.
      Undeclared `in_state`/`next_state`/`SetState` references are refused.
      Solidity revert rollback provides atomic abort/rollback semantics matching
      CoreIR for state changes (no EVM runtime differential harness yet, so this
      is enforced by source checks + solc semantic compilation at this stage).
    - Tests: `tests/evm_backend_tests.rs` now has 4 tests; new
      `typestate_guards_transitions_and_set_state_compile_with_solc` builds a
      two-state gate with an in-state/next-state transition and a handler using
      explicit `SetState`, asserts generated constructor/state variable/guard/
      transition code and compiles the source successfully with pinned solc
      0.8.30. The refusal test now checks that an undeclared in_state is refused
      with "undeclared state Open".
    - Updated `docs/reference/evm-backend.md`, `docs/README.md`, `agents.md`
      and `plan.md`. Remaining EVM gaps: EVM execution/differential harness,
      artifact/Tauri integration, role/actor guards and capability modeling,
      queued sends, bounded maps, hash/signature/environment parity,
      OpenZeppelin/upgradeable layout and native-tool integration.
    - Verified: `cargo test --test evm_backend_tests` (4 passed including solc),
      full `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2` (**535 passed, 0 failed,
      13 ignored**), `cargo fmt --all -- --check`, strict root clippy,
      `cargo check --manifest-path fuzz/Cargo.toml`, and Lean `lake build`.

96. **EVM execution-parity harness and `StorageTake` result fix** - done:
    - Added `tests/evm_execution_tests.rs` (3 tests) and the test-only
      `frontend/scripts/evm_harness.cjs` helper. The helper compiles generated
      Solidity with the pinned solc (`evmVersion: cancun`), deploys bytecode on
      `@ethereumjs/evm` (Mainnet rules, Cancun hardfork), ABI-encodes calls
      with explicit callers, decodes logs/revert reasons and reads mapping or
      direct storage slots. It reports JSON on stdout and never acts as a
      production deployment backend.
    - Execution parity against the CoreIR `Interpreter`: lowered
      `simple_arithmetic` and `storage_rw` fixtures emit matching
      `GraphResult` events; a token contract (`fund`, `transfer` using
      `CallerAddress` + `StorageTake` + amount-map `PutStorage`, `balance_of`)
      matches events, final balances and storage slots, with an overdraw
      reverting `"insufficient balance"` atomically without logs or storage
      changes; a two-state gate with explicit non-default `initial_state`,
      `in_state`, `next_state` and `SetState` matches success/abort outcomes and
      leaves `_canvasState` at the expected index.
    - Fixed a semantic bug exposed by the harness: EVM Solidity codegen for
      `StorageTake` previously bound the result variable to the entire prior
      balance after subtracting only the requested amount, so a partial take
      followed by `PutStorage` could mint value. Generated code now checks
      `s_map[key] < amount`, reverts `"insufficient balance"` if short,
      subtracts the requested amount, and binds the result variable to that
      amount. Updated source-shape expectations in `evm_backend_tests.rs`.
    - Pinned dev dependencies `@ethereumjs/common@10.1.3`,
      `@ethereumjs/evm@10.1.3`, `@ethereumjs/statemanager@10.1.3`,
      `@ethereumjs/util@10.1.3` and `@noble/hashes@2.5.0` alongside
      `solc@0.8.30` (package.json + lockfile). Execution tests skip the EVM run
      with a message if the frontend node_modules are not installed, mirroring
      the solc check; source-shape tests still run.
    - Updated `docs/reference/evm-backend.md`, `docs/README.md`, `agents.md`
      and `plan.md`. Remaining EVM gaps: artifact/Tauri/production deployment
      integration, role/actor guards and capability modeling, queued sends,
      bounded maps, hash/signature/environment parity, more arithmetic/logic/
      branch execution vectors, OpenZeppelin/upgradeable layout and
      Slither/native-tool integration.
    - Verified: `cargo test --test evm_execution_tests` (3 passed),
      `cargo test --test evm_backend_tests` (4 passed including solc),
      full `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2` (**538 passed, 0 failed,
      13 ignored**), `cargo fmt --all -- --check`, strict root clippy,
      `cargo check --manifest-path fuzz/Cargo.toml`, Lean `lake build`, and
      `cd frontend && npm run build`.

97. **EVM Solidity bounded storage maps** - done:
    - Extended `src/evm/mod.rs` to support `Map<K, V, N>` (`max_entries:
      Some(N)`) instead of refusing it. Each bounded map emits its base mapping
      `s_<name>`, a presence mapping `_canvasPresent_s_<name>` and
      `uint256 private _canvasCount_s_<name>`; contract storage layout remains
      stable for unbounded maps (no extra declarations emitted).
    - `PutStorage` on bounded maps checks capacity only for missing keys via
      `require(_canvasCount_s_<name> < N, "map full")`, then sets the presence
      marker, increments the count, and applies the amount-map checked `+=` or
      scalar `=` update. Existing-key updates are allowed while full; new
      zero-valued entries are counted and distinct from missing keys.
    - Bounded `StorageTake` emits a scoped block: binds the result variable to
      the requested amount, checks availability (`"insufficient balance"`),
      and when a present entry's available balance equals the requested amount
      (including zero-valued entries taken with zero) deletes the presence
      marker and decrements the count. Taking zero from a missing key leaves
      the count unchanged. Unbounded amount-map codegen is unchanged.
    - Tests: `tests/evm_backend_tests.rs` (5 tests) adds
      `bounded_maps_generate_presence_count_and_capacity_checks` verifying
      generated Solidity declarations/capacity checks and compiling with
      pinned solc; the unsupported-shape refusal test now checks non-map
      storage instead of bounded maps. `tests/evm_execution_tests.rs` adds two
      EVM-vs-CoreIR parity tests (5 total):
      `bounded_amount_map_capacity_updates_take_and_zero_entries_match_evm`
      covers two-slot capacity refusal, existing-key update while full,
      full-take freeing a slot, take-zero from missing and present entries,
      zero-valued entry accounting/removal, overdraw atomicity, final balances,
      presence markers and count; `bounded_scalar_map_zero_value_entry_is_present_and_blocks_new_keys`
      covers a stored bool `false` distinct from missing, updates while full
      and final presence/count slots.
    - Fixed the test-only EVM harness ABI decoder: bool event/argument words
      were compared to `"1"` instead of the 32-byte word's numeric value,
      which had decoded all bool words as false. Now bool words decode as
      `BigInt(word) === 1`.
    - Updated `docs/reference/evm-backend.md`, `docs/README.md`, `agents.md`
      and `plan.md`; bounded maps remain present for amount/scalar keys and
      values in the supported subset. Remaining EVM gaps: artifact/Tauri and
      production deployment integration, role/actor guards and capability
      modeling, queued sends, hash/signature/environment parity, broader
      arithmetic/logic/branch execution vectors, OpenZeppelin/upgradeable
      layout and native-tool integration.
    - Verified: `cargo test --test evm_execution_tests` (5 passed),
      `cargo test --test evm_backend_tests` (5 passed including solc),
      full `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2` (**541 passed, 0 failed,
      13 ignored**), `cargo fmt --all -- --check`, strict root clippy,
      `cargo check --manifest-path fuzz/Cargo.toml`, Lean `lake build`, and
      `cd frontend && npm run build`.

98. **EVM Solidity `HashSha256` for text and bytes** - done:
    - `src/evm/mod.rs` now lowers `ExprKind::HashSha256` when its operand is
      `Text`/`String` (hashed as UTF-8 bytes via `abi.encodePacked(input)`) or
      `Bytes` (passed directly). Generated code calls the helper
      `_canvasSha256(bytes memory data) internal pure returns (bytes memory)`
      which emits `abi.encodePacked(sha256(data))` using the EVM `sha256`
      precompile (address 0x02) and returns the 32-byte `bytes` value.
      Address operands are refused because CoreIR hashes address hex text and
      no address-to-hex conversion helper exists yet; wrong operand types are
      refused with a reason.
    - `infer_expr_type` returns `SolType::Bytes` for `HashSha256`; hash output
      can flow into existing `bytes` events/storage semantics and matches
      CoreIR's `Value::Bytes` digest representation.
    - Tests: new `hash_sha256_text_and_bytes_match_coreir_and_evm_precompile`
      in `tests/evm_execution_tests.rs` (6 tests total) compares EVM output with
      CoreIR events for UTF-8 text (`"hello"`, empty, non-ASCII `"héllo ✓"`) and
      raw bytes (`0x68656c6c6f`, empty, `0x000102ff`), and checks explicit
      SHA-256 vectors (`hello` digest and empty-input digest for both text and
      bytes) through the deployed EVM precompile. `solc` compiles the generated
      helper and functions.
    - Updated `docs/reference/evm-backend.md`, `docs/README.md`, `agents.md`
      and `plan.md`; `HashSha256` removed from the EVM refusal list and listed
      under the supported subset with the address-operand limitation.
      Remaining EVM gaps: artifact/Tauri and production deployment integration,
      role/actor guards and capability modeling, queued sends,
      signature/environment parity, broader arithmetic/logic/branching
      execution vectors, OpenZeppelin/upgradeable storage layout and native
      tool integration.
    - Verified: `cargo test --test evm_execution_tests` (6 passed),
      `cargo test --test evm_backend_tests` (5 passed including solc),
      full `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2` (**542 passed, 0 failed,
      13 ignored**), `cargo fmt --all -- --check`, strict root clippy,
      `cargo check --manifest-path fuzz/Cargo.toml`, Lean `lake build`, and
      `cd frontend && npm run build`.

99. **EVM arithmetic, signed math, comparisons, logic and branch execution parity** - done:
    - Added `checked_arithmetic_comparisons_logic_and_branches_match_evm`
      to `tests/evm_execution_tests.rs` (7 tests total) using a
      `ParityVectors` contract with `u_math`, `u_compare`, `i_math` and
      `branch` handlers and 15 EVM calls compared against the CoreIR
      interpreter.
    - Covered checked `u128`/`i128` add/sub/mul/div/rem result values
      (including signed truncation toward zero for `-7 / 3 = -2`,
      `-7 % 3 = -1`, and `-7` with `-3`), all six comparison flags
      (`<`, `<=`, `>`, `>=`, `==`, `!=`), eager boolean `And`/`Or`/`Not`,
      and run-time `If` selecting branch-local emitted events for all
      `(a <= 10, flag)` truth combinations.
    - Covered abort outcomes with no emitted logs on both engines: `u128`
      underflow (3 - 10), divide-by-zero, multiplication overflow
      (`2^64 * 2^64`), add overflow (`u128::MAX + 1`), signed underflow
      (`i128::MIN + -1`), and signed divide-by-zero. EVM arithmetic panics do
      not carry CoreIR's structured abort reason text; the parity harness
      compares success/failure and atomicity for those cases.
    - Fixed the test-only EVM harness ABI encoder: negative `int128`
      arguments were zero-extended in the 32-byte head word instead of
      sign-extended to 256 bits, causing Solidity ABI decoding to revert
      before the function ran. Signed heads now validate the narrow width and
      sign-extend via `BigInt.asUintN(256, value)`.
    - Updated `docs/reference/evm-backend.md`, `agents.md` and `plan.md`.
      Remaining EVM gaps: artifact/Tauri integration and production deployment
      path, role/actor guards and capability modeling, queued sends,
      signature/environment parity, broader edge-case vectors,
      OpenZeppelin/upgradeable layout and native-tool integration.
    - Verified: `cargo test --test evm_execution_tests` (7 passed),
      `cargo test --test evm_backend_tests` (5 passed including solc),
      full `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2` (**543 passed, 0 failed,
      13 ignored**), `cargo fmt --all -- --check`, strict root clippy,
      `cargo check --manifest-path fuzz/Cargo.toml`, Lean `lake build`, and
      `cd frontend && npm run build`.

100. **EVM environment reads: ContractId, block height and timestamp parity** - done:
    - `src/evm/mod.rs` now lowers `ExprKind::ContractId` to Solidity
      `address(this)` with type `address` (removed from the refusal list).
      `BlockHeight`/`Now` already emitted `_toU128(block.number)` and
      `_toU128(block.timestamp)`; those expressions and `CallerAddress` are
      now covered by real EVM execution against CoreIR.
    - Pinned dev dependency `@ethereumjs/block@10.1.3` added (package.json +
      lockfile). `frontend/scripts/evm_harness.cjs` accepts an optional
      `block: { number, timestamp }` request field, builds a Cancun block with
      `createBlock` and passes that header (gas limit 10,000,000) to contract
      deployment and every call.
    - New `contract_id_block_height_and_timestamp_match_evm_header` test in
      `tests/evm_execution_tests.rs` (8 tests total): a contract with
      `env_ids` (ContractId, CallerAddress) and `env_clock` (BlockHeight, Now)
      runs against header number `12345`, timestamp `1700000000`, caller
      `ALICE`; EVM events are compared with a CoreIR caller using the
      deployed contract address as `contract_id`, `ALICE` as caller address
      and the same block values. EVM emits the deployed address, caller
      address, `12345` and `1700000000` matching CoreIR events.
    - Updated `docs/reference/evm-backend.md`, `docs/README.md`, `agents.md`
      and `plan.md`. Remaining EVM gaps: artifact/Tauri and production
      deployment path, role/actor guards and capability modeling, queued
      sends, signature parity, broader edge-case vectors,
      OpenZeppelin/upgradeable layout and native-tool integration.
    - Verified: `cargo test --test evm_execution_tests` (8 passed),
      `cargo test --test evm_backend_tests` (5 passed including solc),
      full `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2` (**544 passed, 0 failed,
      13 ignored**), `cargo fmt --all -- --check`, strict root clippy,
      `cargo check --manifest-path fuzz/Cargo.toml`, Lean `lake build`, and
      `cd frontend && npm run build`.

101. **EVM by-role guards via OpenZeppelin AccessControl** - done:
    - `src/evm/mod.rs` now supports `CallerSpec::Role(role)` handlers:
      contracts with role guards import
      `@openzeppelin/contracts/access/AccessControl.sol` and inherit
      `AccessControl`; each role handler gets
      `onlyRole(keccak256(bytes("<role>")))`; a constructor grants
      `DEFAULT_ADMIN_ROLE` to the deployer (`msg.sender`). Admin functions and
      events (`grantRole`, `revokeRole`, `renounceRole`, `hasRole`,
      `getRoleAdmin`, `RoleGranted`, `RoleRevoked`, etc.) come from the
      inherited OpenZeppelin contract. Handler names colliding with inherited
      AccessControl functions are refused when roles are used. Contracts with
      no role guards keep their previous generated source without the import
      or inheritance. `by actor` guards remain refused (actor-to-address
      resolution not generated); capability-gated `AssetMint`/`AssetBurn` stay
      refused even under role guards.
    - Added pinned dev dependency `@openzeppelin/contracts@5.6.1`
      (package.json + lockfile). The EVM test harness now recursively resolves
      imports under `@openzeppelin/contracts` into the solc standard-JSON
      sources, encodes `bytes32` ABI arguments, and decodes indexed event
      parameters from topics while keeping non-indexed data decoding for
      existing events.
    - New `role_guards_match_access_control_membership_and_admin` test in
      `tests/evm_execution_tests.rs` (9 tests total): checks generated import/
      inheritance/`onlyRole`/constructor admin grant/source role hash; calls
      without a role fail (matching CoreIR `Unauthorized`); deployer admin can
      `grantRole`/`revokeRole` and `hasRole` reports true then false; granting
      Minter lets `minter_only` succeed matching a CoreIR caller holding
      Minter; granting Guardian lets `guardian_only` succeed; revoking Minter
      blocks the minter handler while Guardian remains; a non-admin `grantRole`
      fails and `hasRole` stays false for the target; `by anyone` remains
      callable; generated role ids equal `keccak256("Minter")` /
      `keccak256("Guardian")` and match OpenZeppelin's `RoleGranted` role
      topic/data. `evm_backend_tests.rs` refusal test now uses `by actor` and
      expects the `by-actor guard` reason.
    - Updated `docs/reference/evm-backend.md`, `docs/README.md`, `agents.md`
      and `plan.md`. Remaining EVM gaps: artifact/Tauri and production
      deployment path, `by actor` guards, capability-gated
      `AssetMint`/`AssetBurn`, queued sends, signature parity, broader
      edge-case vectors, OpenZeppelin/upgradeable storage layout beyond
      AccessControl, and native-tool integration.
    - Verified: `cargo test --test evm_execution_tests` (9 passed),
      `cargo test --test evm_backend_tests` (5 passed including solc with
      AccessControl), full `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`
      (**545 passed, 0 failed, 13 ignored**), `cargo fmt --all -- --check`,
      strict root clippy, `cargo check --manifest-path fuzz/Cargo.toml`,
      Lean `lake build`, and `cd frontend && npm run build`.

102. **EVM capability-gated `AssetMint` and CCL Token execution parity** - done:
    - `src/evm/mod.rs` now lowers `ExprKind::AssetMint { asset, cap, amount }`
      only when the asset is declared and the handler guard is exactly
      `by role <cap>`. The inherited OpenZeppelin `onlyRole` enforces role
      membership on every call; the mint expression lowers to its checked
      uint128 amount operand. Mismatched capability/guard pairs and undeclared
      assets are refused with reasons. `AssetBurn` remains refused (unit result
      handling pending). `HandlerContext` now carries the declared-asset set.
    - Added `asset_mint_requires_matching_role_and_declared_asset` to
      `tests/evm_backend_tests.rs` (6 tests total) covering `by anyone` with
      capability, wrong capability under `by role Minter`, undeclared asset,
      and valid role-guarded mint source generation.
    - Added `ccl_token_role_mint_and_transfer_execute_on_evm` to
      `tests/evm_execution_tests.rs` (10 tests total). A full CCL Token
      (`parse_contract` -> `to_core`) is compiled to Solidity and executed on
      the local EVM: unfunded transfer and mint without Minter fail; admin
      grants Minter; mint 100 to Alice then transfer 40 Alice→Bob matches
      CoreIR events; balance events and final storage slots are 60/40/0;
      overdraw from Bob fails atomically leaving 40; revoked Minter makes a
      later mint fail while balances remain 60/40/0. The balances mapping is
      read at slot 1 because inherited AccessControl state occupies slot 0
      (documented storage layout caveat; not ERC-7201/upgrade-safe yet).
    - Updated `docs/reference/evm-backend.md` (supported subset, refusal list,
      storage layout caveat, verification counts), `docs/README.md`,
      `agents.md` and `plan.md`. Remaining EVM gaps: artifact/Tauri and
      production deployment path, `by actor` guards, `AssetBurn` capability
      handling/unit results, queued sends, signature parity, broader edge-case
      vectors, OpenZeppelin/upgradeable storage layout and native-tool
      integration.
    - Verified: `cargo test --test evm_execution_tests` (10 passed),
      `cargo test --test evm_backend_tests` (6 passed including solc),
      full `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2` (**547 passed, 0 failed,
      13 ignored**), `cargo fmt --all -- --check`, strict root clippy,
      `cargo check --manifest-path fuzz/Cargo.toml`, Lean `lake build`, and
      `cd frontend && npm run build`.

103. **EVM capability-gated `AssetBurn` and unit value support** - done:
    - `src/evm/mod.rs` now supports `ExprKind::AssetBurn { asset, cap, value }`
      only when the asset is declared, the handler guard is exactly
      `by role <cap>`, and the value operand is uint128. The inherited
      OpenZeppelin `onlyRole` modifier enforces the capability at runtime; the
      burn expression lowers to `uint8(0)`. Added minimal `unit` support to the
      EVM type map (`SolType::Unit` -> Solidity `uint8`): `CoreType::Unit`,
      `Literal::Unit` (`uint8(0)`), unit bind variables and unit event payloads
      now generate; equality/inequality comparisons on unit work, while
      ordering comparisons on unit or bool are explicitly refused. `AssetBurn`
      consumes a linear value statically in CoreIR and reports the same typed
      semantics as CoreIR without total-supply tracking.
    - Added `asset_burn_requires_matching_role_declared_asset_and_unit_bind` to
      `tests/evm_backend_tests.rs` (7 tests total), covering `by anyone` burn
      capability, wrong capability under `by role Burner`, undeclared asset,
      and valid role-guarded `assetBurn` source with `uint8 v0 = uint8(0);`.
    - Added `ccl_token_role_burn_executes_and_preserves_balances_on_evm` to
      `tests/evm_execution_tests.rs` (11 tests total). A full CCL Burnable
      Token is parsed/lowered and executed: mint without Minter fails; after
      admin grants Minter, mint 100 to Alice, burn 40 succeeds and emits
      `Burned` carrying the unit result with balance 60; over-burn 100 fails
      atomically leaving 60; burning remaining 60 leaves balance 0 (slot 1);
      revoking Minter makes a further burn fail while balance stays 0. EVM
      `unit` event words decode as `"0"` in the parity harness.
    - Updated `docs/reference/evm-backend.md` (supported `AssetBurn`/unit
      semantics, refusal list, test counts), `docs/README.md`, `agents.md` and
      `plan.md`. Remaining EVM gaps: artifact/Tauri and production deployment
      path, `by actor` guards, queued sends, signature parity, richer unit
      usage/edge-case vectors, OpenZeppelin/upgradeable storage layout and
      native-tool integration.
    - Verified: `cargo test --test evm_backend_tests` (7 passed including
      solc), `cargo test --test evm_execution_tests` (11 passed),
      full `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2` (**549 passed, 0 failed,
      13 ignored**), `cargo fmt --all -- --check`, strict root clippy,
      `cargo check --manifest-path fuzz/Cargo.toml`, Lean `lake build`, and
      `cd frontend && npm run build`.

104. **EVM `Payment` as `msg.value`, payable handlers and harness value/string-slot fixes** - done:
    - `src/evm/mod.rs` now lowers `ExprKind::Payment` to `_toU128(msg.value)`
      (checked u128 conversion). Contracts that contain a `Payment` bind
      generate all handlers as `payable` (`external payable`), so value sent to
      a non-reading handler is accepted and ignored matching CoreIR; contracts
      with no payment keep non-payable handlers. Recursive body scanning
      includes handlers using payment inside `Stmt::If` branches. CoreIR's
      optional `Caller.payment` cannot be distinguished from zero in EVM:
      missing payment and `Some(0)` both map to `msg.value == 0`, documented as
      a prototype mapping caveat.
    - `frontend/scripts/evm_harness.cjs` calls now accept `value` (wei decimal
      or hex) and funds caller accounts when needed for value transfer.
      Corrected mapping storage reads for string/bytes keys to Solidity's
      `keccak256(raw_key . slot)` formula (previously double-hashed); value keys
      still use their 32-byte ABI word plus slot.
    - Added `payment_generates_payable_handlers_and_msg_value_conversion` to
      `tests/evm_backend_tests.rs` (8 tests total): payment contract emits
      `function deposit() external payable` and `uint128 v0 = _toU128(msg.value);`,
      while a non-payment contract contains neither `payable` nor `msg.value`.
      Refusal test now uses `VerifySignature` instead of the newly supported
      `Payment`.
    - Added `ccl_payment_deposit_matches_evm_msg_value_and_payable_handlers` to
      `tests/evm_execution_tests.rs` (12 tests total): a CCL Vault uses linear
      `payment` in a payable deposit; value 100 from Alice plus 0 and 25 from
      Bob and 1 from Alice matches CoreIR `with_payment` events and storage;
      sending 7 wei to the non-reading `balance` handler succeeds/ignores as
      CoreIR with payment does; final text-keyed `held["escrow"]` amount is 126
      at slot 0 via the corrected string-key slot formula.
    - Updated `docs/reference/evm-backend.md` (Payment semantics, caveat,
      test counts, harness value/mapping-slot support), `docs/README.md`,
      `agents.md` and `plan.md`. Remaining EVM gaps: artifact/Tauri and
      production deployment path, `by actor` guards, queued sends,
      `VerifySignature` parity, broader edge-case vectors, OpenZeppelin and
      upgradeable storage layout, and native-tool integration.
    - Verified: `cargo test --test evm_backend_tests` (8 passed including
      solc), `cargo test --test evm_execution_tests` (12 passed), full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2` (**551 passed, 0 failed,
      13 ignored**), `cargo fmt --all -- --check`, strict root clippy,
      `cargo check --manifest-path fuzz/Cargo.toml`, Lean `lake build`, and
      `cd frontend && npm run build`.

105. **EVM `by actor` guards via dedicated OpenZeppelin AccessControl roles** - done:
    - `src/evm/mod.rs` now maps each CoreIR `CallerSpec::Actor(actor)` handler to
      an OpenZeppelin AccessControl role with id
      `keccak256("canvas.actor:<actor>")` and an `onlyRole(...)` modifier.
      Contracts using actors import/inherit `AccessControl` and grant
      `DEFAULT_ADMIN_ROLE` to the deployer, who can `grantRole`, revoke or
      rebind the actor role to an address with the inherited admin functions.
      Exported `ACTOR_ROLE_PREFIX = "canvas.actor:"`; actor roles are
      domain-separated from CoreIR role ids, and an actor mapping colliding with
      a declared/used CoreIR role name `canvas.actor:<actor>` is refused with a
      rename reason. `uses_roles` became `uses_access_control` for import,
      inheritance, reserved-name checks and constructor admin grant.
    - Added `actor_guards_use_dedicated_access_control_roles` to
      `tests/evm_backend_tests.rs` (9 tests total), asserting import,
      inheritance, constructor admin grant, domain-separated onlyRole source and
      collision refusal; refusal test's actor case was replaced by an
      unsupported `Decimal<18>` parameter type.
    - Added `actor_guards_map_to_dedicated_access_control_roles` to
      `tests/evm_execution_tests.rs` (13 tests total). A CCL ActorGate with
      `by actor buyer` and `by anyone`: handler fails before grant; deployer
      grants `keccak256("canvas.actor:buyer")` to Alice and `hasRole` is true;
      Alice succeeds matching CoreIR's actor binding; Bob fails with a CoreIR
      binding pointing to Alice; non-admin grant fails without assigning;
      revoking blocks Alice while `by anyone` remains open; admin rebinds the
      actor role to Bob and Bob then succeeds matching CoreIR's rebinding.
    - Updated `docs/reference/evm-backend.md` (actor mapping semantics, refused
      list, storage-layout wording, verification counts), `docs/README.md`,
      `agents.md` and `plan.md`. Remaining EVM gaps: artifact/Tauri and
      production deployment path, queued sends (`CallContract`/`TransferValue`),
      `VerifySignature` parity, broader edge-case vectors, OpenZeppelin and
      upgradeable storage layout, and native-tool integration.
    - Verified: `cargo test --test evm_backend_tests` (9 passed including
      solc), `cargo test --test evm_execution_tests` (13 passed), full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2` (**553 passed, 0 failed,
      13 ignored**), `cargo fmt --all -- --check`, strict root clippy,
      `cargo check --manifest-path fuzz/Cargo.toml`, Lean `lake build`, and
      `cd frontend && npm run build`.

106. **EVM native `Native` sends, write-handler reentrancy lock and full CCL Escrow parity** - done:
    - `src/evm/mod.rs` now supports outgoing `SendMessage` only for route
      `"native"`, `Some(AssetTransfer { asset: "Native", amount })`, an
      `Address`-typed recipient operand, uint128 amount and a declared `Native`
      asset. Body + `next_state`/state writes execute first, then
      `_canvasSendNative(recipient, amount)` performs a low-level call with
      value and reverts `"native send failed"` on recipient failure. Events are
      emitted before the call (matching CoreIR events-before-queued-messages
      ordering). Refuses `CallContract`/non-`native` routes, value-less native
      messages, non-`Native` assets, text recipients and missing `Native`
      declaration.
    - When a contract has any send, write/send/next-state handlers (plus bodies
      containing `PutStorage`/`SetState`, recursively through `If`) get a
      `_canvasNonReentrant` modifier using lock slot
      `keccak256("canvas.reentrancy.lock")`, set before the body and cleared
      after outgoing calls; read-only handlers stay unlocked. EVM revert
      rollback covers the lock. Adversarial recipient-callback tests remain
      pending.
    - `frontend/scripts/evm_harness.cjs` optionally reads post-call native
      balances (`balanceReads` -> `balances`) and always reports the deployed
      contract's `contractBalance`.
    - Added `native_send_generates_helper_lock_and_write_modifiers` to
      `tests/evm_backend_tests.rs` (10 tests total): send helper/modifier source,
      write handler locked, read query unlocked, plain contract has no send
      helper/lock, and all send refusal reasons.
    - Added `ccl_escrow_actor_role_payment_and_native_release_execute_on_evm`
      to `tests/evm_execution_tests.rs` (14 tests total). An EVM-compatible CCL
      Escrow (`Map<text, Native>`, funded via payment) runs actor buyer
      deposit, role Arbiter release, Open -> Released typestate, events and
      native value transfer together: unauthorized deposit fails; admin grants
      actor/arbiter roles; Alice deposits 50 wei; over-release 60 fails
      atomically; arbiter releases 50 to Dave, emitting `Released("escrow")`,
      setting `_canvasState` slot 1 to 1 and `held["escrow"]` slot 2 to 0;
      Dave balance is 50 and contract balance 0; query returns 0; later
      deposit/release revert wrong state. Source assertions lock payable write
      handlers, leave the query handler unlocked and emit
      `_canvasSendNative(p0, v0);`.
    - Updated `docs/reference/evm-backend.md`, `docs/README.md`, `agents.md`
      and `plan.md`. Remaining EVM gaps: artifact/Tauri and production
      deployment path, `CallContract`/non-native/typed dispatch, adversarial
      recipient-callback/reentrancy tests, `VerifySignature` parity, broader
      edge-case vectors, upgradeable storage layout and native-tool integration.
    - Verified: `cargo test --test evm_backend_tests` (10 passed including
      solc), `cargo test --test evm_execution_tests` (14 passed), full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2` (**555 passed, 0 failed,
      13 ignored**), `cargo fmt --all -- --check`, strict root clippy,
      `cargo check --manifest-path fuzz/Cargo.toml`, Lean `lake build`, and
      `cd frontend && npm run build`.

107. **EVM adversarial recipient-callback test for the write-handler reentrancy lock** - done:
    - `frontend/scripts/evm_harness.cjs` now optionally compiles/deploys one
      auxiliary contract from `auxSource` using a separate funded deployer
      (`0x...dd`); `$aux` in call address arguments or `balanceReads` resolves
      to its address (`auxDeployed` output), and the auxiliary ABI is merged so
      nested callback events decode.
    - Added `ccl_native_send_reentrancy_lock_blocks_writes_and_allows_reads` to
      `tests/evm_execution_tests.rs` (15 tests total). A CCL LockTarget
      (`deposit` payment -> held map, `payout` with native send, read-only
      `held_amount`) pays 10 wei to an auxiliary `ReentrantReceiver`:
      `receive()` requires `msg.value == 10`, attempts reentrant `deposit()`
      (must fail; otherwise receiver reverts `"reentrancy not blocked"`), calls
      `held_amount()` during the callback (must succeed; otherwise reverts
      `"read-only query blocked"`) and emits `CallbackResult(true, true)`.
      Payout emits `Paid(10)`, nested `HeldAmount(40)` and
      `CallbackResult(true, true)` in order. A later deposit of 5 succeeds,
      proving the lock cleared; `held["escrow"]` slot 0 is 45, contract balance
      45 and receiver balance 10. CoreIR payout outcome matches events (`Paid`
      10) and resolved outgoing message (native, receiver address, `Native`,
      amount 10).
    - Updated `docs/reference/evm-backend.md` (adversarial test, harness aux
      support, counts/remaining gaps), `agents.md` and `plan.md`. Remaining EVM
      gaps: artifact/Tauri and production deployment path, `CallContract` and
      non-native/typed dispatch, `VerifySignature` parity, broader edge-case
      vectors, upgradeable storage layout and native-tool integration.
    - Verified: `cargo test --test evm_execution_tests` (15 passed), full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2` (**556 passed, 0 failed,
      13 ignored**), `cargo fmt --all -- --check`, strict root clippy,
      `cargo check --manifest-path fuzz/Cargo.toml`, Lean `lake build`, and
      `cd frontend && npm run build`.

108. **EVM source artifact packaging and verification** - done:
    - Added `src/evm/artifact.rs` (re-exported from `evm`) with
      `canvas.evm-artifact.v1` manifest, `canvas.evm-artifact-verify.v1`
      report, `EVM_ARTIFACT_*` constants and
      `prepare_evm_artifact`/`write_evm_artifact`/`package_evm_artifact`/
      `read_evm_artifact_manifest`/`verify_evm_artifact`. A bundle directory
      contains fixed files `contract.sol`, lossless `core.json`, canonical
      `core.cbor` and `canvas.evm-artifact.json` with sizes, SHA-256 hashes,
      `core_ir_hash`, contract/handler metadata, recorded
      graph/CCL provenance hashes, lowering notes and artifact limitation
      notes. Packaging writes into a non-existent/empty directory only and
      cleans up on a write failure.
    - Verification checks manifest schema/backend/pragma, fixed file names,
      input_kind/provenance hash shape, file sizes/SHA-256, parses `core.json`
      as `CoreContract`, matches contract/handlers, recomputes canonical
      `core.cbor` and `core_ir_hash`, and requires byte-for-byte equality with
      Solidity regenerated from `core.json`. Graph/CCL provenance hashes are
      recorded/shape-checked only (original input is not bundled); artifacts
      are unsigned and contain no solc bytecode/ABI or deployment receipts.
    - CLI: `evm package --input ... --out <DIR> [--ccl] [--json]` emits
      `canvas.evm-package-report.v1`; `evm verify --manifest <FILE> [--json]`
      emits `canvas.evm-artifact-verify.v1` with `verified: true` and seven
      checks, exiting non-zero on tampering or malformed bundles.
      Refactored shared graph/CCL input resolution in `src/main.rs`.
    - Added 2 CLI tests in `tests/evm_cli_tests.rs` (5 tests total): graph and
      CCL bundle packaging/verification with manifest/report assertions and
      AccessControl import check; non-empty output refusal; tamper rejection
      for manifest file names, source, core.json, core.cbor and
      contract_name.
    - Updated `docs/reference/evm-backend.md` (artifact section, commands,
      verification checks, provenance limitation, test counts/remaining gaps),
      `docs/reference/cli.md` (`evm package`/`evm verify`), `docs/README.md`,
      `agents.md` and `plan.md`. Remaining EVM gaps: Tauri and production
      deployment, solc bytecode/ABI packaging beyond source artifacts,
      `CallContract`/typed dispatch, `VerifySignature` parity, broader edge
      cases, upgradeable layout and native-tool integration.
    - Verified: `cargo test --test evm_cli_tests` (5 passed), full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2` (**558 passed, 0 failed,
      13 ignored**), `cargo fmt --all -- --check`, strict root clippy,
      `cargo check --manifest-path fuzz/Cargo.toml`, Lean `lake build`, and
      `cd frontend && npm run build`.

109. **EVM value-less `CallContract` route dispatch by EVM selector** - done:
    - `src/evm/mod.rs` now generates outgoing route calls for `SendMessage` with
      non-`native` identifier route, `value: None` and an `Address`-typed
      recipient. After body/state writes, handlers call
      `_canvasCallRoute(recipient, bytes4(keccak256("<route>()")))`, which
      low-level calls the recipient with the four-byte selector for `route()`
      and reverts `"call failed"` on receiver failure. Route calls share the
      existing write-handler reentrancy lock. Separate helper emission now
      tracks native transfers (`_canvasSendNative`) and route calls
      (`_canvasCallRoute`); custom routes with value, invalid route identifiers,
      text route recipients echo earlier refusal rules. Typed arguments/return
      values/interface imports remain pending; both contracts must use the
      no-arg `route()` selector convention.
    - Extended `native_send_generates_helper_lock_and_write_modifiers` in
      `tests/evm_backend_tests.rs` (still 10 tests): valid `notify` route call
      emits `_canvasCallRoute` + selector helper, locks the handler and omits
      `_canvasSendNative`; refusals cover route-with-value, invalid route name
      and text route recipient in addition to native-send errors.
    - Added `ccl_value_less_call_contract_routes_dispatch_selector_and_match_coreir`
      to `tests/evm_execution_tests.rs` (16 tests total): CCL NotifyCaller
      `send notify to target` calls an auxiliary Solidity NotifyTarget's
      `notify()`; two pings and `repeat_ping` emit nested `Notified(1)`,
      `Pinged(Alice)` then `Notified(2)`, and `Notified(3)`; an EOA recipient
      succeeds with empty logs. CoreIR outcomes queue route `notify` with the
      recipient address and no asset/amount, and `repeat_ping` emits
      `Pinged(Alice)` before its message. Generated source asserts lock
      modifiers, selector call helper and absence of native send helper.
    - Updated `docs/reference/evm-backend.md`, `docs/README.md`, `agents.md`
      and `plan.md`. Remaining EVM gaps: Tauri and production deployment,
      solc bytecode/ABI packaging, typed cross-contract arguments/returns and
      interface imports, `VerifySignature` parity, broader edge cases,
      upgradeable layout and native-tool integration.
    - Verified: `cargo test --test evm_backend_tests` (10 passed including
      solc), `cargo test --test evm_execution_tests` (16 passed), full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2` (**559 passed, 0 failed,
      13 ignored**), `cargo fmt --all -- --check`, strict root clippy,
      `cargo check --manifest-path fuzz/Cargo.toml`, Lean `lake build`, and
      `cd frontend && npm run build`.

110. **EVM pinned-solc ABI/bytecode build packaging and recompilation verification** - done:
    - Added `frontend/scripts/evm_solc.cjs`, a Node helper using the pinned
      `solc@0.8.30` npm dev dependency with the harness's recursive
      `@openzeppelin/contracts` import resolution. It compiles one generated
      contract with optimizer disabled/runs 200, `evmVersion: cancun`, and
      returns compiler version, ABI, creation bytecode and runtime bytecode.
    - Added `src/evm/build.rs` (re-exported from `evm`):
      `canvas.evm-build.v1` manifest, `canvas.evm-build-verify.v1` report,
      `EVM_BUILD_*` constants, `EvmCompilerSettings`, `EvmBuildManifest`,
      `EvmBuildVerifyReport`, `EvmSolcOutput`, `EvmSolidityCompiler` trait,
      `EvmSolcCompiler` Node implementation (`--solc-script` /
      `CANVAS_EVM_SOLC_SCRIPT`, `CANVAS_NODE`),
      `build_evm_artifact`, `verify_evm_build`, `read_evm_build_manifest`.
    - `evm build --input ... --out <DIR> [--ccl] [--solc-script <FILE>] [--json]`
      writes the source artifact plus canonical `contract.abi.json`,
      `contract.bytecode.hex`, `contract.runtime.hex` and
      `canvas.evm-build.json` (compiler version/settings, source + artifact
      manifest hashes, ABI/bytecode sizes, `sha256:` hashes and decoded byte
      lengths, notes). Compiles before writing; missing helper/imports or solc
      errors leave no output; non-empty output is refused without modifying or
      deleting existing files (the build only removes directories it created
      or claimed). `--json` emits `canvas.evm-build-report.v1`.
    - `evm verify-build --manifest <FILE> [--json] [--solc-script <FILE>]`
      verifies ten checks: manifest schema/pragma/fixed names/pinned settings,
      source artifact manifest hash, full source artifact verification, source
      metadata, canonical ABI size/hash/shape, creation bytecode and runtime
      bytecode size/hash/lowercase hex/length, recompiled compiler-version
      match, recompiled ABI equality, and recompiled creation/runtime bytecode
      equality. Self-consistent manifest hash rewrites are caught only by
      recompilation. Reports `verified: true` and ten checks; bundle remains
      unsigned, has no deployment receipt, and does not bundle imported
      sources.
    - Added 2 CLI tests in `tests/evm_cli_tests.rs` (7 tests total; skip with a
      message when pinned solc/Node is unavailable): graph and
      OpenZeppelin-importing CCL `evm build` reports/manifests/ABI/bytecode and
      `evm verify-build` checks; missing helper creates no output; non-empty
      output refusal preserves existing files; tampering with source, artifact
      manifest, ABI, bytecode, runtime, fixed manifest names and compiler
      version is rejected; self-consistent ABI/bytecode hash rewrites are
      rejected by recompilation.
    - Updated `docs/reference/evm-backend.md` (bytecode/ABI build section,
      10 checks, prerequisites/limitations, test counts), `docs/reference/cli.md`
      (`evm build`/`evm verify-build` options), `docs/README.md`, `agents.md`
      and `plan.md`. Remaining EVM gaps: Tauri, production
      deployment/broadcast and receipts, typed cross-contract
      arguments/returns + interface imports, `VerifySignature`, broader edge
      cases, upgradeable layout and native-tool integration.
    - Verified: `cargo test --test evm_cli_tests` (7 passed),
      `cargo test --test evm_backend_tests` (10 passed),
      `cargo test --test evm_execution_tests` (16 passed), full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2` (**561 passed, 0 failed,
      13 ignored**), `cargo fmt --all -- --check`, strict root clippy,
      `cargo check --manifest-path fuzz/Cargo.toml`, Lean `lake build`, and
      `cd frontend && npm run build`.

111. **EVM desktop preview and shared graph compile helper (Tauri integration slice)** - done:
    - Added library `evm::compile_graph_to_solidity(&VisualGraph, &Config) ->
      EvmGraphCompilation` (core, compiled source, canonical graph hash, CoreIR
      hash, lowering notes), centralizing graph validation (all errors),
      lowering/backend refusal reasons, hashing and codegen. CLI
      `resolve_evm_input` now uses this helper for graph inputs, so CLI and
      desktop share one path.
    - Added Tauri command `evm_compile_graph(graph)` in
      `frontend/src-tauri/src/main.rs`, registered in `generate_handler!`. It
      returns contract_name, source, source_size_bytes, source_sha256,
      core_ir_hash, graph_hash, backend_schema, solidity_pragma and
      lowering_notes; it writes no files and does not build/deploy.
    - Added `TauriService.evmCompileGraph`/`EvmCompileResult` and
      `EvmPanel.tsx`, opened by a **Solidity** toolbar button in the editor
      (`App.tsx` sidebar union updated). Panel shows contract/metadata/hashes,
      lowering notes and generated source, with Copy source and Download `.sol`
      actions (browser Blob), clears stale results on graph change, and reports
      refusals in `role="alert"`. Clearly labelled prototype preview; desktop
      packaging/build/verify/deployment UI remains pending.
    - Added Tauri command unit tests (2 tests: fixture source/hashes/notes
      success and `dormancy_oracle` EVM refusal) in
      `frontend/src-tauri/src/main.rs`; `cargo test --manifest-path
      frontend/src-tauri/Cargo.toml` passes 2/2. Added
      `graph_compile_helper_validates_lowers_hashes_and_exposes_desktop_source`
      to `tests/evm_backend_tests.rs` (11 tests) covering helper hashes, notes,
      validation errors and backend refusal.
    - Live WebView2 CDP smoke test against the rebuilt Tauri debug app: opened
      the **Solidity** toolbar panel, clicked **Generate Solidity** for the
      editor default graph, verified rendered `pragma solidity ^0.8.30;`,
      `function main()`, contract `CanvasMyContract`, 509-byte source, all three
      hashes and zero error alerts. Vite dev server/app were stopped afterward.
    - Updated `docs/reference/evm-backend.md` (Desktop preview section, helper,
      Tauri tests/CDP smoke, 11 backend tests, remaining gaps),
      `docs/README.md`, `agents.md` and `plan.md`.
    - Verified: `cargo test --test evm_backend_tests --test evm_cli_tests`
      (11 + 7 passed), `cargo test --manifest-path
      frontend/src-tauri/Cargo.toml` (2 passed), Tauri `cargo check`/fmt,
      `cd frontend && npm run build`, and full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2` (**562 passed, 0 failed,
      13 ignored**); strict root clippy, fuzz check and Lean `lake build` also
      pass. Remaining: desktop package/build/verify/deployment UI, production
      deployment/broadcast receipts, typed cross-contract dispatch,
      `VerifySignature`, upgradeable layout and native-tool integration.

112. **EVM desktop source-artifact packaging and verification (Tauri integration slice 2)** - done:
    - Added Tauri commands in `frontend/src-tauri/src/main.rs`, registered in
      `generate_handler!`: `evm_package_graph(graph, out_dir)` builds the
      `EvmArtifactInput` from the shared graph helper and calls
      `package_evm_artifact`, returning `{artifact_dir, manifest_path, files,
      manifest}`; `evm_verify_artifact(manifest)` calls `verify_evm_artifact`
      and returns the seven-check report; `evm_default_artifact_dir(
      contract_name)` returns `Downloads/<sanitized-name>.evm` (ASCII
      alphanumerics/`_`/`-` retained, empty -> `contract.evm`).
    - Added `TauriService.{evmPackageGraph, evmVerifyArtifact,
      evmDefaultArtifactDir}` and matching TS interfaces. Extended `EvmPanel`
      with **Artifact folder** (prefilled from the default-dir command,
      editable), **Package & verify** (creates artifact then auto-verifies,
      showing contract/manifest/files count/core_ir_hash or a role=alert
      error), **Manifest path** and **Verify manifest** controls. Stale
      package/verify state is cleared on graph changes/regeneration; a failed
      verification clears the verified card. Failures do not overwrite existing
      files (package helper guarantees).
    - Tauri unit tests now 4 (`cargo test --manifest-path
      frontend/src-tauri/Cargo.toml`): added package→verify round-trip,
      non-empty output preservation, tampered-source rejection and default
      folder sanitization. Root tests unchanged (562).
    - Live WebView2 CDP smoke test: opened **Solidity**, generated
      `CanvasMyContract` (509 bytes), observed prefilled
      `Downloads/CanvasMyContract.evm`, clicked **Package & verify** (four
      files written; UI showed **Verified CanvasMyContract**, 7 checks, graph
      input, CoreIR hash), appended 36 bytes to `contract.sol`, clicked
      **Verify manifest** and observed the `contract.sol size mismatch:
      manifest 509 != actual 545` alert with the verified card removed; test
      folder cleaned. An initial smoke run exposed that the frontend path API
      did not prefill the folder; replaced with the Rust default-dir command
      and reran successfully.
    - Updated `docs/reference/evm-backend.md` (desktop packaging/verify
      commands/UI/live smoke, remaining gaps), `docs/README.md`, `agents.md`
      and `plan.md`.
    - Verified: Tauri tests 4 passed, Tauri fmt/check/build, frontend
      production build, root `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`
      (**562 passed, 0 failed, 13 ignored**), root fmt/clippy, fuzz check and
      Lean `lake build`. Remaining: desktop ABI/bytecode build/verify-build and
      deployment UI, production deployment/broadcast receipts, typed
      cross-contract dispatch, `VerifySignature`, upgradeable layout and
      native-tool integration.

113. **EVM desktop bytecode build and verification (Tauri integration slice 3)** - done:
    - Added Tauri commands, registered in `generate_handler!`:
      `evm_build_graph(graph, out_dir)` uses the shared graph helper and
      `build_evm_artifact` with local `EvmSolcCompiler::resolve(None)`, returning
      `{artifact_dir, manifest_path, files, manifest}` and writing the same 8
      files as CLI `evm build`; `evm_verify_build_command(manifest)` calls
      `verify_evm_build` (10-check source + recompilation report);
      `evm_default_build_dir(contract_name)` returns
      `Downloads/<sanitized-name>.build` via the shared `.evm` sanitizer.
    - Added `TauriService.{evmBuildGraph, evmVerifyBuild,
      evmDefaultBuildDir}` and TS types. Extended `EvmPanel` with **Bytecode
      build (pinned solc)**: prefilled/editable **Build folder**, **Build ABI &
      bytecode & verify** (auto-verifies; shows compiler version, file count,
      ABI/creation/runtime byte sizes and 10-check card), **Build manifest
      path** + **Verify build**, role=alert errors, graph-change state reset.
      The section states the local dev requirement: Node + frontend
      `node_modules` pinned solc 0.8.30/OZ; solc is not bundled into a
      distributed desktop app and nothing deploys/broadcasts.
    - Tauri unit tests now 5: added local pinned-solc build→verify round-trip,
      ABI size/hash/settings assertions and ABI tamper rejection; build test
      skips with a message if Node/solc are unavailable. Default-dir test now
      also covers `.build`.
    - Live WebView2 CDP smoke test (second run): prefilled
      `Downloads/CanvasMyContract.build`; clicked **Build ABI & bytecode &
      verify**; UI showed **Built CanvasMyContract**, solc
      `0.8.30+commit.73712a01.Emscripten.clang`, 8 files (129 B ABI, 132 B
      creation, 106 B runtime) and **Verified build** with 10 checks/no alerts;
      appended 1 byte to `contract.abi.json`, clicked **Verify build**, saw
      `contract.abi.json size mismatch: expected 129, found 130` and the
      verified card removed; test folder cleaned. (The prior source
      packaging/live run remains green.)
    - Updated `docs/reference/evm-backend.md`, `docs/README.md`, `agents.md`
      and `plan.md`. Remaining: desktop deployment UI and production
      deployment/broadcast receipts, typed cross-contract dispatch,
      `VerifySignature`, upgradeable layout and native-tool integration.
    - Verified: Tauri tests 5 passed, Tauri fmt/check/build, frontend
      production build, root fmt/clippy, `git diff --check`; root code unchanged
      so prior full suite remains **562 passed, 0 failed, 13 ignored**.

114. **EVM local deployment dry-run/preflight (`evm plan`)** - done:
    - Added `src/evm/plan.rs` (re-exported from `evm`):
      `canvas.evm-deployment-plan.v1` plan, `EvmDeploymentPlan`,
      `EVM_PLAN_*` constants, `EVM_HARNESS_SCRIPT_ENV`,
      `default_evm_harness_script`, `plan_evm_deployment`. The plan first runs
      full `verify_evm_build` (source + 10-check pinned-solc recompilation),
      validates `--deployer` (0x-prefixed 20-byte hex; default `0x...00ee`),
      loads ABI/creation/runtime hex, deploys recorded creation bytecode via
      the local ethereumjs Cancun harness, requires deployed runtime code to
      match `contract.runtime.hex`, and reports local address, execution gas,
      bytecode/runtime hashes and byte lengths, `runtime_matches_build: true`,
      `network: "local-ethereumjs"`, `hardfork: "cancun"`, `broadcast: false`
      and explicit limitation notes. No signing, broadcast, stored receipt or
      network deployment.
    - Extended `frontend/scripts/evm_harness.cjs`: optional prebuilt
      `bytecode` + `abi` request mode (instead of `source`), plus additive
      `deployGasUsed` and `deployedCode` response fields for all runs; existing
      execution tests keep consuming the previous fields.
    - Added CLI `evm plan --manifest <canvas.evm-build.json>
      [--deployer <ADDR>] [--solc-script <FILE>] [--harness-script <FILE>]
      [--json]`. JSON is the `canvas.evm-deployment-plan.v1` plan; plain mode
      prints local dry-run details and explicitly states nothing was signed,
      broadcast or written as a receipt. Invalid deployer/harness errors fail
      before compilation; tampered builds fail `verify-build` before any
      bytecode executes.
    - Added `evm_cli_plan_runs_local_deployment_dry_run_without_broadcast` to
      `tests/evm_cli_tests.rs` (8 tests): default/custom deployer, local address
      and gas range, all bytecode/runtime hashes and lengths (including
      `deployed_runtime_sha256 == runtime_bytecode_sha256`),
      `runtime_matches_build`, no-broadcast notes, plain output, invalid
      deployer refusal and tampered-build refusal. Skips if pinned solc/Node
      unavailable.
    - Updated `docs/reference/evm-backend.md` (Local deployment dry-run
      section + harness fields/test counts/remaining gaps),
      `docs/reference/cli.md` (`evm plan`), `docs/README.md`, `agents.md` and
      `plan.md`. Remaining: desktop deployment UI and a real production
      deployment/broadcast receipt path, typed cross-contract dispatch,
      `VerifySignature`, upgradeable layout and native-tool integration.
    - Verified: `cargo test --test evm_cli_tests` (8 passed), full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2` (**563 passed, 0 failed,
      13 ignored**), strict root clippy, fuzz check, Lean `lake build`, Tauri
      tests 5, frontend build and `git diff --check`.

115. **EVM desktop local deployment dry-run (Tauri integration slice 4)** - done:
    - Added Tauri `evm_plan_command(manifest, deployer)` (registered) calling
      `plan_evm_deployment` with optional deployer; never signs/broadcasts or
      writes a receipt.
    - Added `TauriService.evmPlanBuild(manifest, deployer?)` and
      `EvmDeploymentPlanResult` TS type. Extended `EvmPanel` with **Local
      deployment dry-run**: optional **Deployer address** (blank -> harness
      default `0x...00ee`), **Dry-run local deployment** reusing **Build
      manifest path**, and a dry-run result card showing contract, local
      address, execution gas, `local-ethereumjs (cancun)`, runtime-code match
      with bytes, `broadcast: false` and deployer. Invalid deployer/errors use
      role=alert and clear stale plan state; graph regeneration/build reset
      plan state.
    - Tauri unit tests now 6: added `evm_plan_command` default dry-run
      (schema/network/hardfork/`broadcast:false`, local gas/address, bytecode
      and runtime-code hash/byte parity, no-broadcast notes), custom deployer
      with changed local address, and invalid-deployer refusal. Toolchain
      check shared with build test and skips if solc/ethereumjs/Node missing.
    - Live WebView2 CDP run: generate → build & verify → **Dry-run local
      deployment** showed **Dry-run only | CanvasMyContract**, local address
      `0xcb5e6c71453ca7b77d1bdce5d5bbac1c3ef28730`, gas used `21273`,
      `local-ethereumjs (cancun)`, runtime matches 106-byte build output,
      `broadcast: false`, no alerts. Entered `not-an-address` and clicked again:
      role=alert showed `deployer must be a 0x-prefixed 20-byte hex address,
      found not-an-address` and removed the plan card; build folder cleaned.
    - Updated `docs/reference/evm-backend.md`, `docs/README.md`, `agents.md`
      and `plan.md`. Remaining: desktop network deployment/broadcast UI and a
      production deployment path/receipts, typed cross-contract dispatch,
      `VerifySignature`, upgradeable layout and native-tool integration.
    - Verified: Tauri tests 6 passed, Tauri fmt/check/build, frontend
      production build, root fmt/clippy, `git diff --check`; root code unchanged
      so prior full suite remains **563 passed, 0 failed, 13 ignored**.

116. **EVM build signing and trusted verification** - done:
    - Added a detached `canvas.evm-build.sig.json` sidecar
      (`canvas.evm-build.sig.v1`) with hybrid Ed25519 + ML-DSA-65 signatures
      over the canonical EVM build manifest under dedicated domain
      `canvas.evm.build.sig.v1\n` (FIPS 204 context `canvas-evm-build-v1`).
      Sidecars bind canonical manifest SHA-256 plus contract/source/bytecode/
      runtime hashes, append signatures for the same build, and refuse to mix
      signatures across builds.
    - Added `evm sign-build --manifest <FILE>` with existing artifact-sign key
      options (`--key-file`/`--key-env`, `--pq-key-file`/`--pq-key-env`,
      `--classical-only`) and `evm verify-build --trusted-signers <FILE>`
      (also `CANVAS_TRUSTED_SIGNERS`). With a sidecar, `verify-build` validates
      every signature even without trust (`signature.status:
      "valid_untrusted"`, counts); with trust it requires a listed hybrid
      signer (`trusted`); unsigned/missing sidecar fails closed under trust;
      classical-only never satisfies trust. The optional `signature` report
      field is omitted for unsigned builds without trust, preserving existing
      `canvas.evm-build-verify.v1` output shape. `verify_evm_build` keeps its
      existing signature; `verify_evm_build_with_trust` adds policy support.
      `evm plan` validation now also checks a present sidecar (without trust).
    - Library API: `evm::{sign_evm_build, verify_evm_build_signatures,
      verify_evm_build_with_trust, evm_build_manifest_sha256,
      evm_build_signing_payload, EvmBuildSignatureFile}` with
      `EVM_BUILD_SIG_FILE`/`EVM_BUILD_SIG_SCHEMA`; `SignatureCheck` gained
      `PartialEq`/`Eq`. No new dependencies; signing reuses the existing
      artifact hybrid-signing primitives.
    - Tests: 2 library unit tests (no solc) cover hybrid round-trip/trust,
      wrong-payload domain rejection, changed-manifest detection, missing
      sidecar fail-closed, classical-only trust refusal, and mixed-build
      refusal. `tests/evm_cli_tests.rs` now has 9 tests: added
      `evm_cli_sign_build_and_verify_with_trusted_hybrid_signature` covering
      `sign-build` hybrid sidecar bindings/algorithm, untrusted and
      `--trusted-signers` JSON reports, plain trusted output, signed-manifest
      tamper rejection and classical-only trust refusal.
    - Updated `docs/reference/evm-backend.md` (Build signing and trust),
      `docs/reference/cli.md` (`evm sign-build`, verify-build trust),
      `docs/README.md`, `agents.md` and `plan.md` (`agents.md` trimmed to stay
      under budget). Remaining: desktop network deployment/broadcast UI and
      production receipts, typed cross-contract dispatch, `VerifySignature`,
      upgradeable layout and native-tool integration.
    - Verified pre-merge: EVM signing unit tests (2 passed), CLI signing test
      (1 passed), EVM CLI suite (9 passed), full `CANVAS_REQUIRE_LEAN=1 cargo
      test --jobs 2` (**566 passed, 0 failed, 13 ignored**), strict root clippy,
      fmt, Tauri tests 6 and frontend build. After merging origin/main's three
      ChronoNode/SP1/audit commits: full suite **584 passed, 0 failed, 14
      ignored**, Tauri tests 6, frontend build, `npm audit` 0 vulnerabilities,
      root/Tauri fmt+clippy and `git diff --check` pass.

117. **EVM EIP-1559 JSON-RPC deployment and verified receipt (`evm deploy`)** - done:
    - Added `src/evm/deploy.rs` (re-exported from `evm`):
      `EvmDeployOptions`, `EvmDeploymentReceipt`
      (`canvas.evm-deployment-receipt.v1`), `EvmDeploymentReport`
      (`canvas.evm-deploy-report.v1`), `deploy_evm_artifact`,
      `parse_wei_amount`, `default_evm_tx_script` and `EVM_DEPLOY_*`
      constants. The flow verifies the build with `verify_evm_build_with_trust`
      (10 checks; optional `--trusted-signers` hybrid build trust), resolves the
      RPC URL (`--rpc-url` > `CANVAS_EVM_RPC_URL`) and a secp256k1 key
      (`--private-key-env`/`--private-key-file`, else
      `CANVAS_EVM_DEPLOY_PRIVATE_KEY`; zeroized and only passed to the helper on
      stdin), refuses an existing receipt path before network access, checks
      `eth_chainId` against optional `--chain-id`, fetches pending nonce unless
      `--nonce`, derives `maxPriorityFeePerGas` and
      `maxFeePerGas = 2*baseFee + priority` from RPC fee data unless both fee
      flags are given, and estimates gas unless `--gas-limit` is given.
    - `evm deploy` signs an EIP-1559 creation transaction locally through
      `frontend/scripts/evm_tx.cjs` (`@ethereumjs/tx@10.1.3`, custom Common,
      helper verifies its own signature and re-decodes all fields), broadcasts
      with `eth_sendRawTransaction` and requires the returned hash to equal the
      signed hash. It polls `eth_getTransactionReceipt` (default 120 s), then
      requires matching `transactionHash`, `status == 0x1`, expected
      sender+nonce `contractAddress`, matching `from`, null/absent `to`, and
      present block number/hash + gas used. Only after `eth_getCode` equals
      `contract.runtime.hex` byte-for-byte does it write the receipt and emit
      the report. Failed, reverted, mismatched or timed-out deployments write
      no receipt; a post-broadcast receipt-write failure names the tx hash.
    - Receipts record contract/build metadata, chain id, EIP-1559 type,
      deployer, nonce, contract address, transaction hash, block metadata,
      gas/fees/value, `confirmed: true`, `on_chain_code_verified: true`,
      source/bytecode/runtime hashes and lengths, deployed runtime code
      bytes/hash, `runtime_matches_build: true`, canonical
      `build_manifest_sha256` and limitation notes. They intentionally omit the
      private key, signed raw transaction and RPC URL.
    - Added `frontend/scripts/evm_tx.cjs` (offline account/sign helper for
      EIP-1559, type `0x02`, contract creation with no `to`, zero value support)
      and test-only `frontend/scripts/evm_mock_rpc.cjs` (mock JSON-RPC server
      decoding submitted transactions with `@ethereumjs/tx`, configurable
      delayed/reverted receipts, code/address/hash overrides, send errors and
      capture file). Added direct devDependency `@ethereumjs/tx@10.1.3` in
      `frontend/package.json` + lockfile (already present transitively).
    - Added CLI `evm deploy --manifest ... --rpc-url ... [--chain-id ...]
      (--private-key-env|--private-key-file) [--trusted-signers ...] [--nonce ...]
      [--gas-limit ...] [--max-fee-per-gas ... --max-priority-fee-per-gas ...]
      [--receipt-timeout-seconds ...] [--receipt-out ...] [--solc-script ...]
      [--tx-script ...] [--json]` with plain output that never logs the RPC URL
      or key. Deliberately EIP-1559/London+ only, one transaction per call, no
      automatic retry/replacement, no value/constructor-args options and no
      finality handling beyond the returned receipt.
    - Added `tests/evm_deploy_tests.rs` (2 tests). Happy path deploys a
      hybrid-signed build under `--trusted-signers`, gives a mock RPC that
      delays the receipt once, asserts the full helper/RPC call sequence and
      decoded transaction fields (sender, chain id, nonce, fees, gas limit,
      data, hash, contract address), receipt file == JSON report, receipt
      fields/hashes/runtime parity, and that private key/RPC URL/raw tx are not
      persisted. Failure test covers wrong chain id (no send), reverted receipt,
      on-chain code mismatch, existing-receipt refusal before RPC, unsigned
      build under trust, and invalid fee flag text. Tests skip when Node,
      pinned solc or `@ethereumjs` deps are unavailable.
    - A manual mock-RPC smoke run also exercised explicit
      `--nonce 9 --gas-limit 300000 --max-fee-per-gas 4000000000
      --max-priority-fee-per-gas 2000000000 --receipt-out custom/receipt.json`:
      only chain id/send/receipt/code RPC calls were made and the custom
      receipt matched the overrides.
    - Updated `docs/reference/evm-backend.md` (RPC deployment section, intro,
      test inventory, remaining work), `docs/reference/cli.md` (`evm deploy`),
      `docs/README.md`, `agents.md` and `plan.md`. Remaining: desktop network
      deployment/broadcast UI and richer retry/replacement/finality handling,
      typed cross-contract dispatch, `VerifySignature`, upgradeable layout and
      native-tool integration.
    - Verified: `cargo test --test evm_deploy_tests` (2 passed), full
      `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2` (**586 passed, 0 failed,
      14 ignored**), strict root clippy/fmt, Tauri tests 6, frontend build,
      `npm audit --omit=dev --audit-level=high` (0 vulnerabilities) and
      `git diff --check`.

118. **Desktop EVM JSON-RPC deployment form (`evm_deploy_command`)** - done:
    - `frontend/src-tauri/src/main.rs`: added camelCase `EvmDeployRequest`
      (manifest, RPC URL, optional chain id/nonce/gas limit/fee strings/timeout/
      receipt output, trusted-signers path, solc/tx helper overrides, and
      private-key environment-variable name or file path only) plus async
      `evm_deploy_command`, registered in `generate_handler!`. It parses fee
      strings with `parse_wei_amount`, loads `TrustedSigners::load` when
      supplied, and runs the same `deploy_evm_artifact` body as the CLI on
      `tauri::async_runtime::spawn_blocking` so the blocking `reqwest` client's
      runtime is not constructed directly inside the async command (a live-only
      hang fixed during this round). Raw key material never crosses IPC.
    - Tauri test 7 (`evm_deploy_command_broadcasts_to_mock_rpc_and_writes_verified_receipt`)
      calls the real async command through `tauri::async_runtime::block_on`:
      wrong chain id 1 is refused with no receipt, then chain 31337 succeeds
      against `evm_mock_rpc.cjs` with delayed receipt polling. It asserts the
      report/receipt schema, default receipt path/file equality, fixed deployer
      and contract address, nonce/gas/effective/max/priority fee fields, block
      data, runtime/hash/build-manifest parity, four notes, no key/RPC
      URL/raw-tx persistence, capture call sequence, two receipt polls, expected
      `eth_getCode` target, and decoded transaction sender/chain/nonce/data/hash/
      contract address. Tauri tests are now **7**; `build/plan/deploy` tests skip
      if Node/solc/`@ethereumjs` deps are unavailable.
    - `frontend/src/services/tauriService.ts`: added `EvmDeployRequest`,
      `EvmDeploymentReceiptResult`, `EvmDeployReportResult` and
      `TauriService.evmDeploy(request)` invoking `evm_deploy_command`.
    - `frontend/src/components/EvmPanel.tsx`: updated the intro and added a
      **Network deployment (JSON-RPC)** section below the dry-run, reusing the
      Build manifest path. Basic fields: JSON-RPC URL, optional chain id,
      receipt timeout seconds, key env-var name, key-file path, trusted-signers
      file. Collapsible **Advanced deployment options**: nonce, gas limit, max
      fee per gas, priority fee per gas, receipt output path. A clearly labelled
      **Deploy over JSON-RPC (broadcasts transaction)** button shows progress,
      a receipt card (contract, tx hash, deployer/nonce, chain/block, gas,
      runtime match, confirmed, receipt path) or `role="alert"` errors; state
      resets on graph change/build; the frontend holds no raw keys and never
      persists the RPC URL.
    - `frontend/vite.config.ts`: ignore `**/src-tauri/**` in the dev server
      watcher. Vite does not serve Rust sources; a rustfmt temp file under
      `src-tauri` had crashed the running dev server with EBUSY during live
      testing. Verified by running `cargo fmt --manifest-path
      frontend/src-tauri/Cargo.toml` while Vite was live: HTTP 200 before and
      after, no watcher crash.
    - Live WebView2 CDP run with the rebuilt app: opened Solidity, generated,
      built/verified `CanvasMyContract` (132 B creation, 106 B runtime, 10
      checks), then entered a mock RPC URL/key-file path/timeout 10/chain id 1
      and clicked deploy. The panel showed `role="alert"` `chain id mismatch:
      --chain-id 1, but RPC reports 31337; refusing to sign or broadcast` and
      no receipt card. Setting chain id 31337 produced **Receipt written |
      CanvasMyContract** with contract
      `0xae519fc2ba8e6ffe6473195c092bf1bae986ff90`, tx
      `0x8d12753eb3abaefbeaca6e270088f77eff6e27f90c51b215ec0e208e1e4b1a38`,
      deployer `0x19e7e376e7c213b7e7e7e46cc70a5dd086daff2a`, nonce 0, chain
      31337, block 17, gas `210000/250000`, runtime match true (106 B), confirmed
      true and the receipt path. Mock capture showed two `eth_chainId` calls,
      nonce/fee/block/estimate lookups, one send, two receipt polls and
      `eth_getCode`; the transaction had 132 B of creation data, expected sender/
      chain/fees/address/hash. Key, mock URL and raw tx were absent from the
      receipt file; no alerts remained; build folder/temp files were cleaned.
    - Docs: `docs/reference/evm-backend.md` (desktop deploy form, async wrapper,
      Tauri tests 7, fourth CDP run and remaining-work wording), `cli.md`
      (desktop form note), `docs/README.md`, `agents.md` (kept at **65,077
      bytes**, under budget) and this plan.
    - Verified: Tauri tests **7 passed** (`cargo test --manifest-path
      frontend/src-tauri/Cargo.toml --jobs 2`), strict Tauri clippy (`-D
      warnings`) and rustfmt check, frontend production build (`npm run build`),
      `npm audit --omit=dev --audit-level=high` **0 vulnerabilities**, root
      strict clippy/rustfmt, full `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2`
      (**586 passed, 0 failed, 14 ignored**), `git diff --check`, and the Vite
      watcher regression check.

119. **EVM deployment confirmations, finalized-block checks and finality receipt metadata** - done:
    - `EvmDeployOptions` adds `confirmations: Option<u64>`, `finalized: bool`
      and `finality_timeout_secs: Option<u64>`. CLI adds `--confirmations <N>`,
      `--finalized` and `--finality-timeout-seconds <N>`; plain output logs
      observed/required confirmations and the finalized flag/block when present.
      Tauri `EvmDeployRequest`/`evm_deploy_command` map `confirmations`,
      `finalized` and `finalityTimeoutSeconds` through unchanged.
    - Default confirmation behavior is unchanged and makes no extra RPC calls:
      one confirmation is recorded, `finalized: false`, and no finalized block
      fields are written. `--confirmations 0` is refused before any RPC
      interaction with `confirmations must be at least 1`.
    - When confirmations exceed 1 or `--finalized` is requested, the deploy flow
      now waits after receipt validation and before `eth_getCode`/receipt write:
      each poll calls `eth_blockNumber` and, for `--finalized`,
      `eth_getBlockByNumber("finalized", false)`. Observed confirmations are
      `head - receipt.blockNumber + 1` (saturating); required confirmations and
      a finalized block number at/above the receipt block must both be reached.
      It then fetches the canonical block at receipt height
      (`eth_getBlockByNumber("0x…", false)`) and requires the exact receipt
      block number and block hash, catching a reorged receipt block. A null
      finalized block fails immediately as unsupported finality; a different
      canonical hash fails immediately as no-longer-canonical. Waiting uses
      `--finality-timeout-seconds` (default 120; `0` performs one check);
      timeout writes no receipt and names the broadcast transaction hash.
    - `EvmDeploymentReceipt` records additive fields `confirmations`,
      `required_confirmations`, `finalized`, optional
      `finalized_block_number`/`finalized_block_hash`
      (`skip_serializing_if = "Option::is_none"`), and a fifth limitation note
      covering node-reported finality, canonical-block checking, residual
      reorg risk and lack of automatic retry/replacement. Serde defaults keep
      pre-finality receipts deserializable (confirmed/required=1,
      finalized=false, no finalized fields). `confirmed` still means a
      successful verified receipt; `finalized` means the opt-in finality check
      was requested and passed.
    - Extended test-only `frontend/scripts/evm_mock_rpc.cjs`:
      `headBlockNumber`/`headBlockIncrement`, `finalizedBlockNumber`/
      `finalizedBlockIncrement`, `finalizedBlockHash`, `canonicalBlockHash`,
      optional `headBlockHash`, `eth_blockNumber`, tag-aware
      `eth_getBlockByNumber` (latest/finalized/hex receipt height) and capture
      counters `headPolls`, `finalizedPolls`, `receiptBlockLookups`.
    - Desktop: `EvmPanel.tsx` advanced options add confirmations required,
      finality timeout and **Wait for finalized block** checkbox with a
      node-reported finality/no-retry note; the receipt card displays observed
      and required confirmations, finalized flag and finalized block
      number/hash when present. `tauriService.ts` request/result types carry
      the new fields, and reset-on-graph/build also clears these controls.
    - Added two deploy integration tests (now **4** in
      `tests/evm_deploy_tests.rs`): a confirmations=3 + finalized happy path
      with advancing mock head 17→19 and finalized 16→18, two polls each, one
      canonical lookup, full receipt fields/file parity/privacy and an exact
      call sequence; and finality failures for insufficient confirmations
      timeout, null/unsupported finalized block, canonical hash mismatch
      (reorg) and finalized block behind receipt height, each writing no
      receipt and never calling `eth_getCode`. Existing happy/guard tests now
      assert default finality fields, five notes, legacy receipt defaults and
      zero confirmations refusal. Tauri test 7 now runs confirmations=3 +
      finalized through the async command and asserts receipt finality fields
      and capture counters.
    - A fifth live WebView2 CDP run (after build/verify of `CanvasMyContract`)
      entered the mock RPC URL/key file/chain 31337, confirmations 3, finality
      timeout 10 and checked **Wait for finalized block**. The receipt card
      showed `confirmations: 3 (required 3) | finalized: true | finalized
      block: 18 (0xcd…cd)`, the transaction hash/contract address/block 17/gas
      210000–250000/runtime match 106 B, no alerts, and the receipt file
      contained the finality fields and five notes. Mock capture showed two
      receipt polls, two head polls, two finalized polls, one canonical lookup
      and `eth_getCode`; key, mock URL and raw transaction were absent; build
      folder and temp files cleaned.
    - Updated `docs/reference/evm-backend.md`, `docs/reference/cli.md`,
      `docs/README.md`, `agents.md` (kept at **65,150 bytes**, under budget)
      and this plan; remaining wording now targets automatic retry/replacement
      and deeper ongoing reorg monitoring rather than confirmation/finality
      checks.
    - Verified: `cargo test --test evm_deploy_tests` **4 passed**; Tauri tests
      **7 passed**; frontend build passed; `npm audit --omit=dev
      --audit-level=high` **0 vulnerabilities**; root strict clippy/rustfmt;
      full `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2` (**588 passed, 0 failed,
      14 ignored**); Tauri strict clippy/rustfmt; `git diff --check`; live CDP
      passed.

120. **Independent deployment-receipt verification (`evm verify-receipt`)** - done:
    - Added `src/evm/receipt.rs` (exported from `src/evm/mod.rs`):
      `verify_evm_deployment_receipt(receipt_path, &EvmReceiptVerifyOptions)`
      with report schema `canvas.evm-receipt-verify.v1` (`verified`, `mode`
      `offline`/`json-rpc`, receipt/manifest paths, `checks`, echoed `receipt`,
      optional `rpc`, three limitation notes). Offline checks always run:
      parse/schema/hex/non-zero chain id/tx type/value/flags, gas limit/gas
      used, confirmation/required counts, decimal fee ordering, finality-field
      consistency, derived deployer+nonce contract address, manifest discovery
      (explicit `--manifest` or sibling `canvas.evm-build.json`), full
      pinned-solc `verify_evm_build_with_trust` (10 checks), canonical
      build-manifest SHA-256 and receipt-vs-build contract/name/handlers/
      compiler/source/bytecode/runtime hashes, lengths and parity. No key,
      signing or broadcast.
    - `frontend/scripts/evm_tx.cjs` gained an offline `contract-address`
      action deriving the deployment address with `createContractAddress` over
      `createAddressFromString(sender)` (no key/network); manual checks matched
      test vectors, and invalid sender input fails. With explicit `--rpc-url`
      (no environment fallback) verification also checks `eth_chainId`,
      `eth_getTransactionReceipt` field parity, recorded/observed/requested
      confirmations and finality, canonical receipt-block hash, recorded
      finalized-block hash at its height, and `eth_getCode` at receipt height
      against the build runtime byte-for-byte, emitting seven RPC checks (11
      total online). Timeout/null-finality/non-canonical/mismatch/unsupported
      cases fail closed with no verified report.
    - `frontend/scripts/evm_mock_rpc.cjs` records finalized hashes reported
      while polling (`finalizedBlocks`) so recorded finality can be re-checked
      at historical heights. CLI `evm verify-receipt --receipt FILE
      [--manifest FILE] [--rpc-url URL] [--chain-id N] [--confirmations N]
      [--finalized] [--finality-timeout-seconds N] [--solc-script FILE]
      [--tx-script FILE] [--json]` and `src/main.rs` handler added.
    - Desktop: `evm_verify_receipt_command(EvmVerifyReceiptRequest)` runs
      offline/online verification via `spawn_blocking` (camelCase request,
      no keys), registered and wrapped by `TauriService.evmVerifyReceipt`.
      `EvmPanel.tsx` **Verify deployment receipt** section has receipt path,
      optional RPC URL (blank = offline), chain id, collapsible advanced
      manifest/confirmations/finality timeout/finalized checkbox, button and
      mode/checks/contract/tx/manifest/RPC-deployment/finality/code result card
      or `role="alert"`; successful deploy prefills receipt/manifest/RPC/
      chain/confirmations/finalized and graph/generate/build reset state.
    - Live CDP run: finality deploy prefilled verification (receipt/manifest/
      RPC/chain 31337/confirmations 3/finalized); online verify showed
      **Receipt verified | CanvasMyContract**, `mode: json-rpc | checks passed:
      11`, RPC chain 31337/status 1/block 17/hash, confirmations `5 (required
      3)`, finality verified, RPC finalized block 20/hash and code `106 B` at
      `0x11` with SHA-256; capture appended seven verification calls and
      showed `receiptPolls: 3`, `headPolls: 3`, `finalizedPolls: 3`,
      `receiptBlockLookups: 2`, `codeCalls: 2`. Clearing RPC and verifying
      again showed `mode: offline | checks passed: 4` with "Offline checks
      only (no RPC URL supplied).", no alerts, and unchanged RPC counters; no
      key/RPC URL leaked into results or receipt. Build folder/temp cleaned.
    - Tests: `tests/evm_deploy_tests.rs` now **6 tests** (4 deploy + two new
      verify-receipt tests: offline happy/tamper/finality/moved-manifest and
      online RPC parity/recorded-finality/canonical reorg); Tauri deploy test
      extended to assert offline 4-check and online 11-check commands through
      the async wrapper (Tauri suite **7 passed**). Updated
      `docs/reference/evm-backend.md`, `docs/reference/cli.md`,
      `docs/README.md`, `agents.md` (kept at **65,127 bytes**, under budget)
      and this plan; remaining wording now includes unsigned/point-in-time
      receipt limits and trusted publisher/receipt attestation.
    - Verified: `cargo test --test evm_deploy_tests` **6 passed**; Tauri tests
      **7 passed**; frontend build passed; `npm audit --omit=dev
      --audit-level=high` **0 vulnerabilities**; root strict clippy/rustfmt;
      full `CANVAS_REQUIRE_LEAN=1 cargo test --jobs 2` (**590 passed, 0 failed,
      14 ignored**); Tauri strict clippy/rustfmt; `git diff --check`; live CDP
      passed.

121. **Signed deployment-receipt attestations (`evm sign-receipt`) and trust-policy verification** - done:
    - Extended `src/evm/receipt.rs` (exported from `src/evm/mod.rs`) with
      `EVM_RECEIPT_SIG_SCHEMA = "canvas.evm-receipt.sig.v1"`,
      `EVM_RECEIPT_SIG_FILE = "canvas.evm-deployment-receipt.sig.json"`,
      `EvmDeploymentReceiptSignatureFile`, canonical
      `evm_deployment_receipt_sha256`, domain-separated
      `evm_deployment_receipt_signing_payload` (domain
      `canvas.evm.receipt.sig.v1\n`, ML-DSA-65 context
      `canvas-evm-receipt-v1`, distinct from build/manifest/report/release
      domains), `sign_evm_deployment_receipt` and
      `verify_evm_deployment_receipt_signatures`. Sidecars bind schema, canonical
      receipt hash, chain id, contract name/address, transaction/block hashes and
      build-manifest hash plus `Vec<SignatureEntry>` signatures; hybrid
      Ed25519+ML-DSA-65 is default, Ed25519-only never satisfies trust.
      Signing never modifies the receipt or calls RPC; it appends for the same
      receipt and refuses mixing a sidecar belonging to a different receipt.
      Any present sidecar is always validated; missing/invalid/untrusted
      signatures fail closed under trust. `EvmDeploymentReceiptSignatureFile`
      and helpers are exported; `TrustedSigners` gained `PartialEq`/`Eq` so
      `EvmReceiptVerifyOptions` carries `trusted_signers`.
    - `verify_evm_deployment_receipt` now validates sidecars before address/
      build checks and reports optional `signature: SignatureCheck` (omitted
      only for unsigned receipts without a policy); the three notes describe
      default-unsigned receipts, explicit signing/trust and signature limits.
      Offline/online check counts remain 4/11. Receipt signature verification
      rejects tampered receipt content, sidecar receipt hash/bindings, bad
      signatures and mismatched signer policies.
    - CLI: added `evm sign-receipt --receipt FILE (--key-file|--key-env)
      [--pq-key-file|--pq-key-env] [--classical-only]` and
      `evm verify-receipt --trusted-signers FILE` (also
      `CANVAS_TRUSTED_SIGNERS`); plain verify logs receipt signature status and
      signing logs algorithm/public keys/sidecar name plus a no-verification
      caveat. No signing key or RPC URL is persisted.
    - Desktop: Tauri `EvmVerifyReceiptRequest` gained `trustedSigners` (loads
      `TrustedSigners::load`); added `evm_sign_receipt_command` /
      `EvmSignReceiptRequest` / `EvmSignReceiptResponse {receipt,
      signature_path, entry}` registered in `generate_handler!`, resolving key
      material backend-side only from env-var names or files, enforcing one
      source per half and refusing classical-only + PQ keys. `TauriService`
      gained `evmSignReceipt` plus request/signature types; `EvmPanel.tsx` added
      a **Trusted signers policy** advanced input and a **Sign deployment
      receipt** block (Ed25519/PQ env-var or key-file inputs, Ed25519-only
      checkbox, button, result card with algorithm/public keys/sidecar path,
      role=alert errors, resets). Live CDP caught and fixed camelCase vs
      snake_case response serialization so the sidecar path renders.
    - Tests: `tests/evm_deploy_tests.rs` now has **7 tests**, adding
      `evm_cli_sign_receipt_hybrid_sidecar_trust_policy_and_tamper_rejection`
      (policy unsigned refusal, classical-only conflict/validation/trust
      rejection, hybrid append + sidecar binding/public-key/privacy checks,
      untrusted/trusted/plain offline reports, wrong-signer rejection, moved
      receipt without sidecar, invalid signature and wrong receipt-hash
      rejection, refused mixing after receipt tamper and verified restore).
      The Tauri deploy test now also exercises missing-key refusal,
      `evm_sign_receipt_command` hybrid signing, sidecar bindings/seed
      non-persistence, snake_case IPC serialization and trusted online
      verification (`receipt-publisher`); suite remains **7 passed**.
    - Live CDP: deployed with finality, signed the receipt from the panel
      (**Receipt signed | ed25519+ml-dsa-65**, public keys + sidecar path
      shown, sidecar bound, no seeds, RPC counters unchanged), verified offline
      as `signature: valid_untrusted | valid 1 (1 hybrid)` (4 checks, no RPC
      calls), then supplied generated `signer.json` and verified online:
      `mode: json-rpc | checks passed: 11`,
      `signature: trusted | valid 1 (1 hybrid) | trusted signers:
      receipt-publisher`, RPC block 17/hash, confirmations 5/3, finalized block
      20/hash and code 106 B at `0x11`; capture `receiptPolls: 3`, `headPolls:
      3`, `finalizedPolls: 3`, `receiptBlockLookups: 2`, `codeCalls: 2`.
      No alerts or seed/RPC-URL leaks; build folder, signer dir and temp files
      cleaned.
    - Updated `docs/reference/evm-backend.md` (signed-receipt section, seventh
      CDP run, test inventory), `docs/reference/cli.md` (`evm sign-receipt`,
      verify-receipt trust flag/examples), `docs/README.md`, `agents.md`
      (compressed older EVM prose to **65,130 bytes**, under budget) and this
      plan; remaining wording now notes explicit/optional signing with no
      automatic deploy-key binding and keeps retry/replacement, deeper reorg
      monitoring and real-chain smoke tests pending.
    - Verified: targeted tests below, Tauri tests **7 passed**, frontend build
      passed, `npm audit --omit=dev --audit-level=high` **0 vulnerabilities**,
      root strict clippy/rustfmt, full `CANVAS_REQUIRE_LEAN=1 cargo test
      --jobs 2` (**591 passed, 0 failed, 14 ignored**), Tauri strict
      clippy/rustfmt, `git diff --check`, live CDP passed.

122. **BaaLS integration: persisted calls, view calls, events and sends** - done (2026-12-16):
    - `HttpBaalsClient::call_contract` no longer uses `/api/v1/contracts/invoke`
      (which returns output without applying storage writes). It signs a
      BaaLS `ContractCall` transaction (`src/baals/tx.rs`: hash preimage and
      bincode layouts match BaaLS `Transaction::calculate_hash`), submits it
      to `/api/v1/transactions` with the admin JWT, retries once on a stale
      nonce, and polls `/api/v1/transactions/{hash}/receipt` until
      `baals.confirmation_timeout`; the result carries the real tx hash,
      block, gas and success (failures report `output.error`). New config:
      `baals.chain_id`, `gas_price`, `call_gas_limit`, `confirmation_timeout`.
    - Call arguments use the typed handler encoding, moved from the CLI to
      `baals::args::encode_call_arg` (previously JSON bytes, which typed
      handlers cannot decode).
    - `BaalsClient::query_contract` (`/api/v1/contracts/call`, one payload
      argument), `estimate_call_gas` (`/api/v1/contracts/estimate-gas`, UTF-8
      arguments only upstream) and `event_stream_url` (`ws_port` from
      `/api/v1/health`). `BaaLSAdapter::query_contract` runs named view calls
      (`result_hex`, plus `result_u64` for 8-byte results) and
      `subscribe_events` returns an `EventSubscription` over the node's
      WebSocket (`blocks`/`transactions`/`mempool`; ws:// only, as BaaLS binds
      loopback). BaaLS defines `ContractEvent` but never broadcasts it, so
      contract events still need an upstream change.
    - CoreIR WASM back end lowers value-less sends to
      `env.baals_call_contract` after the body and state transition: the
      recipient must be 64 hex digits (optional `0x`), the route is the callee
      method, arguments are an empty bincode list, and a failed call or bad
      recipient reverts the handler. Sends carrying value stay refused (BaaLS
      ignores the call's value argument). Local simulation cannot reach other
      contracts, so sends revert there.
    - `HttpBaalsClient::create_account` funds keys on a local dev node through
      the loopback admin endpoint (used by the live test; the node's default
      economic fee mode needs a balance).
    - Verified: unit tests for tx encoding/signing, events (in-process
      WebSocket server) and send lowering (recording host stub);
      `CANVAS_BAALSD_PATH=…/baalsd cargo test --test baals_local_node --
      --ignored` **3 passed** against a real node.

123. **BaaLS value sends and contract events** - done (2026-12-16):
    - Upstream BaaLS (`88aeabe` and follow-up) now moves native value in
      contract calls (`ContractCall.value`, `baals_call_contract`'s value,
      new `baals_transfer_value` / `baals_get_call_value`), applied only when
      the call succeeds and re-checked by the ledger against balances changed
      earlier in the block, and broadcasts contract events on a new WebSocket
      channel, `contracts`.
    - CoreIR WASM back end compiles sends of the chain's `Native` asset: a
      `native` route (the graph's `TransferValue` node) pays a 64-hex wallet
      key with `env.baals_transfer_value` (a zero amount sends nothing); any
      other route calls the recipient contract with
      `env.baals_call_contract` carrying the amount. Amounts must be a uint
      below 2^63 or the handler reverts before sending; a failed transfer
      reverts. Sends of contract-declared assets stay refused (they live in
      contract storage, with no host transfer). Handlers cannot yet read the
      value they receive (`baals_get_call_value` is whitelisted but not
      lowered), and the local simulator fails payments closed.
    - `baals_get_call_value`/`baals_transfer_value` are in the baals-wasm-v1
      import whitelist; `EventSubscription` accepts `contracts`;
      `HttpBaalsClient::call_contract_with_value` and `account_balance`, and
      `baals::tx::contract_account_key` (mirrors BaaLS's contract account
      key derivation) let callers fund and inspect contract balances.
    - Verified: recording-host unit tests (call with value, wallet payment,
      zero payment, range and bad-payee reverts) and the live
      `local_node_moves_value_through_contract_sends_and_broadcasts_contract_events`
      test against a rebuilt baalsd.

124. **Signed BaaLS deploys; testnet-ready submission** - done (2026-12-17):
    - BaaLS (`9e06466`) accepts signed transactions from any client at
      `POST /api/v1/transactions`; only validator-set changes still need the
      operator's loopback JWT, and the ledger applies them only from a current
      validator.
    - `HttpBaalsClient::deploy_contract` now signs a `ContractDeploy`
      transaction (`baals::tx::ContractDeployTx`, gas
      `[baals] deploy_gas_limit`, default 5,000,000) instead of using the
      loopback admin deploy API, waits for the receipt, fails unless it
      succeeded, and records the real transaction hash, block and gas. No
      admin token is sent for deploys or calls, so a remote testnet node works
      with only a funded key.
    - Verified: rollout CLI tests against fake nodes check the signed payload
      (wasm bytes, sender, 64-byte signature, no authorization header); live
      `baals_local_node` tests deploy and call with signed transactions, the
      value test with a non-operator key.

125. **ChronoNode, Resurgence and call arguments on-chain; received value** - done (2026-12-17):
    - BaaLS (`145fef8`) adds pure host functions `baals_chrono_verify_proof`,
      `baals_chrono_verify_range` and `baals_json_query`. Contracts cannot
      fetch during consensus, so ChronoNode data arrives as call arguments
      and is checked on-chain.
    - CoreIR `ExprKind::ChronoQuery { op: ChronoOp, inputs }`: proof checks
      (signer pinned in the op, never an operand), event lookup, transaction
      filters by sender/recipient, typed string/u64 field reads. The
      interpreter runs `core::chrono` (a copy of BaaLS `chrono_host.rs`);
      reads that find nothing revert `CHRONO_QUERY_FAILED` in both the
      interpreter and WASM. EVM and CCL refuse it with reasons.
    - Lean: `ChronoOp`, `ExprKind.chronoQuery`, CBOR/JSON decoders, checker
      (operand use) and host-oracle semantics (`Caller.chronoResults`); the
      world-preservation and checker lemmas cover the new case.
    - Graph lowering: new `CallInput` node (handler parameter; arguments in
      graph node order); `FetchChronoBlock`/`FetchCheckpoint` become
      caller-supplied byte parameters; `VerifyChronoProof`/`VerifyArchiveRange`
      need a `trusted_signer` property (GraphExecutor honours it too);
      `ExtractChronoEvent`/`ExtractTxBySender`/`ExtractTxByRecipient`; a
      connected `DecodeProof`; `CheckTokenAge`, `CheckTokenActivityWindow`,
      `CheckLiquidityDormancy`/`CheckGovernanceDormancy` (the `dormant` output;
      a connected score output is refused) and constant-input
      `GenerateDormancyProof` folded at compile time.
    - `Payment` compiles to `baals_get_call_value`.
    - Verified: interpreter/WASM agreement for every `ChronoOp`; graphs that
      verify a pinned-signer proof from a call argument and read block JSON
      agree across GraphExecutor, the interpreter and compiled WASM, and the
      Lean checker accepts them.

126. **Roles, mint/burn, send arguments and asset conservation** - done (2026-12-17):
    - CoreIR WASM: `by role`/`by actor` guards with a deployer-admin `init`
      and admin-only `grant_role`/`revoke_role`; capability-gated
      `AssetMint`/`AssetBurn`; typed send arguments encoded as the callee's
      handler parameters. The BaaLS deploy client always sends an init
      payload for modules that export `init`. Live baalsd test covers admin,
      grants, mint and revoke.
    - Send arguments across CCL, EVM and Lean (`a6a415d`).
    - Lean `CanvasCore/ConservationHandler.lean` proves whole-handler asset
      conservation (`handler_conserves_assets`,
      `runHandlerBody_conserves_assets`) for `handlerAssetCheck`-clean
      handlers. Still outside the theorem by design: `if` statements, asset
      created through `StorageGet` of an asset map, raw-amount asset sends and
      `payment` deposits (the asset check refuses them).

127. **Typed returns: read-only contract views and `return`** - done (2026-12-17):
    - BaaLS `baals_view_contract` host function runs another contract's
      method read-only (no storage writes, nested calls or value; side
      effects discarded) and copies its output to the caller.
    - CoreIR `ExprKind::ContractView { contract, method, args, returns }`
      (`uint`/`int`/`bool`) across the Rust interpreter (`Caller.views`),
      Lean semantics (`Caller.viewResults`), Lean checker, Rust↔Lean
      differential (`views` scenario), value flow, CoreIR WASM back end
      (`env.baals_view_contract`, `VIEW_FAILED` on failure or type
      mismatch), the local simulator (views fail closed) and the
      `baals-wasm-v1` import profile. The EVM back end refuses it for now.
    - CCL `view_uint`/`view_int`/`view_bool(contract, "method", args...)` and
      `return <expr>` (last top-level statement; lowers to the `GraphResult`
      result event), with canonical printing and `core_to_text`.
    - Lean proofs extended to the new expression, including the
      whole-handler asset conservation theorem.
    - Live baalsd test: a CCL consumer views a CCL oracle in a query and in
      a transaction; a view of a missing contract fails.
    - Handler results are 8 bytes, or 16 for a uint/int beyond 64 bits
      (previously silently truncated to the low 64 bits). The local
      simulator reports `result_u128`/`result_i128`/`result_hex` and the
      BaaLS adapter `result_u128`/`result_i128` for wide results; views read
      both sizes. A literal `int` result now uses the int return path (it
      returned 0 before). Golden hashes for `storage_rw` and
      `dormancy_oracle` were regenerated for this intentional change.
    - Limit: synchronous calls that change the callee's state remain
      unsupported by design (sends run after the body).

128. **Testnet deploy receipt; config overrides** - done (2026-12-17):
    - `CANVAS_*` environment variables (such as `CANVAS_BAALS_NODE_URL`) were
      only read when no `config.toml` existed, so with a config file a deploy
      silently went to the file's node. They now override the file on every
      load and are never written back into it.
    - `deploy --manifest` records the node URL it used as
      `deployment.network` instead of the build-time `baals-local` label.
    - First signed testnet deploy and archive receipts recorded (see item 6).

129. **CCL ChronoNode built-ins; EVM views and typed returns** - done (2026-12-17):
    - CCL syntax for `ChronoQuery` (previously refused):
      `chrono_verify_proof("<signer>", proof, data)`,
      `chrono_verify_range("<signer>", proofs, chain_id, from, to)`,
      `chrono_find_event`, `chrono_tx_by_sender`, `chrono_tx_by_recipient`,
      `json_text(doc, "field")` and `json_u64(doc, "field")`. The signer and
      field must be text literals and the signer a 32-byte hex key, so callers
      cannot choose who vouches for the data. They lower, print and round-trip
      through `core_to_text`; the Lean checker accepts them.
    - EVM: `ContractView` compiles to a checked `staticcall` of
      `method(<arg types>)`; a failed call, wrong size or out-of-range word
      reverts `VIEW_FAILED` like the interpreter. A handler's uint/int/bool
      result is its Solidity return value; an otherwise read-only handler is a
      `view` and returns it without logging (logs are illegal under
      `staticcall`), other handlers also keep the `GraphResult` event.
      `Handler::result_operand` is now shared by both back ends.
    - The EVM execution tests had been skipping here because the frontend
      npm dependencies were not installed; with them installed all 18 pass,
      including a CCL consumer viewing a CCL oracle (u128 up to 2^106, bool,
      negative i128, missing method and state-changing callee).
      `evm_cli_tests` and `evm_deploy_tests` wrote key files with the
      process umask (664 under umask 002), which the CLI rightly refuses, so
      three of them failed once the harness ran; they now write keys with
      mode 600.

## Working Agreements

- Keep `cargo fmt`, `cargo clippy -D warnings` and `cargo test` green.
- Any compiler/hash change must update `tests/golden/` intentionally via
  `CANVAS_UPDATE_GOLDEN=1 cargo test --test artifact_golden_tests` and be
  reviewed in the diff.
- Never record mock deployments as receipts; never store private keys in graphs
  or project files; require `--trusted-signers` for release deploys.
- Text files are LF via `.gitattributes`; artifact hashes depend on it.
