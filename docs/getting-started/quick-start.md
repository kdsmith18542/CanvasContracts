# Quick Start Guide

Get from a clone to a validated, compiled, verifiable contract and the desktop
editor. For exact capability status see [plan.md](../../plan.md).

## Prerequisites

- **Rust** stable (MSVC toolchain on Windows)
- **Node.js** 18+ and npm
- **Git**
- On Windows: Visual Studio Build Tools (MSVC + Windows SDK), WebView2 runtime,
  and PowerShell execution policy allowing `npm.ps1` (`Set-ExecutionPolicy
  -Scope CurrentUser RemoteSigned`, or use `npm.cmd`)

`wasm-pack` and the `wasmtime` CLI are not required: `contracts/` has no crate
to build and wasmtime is embedded in the backend.

## Install & Verify

```bash
git clone https://github.com/kdsmith18542/CanvasContracts.git
cd CanvasContracts

cargo build
cargo test --jobs 2

cd frontend
npm ci
npm run build
```

## CLI Tour

```bash
# Validate and simulate a graph without compiling
cargo run -- validate --input tests/fixtures/simple_arithmetic.json
cargo run -- simulate --graph tests/fixtures/storage_rw.json

# Compile to baals-wasm-v1 WASM
cargo run -- compile --input tests/fixtures/storage_rw.json --output out.wasm

# Build a verifiable artifact bundle
cargo run -- artifact build --input tests/fixtures/storage_rw.json --out dist/contracts/StorageRW

# Inspect the pinned node packs for a graph
cargo run -- nodepack lock --input tests/fixtures/storage_rw.json
cargo run -- nodepack list --json

# Validate WASM against the runtime profile and inspect the WIT package
cargo run -- wasm validate --wasm dist/contracts/StorageRW/contract.wasm
cargo run -- wit validate --wit dist/contracts/StorageRW/wit

# Hybrid signing + trust-policy verification
cargo run -- artifact keygen --name release --out-dir keys
cargo run -- artifact sign --manifest dist/contracts/StorageRW/canvas.contract.json \
  --key-file keys/ed25519.key --pq-key-file keys/ml-dsa-65.key
cargo run -- artifact verify --manifest dist/contracts/StorageRW/canvas.contract.json \
  --trusted-signers keys/signer.json
```

`cargo run --` can be replaced with `./target/debug/canvas-contracts` after
building, or `cargo install --path .` to put `canvas-contracts` on `PATH`.

## Start the Visual Editor

```bash
cd frontend
npm run tauri dev
```

This starts Vite on `http://localhost:1420` and opens the Tauri desktop window.
Use the **Registry** toolbar button to reach the Projects/Templates/Node Packs
pages. For browser-only UI development run `npm run dev` in `frontend/` (Tauri
commands such as deploy/compile will not be available there).

> The CLI has no editor server: `canvas-contracts editor` exits with an error
> that points to the frontend dev/Tauri commands above.

## Your First Contract

1. Add a **Start** node, an **Add** (or **WriteStorage**) node and an **End**
   node to the canvas.
2. Connect `flow_out` of Start to `flow_in` of Add, then Add to End.
3. Set inputs or properties in the Properties Panel.
4. Click **Validate**, then **Compile** (or run the CLI `compile` command).
5. Build an artifact bundle and verify it before deploying.

Only graphs using nodes with `baals-wasm-v1` host support compile today (core
logic/arithmetic, storage, runtime context, events, revert, SHA-256). Nodes for
signature verification, proof decoding, ChronoNode, Resurgence, cross-contract
calls and value transfer can still be simulated with
`simulate --graph`. See [Node Types](../user-guide/node-types.md).

## Deploying

```bash
# Local BaaLS node (default API port 18080); see docs/reference/ecosystem-endpoints.md
cargo run -- deploy --manifest dist/contracts/StorageRW/canvas.contract.json \
  --key deployer.key --trusted-signers keys/signer.json

# Archive the bundle with ChronoNode
cargo run -- archive submit --bundle StorageRW.canvasbundle.tar.zst \
  --chrononode-url https://chrono.resurge.cc \
  --manifest dist/contracts/StorageRW/canvas.contract.json
```

The in-memory mock BaaLS is used only when `baals.node_url = "mock"` or
`development.mock_baals = true`; mock deployments are never written as
receipts.

## Troubleshooting

- **Initial Rust build is slow** — wasmtime takes a few minutes on 4-core
  machines. Use `cargo test --jobs 2` / `cargo clippy --jobs 2 ...` to keep the
  machine responsive.
- **`npm` blocked in PowerShell** — set the CurrentUser execution policy to
  `RemoteSigned` or call `npm.cmd`.
- **Golden artifact hash mismatch on Windows** — ensure Git checked out LF line
  endings; `.gitattributes` enforces `* text=auto eol=lf`. Run
  `git add --renormalize .` after changing it.

## Next Steps

- [Visual Editor](../user-guide/visual-editor.md)
- [Node Types](../user-guide/node-types.md)
- [CLI Reference](../reference/cli.md)
- [Node Packs](../reference/node-packs.md)
- [Ecosystem Endpoints & Live Testnet](../reference/ecosystem-endpoints.md)
- [Deployment Guide](../deployment/README.md)
