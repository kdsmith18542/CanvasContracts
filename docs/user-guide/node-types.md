# Node Types

Canvas Contracts ships **39 built-in node types** across 8 categories. They are
grouped into 8 official packs under [`node-packs/`](../../node-packs); each
built-in node belongs to exactly one pack.

`BaaLS build` marks whether the node can be lowered to `baals-wasm-v1` today.
Nodes without a BaaLS host function still **validate**, **simulate**
(`canvas-contracts simulate --graph`) and appear in the editor palette, but
`compile` / `artifact build` refuses graphs that use them with a clear message.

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
| `VerifySignature` | Crypto | 100 | ❌ (simulate only) | Ed25519 signature verification (pending byte-array compiler support) |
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
| `TransferValue` | BaaLS Runtime | 150 | ❌ (simulate only; fails closed locally) | state-changing, auth guard recommended | Transfer value to recipient |

## `@canvas/proof-json` (1)

| Node | Category | Gas | BaaLS build | Description |
|------|----------|-----|-------------|-------------|
| `DecodeProof` | Crypto | 50 | ❌ (simulate only) | Parses a `DormancyProof` JSON payload |

## `@canvas/chrononode` (7)

| Node | Category | Gas | BaaLS build | Description |
|------|----------|-----|-------------|-------------|
| `FetchChronoBlock` | ChronoNode | 500 | ❌ (simulate only) | Fetch a ChronoBlock by height/chain |
| `FetchCheckpoint` | ChronoNode | 300 | ❌ (simulate only) | Fetch a checkpoint for a block range |
| `VerifyChronoProof` | ChronoNode | 500 | ❌ (simulate only) | Verify a ChronoNode Merkle proof |
| `ExtractChronoEvent` | ChronoNode | 100 | ❌ (simulate only) | Extract an event from a ChronoBlock |
| `ExtractTxBySender` | ChronoNode | 200 | ❌ (simulate only) | Filter transactions by sender |
| `ExtractTxByRecipient` | ChronoNode | 200 | ❌ (simulate only) | Filter transactions by recipient |
| `VerifyArchiveRange` | ChronoNode | 500 | ❌ (simulate only) | Verify an archived block range |

## `@canvas/resurgence-dormancy` (7)

| Node | Category | Gas | BaaLS build | Description |
|------|----------|-----|-------------|-------------|
| `CheckTokenAge` | Resurgence | 50 | ❌ (simulate only) | Time since last token activity |
| `CheckTokenActivityWindow` | Resurgence | 100 | ❌ (simulate only) | Activity inside a time window |
| `CheckLiquidityDormancy` | Resurgence | 100 | ❌ (simulate only) | Pool liquidity dormancy |
| `CalculateDormancyScore` | Resurgence | 50 | ❌ (simulate only) | Weighted dormancy score |
| `NormalizeDeadCoinRisk` | Resurgence | 30 | ❌ (simulate only) | Normalize risk score |
| `GenerateDormancyProof` | Resurgence | 200 | ❌ (simulate only) | Assemble evidence manifest and hash |
| `EmitDormancyOracleResult` | Resurgence | 30 | ❌ (simulate only) | Emit standardized oracle result |

## `@canvas/governance` (1)

| Node | Category | Gas | BaaLS build | Description |
|------|----------|-----|-------------|-------------|
| `CheckGovernanceDormancy` | Resurgence | 100 | ❌ (simulate only) | Governance activity dormancy |

## Gas & Security Metadata

Gas values are the compiler's estimates (`NodeDefinition.compiler_hint.gas_cost`)
and are enforced by the node-pack registry. Security metadata (`read_only`,
`requires_auth_guard`, host imports) is declared per node in the official pack
manifests; `canvas-contracts nodepack list --json` prints it. The registry
rejects any pack whose node type, category or gas cost disagrees with the
compiler.
