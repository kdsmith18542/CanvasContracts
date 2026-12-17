# CLI Command Reference

Canvas Contracts CLI for building, validating, simulating, and deploying visual smart contracts.

## Global Options

```
canvas-contracts [OPTIONS] <COMMAND>
```

| Option | Description |
|--------|-------------|
| `-c, --config <FILE>` | Configuration file path [default: config.toml] |
| `-d, --debug` | Enable debug logging |
| `-l, --log-level <LEVEL>` | Log level [default: info] |

## Commands

### `validate`

Validate a visual graph JSON file.

```bash
canvas-contracts validate --input <FILE>
```

| Option | Description |
|--------|-------------|
| `-i, --input <FILE>` | Input graph JSON file |

**Example:**
```bash
canvas-contracts validate --input contract.json
canvas-contracts validate --input tests/fixtures/dormancy_oracle.json
```

### `compile`

Compile a visual graph JSON to WASM bytecode.

```bash
canvas-contracts compile --input <FILE> --output <FILE>
```

| Option | Description |
|--------|-------------|
| `-i, --input <FILE>` | Input graph JSON file |
| `-o, --output <FILE>` | Output WASM file |
| `-O, --optimize` | Enable optimization |

Graphs that lower to CoreIR (including `VerifySignature`/`DecodeProof` graphs
such as `DormancyOracle`) are compiled through the CoreIR WASM back end
(`contract.wasm` matches `artifact build` for the same graph); graphs outside
the current lowering subset (for example mixed-type storage maps) keep the
legacy graph → AST → WASM pipeline.

**Example:**
```bash
canvas-contracts compile --input contract.json --output out.wasm
```

### `simulate`

Simulate a contract — either from a compiled WASM file or directly from a graph JSON.

```bash
canvas-contracts simulate (--contract <FILE> | --graph <FILE>) [OPTIONS]
```

| Option | Description |
|--------|-------------|
| `-c, --contract <FILE>` | Contract WASM file |
| `--graph <FILE>` | Graph JSON file (compile + simulate in one step) |
| `-d, --input <FILE>` | Input data file (JSON) |
| `-g, --gas-limit <LIMIT>` | Gas limit [default: 1000000] |
| `--method <NAME>` | Handler/method to invoke using BaaLS dispatch (`method`, then `_method`, then `main`) [default: main] |
| `--arg <JSON>` | Handler argument, repeatable: a JSON string (text/address UTF-8 bytes), bool, non-negative integer (`u128` 16-byte LE), negative integer (`i128` 16-byte LE), or a typed object `{"type":"uint"\|"int"\|"bool"\|"text"\|"address"\|"bytes","value":...}` (uint/int accept decimal strings or numbers; bytes value/hex is hex) |
| `--storage <FILE>` | Seed contract storage from a JSON object mapping hex keys to hex values |
| `--json` | Print the result as JSON on stdout: `{ method, output, gas_used, events, storage }` where storage keys/values are hex |

The BaaLS entry point receives the encoded arguments as a bincode
`Vec<Vec<u8>>`; the encoding matches the CoreIR WASM handler parameter ABI
(16-byte little-endian `uint`/`int`, one-byte bool, raw UTF-8 text/address,
raw bytes). `--storage` accepts the `storage` object emitted by a previous
`--json` simulation, enabling multi-call flows such as typestate transitions.
`--method`, `--arg`, `--storage` and `--json` apply to `--contract` only.

`-i/--input` is delivered to the contract through `env.baals_get_input_data`
(a JSON string is passed as UTF-8 bytes; other JSON values are passed as
compact JSON; `null` or an absent file is empty; a contract can read it with
pointer/length capacity). For `--graph` simulation, when `[chrononode]
api_url` or `CANVAS_CHRONONODE_URL` is set to a non-mock endpoint, ChronoNode
fetch nodes use that client; without one `FetchChronoBlock`/`FetchCheckpoint`
fail closed instead of fabricating results.

**Examples:**
```bash
# Simulate using wasmtime
canvas-contracts simulate --contract contract.wasm

# Simulate directly from graph JSON
canvas-contracts simulate --graph tests/fixtures/simple_arithmetic.json

# With input data and gas limit
canvas-contracts simulate --contract contract.wasm -i input.json -g 500000

# Call a named handler with typed arguments and JSON output
canvas-contracts simulate --contract counter.wasm --method bump \
  --arg '{"type":"uint","value":"5"}' --arg '"alice"' --json > bump.json

# Feed the emitted storage into a second call
canvas-contracts simulate --contract counter.wasm --method peek \
  --arg '"alice"' --storage storage.json --json
```

### `deploy`

Deploy a contract to BaaLS.

```bash
canvas-contracts deploy (--manifest <FILE> | --contract <FILE>) --key <FILE> [OPTIONS]
```

| Option | Description |
|--------|-------------|
| `--manifest <FILE>` | Path to `canvas.contract.json` (preferred, verified before deploy) |
| `-c, --contract <FILE>` | Contract WASM file (legacy path, no hash or signature checks) |
| `-k, --key <FILE>` | Private key file (mode 600) |
| `-a, --args <JSON>` | Constructor arguments (JSON); when omitted the node does not call `init` |
| `--trusted-signers <FILE>` | Require a valid Ed25519 + ML-DSA-65 signature from a listed signer (also read from `CANVAS_TRUSTED_SIGNERS`) |

The deploy goes to `baals.node_url` (default `http://localhost:18080`, override
with `CANVAS_BAALS_NODE_URL`; live testnet: `https://baals.resurge.cc`). The in-memory mock is used only when
`baals.node_url = "mock"` or `development.mock_baals = true`; a mock deploy
says so and never writes a receipt into the manifest. Node errors (non-2xx
responses, a missing contract id) fail the command. A real deploy writes the
receipt into the manifest's `deployment` section: `network` is the node URL
the contract went to, plus `contract_id`, `transaction_hash` and
`block_height`. `CANVAS_*` environment variables override `config.toml` for
the run and are never written into it.

**Example:**
```bash
canvas-contracts deploy --manifest dist/contracts/StorageRW/canvas.contract.json --key deployer.key --trusted-signers keys/signer.json
canvas-contracts deploy --contract out.wasm --key deployer.key --args '{"name": "test"}'
```

### `artifact build`

Build a verifiable contract artifact bundle from a graph.

```bash
canvas-contracts artifact build --input <FILE> --out <DIR>
```

| Option | Description |
|--------|-------------|
| `-i, --input <FILE>` | Input graph JSON file |
| `-o, --out <DIR>` | Output directory for generated bundle files |

**Example:**
```bash
canvas-contracts artifact build --input tests/fixtures/storage_rw.json --out dist/contracts/StorageRW
```

The WASM targets the `baals-wasm-v1` profile: imports only the BaaLS node's
`env` host functions, exports `memory` and `main(args_ptr: i32, args_len: i32) -> i32`,
and writes `main`'s i64 result (8 bytes, little-endian) at offset 0. Legacy
graph → AST → WASM artifacts (graphs outside the CoreIR subset) store 8-byte
little-endian integer storage keys/values. CoreIR-lowered artifacts emitted by
the CoreIR WASM back end use keys `<map name> 0x00 <UTF-8 key>` and typed values
(16-byte little-endian u128, 1-byte bool, raw text/bytes).

