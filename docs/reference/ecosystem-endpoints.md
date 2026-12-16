# Ecosystem Endpoints & Live Testnet

Canonical hosts for the BaaLS / ChronoNode / Resurgence / Canvas Contracts
ecosystem. Sibling repositories keep the authoritative deployment records:

- Resurgence: [`docs/testnet.md`](https://github.com/kdsmith18542/Resurgence-Protocol/blob/main/docs/testnet.md)
  and [`docs/dns.md`](https://github.com/kdsmith18542/Resurgence-Protocol/blob/main/docs/dns.md)
- BaaLS: [`README.md`](https://github.com/kdsmith18542/BaaLS/blob/master/README.md) and
  [`docs/ZK_CHECKPOINT_FEED.md`](https://github.com/kdsmith18542/BaaLS/blob/master/docs/ZK_CHECKPOINT_FEED.md)
- ChronoNode: [`README.md`](https://github.com/kdsmith18542/chrononode/blob/master/README.md)

## Live testnet (Arbitrum Sepolia)

`resurge.cc` is the live testnet frontend for Resurgence Protocol. It is a
pre-audit/testnet deployment — do not treat it as mainnet.

| Service | Canonical URL | Notes |
|---------|---------------|-------|
| Resurgence frontend | `https://resurge.cc` | Live Arbitrum Sepolia hub; live hub still runs v1 while zk v2 contracts/guest are in-tree |
| Resurgence subgraph | `https://subgraph.resurge.cc/subgraphs/name/resurgence-protocol` | Graph Node indexing the testnet hub |
| BaaLS API | `https://baals.resurge.cc` | Proxied to loopback-only `baalsd` |
| ChronoNode API | `https://chrono.resurge.cc` | Proxied to loopback-only `chrononode-api` |

Legacy aliases remain live so older builds do not break:
`resurge.baals.network`, `subgraph.baals.network`, `chrono.baals.network`
(redirect/alias to the canonical hosts). Use the `resurge.cc` hosts in new docs
and tooling.

### Authentication/API notes

- **BaaLS:** short-lived JWT from `POST /api/v1/auth/token` (or `/auth/token`);
  canonical API routes are under `/api/v1/*`. Default local node/API port is
  **18080**; WebSocket defaults to **8081**.
- **ChronoNode:** mutating endpoints (including `POST /v1/artifacts`, used by
  `canvas-contracts archive submit`) and `GET .../dormancy/proof` require
  `X-API-Key` when `CHRONONODE_API_KEY` is configured: unset on server → 503,
  wrong key → 401. `GET /v1/chains`, block/proof/checkpoint reads, `POST
  /v1/proofs/verify` and artifact reads are read paths per its API docs.
  `canvas-contracts archive submit` reads `CHRONONODE_API_KEY` and sends it as
  `X-API-Key` when set — see
  [Deployment](../deployment/README.md#4-archive-with-chrononode). The Rust
  `ChronoNodeClient` adapter posts `POST /v1/proofs/verify` with
  `{ "proof_json": <proof> }` (matching ChronoNode's `VerifyRequest`) and also
  exposes checkpoints, address last-seen/dormancy/evidence, attestations and
  API-key-protected dormancy proofs.
- **BaaLS zk v2:** `POST /api/v1/oracle/checkpoint` is loopback-only and signs
  ChronoNode activity-index roots for v2 proofs; checkpoints are persisted and
  consumed by ChronoNode/Resurgence. Canvas Contracts does not call this
  endpoint directly.
- **Canvas Contracts ChronoNode adapter:** `ChronoNodeClient` covers the
  current API: `GET /v1/chains`, block by height/hash/range, block proof +
  `POST /v1/proofs/verify`, checkpoints and checkpoint anchors, tx/event
  queries, address last-seen/dormancy/evidence, `GET /v1/attestations`,
  `POST /v1/attestations/submit`, protected dormancy proof and SP1 proof
  routes (`GET /v1/proofs/{address}/sp1`, `POST /v1/proofs/verify/sp1`).
  Proof, dormancy and SP1 responses are unwrapped from `{"proof": ...}`.
  Local proof verification and DormancyProof/SP1 public-value checks live in
  `src/proof.rs`; see [ChronoNode proofs and dormancy evidence](chrononode-proofs.md).

## Local defaults

| Component | Local default |
|-----------|---------------|
| BaaLS node/API | `http://127.0.0.1:18080` (health `/health` or `/api/v1/health`) |
| BaaLS WebSocket | `ws://127.0.0.1:8081` |
| ChronoNode API (docker compose / README) | `http://localhost:8080` |
| ChronoNode on shared testnet VPS | `127.0.0.1:18100` behind `chrono.resurge.cc` |
| ChronoNode API key env var | `CHRONONODE_API_KEY` (sent as `X-API-Key` by `archive submit`) |
| Canvas Contracts config | `config.toml` `[baals] node_url = "http://localhost:18080"` |
| Canvas Contracts env override | `CANVAS_BAALS_NODE_URL` |
| Canvas Contracts ChronoNode config | `config.toml` `[chrononode] api_url = "https://chrono.resurge.cc"` (library client falls back to `baals.node_url`; `archive submit` requires the flag, env, or this key) |
| Canvas Contracts ChronoNode env override | `CANVAS_CHRONONODE_URL` (preferred over `[chrononode] api_url`; `archive submit` also accepts `--chrononode-url` first) |
| Mock BaaLS (explicit only) | `baals.node_url = "mock"` or `development.mock_baals = true` |
| Mock ChronoNode (explicit only) | `chrononode.api_url = "mock"` / `CANVAS_CHRONONODE_URL=mock` (or legacy `baals.node_url = "mock"`) |

## Canvas Contracts examples

```bash
# deploy a verified artifact to the canonical live testnet BaaLS API
canvas-contracts deploy --manifest dist/contracts/StorageRW/canvas.contract.json \
  --key deployer.key --trusted-signers keys/signer.json
# (set [baals] node_url = "https://baals.resurge.cc" or CANVAS_BAALS_NODE_URL)

# archive a bundle with the canonical live ChronoNode API (explicit flag)
canvas-contracts archive submit --bundle StorageRW.canvasbundle.tar.zst \
  --chrononode-url https://chrono.resurge.cc \
  --manifest dist/contracts/StorageRW/canvas.contract.json

# point both the library ChronoNode client and archive submit at the live testnet
export CANVAS_CHRONONODE_URL=https://chrono.resurge.cc
canvas-contracts archive submit --bundle StorageRW.canvasbundle.tar.zst \
  --manifest dist/contracts/StorageRW/canvas.contract.json
```

## Verification

```bash
curl -sI https://resurge.cc | head -1
curl -s https://chrono.resurge.cc/v1/chains | head -c 300
curl -s https://baals.resurge.cc/health
openssl s_client -connect resurge.cc:443 -tls1_3 -groups X25519MLKEM768 </dev/null 2>&1 | grep -Ei 'negotiated|temp key|error'
```
