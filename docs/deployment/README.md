# Deployment Guide

This guide covers deploying Canvas Contracts artifacts to BaaLS and archiving
them with ChronoNode. It reflects the current CLI and library; for capability
status see [plan.md](../../plan.md).

> The CLI exposes `deployment plan` (local compile-backed plan, no receipt),
> `deployment rollout ...` (persistent staged blue/green and canary deployments
> with real BaaLS receipts) and `monitor profile` (measured
> compile timing/memory/CPU/gas). The desktop **Monitor** panel shows those
> local plan/profile results plus BaaLS contract-state refreshes and a
> **Staged Rollouts** section for blue/green and canary slots; the Tauri
> command surface and TypeScript service expose the same manager.
> The older `BlueGreenDeploymentManager`/`CanaryDeploymentManager` remain
> in-memory library abstractions; there are no generic cloud/IaC rollout,
> `scale`, `metrics`, `logs` or `health` CLI commands.

## Supported Flow

```text
Graph JSON
  -> artifact build          # hash everything, write node-pack.lock + safety report
  -> artifact keygen         # Ed25519 + ML-DSA-65 signing identity + signer.json
  -> artifact sign           # hybrid signature over the manifest build payload
  -> artifact verify         # with --trusted-signers
  -> deploy --manifest ...   # BaaLS HTTP API, updates deployment receipt
  -> archive submit          # ChronoNode POST /v1/artifacts, updates archive fields
```

All commands are documented in the [CLI reference](../reference/cli.md).

## 1. Build a Verifiable Artifact

```bash
canvas-contracts artifact build \
  --input tests/fixtures/storage_rw.json \
  --out dist/contracts/StorageRW
```

Outputs: `graph.json`, `graph.canonical.json`, `node-pack.lock`,
`contract.wasm`, `abi.json`, `safety-report.json`, `canvas.contract.json` and
`wit/*.wit`.

`artifact build` validates the graph, compiles for `baals-wasm-v1`, validates
WASM against the runtime profile, resolves the graph's official node packs into
`node-pack.lock`, and records `source.node_pack_lock_hash` in the manifest.

## 2. Sign the Manifest

```bash
canvas-contracts artifact keygen --name release --out-dir keys
canvas-contracts artifact sign \
  --manifest dist/contracts/StorageRW/canvas.contract.json \
  --key-file keys/ed25519.key --pq-key-file keys/ml-dsa-65.key
canvas-contracts artifact verify \
  --manifest dist/contracts/StorageRW/canvas.contract.json \
  --trusted-signers keys/signer.json
```

Signatures are hybrid Ed25519 + ML-DSA-65 over the manifest minus `signatures`,
`deployment` and `archive`, so deploy/archive receipts do not invalidate them.
`artifact sign` also writes `safety-report.sig.json`, a hybrid signature over
the canonical `safety-report.json` bound to the manifest's graph/WASM/WIT/ABI/
node-pack hashes, target and compiler version. With `--trusted-signers`,
verification requires both the manifest and the safety report to be signed by a
listed signer. Without it, verification reports whether signatures are trusted
but does not pin a signer. `--classical-only` signatures never satisfy a trust
policy. Keys are hex seed files (mode 600 on Unix); never commit them.

Outbound HTTPS (BaaLS, ChronoNode, marketplace/monitoring clients) uses rustls
with the aws-lc-rs provider, which prefers TLS 1.3 hybrid post-quantum key
exchange (`X25519MLKEM768`).

## 3. Deploy to BaaLS

```bash
canvas-contracts deploy \
  --manifest dist/contracts/StorageRW/canvas.contract.json \
  --key deployer.key --trusted-signers keys/signer.json
```

- `--manifest` verifies the bundle (hashes, node-pack lock, WIT, WASM profile,
  signatures/trust) before deploying. `--contract` is the legacy bare-WASM path
  with no hash or signature checks.
- The deploy target is `baals.node_url` (default `http://localhost:18080`; can
  be overridden with `CANVAS_BAALS_NODE_URL`). Non-local URLs must use HTTPS.
