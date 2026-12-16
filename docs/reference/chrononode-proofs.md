# ChronoNode proofs and dormancy evidence

Canvas Contracts' ChronoNode integration has two parts: the HTTP adapter in
[`src/adapter/mod.rs`](../../src/adapter/mod.rs) and the offline verification
types in [`src/proof.rs`](../../src/proof.rs). Together they cover block
history, Merkle proofs, operator-signed dormancy proofs, and the SP1 public
values expected by Resurgence.

## HTTP adapter coverage

`ChronoNodeClient` / `HttpChronoNodeClient` cover the current ChronoNode API:

| Canvas method | ChronoNode endpoint |
|---|---|
| `list_chains(page, per_page)` | `GET /v1/chains` |
| `get_block(chain, height)` | `GET /v1/chains/{chain}/blocks/{height}` |
| `get_block_by_hash(chain, hash)` | `GET /v1/chains/{chain}/blocks/hash/{hash}` |
| `get_block_range(chain, from, to)` | `GET /v1/chains/{chain}/blocks?from=&to=` |
| `get_proof(chain, height)` + `verify_proof(proof)` | `GET /v1/chains/{chain}/proofs/block/{height}`, `POST /v1/proofs/verify` (body `{ "proof_json": <proof> }`) |
| `get_checkpoint(id)` / `get_checkpoint_anchor(chain, height)` | `GET /v1/checkpoints/{id}`, `GET /v1/chains/{chain}/checkpoints/{height}/anchor` |
| `get_tx_by_sender` / `get_tx_by_recipient` / `get_events` | `GET /v1/chains/{chain}/txs/...`, `GET /v1/chains/{chain}/events/{type}` |
| `get_address_last_seen` / `get_address_dormancy` / `get_address_evidence` | `GET /v1/chains/{chain}/addresses/{address}/...` |
| `list_attestations(chain)` / `submit_attestation(...)` | `GET /v1/attestations?chain_id=`, `POST /v1/attestations/submit` |
| `get_dormancy_proof(...)` | `GET /v1/chains/{chain}/addresses/{address}/dormancy/proof` (protected; `X-API-Key`) |
| `get_sp1_proof(...)` / `verify_sp1_proof(...)` | `GET /v1/proofs/{address}/sp1`, `POST /v1/proofs/verify/sp1` |

Path segments and query values are URL-encoded with `reqwest::Url`.
`get_proof`, `get_dormancy_proof` and `get_sp1_proof` unwrap ChronoNode's
`{ "proof": ... }` response envelope so callers (and `/v1/proofs/verify`) get
the proof object directly. Protected methods accept an explicit API key and
send it as `X-API-Key` when non-empty.

## Block proofs (`ChronoBlockProof`)

`chrononode-proof-v1` proofs are verified locally without a network call:

1. Recompute the leaf hash with the exact ChronoNode domain/encoding:
   `u16 BE len("chrononode:v1:block") || tag || u16 BE len(chain_id) ||
   chain_id || u64 BE height || block_hash bytes || u16 BE len(backend) ||
   backend || u16 BE len(pointer) || pointer`, hashed with SHA-256.
2. Fold each sibling (`left`: `SHA-256(hash || current)`; `right`:
   `SHA-256(current || hash)`); unknown positions fail closed.
3. Require the resulting 32-byte root to equal `checkpoint.root`.
4. If both `checkpoint.signer_pubkey` and `checkpoint.signature` are present,
   verify the ed25519 signature over the 32-byte root; a signature without a
   key (or vice versa) fails closed. Both absent is the unsigned-local-checkpoint
   case that ChronoNode's verifier also accepts.

`VerifyChronoProof` uses this verifier and additionally requires the `data`
input (hex/bytes/object with `block_hash`/`hash`) to equal the proof's block
hash. `VerifyArchiveRange` requires valid proofs for every height in
`from_height..=to_height` (contiguous, same chain, at most 1000 blocks).

## Dormancy proofs (`ChronoDormancyProof`)

The full ChronoNode `DormancyProof` document is parsed (including v1/v2/SP1
fields). The signed operator message is:

```text
<version>:<chain_id>:<address>:<u64 BE dormant_since_block>:<u64 BE current_block>:<u64 BE threshold_blocks>
```

`ChronoDormancyProof::verify_operator_signature()` verifies that message with
the embedded `signer_pubkey`/`signature` (ed25519; false when unsigned or
malformed). `meets_dormancy_threshold()` checks
`current_block >= dormant_since_block` and
`current_block - dormant_since_block >= threshold_blocks`. Note that the
DormancyOracle graph fixture still exercises the legacy `VerifySignature` path
over `address`; new integrations should verify the full canonical proof in the
library or via a future BaaLS host function.

## SP1 public values

`encode_dormancy_public_values` (v1) and
`encode_dormancy_public_values_v2` (v2) ABI-encode exactly the bytes expected
by Resurgence's `SP1DormancyVerifier.expectedPublicValues` /
`SP1DormancyVerifierV2.expectedPublicValuesV2`:

- v1: `abi.encode(bytes32 chainId, string walletAddress, uint64 dormantSinceBlock, uint64 currentBlock, uint64 thresholdBlocks, address recipient)`
- v2 adds `bytes32 tipHash, bytes32 activityRoot, uint64 lastActivity, uint64 firstSeen`

`chain_id_bytes32` and `parse_evm_address` validate their inputs (ASCII chain
id up to 32 bytes; `0x`-prefixed non-zero 20-byte recipient). Tests pin the
ChronoNode/Resurgence golden vectors in `tests/chrono_proof_tests.rs`.
For actual SP1 verification, `verify_sp1_proof` calls ChronoNode's protected
`/v1/proofs/verify/sp1` endpoint; Canvas Contracts does not embed the SP1
verifier/ELF.

## Graph simulation and live checks

- `FetchChronoBlock` and `FetchCheckpoint` require a configured ChronoNode
  client. `GraphExecutor::with_chrononode_client` attaches one; CLI
  `simulate --graph` attaches `[chrononode] api_url` / `CANVAS_CHRONONODE_URL`
  when it is a non-mock URL. Without a client they fail closed.
- Network/external Resurgence nodes (`CheckTokenAge`,
  `CheckTokenActivityWindow`, `CheckLiquidityDormancy`,
  `CheckGovernanceDormancy`) are deterministic and input-driven; missing
  inputs or invalid windows/ranges return errors instead of fabricated scores.
  The local Resurgence nodes keep their documented defaults matching CoreIR
  lowering (`CalculateDormancyScore` 80/70/60 with fixed 4/3/3 weights;
  `NormalizeDeadCoinRisk` default 50; `EmitDormancyOracleResult` default token
  `0x0` with empty event payload). `GenerateDormancyProof` builds the canonical
  manifest with defaults (`0x0`, 50, empty evidence) when inputs are absent.
- `tests/chrononode_integration.rs` is ignored by default and runs against a
  live ChronoNode when `CANVAS_CHRONONODE_URL` is set (chain discovery, block
  by height/hash/range, proof envelope unwrap + verify round-trip, tx/event and
  address queries).
