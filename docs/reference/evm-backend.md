# EVM / Solidity back end prototype

`src/evm/mod.rs` contains the first conservative CoreIR → Solidity translation:

```bash
canvas-contracts evm compile --input storage_rw.json --out StorageRW.sol --json
canvas-contracts evm compile --input contract.ccl --ccl --out Contract.sol
```

Graph input is lowered with `graph_lowering::lower_graph` first; `--ccl` parses
and lowers CCL text to CoreIR. Refusals return a non-zero exit and do not write
the output file. `--json` emits `canvas.evm-compile-report.v1` with contract/
handler names, CoreIR/graph/CCL hashes, the backend schema, pragma, output
path, source size and `sha256:`-prefixed Solidity hash.

```rust
let lowered = canvas_contracts::core::graph_lowering::lower_graph(&graph)?;
let compiled = canvas_contracts::evm::compile_core_to_solidity(&lowered.contract)?;
println!("{}", compiled.source);
```

The returned `EvmCompilation` has `schema_version = "canvas.evm-solidity.v1"`,
the sanitized `contract_name` and the generated Solidity `source`. Generated
files start with `pragma solidity ^0.8.30;`. The integration test toolchain pins
the npm `solc` package to `0.8.30` (`frontend/package.json` dev dependency).

This is a prototype, not yet a production deployment target. It is available
through the library API and the `evm compile` CLI command, but there is no
artifact bundle emission, Tauri command, deployment path,
OpenZeppelin/ERC-7201 layout, proxy/UUPS wrapper or EVM runtime differential
harness.

## Supported CoreIR subset

- one or more handlers with `by anyone` and no queued sends;
- contract typestate: declared `states` are indexed in order and stored in
  `uint256 private _canvasState`; a generated constructor initializes it to
  `initial_state` (or state index 0 when omitted). `in_state` emits a
  `require(_canvasState == id, "wrong state")` check before the body,
  `next_state` assigns the new index after the body, and `Stmt::SetState`
  assigns the declared state's index at that point in the body. Solidity revert
  rollback gives the same atomic abort semantics as CoreIR; undeclared state
  references and duplicate state names are refused;
- handler parameters and values of `u128`, `i128`, `bool`, `address`, `text`,
  `bytes`, and declared `asset` values (assets use `uint128` in this slice);
- unbounded storage maps (`max_entries` absent) declared as `Map<K, V>` with a
  supported scalar key/value type; maps become Solidity `mapping(K => V)` with
  generated `s_<name>` storage variables. Default Solidity mapping values match
  CoreIR defaults (`0`, `false`, zero address, empty text/bytes);
- `uint`/`asset` maps are amount maps: `PutStorage` emits checked `+=`,
  `StorageGet` reads the balance, and `StorageTake` checks availability then
  subtracts and writes back, reverting with `"insufficient balance"` if short;
- scalar maps overwrite with `=`;
- checked `u128`/`i128` add/sub/mul/div/rem using Solidity 0.8 checked
  arithmetic, comparisons, boolean `&&`/`||`/`!`, `CallerAddress` (`msg.sender`),
  `BlockHeight`/`Now` via a checked `_toU128` conversion, `AssetMerge` as
  checked addition, `StorageGet`/`StorageTake`/`PutStorage`, events `Emit`,
  `Revert`, bindings and run-time `If`;
- `Stmt::Emit` becomes a Solidity event declaration using the same event name
  and operand types (the same event name must have one consistent signature).
  Events are declared even when the emit is inside a branch;
- handlers become `external` functions named after the CoreIR handler, with
  parameters named `p0`, `p1`, ... and locals `v0`, `v1`, ...;
- `GraphResult` events emitted by graph lowering become ordinary Solidity
  events; the generated functions do not return a value in this prototype.

## Refused with a reason

- non-`anyone` guards (`by role`/`by actor`) and access-control checks;
- queued sends (`CallContract`/`TransferValue`);
- bounded maps (`max_entries`), non-map storage, unsupported numeric widths or
  composite types (`Decimal`, `Vault`, `Option`, `Result`, `BoundedVec`, `unit`);
- `Payment` (payable value handling), `ContractId` (EVM address/text
  representation differs), `HashSha256` (bytes/string conversion pending),
  `VerifySignature` (no Ed25519 EVM precompile), `AssetMint`/`AssetBurn`
  (capability mapping pending);
- Solidity reserved words or invalid identifiers for handlers/events/storage
  suffixes; contract names are sanitized with a `Canvas` prefix.

## Verification

`tests/evm_backend_tests.rs` generates Solidity for the lowered
`simple_arithmetic` and `storage_rw` fixtures, a manually built typed
token-transfer contract (address-keyed amount map, `StorageTake`, bool scalar
map, parameters, arithmetic, event), and a two-state gate (in-state guard,
next-state transition, explicit `SetState`, events). When `frontend/node_modules/solc` is
installed (it is a dev dependency), the test runs `solc` and requires
successful semantic compilation to EVM bytecode with no error diagnostics.
Without the npm install, the test prints a skip message for the semantic compile
check but still checks the generated source shape. Refusal tests cover bounded
maps, role guards, undeclared state references and `Payment`.

`tests/evm_cli_tests.rs` runs the `evm compile` command for the graph fixture
(JSON report, hashes, output file), a CCL asset transfer with `--ccl` (generated
amount-map take/publish Solidity), and a refusal case proving no output is
written for an unsupported contract.

Remaining EVM work is substantial: an EVM execution/differential harness
(same inputs/outcomes as the reference interpreter), artifact/Tauri
integration, access control and account/capability modeling, bounded-map
storage, hash/signature/environment parity, OpenZeppelin and
upgradeable storage layout, and audit/native-tool integration (solc is only
the first gate).