- Live deploys obtain a JWT from `POST /api/v1/auth/token` (signed challenge
  with the key), then call `POST /api/v1/contracts/deploy`. The node returns
  `contract_id`, which is written to `deployment.contract_id` in the manifest.
- The in-memory mock is used only when `baals.node_url = "mock"` or
  `development.mock_baals = true`; mock IDs are never written as receipts.

See [Ecosystem Endpoints & Live Testnet](../reference/ecosystem-endpoints.md)
for canonical URLs (`https://baals.resurge.cc`, local `127.0.0.1:18080`).

The desktop **Monitor** panel calls the Tauri `deployment_plan` and
`monitor_compile_profile` commands for the current graph, showing the local
`canvas.deployment-plan.v1` result (not a receipt) and measured compile
profile; it also refreshes deployed contract state via
`monitor_contract_state`. Results from the explicit in-memory mock client are
labelled `MOCK` and never presented as real node state.

### Staged BaaLS rollouts (CLI, Tauri and library)

`canvas_contracts::deployment::{RolloutManager, BaalsRolloutBackend}` supports
staged blue/green (`blue`/`green`) and canary (`stable`/`canary`) rollouts over
a real `BaalsClient`. `deploy_slot` compiles the graph through
`Compiler::compile_with_coreir` (the same CoreIR-first backend selection as CLI
`compile`: lowerable graphs use the CoreIR WASM back end with no silent legacy
fallback on a back-end refusal; non-lowerable graphs fall back to legacy),
calls the backend's
deployment path (`POST /api/v1/contracts/deploy` for HTTP BaaLS), and records a
`canvas.rollout-receipt.v1` receipt with the actual contract id, transaction
hash/block height when reported, gas, WASM hash and size, plus
`compiler_backend` and the canonical `core_ir_hash` when the CoreIR back end
was used. Older receipts without compiler metadata remain valid. Failed deployments
record nothing, and the in-memory mock client is refused before a receipt can
be created. `activate_slot`/`rollback` switch the active slot pointer; canary
`update_canary_split` validates and records orchestration metadata, while
weighted routing must be enforced by the caller because BaaLS has no traffic
router. The older `BlueGreenDeploymentManager`/`CanaryDeploymentManager` remain
in-memory abstractions; generic cloud/IaC apply backends are not implemented.

The CLI persists this orchestration state in a JSON file (default
`rollout-state.json`, schema `canvas.rollout-state.v1`). Rollouts and receipts
survive separate CLI invocations; each command validates the file before use
and saves only after a successful action. The state contains no deploy private
key. Failed deployments leave the file unchanged, and an explicit mock BaaLS
client is refused for rollout deployment so mock results never become saved
receipts. Mutating CLI commands hold an exclusive OS advisory lock on the
adjacent `<state>.lock` file across load, compilation/deployment and save, so
concurrent invocations cannot clobber each other's receipts; read-only commands
see the last complete file. The lock is released when the process exits or the
guard drops.

```bash
canvas-contracts deployment rollout create --id release --name "Release" \
  --mode blue-green --replicas 2 --min-replicas 1 --max-replicas 4 \
  --state rollout-state.json
canvas-contracts deployment rollout deploy --id release --slot blue \
  --input tests/fixtures/simple_arithmetic.json \
  --key-env CANVAS_PRIVATE_KEY --state rollout-state.json --json
canvas-contracts deployment rollout deploy --id release --slot green \
  --input tests/fixtures/multi_arithmetic.json \
  --key-env CANVAS_PRIVATE_KEY --state rollout-state.json
canvas-contracts deployment rollout list --state rollout-state.json
canvas-contracts deployment rollout activate --id release --slot green \
  --state rollout-state.json
canvas-contracts deployment rollout rollback --id release --state rollout-state.json
```

Canary rollouts use `stable`/`canary` slots and add:

