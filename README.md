# Canvas Contracts

<p align="center">
  <img src="canvascontractslogo.png" alt="Canvas Contracts Logo" width="360" />
</p>

**Paint Your Logic. Deploy Your Future.**

Canvas Contracts is a visual smart contract development platform. Users compose directed graphs of pre-built nodes (arithmetic, conditionals, storage ops, crypto) that compile to WASM bytecode for deployment on BaaLS.

> **Development status**: Core pipeline and artifact workflow are active — graph validation/execution, WASM compilation/runtime validation, verifiable artifact bundles, WIT package generation, ChronoNode archive submission, and BaaLS deployment.

## What Works

- **Visual graph editor**: Drag-and-drop canvas (`@xyflow/react` + Tauri desktop app)
- **39 built-in node types**: Core control/logic/state/crypto plus BaaLS, ChronoNode, and Resurgence node families
- **Graph validation**: Cycle detection, port type checking, reachability analysis — 14 types handled
- **Graph simulation**: Execute graphs via toposort data-flow engine before deployment
- **Real WASM compilation**: `wasm-encoder` produces valid, input-dependent WASM bytecode; wasmtime-validated
- **Wasmtime runtime**: Sandboxed execution with fuel-based gas metering; host functions for BaaLS storage
- **BaaLS integration**: compiled contracts use the BaaLS node's `env` host functions and entry point; HTTP client for the BaaLS REST API (the in-memory mock is used only when `baals.node_url = "mock"` or `development.mock_baals = true`)
- **Post-quantum signing**: artifact manifests and `safety-report.json` (`safety-report.sig.json`) are signed with Ed25519 + ML-DSA-65 (FIPS 204) together; `--trusted-signers` pins who may sign; outbound HTTPS uses rustls + aws-lc-rs with hybrid X25519MLKEM768 key exchange
- **CoreIR (Phase 2)**: typed core form (`src/core/`) with deterministic CBOR canonical bytes, `core_ir_hash()`, and a Rust reference interpreter enforcing caller/typestate guards, checked maths, linear assets and atomic queued sends; matching Lean 4 reference semantics and Token/Escrow scenarios in `lean/` (`lake build`), plus a Rust↔Lean differential harness (`core_cli` + `tests/lean_differential_tests.rs`) comparing both interpreters' outcomes, and a per-build Lean checker (`CanvasCore.Cbor`/`Checker`, `core_cli check`) that validates canonical CBOR and the core rules (`tests/lean_checker_tests.rs`); CCL text front end (`src/ccl/`: parser, canonical formatter + `text_hash`, lowering to CoreIR with source-level linear/capability/effect rules, CoreIR to canonical CCL printing with a self-checked round-trip, and graph to CCL migration, `docs/reference/ccl-text.md`); first graph→CoreIR migration slice (`src/core/graph_lowering.rs`, `docs/reference/graph-migration.md`) with GraphExecutor fidelity tests and clear refusal of unsupported nodes; typed `storage: Map<text, u128 | text | bool>` lowering accepts the `branching_true`/`branching_false` string-storage fixtures and lowers dynamic boolean `If` conditions to CoreIR `Stmt::If` / CCL `if`/`else` (including shared merge tails); logic nodes lower `And`/`Or`/`Not` to eager boolean connectives (CCL `&&`/`||`/`!`); environment expressions `contract_id`/`block_height`/`now` (with `uses now`) and system nodes lower `GetSender` to `CallerAddress`, `GetContractId`/`GetBlockHeight`/`GetBlockTimestamp` to environment reads, and `CallContract`/`TransferValue` to queued `Handler.sends` (value-less routes or the declared `Native` coin), with CCL `send` variants for value-less, inline-asset and linear sends; event and revert nodes lower `EmitEvent` to empty-payload `Stmt::Emit` and `Revert` to atomic `Stmt::Revert` with CCL `emit`/`revert` statements; `HashSha256` / CCL `sha256(expr)` hashes text/bytes to a 32-byte digest in Rust and a pure Lean SHA-256 implementation cross-checked by differential tests; `VerifySignature` lowers to `ExprKind::VerifySignature` (Ed25519 in Rust, a host oracle in Lean, `env.baals_verify_signature` in the CoreIR WASM back end) and CCL `verify_signature(message, signature, public_key)`, and `DormancyOracle` now lowers end to end through the CoreIR path and migrates to CCL; the CoreIR WASM back end (`src/core/wasm_backend.rs`) emits deterministic `baals-wasm-v1` WASM for the lowerable subset (typed storage with text/address/bytes/uint/int/bool keys and int/unit values, typestate guards/transitions, checked u128 and signed i128 arithmetic, linear amount operations `StorageTake`/`AssetMerge` (capability `AssetMint`/`AssetBurn` refused), logic, run-time `If`, environment reads, hashing, constant `DecodeProof` folding, events, revert, multiple handlers exported by name with a fail-closed `main` fallback, and typed `uint`/`int`/`bool`/`text`/`address`/`bytes` handler parameters decoded from BaaLS bincode arguments; `WasmRuntime::call`/`call_with_storage` dispatch by method name and CLI `simulate` exposes `--method`, typed `--arg`, seeded `--storage` and `--json`); bounded storage maps (`Map<K, V, N>`) enforce `max_entries` with `map_full` aborts in Rust/Lean/CCL and atomic traps in the CoreIR WASM back end (reserved count/presence keys); CCL literal/parameter `let` binds, explicit `state <- <State>` transitions, `()` unit and `int(N)` signed literals, `when` handler guards, runtime-checked `requires`/`ensures` specs with `old(...)` pre-state snapshots, contract-level `invariant` post-handler checks, `limit ... per call|day` clauses (generated daily counter maps), linear `payment` call values and capability-gated `Asset.burn` round-trip, `map.take_all(key)` desugars to `get`+`take`, and `core::schema::check_schema_compatibility` / CLI `ccl check-upgrade` enforce append-only storage-field and state upgrade compatibility, and `artifact verify --upgrade-from <previous>` checks it across two verified bundles; conservative CoreIR interval value-flow analysis (`core::value_flow`) and CCL `limit` comparisons (`ccl::value_flow`, CLI `ccl analyze`) report outgoing send bounds and `within_limit`/`exceeds_limit`/`unproven` statuses; dynamic `If` branches merge into a shared tail, branch-local value nodes lower under a shared-tail result or with conditional branch-local `GraphResult` events for final-result branches, and scalar `WriteStorage` accepts connected dynamic text keys; CLI `compile`, `ccl compile` (CCL → CoreIR → optional Lean `--check` → validated WASM) and `artifact build` use the CoreIR back end for lowerable graphs and the legacy path otherwise
- **Artifact pipeline**: `artifact build/verify/sign/inspect`, runtime profile checks, WIT hashing, safety reports; CoreIR-lowerable graphs emit `core.cbor` + deterministic `core_ir` safety-report section and `contract.wasm` through the CoreIR WASM back end (`src/core/wasm_backend.rs`), require the Lean `core_cli` checker (`core-check.json` with its canonical hash bound in `manifest.validation.core_check_hash` and `checker_sha256` recorded), and `artifact verify` re-derives and validates CoreIR, the checker report, the deterministic WASM/ABI rebuild, node-pack lock, canonical graph parity and safety-report/manifest consistency (unsupported graphs record `not_lowerable` + reason and keep the legacy path); safety reports carry a deterministic sorted `trust_assumptions` list derived from crypto nodes/WASM imports (Ed25519, SHA-256) that verification cross-checks, plus the lowered CoreIR `value_flow` report (`canvas.value-flow.v1`) that verification recomputes and refuses if missing or tampered
- **Node-pack registry**: 8 official `canvas.nodepack.v1` packs cover all 39 built-in nodes, validated against compiler categories/gas/host imports; `artifact build` pins the packs a graph uses in `node-pack.lock`, `artifact verify` re-checks it, and `nodepack list/validate/lock` expose the registry
- **Archive integration**: ChronoNode archive submit (URL from `--chrononode-url`, `CANVAS_CHRONONODE_URL`, or `[chrononode] api_url`; sends `X-API-Key` from `CHRONONODE_API_KEY` when set) + content-hash verification + manifest archive writeback; BaaLS HTTP client surfaces node HTTP errors and preserves hex block hashes
- **Hardening**: property/fuzz tests for graph and DormancyProof JSON parsing (`proof::parse_dormancy_proof` shared by node and compiler), deterministic fixture/mutation fuzz, a malicious WASM corpus for `baals-wasm-v1` covering forbidden imports/exports/signatures, memory limits, WASI, threads, multi-memory, memory64, start sections, oversize, floats and hostile execution (`tests/hardening_property_tests.rs`, `tests/malicious_wasm_tests.rs`), and cargo-fuzz targets (`fuzz/` wrapping `src/fuzz.rs`)
- **Signed releases**: `canvas.release.v1` manifests (`src/release.rs`, `docs/reference/releases.md`) hash files inside the release directory (size + `sha256:`), reject unsafe paths, sign with domain-separated hybrid Ed25519 + ML-DSA-65, and verify files/signatures with optional trusted-signer enforcement via `release manifest/sign/verify/inspect`
- **Frontend**: Toolbar (compile/validate/simulate/deploy) all wired; PropertyPanel; undo/redo; save/load; ContractMonitor; AI Assistant panel backed by the local `analyze_patterns` Tauri command (opt-in advisory pre-audit, outside the signed safety report); Registry pages show real session-built artifacts via Tauri (`list_artifacts`/`get_artifact`) with WIT ABI files, safety-report/value-flow data and ChronoNode archive status/action (`archive_artifact`, no mock receipts)
- **Debugger**: Breakpoints, step-through, wired to GraphExecutor
- **DormancyOracle**: Resurgence Protocol oracle graph validates, simulates and builds a verified `baals-wasm-v1` artifact through the CoreIR back end (`ExprKind::VerifySignature` -> `env.baals_verify_signature`, constant `DecodeProof` folding, dynamic `If` guarding `WriteStorage`), migrates to CCL text (`verify_signature(...)`), and deploys to a local BaaLS node. Runtime proof JSON, ChronoNode and Resurgence nodes still need BaaLS host functions and stay simulation-only