`VerifySignature` lowers to CoreIR `ExprKind::VerifySignature` and, through the
CoreIR WASM back end, to `env.baals_verify_signature` (`pubkey_ptr,
pubkey_len, msg_ptr, msg_len, sig_ptr, sig_len` -> 1 only for a valid
signature). Constant `message`/`signature`/`public_key` values become typed
operands (`message` is UTF-8 text/bytes, `signature` and `public_key` are
hex-decoded bytes) and connected byte values (such as `DecodeProof.address`
as text) pass through; malformed signature/key bytes verify as `false`.
`DecodeProof` folds its constant `proof_json` property at compile time into
`chain_id`, `address` and `dormant_since_block` (typed `Const` binds when
lowering to CoreIR); a connected/dynamic `proof_json` is refused. Local
Resurgence nodes now lower without new host functions:
`CalculateDormancyScore` (checked arithmetic), constant/default
`NormalizeDeadCoinRisk` (compile-time score/label constants), and
`EmitDormancyOracleResult` (empty event plus `token` output). ChronoNode nodes,
network/external Resurgence nodes, connected/dynamic `raw_score` and dynamic
proof JSON still need BaaLS host functions or CoreIR value-producing branches
and are refused at build time; `simulate --graph` still runs them.
`DormancyOracle` now lowers end to end and builds through the CoreIR back end;
its golden hashes are covered by `tests/golden/dormancy_oracle/expected_hashes.json`.

Generated files include:
`graph.json`, `graph.canonical.json`, `node-pack.lock`, `contract.wasm`, `abi.json`, `safety-report.json`, `canvas.contract.json`, and `wit/*.wit`.

For graphs that lower to CoreIR v1, the bundle also includes `core.cbor`
(canonical CoreIR CBOR), emits `contract.wasm` through the CoreIR WASM back end,
and `safety-report.json` carries a deterministic `core_ir` section
(`status: "lowered"`, contract, handler, `core_ir_hash`, `cbor_size_bytes`,
migration notes plus the back-end note). The Lean `core_cli` checker is
required for these builds: it is located through `CANVAS_LEAN_CORE_CLI`, next
to the `canvas-contracts` executable (release archives ship `core_cli(.exe)`
there), or at `lean/.lake/build/bin/core_cli(.exe)`. The build runs it on
`core.cbor`, fails if it is missing, refuses, or cannot run, writes
`core-check.json` (`canvas.core-check.v1`, including `checker_sha256` for the
checker binary), and binds its canonical hash in
`manifest.validation.core_check_hash` (covered by the manifest signature).
Graphs CoreIR cannot express yet (for example `tests/fixtures/mixed_storage.json`,
whose one storage map mixes `u128` and `text` values) record
`core_ir.status: "not_lowerable"` with the lowering reason, emit no CoreIR
files, and keep the legacy graph → AST → WASM build. `core-check.json` is environment-dependent, so it is kept out of
the reproducible signed safety report and bound separately in the manifest.

`node-pack.lock` pins every official node pack (`@canvas/...`) that provides a
node type used by the graph: its version, canonical manifest hash and node
list. Its hash is recorded in the manifest as `source.node_pack_lock_hash` and
re-validated against the official registry by `artifact verify`.

### `artifact verify`

Verify manifest integrity by recomputing hashes from local artifact files,
checking the WASM against the BaaLS runtime profile, re-deriving the
deterministic build outputs, and checking signatures.

```bash
canvas-contracts artifact verify --manifest <FILE> [--trusted-signers <FILE>] [--upgrade-from <PREVIOUS>]
```

| Option | Description |
|--------|-------------|
| `-m, --manifest <FILE>` | Path to `canvas.contract.json` (or a packed `.canvasbundle.tar.zst`) |
| `--trusted-signers <FILE>` | Require a valid Ed25519 + ML-DSA-65 signature from a listed signer (also read from `CANVAS_TRUSTED_SIGNERS`) |
| `--upgrade-from <PREVIOUS>` | Also check storage-schema compatibility against a previous artifact manifest or packed bundle |

Verification first requires `graph.canonical.json` to match the canonical form
of `graph.json`. It then recompiles the graph through the CoreIR/legacy
selection and requires `contract.wasm` to match byte for byte, checks the ABI
hash and gas estimate against the rebuild, verifies `node-pack.lock` still
matches the graph's node packs, and cross-checks safety-report/manifest status
(`pass`), warnings/errors, target profile, WASM metrics and graph summary
counts.

For a `core_ir.status: "lowered"` safety report, verification re-runs graph →
CoreIR lowering, requires `core.cbor`, notes, size and `core_ir_hash` to match
the graph's canonical CoreIR byte for byte, and requires
`manifest.validation.core_check_hash` to match an accepted `core-check.json`
for the same CoreIR hash with a well-formed `checker_sha256`. A
`not_lowerable` report is accepted only when lowering fails with the recorded
`reason` and no lowered metadata, notes, `value_flow` or `core.cbor` are
present. Lowered reports must carry the `value_flow` section
(`canvas.value-flow.v1`); verification recomputes it from the graph's CoreIR
and rejects a missing or tampered section. Verification prints the CoreIR hash
(and checker report hash when bound) on success.

With `--upgrade-from <PREVIOUS>`, both the verified bundle and the previous
artifact (directory or packed bundle) must carry internally consistent lowered
CoreIR (`graph.json`, `safety-report.json` `core_ir` metadata and `core.cbor`
agree); verification then checks `core::schema::check_schema_compatibility`
against the previous contract's storage fields and typestate. Appended storage
fields/states are reported as compatible; removed, reordered, renamed, retyped
or duplicate fields/states or an initial-state change fail verification with
the violation list.

Every signature present must verify. Without a trust list, an unsigned or
signed-but-unpinned bundle passes with a warning, because an embedded public
key alone doesn't say who signed.

When `safety-report.sig.json` is present, its signatures are verified against
the safety report and the manifest bindings. With `--trusted-signers`, the
safety report must be signed by a listed signer too (missing
`safety-report.sig.json` fails verification); `--classical-only` signatures
never satisfy trust for either file.

**Example:**
```bash
canvas-contracts artifact verify --manifest dist/contracts/StorageRW/canvas.contract.json --trusted-signers keys/signer.json
canvas-contracts artifact verify --manifest dist/contracts/StorageRW-v2/canvas.contract.json \
  --upgrade-from dist/contracts/StorageRW-v1/canvas.contract.json
```

### `artifact keygen`

Generate a hybrid signing identity.

```bash
canvas-contracts artifact keygen --name <NAME> --out-dir <DIR>
```

Writes `ed25519.key` and `ml-dsa-65.key` (32-byte hex seeds, mode 600) and
`signer.json`, a trust list holding only the public keys, to share with
whoever verifies or deploys. Existing files are never overwritten.

### `artifact sign`

Sign a manifest with Ed25519 and ML-DSA-65 (FIPS 204) together. Both halves
sign the same payload and both must verify, so the signature holds if either
scheme is broken.

```bash
canvas-contracts artifact sign --manifest <FILE> (--key-env <ENV_VAR> | --key-file <FILE>) \
  (--pq-key-env <ENV_VAR> | --pq-key-file <FILE> | --classical-only)
```

| Option | Description |
|--------|-------------|
| `-m, --manifest <FILE>` | Path to `canvas.contract.json` |
| `--key-env <ENV_VAR>` | Environment variable containing the hex Ed25519 key |
| `--key-file <FILE>` | File (mode 600) containing the hex Ed25519 key |
| `--pq-key-env <ENV_VAR>` | Environment variable containing the hex ML-DSA-65 seed |
| `--pq-key-file <FILE>` | File (mode 600) containing the hex ML-DSA-65 seed |
| `--classical-only` | Ed25519 only; such a signature never satisfies `--trusted-signers` |

