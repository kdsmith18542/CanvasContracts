# Node Types

Canvas Contracts ships **39 built-in node types** across 8 categories. They are
grouped into 8 official packs under [`node-packs/`](../../node-packs); each
built-in node belongs to exactly one pack.

`BaaLS build` marks whether the node can be lowered to `baals-wasm-v1` today.
Nodes without a BaaLS host function still **validate**, **simulate**
(`canvas-contracts simulate --graph`) and appear in the editor palette, but
`compile` / `artifact build` refuses graphs that use them with a clear message.

ChronoNode fetch nodes use the configured ChronoNode client
(`[chrononode] api_url` / `CANVAS_CHRONONODE_URL`) and fail closed when no
client is configured; they never fabricate block or checkpoint data.
`VerifyChronoProof` verifies the `chrononode-proof-v1` leaf hash, Merkle path
and optional checkpoint signature locally, and requires `data` to match the
proof's block hash. `VerifyArchiveRange` verifies proofs covering every height
in `from_height..=to_height` (max 1000 blocks). Network/external Resurgence
nodes (`CheckTokenAge`, `CheckTokenActivityWindow`, `CheckLiquidityDormancy`,
`CheckGovernanceDormancy`) are input-driven: missing inputs or invalid ranges
error instead of returning fabricated defaults. The local Resurgence nodes keep
their documented defaults so GraphExecutor and CoreIR lowering stay in
lockstep (`CalculateDormancyScore`: 80/70/60 with fixed 4/3/3 weights;
`NormalizeDeadCoinRisk`: `raw_score` default 50; `EmitDormancyOracleResult`:
default token `0x0` with an empty `DormancyOracleResult` payload).

Byte-typed values (`VerifySignature` inputs, `DecodeProof` string outputs) are
passed as `(ptr << 32) | len` descriptors into linear memory; string/hex
properties become static data segments. `DecodeProof` is folded at compile
time from its constant `proof_json` property today — runtime proof JSON
decoding needs a BaaLS host function and is refused at build time.

## `@canvas/core` (10)

| Node | Category | Gas | BaaLS build | Description |
|------|----------|-----|-------------|-------------|
| `Start` | Control Flow | 0 | ✅ | Entry point |
| `End` | Control Flow | 0 | ✅ | Exit point |
| `If` | Logic | 10 | ✅ | Conditional branch |
| `And` | Logic | 5 | ✅ | Boolean AND |
| `Or` | Logic | 5 | ✅ | Boolean OR |
| `Not` | Logic | 3 | ✅ | Boolean NOT |
| `Add` | Arithmetic | 3 | ✅ | Integer addition |
| `Subtract` | Arithmetic | 3 | ✅ | Integer subtraction |
| `Multiply` | Arithmetic | 5 | ✅ | Integer multiplication |
| `Divide` | Arithmetic | 5 | ✅ | Integer division (errors on divide-by-zero) |

## `@canvas/baals-storage` (2)

| Node | Category | Gas | BaaLS build | Security | Description |
|------|----------|-----|-------------|----------|-------------|
| `ReadStorage` | State | 100 | ✅ | read-only | Reads a key from contract storage (`env.baals_storage_read`) |
| `WriteStorage` | State | 200 | ✅ | state-changing, auth guard recommended | Writes a key/value (`env.baals_storage_write`) |

## `@canvas/crypto-ed25519` (2)

| Node | Category | Gas | BaaLS build | Description |
|------|----------|-----|-------------|-------------|
| `VerifySignature` | Crypto | 100 | ✅ | Ed25519 signature verification (`env.baals_verify_signature`; `message` is UTF-8, `signature`/`public_key` are hex, or wire byte outputs) |
| `HashSha256` | BaaLS Runtime | 100 | ✅ | SHA-256 hash (`env.baals_hash_sha256`) |

## `@canvas/baals-runtime` (9)