## Quick Start

### Prerequisites

- **Rust** (latest stable; on Windows the MSVC toolchain + Build Tools)
- **Node.js** (v18+)
- **Git**
- Windows: WebView2 runtime for the Tauri desktop app (see the [Quick Start Guide](docs/getting-started/quick-start.md))

### Installation

```bash
git clone https://github.com/kdsmith18542/CanvasContracts.git
cd CanvasContracts
make install
```

### Development

```bash
# Backend
cargo build           # 0 errors, 0 warnings
cargo test

# CLI
canvas-contracts validate --input graph.json
canvas-contracts simulate --graph tests/fixtures/simple_arithmetic.json
canvas-contracts compile --input graph.json --output out.wasm
canvas-contracts artifact build --input tests/fixtures/storage_rw.json --out dist/contracts/StorageRW
canvas-contracts artifact keygen --name release --out-dir keys      # ed25519.key, ml-dsa-65.key (600), signer.json
canvas-contracts artifact sign --manifest dist/contracts/StorageRW/canvas.contract.json \
  --key-file keys/ed25519.key --pq-key-file keys/ml-dsa-65.key
canvas-contracts artifact verify --manifest dist/contracts/StorageRW/canvas.contract.json --trusted-signers keys/signer.json
canvas-contracts deploy --manifest dist/contracts/StorageRW/canvas.contract.json --key deployer.key --trusted-signers keys/signer.json
canvas-contracts archive submit --bundle StorageRW.canvasbundle.tar.zst --chrononode-url https://chrono.resurge.cc --manifest dist/contracts/StorageRW/canvas.contract.json
canvas-contracts nodepack list
canvas-contracts nodepack lock --input tests/fixtures/storage_rw.json

# Frontend
cd frontend
npm install
npm run dev           # Vite dev server
npm run tauri dev     # Tauri desktop app (see prerequisites in Quick Start Guide)
```