The signature covers the build: the manifest minus `signatures`, `deployment`
and `archive`, so deploy and archive receipts don't invalidate it. Signatures
made before this format (v1) no longer verify; re-sign those bundles.

`artifact sign` also signs `safety-report.json`: it writes
`safety-report.sig.json` (`canvas.safety-report.sig.v1`) with a hybrid signature
over the canonical report bound to the manifest's graph, node-pack, WASM, WIT
and ABI hashes, target profile and compiler version. Both files use the same
keys, so a signed report can be verified on its own and cannot be replayed
against another bundle.

**Examples:**
```bash
canvas-contracts artifact sign --manifest dist/contracts/StorageRW/canvas.contract.json \
  --key-file keys/ed25519.key --pq-key-file keys/ml-dsa-65.key
canvas-contracts artifact sign --manifest dist/contracts/StorageRW/canvas.contract.json \
  --key-env CANVAS_SIGNING_KEY --pq-key-env CANVAS_PQ_SIGNING_KEY
```

### `artifact inspect`

Inspect a manifest and print summary details (or full JSON).

```bash
canvas-contracts artifact inspect --manifest <FILE> [--json]
```

| Option | Description |
|--------|-------------|
| `-m, --manifest <FILE>` | Path to `canvas.contract.json` |
| `--json` | Emit full manifest JSON |

**Example:**
```bash
canvas-contracts artifact inspect --manifest dist/contracts/StorageRW/canvas.contract.json
canvas-contracts artifact inspect --manifest dist/contracts/StorageRW/canvas.contract.json --json
```

### `wasm validate`

Validate a WASM module against a runtime profile (`baals-wasm-v1` by default).

```bash
canvas-contracts wasm validate --wasm <FILE> [OPTIONS]
```

| Option | Description |
|--------|-------------|
| `-w, --wasm <FILE>` | WASM file to validate |
| `-p, --profile <NAME>` | Runtime profile [default: `baals-wasm-v1`] |
| `-o, --out <FILE>` | Optional JSON validation report output path |

**Example:**
```bash
canvas-contracts wasm validate --wasm dist/contracts/StorageRW/contract.wasm
canvas-contracts wasm validate --wasm dist/contracts/StorageRW/contract.wasm --out report.json
```

The `baals-wasm-v1` profile requires exports `main(args_ptr: i32, args_len: i32) -> i32`
and `memory` with a maximum of at most 4096 pages (16 initial pages), and
whitelists only the BaaLS `env` host functions with their exact signatures.
It rejects WASI imports (`wasi_snapshot_preview1`, `wasi_unstable`), threads and
shared memory, multiple memories, `memory64`, start sections (they run on
instantiation before `main`), modules over 1 MiB, and floating-point usage
anywhere — operators in function bodies or global initializers, float locals,
and float parameter/result/global types.

### `wasm inspect`

Inspect a WASM module and optionally emit JSON and WAT.

```bash
canvas-contracts wasm inspect --wasm <FILE> [OPTIONS]
```

| Option | Description |
|--------|-------------|
| `-w, --wasm <FILE>` | WASM file to inspect |
| `--json` | Emit machine-readable JSON inspection output |
| `--wat-out <FILE>` | Write WAT disassembly to file |

**Example:**
```bash
canvas-contracts wasm inspect --wasm dist/contracts/StorageRW/contract.wasm --json
canvas-contracts wasm inspect --wasm dist/contracts/StorageRW/contract.wasm --wat-out contract.wat
```

### `wit generate`

Generate WIT package files (canonical template or graph-driven).

```bash
canvas-contracts wit generate --out <DIR> [OPTIONS]
```

| Option | Description |
|--------|-------------|
| `-o, --out <DIR>` | Output directory for generated WIT files |
| `-i, --input <FILE>` | Optional graph file used for graph-driven WIT generation metadata |

**Example:**
```bash
canvas-contracts wit generate --out dist/contracts/StorageRW/wit
canvas-contracts wit generate --input tests/fixtures/storage_rw.json --out dist/contracts/StorageRW/wit
```

### `wit validate`

Validate a WIT package directory.

```bash
canvas-contracts wit validate --wit <DIR>
```

| Option | Description |
|--------|-------------|
| `-w, --wit <DIR>` | WIT directory to validate |

**Example:**
```bash
canvas-contracts wit validate --wit dist/contracts/StorageRW/wit
```

### `archive submit`

Submit an artifact bundle to a ChronoNode endpoint.

```bash
canvas-contracts archive submit --bundle <FILE> [--chrononode-url <URL>]
```

| Option | Description |
|--------|-------------|
| `-b, --bundle <FILE>` | Bundle file path (for example, `.canvasbundle.tar.zst`) |
| `-u, --chrononode-url <URL>` | Optional ChronoNode base URL; defaults to `CANVAS_CHRONONODE_URL`, then `config.toml` `[chrononode] api_url` |
| `-m, --manifest <FILE>` | Optional manifest path to update with archive pointer/checkpoint fields |

The ChronoNode URL is resolved in order: explicit `--chrononode-url`,
`CANVAS_CHRONONODE_URL`, then `[chrononode] api_url` in the loaded config. If
all are absent the command fails with a configuration error instead of falling
back to `baals.node_url`; `"mock"` is rejected for archive uploads because
`archive submit` must send the bundle to a real endpoint.

`POST /v1/artifacts` is a mutating ChronoNode endpoint. If the server has
`CHRONONODE_API_KEY` configured it requires an `X-API-Key` header (503 when the
server key is unset, 401 for a wrong key). Set the same `CHRONONODE_API_KEY`
environment variable when running `archive submit` and the client sends it as
`X-API-Key`; with the variable unset no key header is sent. Canonical live
endpoint: `https://chrono.resurge.cc` (aliases such as `chrono.baals.network`
remain live). See [Ecosystem Endpoints](ecosystem-endpoints.md).

**Examples:**
```bash
canvas-contracts archive submit --bundle StorageRW.canvasbundle.tar.zst --chrononode-url https://chrono.resurge.cc --manifest dist/contracts/StorageRW/canvas.contract.json
# or with CANVAS_CHRONONODE_URL=https://chrono.resurge.cc (or [chrononode] api_url in config.toml)
canvas-contracts archive submit --bundle StorageRW.canvasbundle.tar.zst --manifest dist/contracts/StorageRW/canvas.contract.json
```

### `archive verify`

Verify a ChronoNode content hash string format.

```bash
canvas-contracts archive verify --content-hash <HASH>
```

| Option | Description |
|--------|-------------|
| `-c, --content-hash <HASH>` | Hash in `sha256:<64-hex>` format |

**Example:**
```bash
canvas-contracts archive verify --content-hash sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
```

### `nodepack list`

List the official node packs compiled into the CLI.

```bash
canvas-contracts nodepack list [--json]
```

| Option | Description |
|--------|-------------|
| `--json` | Emit the pack list, manifest hashes, node types and security metadata as JSON |

### `nodepack validate`

Validate a `canvas.nodepack.v1` manifest file against the compiler node
catalogue (node types, categories, gas costs, host imports, WIT dependencies,
security metadata and uniqueness rules).

```bash
canvas-contracts nodepack validate --manifest node-packs/core.json
```

| Option | Description |
|--------|-------------|
| `-m, --manifest <FILE>` | Node-pack manifest JSON file |

### `nodepack lock`

Resolve the node packs a graph depends on and emit its `node-pack.lock`.

```bash
canvas-contracts nodepack lock --input tests/fixtures/storage_rw.json [--out node-pack.lock]
```

