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
- **Post-quantum signing**: artifact manifests are signed with Ed25519 + ML-DSA-65 (FIPS 204) together; `--trusted-signers` pins who may sign
- **Artifact pipeline**: `artifact build/verify/sign/inspect`, runtime profile checks, WIT hashing, safety reports
- **Archive integration**: ChronoNode archive submit + content-hash verification + manifest archive writeback
- **Frontend**: Toolbar (compile/validate/simulate/deploy) all wired; PropertyPanel; undo/redo; save/load; ContractMonitor
- **Debugger**: Breakpoints, step-through, wired to GraphExecutor
- **DormancyOracle**: Resurgence Protocol oracle graph validates and simulates with `simulate --graph`. It can't be compiled for BaaLS yet: proof decoding, signature checks, ChronoNode and Resurgence calls have no BaaLS host function the compiler can target

## Quick Start

### Prerequisites

- **Rust** (latest stable)
- **Node.js** (v18+)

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
canvas-contracts archive submit --bundle StorageRW.canvasbundle.tar.zst --chrononode-url https://chrono.local --manifest dist/contracts/StorageRW/canvas.contract.json

# Frontend
cd frontend
npm install
npm run dev           # Vite dev server
npm run tauri dev     # Tauri desktop app (needs libsoup-2.4 on Linux)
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
    ├── fixtures/              # 6 graph JSON fixtures (incl. DormancyOracle)
    ├── executor_tests.rs      # 3 integration tests
    └── graph_tests.rs         # 9 fixture-based tests
```

## Node Types

| Node | Category | Gas | Description |
|------|----------|-----|-------------|
| Start | Control | 0 | Entry point |
| End | Control | 0 | Exit point |
| Add/Sub/Mul/Div | Arithmetic | 3-5 | i64 arithmetic |
| And/Or/Not | Logic | 1-3 | Boolean logic |
| If | Logic | 10 | Conditional branch |
| ReadStorage | State | 100 | Read from contract KV state |
| WriteStorage | State | 200 | Write to contract KV state |
| VerifySignature | Crypto | 100 | Ed25519 signature verification |
| DecodeProof | Crypto | 50 | JSON proof deserialization |

## Documentation

- [Plan](plan.md) — Development plan and milestones
- [Agents](agents.md) — Quick reference for contributors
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