## Architecture

```
canvascontract/
├── src/                       # Rust backend
│   ├── compiler/              # graph → IR → AST → WASM → wasmtime validation
│   ├── nodes/                 # Built-in node definitions + implementations
│   ├── wasm/                  # Real wasmtime runtime (fuel metering)
│   ├── baals/                 # BaalsClient trait, Mock + HTTP client
│   └── debugger/              # Breakpoint debugger
├── frontend/                  # React + Tauri
│   └── src/
│       ├── components/        # CanvasEditor, NodePalette, Toolbar, PropertyPanel, etc.
│       ├── store/             # Zustand with undo/redo
│       └── services/          # TauriService, ProjectService
└── tests/
    ├── fixtures/              # 7 graph JSON fixtures (incl. DormancyOracle, mixed_storage)
    ├── executor_tests.rs      # 3 integration tests
    └── graph_tests.rs         # 9 fixture-based tests
```

## Node Types

39 built-in nodes across 8 official packs: core control/logic/arithmetic, BaaLS
storage and runtime, crypto, proof JSON, ChronoNode, Resurgence and governance.
See [docs/user-guide/node-types.md](docs/user-guide/node-types.md) for the full
gas/security/BaaLS-support table and [docs/reference/node-packs.md](docs/reference/node-packs.md)
for pack manifests and locking.

## Documentation

- [Plan](plan.md) — Current development plan, status and milestones
- [Agents](agents.md) — Quick reference for contributors
- [Quick Start](docs/getting-started/quick-start.md) — Install, build and first contract
- [CLI Reference](docs/reference/cli.md) — Commands and flags
- [Node Packs](docs/reference/node-packs.md) — Official node-pack manifests, validation and lock files
- [Ecosystem Endpoints](docs/reference/ecosystem-endpoints.md) — Live testnet (`resurge.cc`, `baals.resurge.cc`, `chrono.resurge.cc`) and local defaults
- [Spec](docs/canvascontracts.md) — Original technical specification
- [CanvasContracts plan](docs/plan/CANVASCONTRACTS_PLAN.md) — Product plan: audit-ready in days, own language, chain order
- [Language core design](docs/plan/LANGUAGE_CORE_DESIGN.md) — Language rules, Lean 4 proofs, back ends, 12-month milestones

## Testing

```bash
# Rust
cargo test

# Frontend type check
cd frontend && npx tsc --noEmit
```

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) and [agents.md](agents.md) for development context.

## License

MIT — see [LICENSE](LICENSE).