| Option | Description |
|--------|-------------|
| `-i, --input <FILE>` | Input graph JSON file |
| `-o, --out <FILE>` | Write the lock file to this path; prints JSON to stdout when omitted |

See [Node Packs](node-packs.md) for the manifest and lock-file formats.

### `ccl compile`

Parse a CCL text contract, lower it to CoreIR, compile it with the CoreIR WASM
back end and validate the resulting module against the `baals-wasm-v1` profile.
The emitted module can export multiple handlers by name and decode BaaLS
bincode `Vec<Vec<u8>>` handler arguments (see [CoreIR](core-ir.md)). With
`--check`, the Lean `core_cli` checker must accept the canonical CoreIR first
(it is located like `artifact build` locates it: `CANVAS_LEAN_CORE_CLI`, next
to the CLI, or `lean/.lake/build/bin/core_cli`). Back-end refusals fail with
`CoreIR WASM back end failed: <reason>` instead of emitting partial WASM.

```bash
canvas-contracts ccl compile --input contract.ccl --out contract.wasm [--check] [--json]
```

| Option | Description |
|--------|-------------|
| `-i, --input <FILE>` | Input CCL file |
| `-o, --out <FILE>` | Output WASM file |
| `--check` | Require the Lean CoreIR checker to accept the canonical CoreIR |
| `--json` | Emit a JSON report (`contract`, `handlers`, `text_hash`, `core_ir_hash`, `core_size_bytes`, `wasm_hash`, `wasm_size_bytes`, `wasm_path`, `imports`, `exports`, `lean_checked`) on stdout |

### `ccl format`

Parse a CCL text contract and print its canonical form (stable formatting and
text hash; comments and whitespace are dropped).

```bash
canvas-contracts ccl format --input contract.ccl
```

| Option | Description |
|--------|-------------|
| `-i, --input <FILE>` | Input CCL file |

### `ccl migrate`

Convert a legacy `canvas.graph.v1` graph JSON file to canonical CCL text. The
conversion runs `lower_graph` and `core_to_text`, self-checks that the text
lowers back to the same CoreIR, and reports unsupported graphs or nodes with
the lowering reason on stderr (exit code 1). Graph lowering notes are printed
as `note:` lines on stderr, or included in the JSON report.

```bash
canvas-contracts ccl migrate --input tests/fixtures/storage_rw.json [--out storage_rw.ccl] [--json]
```

| Option | Description |
|--------|-------------|
| `-i, --input <FILE>` | Input graph JSON file |
| `-o, --out <FILE>` | Also write the CCL text to this file |
| `--json` | Emit a JSON report (`contract`, `handler`, `text`, `text_hash`, `core_ir_hash`, `notes`) instead of raw text |

See [CCL text syntax](ccl-text.md) and [Graph → CoreIR migration](graph-migration.md).

### `ccl check-upgrade`

Check that a new CCL contract is a storage- and typestate-compatible upgrade of
an older one. Both files are parsed and lowered to CoreIR, then compared by
`core::schema::check_schema_compatibility`: existing storage fields must keep
their order, names and types with new fields appended; existing states must
keep their order with new states appended; and the effective initial state must
not change. Violations are printed as `incompatible: ...` on stderr (or in the
JSON `violations` array) and the command exits non-zero.

```bash
canvas-contracts ccl check-upgrade --old v1.ccl --new v2.ccl [--json]
```

| Option | Description |
|--------|-------------|
| `--old <FILE>` | Previous CCL contract file |
| `--new <FILE>` | New CCL contract file |
| `--json` | Emit a `canvas.schema-compat.v1` JSON report on stdout |

### `ccl analyze`

Run conservative static value-flow analysis over a CCL contract. The contract
is parsed and lowered to CoreIR, outgoing send amounts get inclusive `[min,
max]` interval bounds, per-call totals are summed per asset, and each declared
`limit ... per call|day` clause is compared with the constant limit bound
(`within_limit`, `exceeds_limit` or `unproven`). `--json` emits the
`canvas.ccl-value-flow.v1` report (128-bit bounds as decimal strings;
`max_outgoing`/`bound` may be `null`).

```bash
canvas-contracts ccl analyze --input contract.ccl [--json]
```

| Option | Description |
|--------|-------------|
| `-i, --input <FILE>` | Input CCL file |
| `--json` | Emit a `canvas.ccl-value-flow.v1` JSON report on stdout |

### `ccl prove`

Check `requires`, `ensures` and contract-level `invariant` clauses with the
bundled conservative linear-arithmetic symbolic checker. Each check reports
`proven`, `refuted` or `unproven` in `canvas.ccl-spec.v1` JSON; the command
exits non-zero when any clause is `refuted` (truly false or refuted by a
concrete interpreter counterexample). For `unproven` `ensures`/`invariant`
clauses a bounded model-checking pass samples deterministic handler arguments
and runs the CoreIR interpreter; a failing isolated clause adds a
`counterexample` object (`handler`, `args`, `caller_roles`, `abort_reason`) to
the check. The checker also proves/refutes comparisons of products of unsigned
nonnegative expressions against constants (for example
`amount * amount >= 0`), including locals bound to such products. General
non-linear arithmetic, bit-vectors, dynamic storage keys, hash/signature
predicates and other forms outside the fragment without a concrete
counterexample remain `unproven`, never silently passed.

```bash
canvas-contracts ccl prove --input contract.ccl [--json]
```

| Option | Description |
|--------|-------------|
| `-i, --input <FILE>` | Input CCL file |
| `--json` | Emit a `canvas.ccl-spec.v1` JSON report on stdout |

### `evm compile`

Lower a visual graph JSON file (or CCL text with `--ccl`) to CoreIR and emit
prototype Solidity source for the conservative EVM subset described in
[EVM / Solidity back end](evm-backend.md). Graph inputs are
validated and lowered first; unsupported lowering or Solidity generation is
refused without writing `--out`. `--json` emits
`canvas.evm-compile-report.v1` with contract/handler names, graph/CoreIR/CCL
hashes, backend schema, pragma, output path, source byte count and a
`sha256:`-prefixed Solidity source hash.

```bash
canvas-contracts evm compile --input tests/fixtures/storage_rw.json --out StorageRW.sol --json
canvas-contracts evm compile --input contract.ccl --ccl --out Contract.sol
```

| Option | Description |
|--------|-------------|
| `-i, --input <FILE>` | Input graph JSON, or CCL text when `--ccl` is given |
| `-o, --out <FILE>` | Output Solidity source file |
| `--ccl` | Interpret the input as CCL text instead of graph JSON |
| `--json` | Emit a `canvas.evm-compile-report.v1` JSON report on stdout |

### `evm package`

Lower and compile like `evm compile`, then write a verifiable source artifact
into a non-existent or empty directory: `contract.sol`, `core.json`, canonical
`core.cbor`, and `canvas.evm-artifact.json` (`canvas.evm-artifact.v1`).
`--json` emits `canvas.evm-package-report.v1` with file names, hashes,
contract/handler metadata, manifest path and notes. A refused package does not
create the directory; a non-empty output directory is refused. The artifact
contains prototype source and CoreIR, not solc bytecode, ABI metadata or
deployment receipts; AccessControl output needs solc 0.8.30 and
`@openzeppelin/contracts@5.6.1`.

```bash
canvas-contracts evm package --input tests/fixtures/storage_rw.json --out dist/StorageRW.evm --json
canvas-contracts evm package --input contract.ccl --ccl --out dist/Contract.evm
```

