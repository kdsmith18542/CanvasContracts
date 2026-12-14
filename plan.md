# Canvas Contracts — Development Plan & Status

> Last updated: 2026-12-14. This file is the single source of truth for current
> capabilities and milestone tracking. Product specs remain under
> [`docs/`](docs/) and are historical design documents unless they match this file.

## Current State

Canvas Contracts is a visual smart-contract builder: graphs of built-in nodes
compile to WASM for the BaaLS runtime, with verifiable artifact bundles and a
Tauri desktop editor.

| Area | Status |
|------|--------|
| Graph model, validation, simulation | ✅ 39 built-in node types, cycle/type/reachability checks, toposort executor |
| WASM compilation | ✅ `wasm-encoder` output targeting `baals-wasm-v1` (`env` host imports, `main(args_ptr, args_len) -> i32`), wasmtime-validated |
| BaaLS runtime | ✅ wasmtime with fuel metering; host shims for storage, sender/contract/block context, events, revert, SHA-256 |
| BaaLS HTTP client | ✅ JWT auth + `/api/v1/contracts/deploy`, invoke, state, proofs, finality; mock only when `baals.node_url = "mock"` or `development.mock_baals = true` |
| Artifact pipeline | ✅ `artifact build/verify/sign/inspect/keygen`; canonical graph hash, WIT hash, safety report, deterministic `node-pack.lock` |
| Signing | ✅ Hybrid Ed25519 + ML-DSA-65 manifests; `--trusted-signers` pins allowed signers |
| WIT ABI | ✅ `wit/baals-contract-v1/*.wit`; `wit generate/validate`; LF-normalized hashing |
| Node-pack registry | ✅ 8 official `canvas.nodepack.v1` packs covering all 39 nodes; per-graph lock file verified against the registry |
| ChronoNode archive | ✅ `archive submit/verify` updates manifest archive fields with content hash/pointer |
| Desktop editor | ✅ React + `@xyflow/react` + Tauri 1.8; toolbar compile/validate/simulate/deploy, save/load, undo/redo, Registry pages |
| Debugger | ✅ `DebugSession` breakpoints/step/continue/trace; frontend Debug panel |
| AI assistant | ⚠️ Library module (`src/ai/`) exists with tests; frontend panel is still a placeholder |
| Deployment blue-green/canary/monitoring | ⚠️ Library modules compile and have unit tests; no CLI subcommands or dashboards |
| DormancyOracle | ⚠️ Validates and simulates (`simulate --graph`), but cannot compile for BaaLS yet (proof/signature/ChronoNode/Resurgence nodes have no BaaLS host functions) |

## Verified Commands (2026-12-14, Windows + Linux CI)

```bash
cargo fmt --all -- --check
cargo clippy --jobs 2 --all-targets --all-features -- -D warnings
cargo test --jobs 2                 # 211 tests passing
cd frontend && npm run build        # tsc + vite build
cd frontend && npm run tauri dev    # desktop app
```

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
| 1 | BaaLS reference integration (deploy, query state, events, monitor, gas visualizer) | ⚠️ Partial: deploy/call/state/finality HTTP methods + ContractMonitor/GasVisualizer UI exist; WebSocket events not implemented |
| 2 | ChronoNode proof/history integration | ⚠️ Partial: archive submit + history panel + proof verify; live ChronoNode API-key header not yet sent by the client |
| 3 | Resurgence DormancyOracle pack | ⚠️ Partial: graph template validates/simulates; BaaLS codegen for proof/crypto/Resurgence nodes is blocked on byte-array host support |
| 4 | Hardening and release (malicious WASM tests, fuzzing, versioned schemas, signed releases) | ⚠️ Partial: malformed-WASM and signature-tamper tests exist; fuzz targets and signed release artifacts not started |

## Near-Term Next Steps

1. **Ecosystem endpoints & live testnet docs** — document `https://resurge.cc`,
   `baals.resurge.cc`, `chrono.resurge.cc` and the local BaaLS port (18080); see
   [`docs/reference/ecosystem-endpoints.md`](docs/reference/ecosystem-endpoints.md).
2. **ChronoNode API key support** — send `X-API-Key` from `CHRONONODE_API_KEY`
   on `archive submit` when configured; add an integration test against the live
   ChronoNode endpoint.
3. **DormancyOracle on BaaLS** — add byte-array host import lowering for
   `VerifySignature`, DecodeProof, ChronoNode and Resurgence nodes, then allow
   `artifact build` for the DormancyOracle fixture (currently refused with a
   clear error).
4. **Live BaaLS deploy test** — run the deploy → invoke → finality flow against
   `baals.resurge.cc` or a local `baalsd` on port 18080 and record a receipt.
5. **Wire the AI assistant panel** — expose `analyze_patterns` (and supporting
   commands) in the Tauri app instead of placeholder UI data.
6. **Hardening** — property/fuzz tests for graph JSON and proof JSON parsers,
   malicious WASM corpus, signed release artifacts.
7. **Frontend UX** — finish WIT ABI/Archive/Safety report panels from the spec.

## Working Agreements

- Keep `cargo fmt`, `cargo clippy -D warnings` and `cargo test` green.
- Any compiler/hash change must update `tests/golden/` intentionally via
  `CANVAS_UPDATE_GOLDEN=1 cargo test --test artifact_golden_tests` and be
  reviewed in the diff.
- Never record mock deployments as receipts; never store private keys in graphs
  or project files; require `--trusted-signers` for release deploys.
- Text files are LF via `.gitattributes`; artifact hashes depend on it.