| Node | Category | Gas | BaaLS build | Security | Description |
|------|----------|-----|-------------|----------|-------------|
| `GetSender` | BaaLS Runtime | 10 | ✅ | read-only | Caller address |
| `GetContractId` | BaaLS Runtime | 10 | ✅ | read-only | Current contract id |
| `GetBlockTimestamp` | BaaLS Runtime | 10 | ✅ | read-only | Block timestamp |
| `GetBlockHeight` | BaaLS Runtime | 10 | ✅ | read-only | Block index/height |
| `EmitEvent` | BaaLS Runtime | 50 | ✅ | read-only | Emit a named event |
| `Revert` | BaaLS Runtime | 10 | ✅ | read-only | Abort execution with reason |
| `CallContract` | BaaLS Runtime | 500 | ❌ (simulate only) | state-changing, auth guard recommended | Cross-contract call |
| `ReadCallResult` | BaaLS Runtime | 10 | ❌ (simulate only) | read-only | Extract a field from a call result |
| `TransferValue` | BaaLS Runtime | 150 | ✅ (`env.baals_transfer_value` to a 64-hex wallet key; fails closed in local simulation) | state-changing, auth guard recommended | Transfer value to recipient |

## `@canvas/proof-json` (1)

| Node | Category | Gas | BaaLS build | Description |
|------|----------|-----|-------------|-------------|
| `DecodeProof` | Crypto | 50 | ✅ (constant `proof_json`) | Parses a `DormancyProof` JSON payload; `proof_json` must be a constant property (folded at compile time), dynamic proof JSON is refused |

## `@canvas/chrononode` (7)

| Node | Category | Gas | BaaLS build | Description |
|------|----------|-----|-------------|-------------|
| `FetchChronoBlock` | ChronoNode | 500 | ❌ (simulate only) | Fetch a ChronoNode block by `chain_id`/`height` through the configured ChronoNode client |
| `FetchCheckpoint` | ChronoNode | 300 | ❌ (simulate only) | Fetch a checkpoint by `checkpoint_id` or a chain checkpoint anchor by height |
| `VerifyChronoProof` | ChronoNode | 500 | ❌ (simulate only) | Verify a ChronoNode block proof locally and check `data` equals its block hash |
| `ExtractChronoEvent` | ChronoNode | 100 | ❌ (simulate only) | Filter an events array/object (`events`) by `event_type` |
| `ExtractTxBySender` | ChronoNode | 200 | ❌ (simulate only) | Filter a transactions array/object (`transactions`) by sender/from |
| `ExtractTxByRecipient` | ChronoNode | 200 | ❌ (simulate only) | Filter a transactions array/object (`transactions`) by recipient/to |
| `VerifyArchiveRange` | ChronoNode | 500 | ❌ (simulate only) | Verify contiguous ChronoNode block proofs for a chain/range |

## `@canvas/resurgence-dormancy` (7)

| Node | Category | Gas | BaaLS build | Description |
|------|----------|-----|-------------|-------------|
| `CheckTokenAge` | Resurgence | 50 | ❌ (simulate only) | `current_block - last_activity_block` (requires both inputs) |
| `CheckTokenActivityWindow` | Resurgence | 100 | ❌ (simulate only) | Whether `last_activity_block` falls inside `[window_start, window_end]` |
| `CheckLiquidityDormancy` | Resurgence | 100 | ❌ (simulate only) | Compare `liquidity` to `liquidity_threshold`; score is the deficit percentage |
| `CalculateDormancyScore` | Resurgence | 50 | ✅ | Weighted dormancy score `(age*4 + liquidity*3 + governance*3)/10` with defaults 80/70/60 (checked `u128` lowering) |
| `NormalizeDeadCoinRisk` | Resurgence | 30 | ✅ (constant `raw_score`) | Normalize risk score; `raw_score` must be a constant property or default 50 (folded at compile time), connected/dynamic input is refused |
| `GenerateDormancyProof` | Resurgence | 200 | ❌ (simulate only) | Build canonical `resurgence.dormancy_oracle.v1` manifest and SHA-256 evidence hash (defaults token `0x0`, score 50, empty evidence) |
| `EmitDormancyOracleResult` | Resurgence | 30 | ✅ | Emit standardized `DormancyOracleResult` event (empty payload); `token` output mirrors `token_address` (default `0x0`) |

## `@canvas/governance` (1)

| Node | Category | Gas | BaaLS build | Description |
|------|----------|-----|-------------|-------------|
| `CheckGovernanceDormancy` | Resurgence | 100 | ❌ (simulate only) | Elapsed blocks since `last_governance_block` vs `activity_window` (requires `current_block`) |

## Gas & Security Metadata

Gas values are the compiler's estimates (`NodeDefinition.compiler_hint.gas_cost`)
and are enforced by the node-pack registry. Security metadata (`read_only`,
`requires_auth_guard`, host imports) is declared per node in the official pack
manifests; `canvas-contracts nodepack list --json` prints it. The registry
rejects any pack whose node type, category or gas cost disagrees with the
compiler.