| Option | Description |
|--------|-------------|
| `-i, --input <FILE>` | Input graph JSON, or CCL text when `--ccl` is given |
| `-o, --out <DIR>` | Output artifact directory (must not exist or be empty) |
| `--ccl` | Interpret the input as CCL text instead of graph JSON |
| `--json` | Emit a `canvas.evm-package-report.v1` JSON report on stdout |

### `evm verify`

Verify an EVM source artifact manifest. The command checks fixed file names,
sizes and SHA-256 hashes of `contract.sol`/`core.json`/`core.cbor`, parses
`core.json` as `CoreContract`, compares contract/handler metadata, recomputes
canonical CoreIR bytes and `core_ir_hash`, and regenerates Solidity from
`core.json` to require byte-for-byte equality with `contract.sol`. `--json`
emits `canvas.evm-artifact-verify.v1` with `verified: true` and seven checks.
Recorded `graph_hash`/`ccl_text_hash` are shape-checked provenance metadata;
the original graph/CCL input is not bundled, so re-run `evm package` to compare
it. The artifact is unsigned (internal consistency, not publisher trust).
Verification failures exit non-zero.

```bash
canvas-contracts evm verify --manifest dist/StorageRW.evm/canvas.evm-artifact.json --json
```

| Option | Description |
|--------|-------------|
| `-m, --manifest <FILE>` | Artifact manifest (`canvas.evm-artifact.json`) path |
| `--json` | Emit a `canvas.evm-artifact-verify.v1` JSON report on stdout |

### `evm build`

Package an EVM source artifact and compile it with the pinned `solc@0.8.30`
Node helper (`frontend/scripts/evm_solc.cjs`, optimizer disabled/runs 200,
`evmVersion: cancun`). Adds `contract.abi.json`, `contract.bytecode.hex`,
`contract.runtime.hex` and `canvas.evm-build.json` (`canvas.evm-build.v1`) to
the source artifact files. `--json` emits `canvas.evm-build-report.v1` with
compiler version/settings, file list, hashes, decoded byte lengths and notes.
Role/actor AccessControl builds require `@openzeppelin/contracts@5.6.1`
imports through the helper's node_modules resolver. A missing helper/import or
solc error creates no output; a non-empty output directory is refused without
modifying its files. The build bundle is unsigned by default (sign it with
`evm sign-build` for a detached hybrid signature sidecar), contains no
deployment receipt, and does not embed imported sources.

```bash
canvas-contracts evm build --input tests/fixtures/storage_rw.json --out dist/StorageRW.build --json
canvas-contracts evm build --input contract.ccl --ccl --out dist/Contract.build
```

| Option | Description |
|--------|-------------|
| `-i, --input <FILE>` | Input graph JSON, or CCL text when `--ccl` is given |
| `-o, --out <DIR>` | Output build directory (must not exist or be empty) |
| `--ccl` | Interpret the input as CCL text instead of graph JSON |
| `--solc-script <FILE>` | Node solc helper script (default `CANVAS_EVM_SOLC_SCRIPT` or `frontend/scripts/evm_solc.cjs`) |
| `--json` | Emit a `canvas.evm-build-report.v1` JSON report on stdout |

### `evm verify-build`

Verify an EVM bytecode/ABI build directory. Invokes the Node solc helper to
recompile `contract.sol` with the recorded pinned settings; requires Node,
`solc@0.8.30` and any imported OpenZeppelin sources to be resolvable. Checks
manifest schema/fixed names/pinned compiler settings, the source artifact
manifest hash and full source artifact verification, source metadata, ABI size/
hash/canonical JSON, creation/runtime bytecode size/hash/hex length, exact
compiler version, and recompiled ABI/creation/runtime byte-for-byte equality.
`--json` emits `canvas.evm-build-verify.v1` with `verified: true` and ten
checks; failures exit non-zero. No transaction is sent and no receipt is
created. If a `canvas.evm-build.sig.json` sidecar is present its signatures
are verified; `--trusted-signers` requires a valid hybrid signature from a
listed signer. The optional `signature` report field is omitted for an
unsigned build verified without trust.

```bash
canvas-contracts evm verify-build --manifest dist/StorageRW.build/canvas.evm-build.json --json
```

| Option | Description |
|--------|-------------|
| `-m, --manifest <FILE>` | Build manifest (`canvas.evm-build.json`) path |
| `--solc-script <FILE>` | Node solc helper script (default `CANVAS_EVM_SOLC_SCRIPT` or `frontend/scripts/evm_solc.cjs`) |
| `--trusted-signers <FILE>` | Trusted signers policy JSON (or `CANVAS_TRUSTED_SIGNERS`); require a valid hybrid signature from a listed signer |
| `--json` | Emit a `canvas.evm-build-verify.v1` JSON report on stdout |

### `evm sign-build`

Sign an EVM build manifest with Ed25519 + ML-DSA-65 (hybrid by default) and
write or append to the detached sidecar `canvas.evm-build.sig.json`
(`canvas.evm-build.sig.v1`) next to the manifest. The signed payload is the
canonical build manifest under the dedicated `canvas.evm.build.sig.v1` domain;
the sidecar binds the canonical manifest SHA-256 plus contract/source/bytecode/
runtime hashes and refuses to mix signatures from a different build. Signing
does not recompile or prove reproducibility and never signs/broadcasts a
deployment; verify with `evm verify-build --trusted-signers`. `--classical-only`
signatures never satisfy trust. Key options match `artifact sign`
(`--key-file`/`--key-env`, `--pq-key-file`/`--pq-key-env`).

```bash
canvas-contracts evm sign-build --manifest dist/StorageRW.build/canvas.evm-build.json \
  --key-file keys/ed25519.key --pq-key-file keys/ml-dsa-65.key
canvas-contracts evm verify-build --manifest dist/StorageRW.build/canvas.evm-build.json \
  --trusted-signers keys/signer.json
```

| Option | Description |
|--------|-------------|
| `-m, --manifest <FILE>` | Build manifest (`canvas.evm-build.json`) path |
| `--key-file <FILE>` | Ed25519 signing key file (32-byte seed or 64-byte keypair hex) |
| `--key-env <VAR>` | Environment variable holding the Ed25519 signing key |
| `--pq-key-file <FILE>` | ML-DSA-65 signing key file (32-byte seed hex) |
| `--pq-key-env <VAR>` | Environment variable holding the ML-DSA-65 seed |
| `--classical-only` | Ed25519-only signature; never satisfies `--trusted-signers` |

### `evm deploy`

Deploy a built EVM artifact as a real EIP-1559 contract-creation transaction
over JSON-RPC. The command verifies the build first (optionally requiring a
trusted hybrid signature with `--trusted-signers`), signs locally with a
secp256k1 key from an environment variable or file, broadcasts via
`eth_sendRawTransaction`, waits for a `eth_getTransactionReceipt` success, and
requires the receipt's `contractAddress` and `eth_getCode` runtime bytes to
match the build. Optionally it also waits for node-reported confirmations
(`--confirmations`) and/or a finalized block (`--finalized`) and re-checks that
the receipt's block hash is still canonical at its height. Only then is
`canvas.evm-deployment-receipt.v1` written;
`--json` prints `canvas.evm-deploy-report.v1` (`receipt_path` + `receipt`).
Failed, reverted, mismatched, unfinalized or timed-out deployments write no
receipt. The receipt records observed/required confirmations, the finalized
flag and optional finalized block number/hash (defaults: 1 confirmation,
`finalized: false`, no extra RPC calls), and omits the private key, raw signed
transaction and RPC URL. A written receipt is unsigned by default; `evm
sign-receipt` (below) can append a detached hybrid Ed25519 + ML-DSA-65
attestation without touching the receipt.