```bash
canvas-contracts deployment rollout create --id canary --name "Canary" \
  --mode canary --state rollout-state.json
canvas-contracts deployment rollout deploy --id canary --slot stable \
  --input tests/fixtures/simple_arithmetic.json --key-env CANVAS_PRIVATE_KEY \
  --state rollout-state.json
canvas-contracts deployment rollout deploy --id canary --slot canary \
  --input tests/fixtures/multi_arithmetic.json --key-env CANVAS_PRIVATE_KEY \
  --state rollout-state.json
canvas-contracts deployment rollout split --id canary --stable 80 --canary 20 \
  --state rollout-state.json
```

`activate`, `rollback` and `split` only update orchestration metadata (active
slot and canary split); BaaLS does not have a weighted router, so the caller's
routing layer must enforce the recorded split. See the
[CLI reference](../reference/cli.md#deployment-rollout) for every option and
output shape.

Tauri exposes the same in-memory manager for the desktop session through
`list_rollouts`, `get_rollout`, `create_rollout`, `deploy_rollout_slot`,
`activate_rollout_slot`, `rollback_rollout` and `update_rollout_split`;
`frontend/src/services/tauriService.ts` contains typed wrappers
(`listRollouts`, `getRollout`, `createRollout`, `deployRolloutSlot`,
`activateRolloutSlot`, `rollbackRollout`, `updateRolloutSplit`). The deploy
wrapper passes the private key directly to the command and does not put it in
rollout state. The desktop manager is session-local (not persisted to disk).
The Monitor panel's `RolloutPanel.tsx` lets the user create a rollout with the
current replica bounds, deploy the current graph to either valid slot (the
private key is requested with a prompt per deployment), activate a deployed
slot, roll back, and record canary split metadata. It lists backend receipts
and explicitly labels a mock backend, whose deployment buttons are disabled.

## 4. Archive with ChronoNode

```bash
# create a bundle archive from your dist/contracts/StorageRW directory in your
# packaging tool of choice, then submit it:
canvas-contracts archive submit \
  --bundle StorageRW.canvasbundle.tar.zst \
  --chrononode-url https://chrono.resurge.cc \
  --manifest dist/contracts/StorageRW/canvas.contract.json
```

`archive submit` POSTs raw bytes to `{chrononode-url}/v1/artifacts`, validates
the returned `sha256:<hex>` content hash and writes `storage_pointer`,
`checkpoint_id` and checkpoint fields into the manifest's `archive` section.
`archive verify --content-hash <hash>` validates hash format.

> **ChronoNode API key:** ChronoNode protects mutating endpoints (including
> `POST /v1/artifacts`) with `X-API-Key` when `CHRONONODE_API_KEY` is set on the
> server; unset returns 503, wrong key 401. Export the same `CHRONONODE_API_KEY`
> before running `archive submit` and Canvas Contracts sends it as `X-API-Key`
> (no header is sent when the variable is unset).

## Environments

- **Local:** run `baalsd` on `127.0.0.1:18080` (health `GET /health` or
  `/api/v1/health`); optionally run ChronoNode's docker compose stack. Keep
  `baals.node_url = "http://localhost:18080"` or `"mock"` for offline UI tests.
- **Live testnet:** Resurgence Protocol's Arbitrum Sepolia testnet is live at
  `https://resurge.cc`; its BaaLS API is `https://baals.resurge.cc` and
  ChronoNode API is `https://chrono.resurge.cc` (aliases under `baals.network`
  remain). The live Resurgence hub still runs v1 while zk v2 is in-tree. See
  [Ecosystem Endpoints & Live Testnet](../reference/ecosystem-endpoints.md).
- **Mainnet / production:** no production deployment target is currently
  declared. Require a signed manifest with `--trusted-signers`, a reviewed
  `safety-report.json`, and a dedicated deployer key.

## Release Checklist

- [ ] `cargo fmt --all -- --check`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test`
- [ ] `cd frontend && npm run build`
- [ ] `artifact build`, `artifact sign`, `artifact verify --trusted-signers`
- [ ] Deploy from `--manifest`, never commit key files
- [ ] Keep the signed manifest + `node-pack.lock` + WIT files for audit
