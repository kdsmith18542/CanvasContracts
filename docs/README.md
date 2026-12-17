# Canvas Contracts Documentation

Welcome to the Canvas Contracts documentation!

> **Current release state (2026-12-15):** Core graph/runtime/compiler pipeline,
> verifiable artifact generation + hybrid signing, WIT tooling, node-pack
> registry, ChronoNode archive submission, ChronoNode API/proof verification,
> real Resurgence node simulation, and BaaLS deployment are active. See
> [plan.md](../plan.md) for milestone tracking.

## Table of Contents

### Getting Started
- [Quick Start Guide](getting-started/quick-start.md) — Install, build, CLI tour and desktop editor
- [Architecture Spec](canvascontracts.md) — Original technical specification

### User Guide
- [Visual Editor](user-guide/visual-editor.md) — Interface and workflow guide
- [Node Types](user-guide/node-types.md) — All 39 built-in nodes, gas, BaaLS support
- [Custom Nodes](user-guide/custom-nodes.md) — Custom node builder and limitations
- [Debugging](user-guide/debugging.md) — Simulation traces and debugger

### CLI & Reference
- [CLI Commands](reference/cli.md) — Available `canvas-contracts` commands
- [Node Packs](reference/node-packs.md) — Node-pack manifests, registry validation and lock files
- [Ecosystem Endpoints & Live Testnet](reference/ecosystem-endpoints.md) — `resurge.cc`, `baals.resurge.cc`, `chrono.resurge.cc`, local defaults
- [ChronoNode Proofs & Dormancy Evidence](reference/chrononode-proofs.md) — proof envelopes, Merkle verification, DormancyProof signing, SP1 public values

### Development
- [API Reference](api/README.md) — Library API documentation
- [Plan](../plan.md) — Current development plan and milestone status
- [CanvasContracts plan](plan/CANVASCONTRACTS_PLAN.md) — Product plan: audit-ready in days, own language, chain order
- [Language core design](plan/LANGUAGE_CORE_DESIGN.md) — Language rules, Lean 4 proofs, back ends, 12-month milestones
- [Agent Context](../agents.md) — Quick reference for contributors

### Deployment
- [Deployment Guide](deployment/README.md) — Artifact signing, BaaLS deploy and ChronoNode archive flow

## What is Canvas Contracts?

Canvas Contracts is a visual smart contract development platform. Users compose directed graphs of pre-built nodes that compile to WASM bytecode for deployment on BaaLS.