The desktop **Solidity** panel's **Network deployment (JSON-RPC)** section
mirrors this command using the **Build manifest path**; keys are supplied only
as an environment-variable name or key-file path (never raw key material). Its
advanced options include confirmations, finality timeout and **Wait for
finalized block**, and the panel shows the verified receipt card or a
`role="alert"` error.

The endpoint comes from `--rpc-url` or `CANVAS_EVM_RPC_URL`; the key from
`--private-key-env`/`--private-key-file` (or `CANVAS_EVM_DEPLOY_PRIVATE_KEY` if
neither is given); keys are never accepted on argv. Without fee flags the
command reads `eth_maxPriorityFeePerGas` and the latest block `baseFeePerGas`
(max fee = `2 * baseFee + priority`); without `--gas-limit` it uses
`eth_estimateGas`; without `--nonce` it uses the pending transaction count.
Only EIP-1559 (London+) chains are supported, value is fixed to zero, and each
invocation broadcasts one transaction with no automatic retry or replacement.
When `--confirmations` exceeds 1 or `--finalized` is set, the command polls
`eth_blockNumber` and, for `--finalized`, `eth_getBlockByNumber("finalized",
false)` until both required confirmations (`head - blockNumber + 1`) and a
finalized block at/above the receipt height are reached; it then fetches
`eth_getBlockByNumber(<receipt block>, false)` and requires the receipt's exact
block number and hash. `--finality-timeout-seconds` defaults to 120 (`0`
checks once); timeout, a null finalized block or a different canonical block
hash fails without writing a receipt. These checks rely on node-reported
head/finalized blocks and do not provide ongoing reorg monitoring after the
receipt is written.
Requires local Node, pinned solc, `@ethereumjs/tx@10.1.3` and
resolvable OpenZeppelin imports for verification.

```bash
CANVAS_EVM_DEPLOY_PRIVATE_KEY=0x... \
  canvas-contracts evm deploy --manifest dist/StorageRW.build/canvas.evm-build.json \
  --rpc-url https://rpc.example --chain-id 31337 --trusted-signers keys/signer.json \
  --receipt-out dist/StorageRW.build/deployment-receipt.json --json
canvas-contracts evm deploy --manifest dist/StorageRW.build/canvas.evm-build.json \
  --rpc-url http://127.0.0.1:8545 --private-key-file keys/deployer.key \
  --nonce 7 --gas-limit 300000 --max-fee-per-gas 4000000000 \
  --max-priority-fee-per-gas 2000000000 --receipt-timeout-seconds 60 \
  --confirmations 3 --finalized --finality-timeout-seconds 120 --json
```

| Option | Description |
|--------|-------------|
| `-m, --manifest <FILE>` | Build manifest (`canvas.evm-build.json`) path |
| `--rpc-url <URL>` | JSON-RPC endpoint (or `CANVAS_EVM_RPC_URL`) |
| `--chain-id <N>` | Expected chain id; must match `eth_chainId` before signing/broadcasting |
| `--private-key-env <VAR>` | Environment variable holding the secp256k1 private key |
| `--private-key-file <FILE>` | File holding the 0x-prefixed 32-byte secp256k1 private key |
| `--nonce <N>` | Nonce override (default: `eth_getTransactionCount` at `"pending"`) |
| `--gas-limit <N>` | Gas limit override (default: `eth_estimateGas`) |
| `--max-fee-per-gas <WEI>` | EIP-1559 max fee per gas in decimal wei or 0x hex (give with priority fee) |
| `--max-priority-fee-per-gas <WEI>` | EIP-1559 max priority fee per gas |
| `--receipt-timeout-seconds <N>` | Receipt wait timeout (default: 120) |
| `--confirmations <N>` | Required confirmations including the receipt block (default: 1; 1 skips extra confirmation/finality RPC calls; must be at least 1) |
| `--finalized` | Wait until the receipt block is covered by a node-reported finalized block and is still canonical before checking code/writing the receipt |
| `--finality-timeout-seconds <N>` | Timeout for confirmation/finalized waits (default: 120; 0 performs one check) |
| `--receipt-out <FILE>` | Receipt path (default: `canvas.evm-deployment-receipt.json` in the build directory; existing files are never overwritten) |
| `--trusted-signers <FILE>` | Trusted signers policy JSON (or `CANVAS_TRUSTED_SIGNERS`); require a trusted hybrid build signature before deploying |
| `--solc-script <FILE>` | Node solc helper script for build verification |
| `--tx-script <FILE>` | Node transaction helper script (default `CANVAS_EVM_TX_SCRIPT` or `frontend/scripts/evm_tx.cjs`) |
| `--json` | Emit a `canvas.evm-deploy-report.v1` JSON report on stdout |

### `evm verify-receipt`

Independently verify a persisted `canvas.evm-deployment-receipt.v1` receipt. No
private key is needed and no transaction is sent. By default verification is
offline: it re-verifies the build (pinned-solc recompilation and canonical
build-manifest SHA-256), validates receipt invariants, derives the deployment
address from `deployer` + `nonce` with the offline helper and requires receipt
metadata, hashes/lengths, runtime parity and `build_manifest_sha256` to match
the verified build. The manifest defaults to `canvas.evm-build.json` next to the
receipt.

With `--rpc-url`, it also checks the RPC chain id, `eth_getTransactionReceipt`
fields (hash, success status, block, sender, contract address, null `to`, gas,
effective gas price), the canonical receipt block hash at receipt height,
recorded/requested confirmations and finality (including recorded finalized
block canonicality), and `eth_getCode` at the receipt block against
`contract.runtime.hex` byte-for-byte. The receipt's recorded observed/required
confirmations are always enforced online; `--confirmations`/`--finalized` can
raise requirements. `--rpc-url` must be explicit (no `CANVAS_EVM_RPC_URL`
fallback; omit it for offline-only checks).

If a detached `canvas.evm-deployment-receipt.sig.json` sidecar is present it is
always validated, even without a policy; any invalid signature or mismatched
receipt binding fails. With `--trusted-signers <FILE>` (or
`CANVAS_TRUSTED_SIGNERS`), the receipt must also carry a valid hybrid signature
from a listed signer. Without a policy, valid signatures report
`signature.status: "valid_untrusted"`; trusted ones report `"trusted"` and
`trusted_signers`. The optional `signature` field is omitted only when the
receipt is unsigned and no policy was given.

Success emits `canvas.evm-receipt-verify.v1` (`verified: true`, `mode`
`offline` or `json-rpc`, `checks`, echoed `receipt`, optional `rpc`, optional
`signature`, three notes); any failed check exits non-zero with no verified
report. Receipts are unsigned by default and omit the signed raw transaction,
so offline checks alone cannot recompute the transaction hash; an optional
signature attests the signer's binding of the canonical receipt, not build
correctness or RPC honesty. Online checks trust the configured endpoint at that
point in time and do not monitor reorgs afterward.

```bash
canvas-contracts evm verify-receipt \
  --receipt dist/StorageRW.build/canvas.evm-deployment-receipt.json --json
canvas-contracts evm verify-receipt \
  --receipt dist/StorageRW.build/canvas.evm-deployment-receipt.json \
  --rpc-url http://127.0.0.1:8545 --chain-id 31337 --confirmations 3 \
  --finalized --finality-timeout-seconds 120 \
  --trusted-signers keys/signer.json --json
```