| Feature | Status |
|---------|--------|
| Visual graph editor | ✅ Drag-and-drop canvas + PropertyPanel + Registry pages |
| Node types | ✅ 39 built-ins (core + BaaLS + ChronoNode + Resurgence) |
| Graph validation | ✅ Cycle detection, type checking, reachability |
| Graph simulation | ✅ Toposort data-flow execution |
| WASM compilation | ✅ `wasm-encoder` + wasmtime validation for nodes with `baals-wasm-v1` host support |
| EVM / Solidity prototype | 🚧 `src/evm/mod.rs` (`canvas.evm-solidity.v1`) generates Solidity 0.8.30 source for a conservative CoreIR subset (u128/i128 values, arithmetic/logic, parameters, unbounded and bounded typed maps (`max_entries` presence/count bookkeeping, `"map full"` capacity refusal, zero-entry distinction, free after full take), `StorageTake`, typed contract typestate with guards/transitions/`SetState`, `HashSha256` for text/bytes via the EVM `sha256` precompile, `ContractId`/`CallerAddress`/block height/time environment reads, `Payment` as `msg.value` with payable handlers, native `Native` sends and value-less `CallContract` route calls dispatched by `route()` selector, both executed after state writes with reentrancy-locked write handlers, `by role` and `by actor` guards inherited from OpenZeppelin `AccessControl` (role id `keccak256(role)`, actor roles `keccak256("canvas.actor:<actor>")`, deployer admin, admin `grantRole`/`revokeRole`, role/actor collision refusal), capability-gated `AssetMint`/`AssetBurn` under matching `by role` with `uint8` unit results, events, revert, run-time `If`); available from the library and `canvas-contracts evm compile --input ... --out ... [--ccl] [--json]` (graph or CCL input, JSON report `canvas.evm-compile-report.v1`); `evm package` writes a verifiable source artifact (`contract.sol`, canonical `core.cbor`, `core.json`, `canvas.evm-artifact.v1` manifest) and `evm verify` recomputes file hashes, CoreIR bytes and Solidity regeneration from `core.json`; `evm build` adds pinned-solc `contract.abi.json`, creation/runtime bytecode and a `canvas.evm-build.v1` manifest (optimizer disabled/runs 200, `evmVersion: cancun`), and `evm verify-build` re-verifies the source artifact then recompiles with Node/solc to require byte-identical ABI and bytecode. `evm sign-build` writes/updates a detached hybrid Ed25519 + ML-DSA-65 sidecar (`canvas.evm-build.sig.json`, dedicated domain) bound to the canonical manifest and its hashes, and `evm verify-build --trusted-signers` requires a valid hybrid signature from a listed signer (classical-only never satisfies trust; unsigned builds remain the default and their reports omit `signature`). `evm deploy` verifies a build (optionally under `--trusted-signers`), signs EIP-1559 contract-creation transactions locally via `@ethereumjs/tx`, broadcasts over JSON-RPC, waits for a receipt (optionally also waiting for required confirmations and/or a finalized block and re-checking the receipt block hash is still canonical), requires the expected contract address and on-chain runtime bytes, and only then writes `canvas.evm-deployment-receipt.v1` (no private key, raw transaction or RPC URL persisted; failed/reverted/mismatched/unfinalized/timed-out deployments write no receipt). `evm verify-receipt` and the desktop **Verify deployment receipt** form independently re-verify the build, receipt invariants and deployer+nonce contract address offline and, with an explicit RPC URL, re-query the transaction receipt, code at the receipt block, canonicality and recorded/requested confirmations/finality (`canvas.evm-receipt-verify.v1`: 4 offline or 11 online checks; offline verification cannot recompute the transaction hash). Receipts are unsigned by default; `evm sign-receipt` or the desktop **Sign deployment receipt** form add a detached `canvas.evm-deployment-receipt.sig.json` sidecar with hybrid Ed25519 + ML-DSA-65 (or Ed25519-only) signatures over the canonical receipt under its own domain, and `evm verify-receipt --trusted-signers` or the panel's trusted signers policy requires a valid hybrid signature from a listed signer (`signature.status` `valid_untrusted`/`trusted`). `evm plan` re-verifies a build and runs a local ethereumjs Cancun deployment dry-run (`canvas.evm-deployment-plan.v1`: local address, execution gas, runtime-code parity, `broadcast: false`; no transaction signing, broadcast or receipt). The desktop editor exposes a **Solidity** sidebar: Tauri `evm_compile_graph` and `EvmPanel.tsx` use the shared graph validation/lowering/codegen helper to display/copy/download generated source with graph/CoreIR/source hashes; `evm_package_graph`/`evm_verify_artifact` and panel controls package a source artifact into a chosen (default Downloads) folder and verify its seven checks, with tamper errors shown in the UI; when local Node + pinned solc are available (dev checkout), `evm_build_graph`/`evm_verify_build_command` and panel controls also build ABI/creation/runtime bytecode and run the ten-check recompilation verification; `evm_plan_command` and the panel's **Dry-run local deployment** control report local address, gas and runtime-code parity with `broadcast: false`. `evm plan`/the desktop dry-run are local-only; the CLI and the desktop **Network deployment (JSON-RPC)** form (`evm_deploy_command`) are real broadcast paths that write a verified receipt with opt-in confirmation/finalized-block checks; automatic retry/replacement and deeper reorg handling are not implemented. The desktop form accepts a key only as an environment-variable name or key-file path, exposes confirmations/finalized options, and shows the verified receipt or a `role="alert"` error. Its **Verify deployment receipt** section re-verifies a receipt offline (build, invariants, deployer+nonce address) or online when an RPC URL is supplied (transaction receipt, code at the receipt block, canonicality, recorded/requested confirmations/finality); a successful deployment prefills the verification fields, and verification needs no private key. A present signature sidecar is always validated and an optional trusted signers policy requires a listed hybrid signer; a **Sign deployment receipt** block accepts key env-var names or key-file paths and shows the algorithm, public keys and sidecar path without exposing key material. Generated source compiles with pinned `solc 0.8.30`, and a test-only ethereumjs EVM 10.1.3 harness deploys bytecode and checks events, storage slots, revert atomicity, reentrancy-lock callbacks and typestate against the CoreIR interpreter (`tests/evm_execution_tests.rs`). CLI and desktop RPC deployment paths write a verified receipt with opt-in confirmation/finalized-block checks; receipts are unsigned by default and their optional signatures are explicit attestations checked at a point in time, and automatic retry/replacement and deeper reorg handling are not implemented; value-bearing non-native routes, value-less native sends, typed cross-contract arguments/returns and `VerifySignature` are refused with reasons. See [EVM back end](reference/evm-backend.md) |
| WASM runtime | ✅ Sandboxed execution + fuel metering |
| Node-pack registry | ✅ 8 official packs, per-graph `node-pack.lock`, verify-time validation |
| BaaLS integration | ✅ Trait + Mock + HTTP client + Ed25519 request signing; live deploy receipts |
| Artifact signing | ✅ Hybrid Ed25519 + ML-DSA-65 manifests with `--trusted-signers` |
| Frontend | ✅ Toolbar, undo/redo, save/load, deploy, Monitor dashboard (deployment plan, measured compile profile, staged rollout controls, contract-state refresh) |
| Debugger | ✅ Breakpoints, step-through (library + desktop panel) |
| Dormancy Oracle | ✅ Template lowers end to end through CoreIR (constant `DecodeProof`, `VerifySignature`, dynamic `If`), builds, migrates to CCL and deploys to a local BaaLS node; local Resurgence nodes lower/build; ChronoNode/network Resurgence simulation is client-backed/input-driven with local block-proof/DormancyProof/SP1 verification; runtime proof JSON and network/external nodes still need BaaLS host functions |
| AI assistant | ✅ Library module with tests, serialized `PatternAnalysis`, and Tauri `analyze_patterns` wired to the desktop AI panel (opt-in advisory pre-audit, outside the signed safety report) |
| Deployment (rollouts, plans, monitoring) | ⚠️ CLI `deployment plan`/`monitor profile` and desktop Monitor dashboard are wired; real `RolloutManager`/`BaalsRolloutBackend` supports staged blue-green/canary BaaLS deployments with real receipts and mock refusal, exposed through persistent CLI `deployment rollout ...` state files, Tauri rollout commands/TS wrappers and Monitor panel **Staged Rollouts** controls (canary split is routing metadata; legacy managers remain in-memory and no generic cloud/IaC apply backend exists) |

## Artifact Consumers

- **BaaLS** consumes `contract.wasm` plus deployment metadata from `canvas.contract.json` (runtime profile, hashes, receipt fields).
- **ChronoNode** consumes archived bundle payloads at `POST /v1/artifacts` and returns a verifiable `sha256:<hex>` content hash plus storage pointer.
- **Resurgence** consumes generated proofs/events and audit material (`safety-report.json`, ABI + WIT package) for DormancyOracle workflows.

## Quick Start

```bash
# Build and test
cargo build
cargo test --jobs 2

# CLI
canvas-contracts validate --input tests/fixtures/simple_arithmetic.json
canvas-contracts simulate --graph tests/fixtures/simple_arithmetic.json
canvas-contracts compile --input tests/fixtures/storage_rw.json --output out.wasm
canvas-contracts artifact build --input tests/fixtures/storage_rw.json --out dist/contracts/StorageRW
canvas-contracts nodepack list --json

# Frontend
cd frontend && npm ci && npm run dev        # browser UI
cd frontend && npm install && npm run tauri dev  # desktop app (Tauri prerequisites required)
```

See the [Quick Start Guide](getting-started/quick-start.md) for the full walkthrough.