| Option | Description |
|--------|-------------|
| `-r, --receipt <FILE>` | Deployment receipt (`canvas.evm-deployment-receipt.json`) |
| `-m, --manifest <FILE>` | Build manifest to verify against (default: sibling `canvas.evm-build.json`) |
| `--rpc-url <URL>` | Explicit JSON-RPC endpoint for online re-verification; omit for offline checks only |
| `--chain-id <N>` | Expected chain id; must match the receipt (and RPC when online) |
| `--confirmations <N>` | Require at least this many confirmations online (must be >= 1; recorded counts also enforced) |
| `--finalized` | Also require a finalized block covering the receipt online (recorded finality is enforced when present) |
| `--finality-timeout-seconds <N>` | Online confirmation/finality wait timeout (default: 120; `0` checks once) |
| `--solc-script <FILE>` | Node solc helper for build verification |
| `--tx-script <FILE>` | Node transaction helper for offline contract-address derivation |
| `--trusted-signers <FILE>` | Trusted signers policy JSON (or `CANVAS_TRUSTED_SIGNERS`); require a valid hybrid signature from a listed signer |
| `--json` | Emit a `canvas.evm-receipt-verify.v1` JSON report on stdout |

### `evm sign-receipt`

Sign a `canvas.evm-deployment-receipt.v1` receipt and write or update the detached
sidecar `canvas.evm-deployment-receipt.sig.json` next to it (schema
`canvas.evm-receipt.sig.v1`). A hybrid Ed25519 + ML-DSA-65 signature is produced
when both key halves are supplied; `--classical-only` signs with Ed25519 alone
and never satisfies `--trusted-signers`. Keys are the `artifact keygen` seed
files or environment variables (not the secp256k1 deployment key). Signing binds
the canonical receipt under the dedicated `canvas.evm.receipt.sig.v1` domain,
does not modify the receipt, makes no RPC calls, does not re-verify build or
chain state and never stores key material in the sidecar. A sidecar belonging
to a different receipt is refused rather than mixed.

```bash
canvas-contracts artifact keygen --name receipt-publisher --out-dir keys/receipt-publisher
canvas-contracts evm sign-receipt \
  --receipt dist/StorageRW.build/canvas.evm-deployment-receipt.json \
  --key-file keys/receipt-publisher/ed25519.key \
  --pq-key-file keys/receipt-publisher/ml-dsa-65.key
canvas-contracts evm verify-receipt \
  --receipt dist/StorageRW.build/canvas.evm-deployment-receipt.json \
  --trusted-signers keys/receipt-publisher/signer.json --json
```

| Option | Description |
|--------|-------------|
| `-r, --receipt <FILE>` | Deployment receipt to sign (`canvas.evm-deployment-receipt.json`) |
| `--key-file <FILE>` | Ed25519 signing key file (32-byte seed or 64-byte keypair hex) |
| `--key-env <VAR>` | Environment variable holding the Ed25519 signing key |
| `--pq-key-file <FILE>` | ML-DSA-65 signing key file (32-byte seed hex) |
| `--pq-key-env <VAR>` | Environment variable holding the ML-DSA-65 seed |
| `--classical-only` | Ed25519-only signature; never satisfies `--trusted-signers` |

Signing attests only that the signer signed the receipt's canonical content; it
does not by itself establish build correctness, RPC honesty or future chain
state. Verify with `evm verify-receipt --trusted-signers` for the full checks.

### `evm plan`

Run a local deployment dry-run/preflight for a built EVM artifact. First
re-verifies the build with pinned-solc recompilation, then deploys the recorded
creation bytecode on the local ethereumjs Cancun harness with a fresh funded
deployer, requires deployed runtime code to match `contract.runtime.hex`, and
reports the local address, gas used and runtime hashes. `--json` emits
`canvas.evm-deployment-plan.v1` with `network: "local-ethereumjs"`,
`hardfork: "cancun"`, `broadcast: false`, deployer/address/gas, bytecode/runtime
hashes and limitation notes. **No transaction is signed, broadcast or stored
and no receipt is written.** Requires local Node, ethereumjs dev dependencies,
pinned solc and resolvable OpenZeppelin imports.

```bash
canvas-contracts evm plan --manifest dist/StorageRW.build/canvas.evm-build.json --json
canvas-contracts evm plan --manifest dist/StorageRW.build/canvas.evm-build.json --deployer 0x...1234
```

| Option | Description |
|--------|-------------|
| `-m, --manifest <FILE>` | Build manifest (`canvas.evm-build.json`) path |
| `--deployer <ADDRESS>` | Local deployer address (default `0x00000000000000000000000000000000000000ee`) |
| `--solc-script <FILE>` | Node solc helper script for build verification |
| `--harness-script <FILE>` | Node ethereumjs harness script (default `CANVAS_EVM_HARNESS_SCRIPT` or `frontend/scripts/evm_harness.cjs`) |
| `--json` | Emit a `canvas.evm-deployment-plan.v1` JSON plan on stdout |

### `release manifest`

Create a `canvas.release.v1` manifest listing release files under the
manifest's output directory. Paths are stored POSIX-relative to the manifest,
sorted, with byte sizes and `sha256:` hashes; files outside the release
directory are refused. The manifest starts unsigned.

```bash
canvas-contracts release manifest --version <VERSION> --out <FILE> --file <PATH>...
```

| Option | Description |
|--------|-------------|
| `--version <VERSION>` | Release version (for example `0.1.0`) |
| `--name <NAME>` | Release name [default: canvas-contracts] |
| `--target <LABEL>` | Optional target triple label |
| `-o, --out <FILE>` | Output manifest path; release files must live under its directory |
| `--file <PATH>` | Release file to hash and include (repeatable) |

**Example:**
```bash
canvas-contracts release manifest --version 0.1.0 --target x86_64-unknown-linux-gnu \
  --out dist/release.json --file dist/canvas-contracts --file dist/README.md
```

### `release sign`

Sign a release manifest with Ed25519 + ML-DSA-65 (hybrid). The signature
covers the canonical manifest without `signatures`, under a release-specific
domain and ML-DSA-65 context (not reusable as an artifact or safety-report
signature).

```bash
canvas-contracts release sign --manifest <FILE> (--key-env <ENV_VAR> | --key-file <FILE>) \
  (--pq-key-env <ENV_VAR> | --pq-key-file <FILE> | --classical-only)
```

| Option | Description |
|--------|-------------|
| `-m, --manifest <FILE>` | Release manifest JSON |
| `--key-env <ENV_VAR>` / `--key-file <FILE>` | Ed25519 signing key source |
| `--pq-key-env <ENV_VAR>` / `--pq-key-file <FILE>` | ML-DSA-65 seed source |
| `--classical-only` | Ed25519 only; such a signature never satisfies `--trusted-signers` |

### `release verify`

Verify every file listed in the release manifest against its size and SHA-256
hash, verify every signature present, and with `--trusted-signers` require a
valid hybrid signature from a listed signer. Exits non-zero on any mismatch.

```bash
canvas-contracts release verify --manifest <FILE> [--trusted-signers <FILE>]
```

| Option | Description |
|--------|-------------|
| `-m, --manifest <FILE>` | Release manifest JSON |
| `--trusted-signers <FILE>` | Trusted signer policy (also read from `CANVAS_TRUSTED_SIGNERS`) |

### `release inspect`

Print a release manifest summary, or the full JSON with `--json`.

```bash
canvas-contracts release inspect --manifest <FILE> [--json]
```

See [Signed release manifests and fuzzing](releases.md).

### `deployment plan`

Validate deployment scaling bounds, compile the graph through the unified
CoreIR-first compiler (`compile_with_coreir`: CoreIR back end for lowerable
graphs, legacy fallback only for non-lowerable graphs), and emit a local
`canvas.deployment-plan.v1` plan (name, replica bounds, graph
counts, WASM size/SHA-256, gas estimate, applicable optimization passes). This
plan therefore reports the same compiled WASM hash/size and gas estimate used
by rollout deployment. The command does not write a manifest or deployment
receipt and does not claim a chain deployment.

```bash
canvas-contracts deployment plan --input <FILE> [--name <NAME>] \
  [--replicas <N>] [--min-replicas <N>] [--max-replicas <N>] [--json]
```

| Option | Description |
|--------|-------------|
| `-i, --input <FILE>` | Input graph JSON file |
| `--name <NAME>` | Deployment name [default: graph name] |
| `--replicas <N>` | Initial replica count [default: 1] |
| `--min-replicas <N>` | Minimum replica count [default: 1] |
| `--max-replicas <N>` | Maximum replica count [default: 10] |
| `--json` | Emit the plan as JSON on stdout |

### `deployment rollout`

Create and operate persistent staged blue/green and canary rollouts over the
real BaaLS deployment backend. Commands load a local state file (default
`rollout-state.json`), validate it (`canvas.rollout-state.v1`), perform one
action, and save the updated file only when the action succeeds. State contains
rollout definitions, the active slot, routing metadata and
`canvas.rollout-receipt.v1` receipts produced by successful backend
deployments; it never contains the deploy private key. Mutating commands take
an exclusive OS advisory lock on the adjacent `<state>.lock` file before
loading state and hold it through compile/deploy/save, so concurrent CLI
mutations are serialized and cannot overwrite each other's receipts. The lock
file is retained after release; the OS releases the lock when the process
exits. Read-only `list`/`show` read the last atomically replaced state file
without waiting for a deployment in progress.

```bash
canvas-contracts deployment rollout create --id release --name "Release" \
  --mode blue-green --replicas 2 --state rollout-state.json
canvas-contracts deployment rollout deploy --id release --slot blue \
  --input tests/fixtures/simple_arithmetic.json \
  --key-env CANVAS_PRIVATE_KEY --state rollout-state.json --json
canvas-contracts deployment rollout list --state rollout-state.json --json
canvas-contracts deployment rollout activate --id release --slot green \
  --state rollout-state.json --json
canvas-contracts deployment rollout rollback --id release --state rollout-state.json
```

| Command | Purpose and main options |
|---------|--------------------------|
| `create` | Register a rollout without deploying: `--id`, `--name`, `--mode blue-green\|canary`, optional replica bounds, `--state`, `--json` |
| `deploy` | Compile `-i, --input <GRAPH>` and deploy one slot through BaaLS: `--id`, `--slot blue\|green\|stable\|canary`, optional `-a, --args <JSON>`, `-k, --key <FILE>`, `--key-env <VAR>`, `--state`, `--json`. Key resolution matches `deploy` (`CANVAS_PRIVATE_KEY` and a TTY prompt are fallbacks). |
| `list` | List rollouts with mode, active slot and deployed slot names: `--state`, `--json` |
| `show` | Show one rollout, replica bounds, traffic split and receipts: `--id`, `--state`, `--json` |
| `activate` | Point the active slot at an already deployed slot: `--id`, `--slot`, `--state`, `--json` |
| `rollback` | Switch blue/green to the other deployed slot, or canary traffic back to the deployed `stable` slot: `--id`, `--state`, `--json` |
| `split` | For a canary rollout with both slots deployed, record percentages totaling 100: `--id`, `--stable <PCT>`, `--canary <PCT>`, `--state`, `--json` |

Blue/green rollouts use `blue` and `green`; canary rollouts use `stable` and
`canary`. `activate`, `rollback` and `split` change orchestration metadata
only: BaaLS has no weighted traffic router, so an external router must honor
the active slot and recorded split. A failed deploy records no receipt and
leaves the state file unchanged. An explicitly configured mock BaaLS client
(`baals.node_url = "mock"` or `development.mock_baals = true`) is refused for
rollout deploys, so mock results can never be saved as receipts. Rollout state
is a local CLI file, not an additional signed artifact.

Rollout deployment compiles through the same unified
`Compiler::compile_with_coreir` pipeline as CLI `compile`: graphs that lower to
CoreIR are compiled by the CoreIR WASM back end and their receipts record
`compiler_backend: "coreir"` plus the canonical `core_ir_hash`; graphs outside
the lowering subset fall back to the legacy pipeline and record
`compiler_backend: "legacy"` with no CoreIR hash. A lowerable graph refused by
the CoreIR back end fails the deployment instead of silently falling back to
legacy. Older persisted receipts without these optional metadata fields remain
loadable.

### `monitor profile`

Compile a graph under the monitoring module's `PerformanceProfiler` and report
measured duration, memory delta, CPU delta, gas estimate and compile metadata
(`wasm_hash`, `wasm_size_bytes`, `graph_name`, `backend`, plus `core_ir_hash`
when the CoreIR back end was used). Profiling uses the same unified
`compile_with_coreir` pipeline as CLI `compile` and rollout deployment.

```bash
canvas-contracts monitor profile --input <FILE> [--json]
```

| Option | Description |
|--------|-------------|
| `-i, --input <FILE>` | Input graph JSON file |
| `--json` | Emit a `ProfileSummary` JSON object on stdout |

### `editor`

Start the visual editor server.

```bash
canvas-contracts editor [OPTIONS]
```

| Option | Description |
|--------|-------------|
| `-p, --port <PORT>` | Editor port [default: 3000] |
| `--host <HOST>` | Host address [default: localhost] |

### `info`

Show application information.

```bash
canvas-contracts info
```

## Exit Codes

| Code | Description |
|------|-------------|
| 0 | Success |
| 1 | Error (validation, compilation, deployment, etc.) |

## Examples

```bash
# Full workflow
canvas-contracts validate --input contract.json
canvas-contracts compile --input contract.json --output out.wasm
canvas-contracts simulate --graph tests/fixtures/simple_arithmetic.json
canvas-contracts artifact build --input tests/fixtures/storage_rw.json --out dist/contracts/StorageRW
canvas-contracts artifact verify --manifest dist/contracts/StorageRW/canvas.contract.json
canvas-contracts artifact inspect --manifest dist/contracts/StorageRW/canvas.contract.json
canvas-contracts wasm validate --wasm dist/contracts/StorageRW/contract.wasm --out dist/contracts/StorageRW/validation.json
canvas-contracts wit validate --wit dist/contracts/StorageRW/wit
canvas-contracts deploy --manifest dist/contracts/StorageRW/canvas.contract.json --key my-key
canvas-contracts archive submit --bundle StorageRW.canvasbundle.tar.zst --chrononode-url https://chrono.resurge.cc --manifest dist/contracts/StorageRW/canvas.contract.json
canvas-contracts archive verify --content-hash sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
canvas-contracts ccl compile --input contract.ccl --out contract.wasm --check
canvas-contracts ccl migrate --input tests/fixtures/storage_rw.json --out storage_rw.ccl
canvas-contracts ccl format --input storage_rw.ccl
canvas-contracts release manifest --version 0.1.0 --out dist/release.json --file dist/canvas-contracts --file dist/README.md
canvas-contracts release sign --manifest dist/release.json --key-file keys/ed25519.key --pq-key-file keys/ml-dsa-65.key
canvas-contracts release verify --manifest dist/release.json --trusted-signers keys/signer.json
canvas-contracts editor
canvas-contracts info
```
