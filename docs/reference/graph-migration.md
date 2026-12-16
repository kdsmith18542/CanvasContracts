# Graph → CoreIR migration

The first slice of the graph migration described in
[`docs/plan/LANGUAGE_CORE_DESIGN.md`](../plan/LANGUAGE_CORE_DESIGN.md): a
converter from today's `canvas.graph.v1` graphs to CoreIR v1 that reports
behaviour the new rules cannot express instead of silently changing it. The
lowering lives in [`src/core/graph_lowering.rs`](../../src/core/graph_lowering.rs);
canonical CCL text output and the one-time graph → CCL converter live in
[`src/ccl/from_core.rs`](../../src/ccl/from_core.rs) and
[`src/ccl/migrate.rs`](../../src/ccl/migrate.rs) (see
[CCL text syntax](ccl-text.md)).

```rust
use canvas_contracts::core::graph_lowering::lower_graph;

let lowered = lower_graph(&graph)?;      // LoweredGraph { contract, handler_name: "main", notes }
let mut interp = canvas_contracts::core::Interpreter::new(lowered.contract.clone());
let outcome = interp.call(&lowered.handler_name, &[], &Caller::anyone())?;
```

## Converting a graph to CCL text

```rust
use canvas_contracts::ccl::graph_to_ccl;

let migrated = graph_to_ccl(&graph)?;    // MigratedGraph { contract, text, text_hash, handler_name, notes }
// migrated.text parses and lowers back to migrated.contract exactly.
```

`graph_to_ccl` composes `lower_graph` with `ccl::core_to_text`, preserves the
lowering notes (checked arithmetic, folded `If`, missing access-control guard,
`GraphResult` event), and rewrites a non-identifier graph title into a valid
CCL name (`Simple Arithmetic` → `Simple_Arithmetic`) with a note. The printed
text is self-checked: parsing and lowering it must produce the same CoreIR, or
the migration fails instead of emitting text with a different meaning/hash.
Unsupported graphs return `GraphToCclError` carrying the lowering reason.

CLI:

```bash
canvas-contracts ccl migrate --input tests/fixtures/storage_rw.json
canvas-contracts ccl migrate --input tests/fixtures/storage_rw.json --out storage_rw.ccl --json
```

`storage_rw.json` becomes:

```rust
contract Storage_Read_Write {
  storage {
    storage: Map<text, u128>
  }

  handler main()
    by anyone
    uses write(storage), read(storage), emit(GraphResult)
  {
    storage.put("stored_value", 42)
    let v0 = storage.get("stored_value")
    emit GraphResult(v0)
  }
}
```

## Mapping

The whole graph becomes one CoreIR handler named `main` with `by anyone`, no
parameters and no typestate. Message nodes populate `Handler.sends` (delivered
after the handler body), contract `assets` and `Effect::Send(route)` entries.
`lowered.notes` records migration decisions for the safety report / human
reviewer.

| Graph node | CoreIR lowering |
|------------|-----------------|
| `Start`, `End` | flow bookkeeping only |
| `Add`, `Subtract`, `Multiply`, `Divide` | `CheckedBinOp` statements on `u128` values (inputs from connections or non-negative integer properties) |
| `And`, `Or`, `Not` | eager boolean `ExprKind::And`/`Or`/`Not` statements with `CoreType::Bool`; inputs are boolean properties or connected boolean values (for example `ReadStorage` of a `Map<text, bool>` key or another logic node) |
| `If` | constant `condition` property (bool or `"true"`/`"false"`): the active flow branch is lowered, the inactive branch is skipped (matching `GraphExecutor`), with a note. Connected boolean `condition` (for example `ReadStorage` of a `Map<text, bool>` key): lowered to a run-time `Stmt::If` with both branch bodies emitted in order; branch-exclusive nodes run inside the `If` and a shared merge node and its tail are emitted once after it, while branch-specific nodes after a merge are refused. Branch-local value-producing nodes (arithmetic/logic/`ReadStorage`) lower inside the branch: if a shared-tail value-producing node exists it supplies the final `GraphResult`, otherwise each branch appends a conditional `GraphResult` with that branch's last value (or the prior outer last value if the branch adds none). Branch values whose data outputs escape the branch are refused |
| `WriteStorage` | `storage.put(<key>, <value>)` on `storage: Map<text, V>`, where `V` is `u128` for number values, `text` for string values or `bool` for boolean values; `<key>` is a constant string property or a connected dynamic `text` value (dynamic keys are allowed for scalar `text`/`bool` maps, where `put` overwrites in both engines, and refused for amount maps); mixed value types are refused |
| `ReadStorage` | `storage.get(<text key>)`; a constant string key must have been definitely written on every path reaching the read. A connected dynamic `text` key is accepted when the same runtime key operand was definitely written earlier: by an outer scalar `WriteStorage` that dominates the read, by a write earlier in the same dynamic branch, or by both arms writing the same dynamic key before a shared-tail read. Never-written, different-key, one-arm-only-after-merge and non-`text` dynamic keys are refused to avoid `null`-vs-typed-default drift |
| `GetSender` | `bind vN = CallerAddress` with type `CoreType::Address`; a note records that `GraphExecutor` falls back to the zero address while CoreIR aborts with `unauthorized` when the caller has no address |
| `GetContractId` | `bind vN = ContractId` with `CoreType::Text`; a note records that `GraphExecutor` falls back to the zero address while CoreIR aborts with `missing_env` (`name: "contract_id"`) when the call environment has no contract ID. A legacy `contract_id` property override is refused |
| `GetBlockHeight` | `bind vN = BlockHeight` with `CoreType::UInt { bits: 128 }`; a note records that `GraphExecutor` falls back to `0` while CoreIR aborts with `missing_env` (`name: "block_height"`) without an environment height. A legacy `height` property override is refused |
| `GetBlockTimestamp` | `bind vN = Now` with `CoreType::UInt { bits: 128 }` plus `Effect::Now`; a note records that CoreIR reads the deterministic caller `block_timestamp` and aborts `missing_env` (`name: "now"`) without it while `GraphExecutor` returns the local wall clock |
| `HashSha256` | `bind vN = HashSha256 { input }` with `CoreType::Bytes`; `input` is a string property (hashed as UTF-8) or a connected bytes/text/address value. A note records that CoreIR returns the 32-byte digest in `Bytes` while `GraphExecutor` returns the same digest as a lowercase hex string. Missing inputs, non-string properties and connected non-bytes/text values (for example `u128`) are refused |
| `VerifySignature` | `bind vN = VerifySignature { message, signature, public_key }` with `CoreType::Bool`; `message` is a UTF-8 string property (or empty bytes when absent) or a connected bytes/text/address value (such as `DecodeProof.address`), and `signature`/`public_key` are hex-decoded string properties (or empty bytes when absent) or connected `bytes` values. Invalid hex, wrong property types and connected non-`bytes` signature/public-key values are refused. A note records the Ed25519 lowering and that malformed signature/key bytes verify as false. The result port is value-producing and feeds `If` conditions/`GraphResult` |
| `DecodeProof` | constant string `proof_json` property parsed by the shared `proof::parse_dormancy_proof_node` parser and folded into three `ExprKind::Const` binds: `chain_id` and `address` as `CoreType::Text`, `dormant_since_block` as `CoreType::UInt { bits: 128 }`; the node flows through `flow_out` and records a note that runtime proof JSON decoding needs a BaaLS host function. Connected `proof_json` inputs, missing/non-string properties and invalid DormancyProof JSON are refused |
| `CalculateDormancyScore` | six checked `u128` `CheckedBinOp` binds for `(age_score * 4 + liquidity_score * 3 + governance_score * 3) / 10` with fixed 4/3/3 weights and defaults `80`/`70`/`60` for missing inputs; inputs resolve from non-negative integer properties or connected `u128` values and the `dormancy_score` port is `CoreType::UInt { bits: 128 }`. Notes record the legacy `u64` overflow difference and fixed weights |
| `NormalizeDeadCoinRisk` | constant integer `raw_score` property (or default `50`) folded at compile time into two `ExprKind::Const` binds: `normalized_score` (`raw.min(100)`) as `CoreType::UInt { bits: 128 }` and `risk_label` (`>80` `"Abandoned"`, `>50` `"Dormant"`, else `"Active"`) as `CoreType::Text`. Connected/dynamic `raw_score` inputs and invalid properties are refused (CoreIR v1 cannot yield clamped score/label values from a branch) |
| `EmitDormancyOracleResult` | `Stmt::Emit { event: "DormancyOracleResult", data: [] }` plus `Effect::Emit("DormancyOracleResult")`; the `token` value port mirrors the `token_address` text/address input or default `"0x0"` and is typed `CoreType::Text`. The legacy score/label/proof_hash inputs are not included in the empty event payload; non-text token inputs are refused |
| `EmitEvent` | `Stmt::Emit { event: <constant identifier>, data: [] }` plus `Effect::Emit(event)` (and the constant event name as the `event_name` value port); a note records that `GraphExecutor` emits an empty payload. Connected/dynamic or non-identifier `event_name` inputs, connected `event_data` and non-empty/non-object `event_data` properties are refused |
| `Revert` | `Stmt::Revert { reason: <constant string> }`; subsequent flow is unreachable and not lowered, with a note. Connected/dynamic `reason` inputs and missing/non-string `reason` properties are refused |
| `CallContract` | value-less `SendMessage { route: <constant method identifier>, recipient: <contract_address>, value: None }` plus `Effect::Send(route)`; `contract_address` comes from a string property or a connected text/address value. Connected/non-identifier/dynamic methods, connected `arguments`, non-empty `arguments` properties (CoreIR `SendMessage` has no payload field) and nodes inside dynamic branches are refused. The `success`/`output` ports are not produced, and legacy `GraphExecutor` refuses local call execution |
| `TransferValue` | `SendMessage { route: "native", recipient: <recipient>, value: Some(AssetTransfer { asset: "Native", amount }) }` plus `Effect::Send("native")`; `amount` resolves from a non-negative integer property or connected `u128` arithmetic/storage value, `recipient` from a string property or connected text/address value, and asset `Native` is declared as `AssetKind::Coin`. Nodes inside dynamic branches and invalid inputs are refused; legacy `GraphExecutor` refuses local transfers |

- The final value-producing node (the value legacy WASM `main` returned) is
  reported through an `emit GraphResult(<value>)` event so the handler's output
  is observable and comparable with `GraphExecutor`. When dynamic branch arms
  contain the final value-producing nodes and no later shared/outer result node
  exists, the `GraphResult` event is emitted conditionally inside each branch
  (using the branch's last value, or the prior outer last value when that
  branch produces none) instead of after the `If`.
- `uses` collects `write(storage)`, `read(storage)`, `send(route)` and
  `emit(GraphResult)` as used; the lowered contract passes the Lean per-build
  checker.
- Graphs that write storage get a note that `main` is `by anyone` and needs an
  access-control guard before production use.
- Arithmetic is noted as checked `u128` arithmetic: legacy `i64` wrapping and
  overflow behaviour is not preserved.
- Logic nodes are noted as eager boolean connectives (`And`/`Or` evaluate and
  type-check both operands; non-boolean runtime values abort with
  `type_mismatch`), matching the legacy `And`/`Or`/`Not` node behaviour.
- System access nodes read the call environment rather than wall-clock or
  fallback state; notes record the `GraphExecutor` fallback differences
  (zero address, `0`, wall clock) and `Effect::Now` is added for
  `GetBlockTimestamp` so CCL migration prints `uses now`.
- Hash nodes lower to `ExprKind::HashSha256` producing typed `Bytes` digests
  (32 bytes). `GraphExecutor` treats string inputs as UTF-8 bytes and returns
  hex text; the lowering note records the representation difference.
- `DecodeProof` nodes fold their constant `proof_json` property at lowering
  time into `chain_id`/`address` text constants and a `dormant_since_block`
  `u128` constant; connected proof JSON and malformed/missing proof fields are
  refused rather than deferred to a missing host function.
- Local Resurgence nodes lower without new BaaLS host functions:
  `CalculateDormancyScore` becomes checked weighted arithmetic (defaults
  80/70/60, fixed 4/3/3 weights), `NormalizeDeadCoinRisk` folds a constant or
  default `raw_score` into `normalized_score`/`risk_label` constants, and
  `EmitDormancyOracleResult` emits the empty `DormancyOracleResult` event and
  exposes its `token` text output (default `"0x0"`). Connected/dynamic
  `raw_score` is refused; network/external Resurgence nodes still need host
  functions.
- Event nodes lower to `Stmt::Emit` with an empty payload and an `Emit`
  effect; revert nodes lower to `Stmt::Revert` and stop flow (later flow nodes
  are skipped). Notes record both decisions. Event payloads are not modeled by
  legacy `GraphExecutor`, so non-empty payloads are refused rather than
  silently dropped.
- Storage maps are typed. `u128`/asset amount maps accumulate with checked
  addition, so repeated writes to one key are refused; `text` and `bool` maps
  overwrite scalar entries (matching `GraphExecutor`) and repeated writes are
  allowed. Scalar maps get a migration note; `ReadStorage` of a missing key is
  still refused because `GraphExecutor` returns `null` while CoreIR returns a
  typed default (`0`, `false`, empty text/bytes). Reachability is path-sensitive
  across dynamic branches: a constant key is definitely written only if it was
  written on every path reaching the read. Keys written in only one branch do
  not count after the merge; if both arms write the same key, the shared tail
  may read it. Amount-map repeated-write refusal uses may-write (union)
  tracking, so a shared-tail second write after a one-arm write is refused.
- A connected dynamic `ReadStorage` key is safe when the same key value was
  definitely written earlier on every path reaching the read: an outer scalar
  `WriteStorage` dominating the read, a write earlier in the same dynamic
  branch, or both arms writing the same dynamic key before a shared-tail read
  (`storage.put` overwrites, then `storage.get` finds that entry in both
  engines). Such read-after-write graphs lower with a note. One-arm dynamic
  writes are not definite after the merge or in the other branch.

## Refused with a reason (not silently changed)

`lower_graph` returns `GraphLoweringError` naming the node and limitation for:

- **Unsupported node types**: ChronoNode nodes and network/external Resurgence
  nodes (`CheckTokenAge`, `CheckTokenActivityWindow`,
  `CheckLiquidityDormancy`, `CheckGovernanceDormancy`,
  `GenerateDormancyProof`) still need CoreIR operations and BaaLS host
  functions that do not exist yet. `DecodeProof` with a constant `proof_json`
  property, `VerifySignature`, the local Resurgence nodes
  (`CalculateDormancyScore`, constant/default `NormalizeDeadCoinRisk`,
  `EmitDormancyOracleResult`) are supported; connected/dynamic proof JSON is
  refused. `DormancyOracle` lowers completely (constant `DecodeProof`,
  `VerifySignature`, dynamic `If`) and migrates to CCL.
- **Dynamic Resurgence inputs**: `CalculateDormancyScore` input ports must be
  non-negative integer properties or connected `u128` values (non-integer
  properties and connected values of other types are refused);
  `NormalizeDeadCoinRisk` refuses connected/dynamic `raw_score` values because
  the clamped score and label branch cannot yield a value in CoreIR v1; and
  `EmitDormancyOracleResult` only accepts a text/address or string-property
  `token_address` (default `"0x0"`).
- **Non-boolean run-time `If` conditions** (a connected `condition` whose
  CoreIR type is not `bool`, e.g. an `Add` result), **branch-specific nodes
  after a shared merge**, and **branch value outputs used by a node outside
  the branch**. A shared merge node and tail (not only `End`) lower once after
  the `If`; branch-local value-producing nodes lower with either a shared-tail
  final result or conditional branch-local `GraphResult` events, provided
  their values stay inside the branch. Branch value nodes are still refused if
  a later non-branch result-producing node exists outside the branch tail
  (ambiguous final-result ordering).
- **Hash inputs**: `HashSha256` requires a string `input` property or a
  connected `bytes`/`text`/`address` value; missing inputs, non-string
  properties and connected values of other CoreIR types (e.g. `u128`
  arithmetic results) are refused.
- **Event and revert inputs**: `EmitEvent` requires a constant identifier
  `event_name` property (connected/dynamic and non-identifier names are
  refused) and refuses connected or non-empty/non-object `event_data`;
  `Revert` requires a constant string `reason` property (connected reasons and
  missing/non-string properties are refused).
- **System access property overrides**: `GetContractId` with a `contract_id`
  property and `GetBlockHeight` with a `height` property are refused because
  legacy `GraphExecutor` would return the property value while CoreIR reads the
  call environment.
- **Logic node inputs**: `And`/`Or` inputs `a`/`b` (or `Not` input `input`)
  must be boolean properties or connected boolean values; string/number
  properties, missing inputs and connected values whose CoreIR type is not
  `bool` (for example text storage) are refused. Logic nodes inside dynamic
  branches follow the branch-local value rules above (allowed when their
  values stay in the branch, with shared-tail or conditional branch-local
  `GraphResult` final results).
- **Message lowering limitations**: `CallContract` methods must be constant
  identifiers; connected method inputs, connected `arguments`, non-empty
  `arguments` properties, and `CallContract`/`TransferValue` nodes inside
  dynamic branches are refused. `TransferValue` recipients must be strings or
  connected text/address values, and its amount must resolve to a non-negative
  `u128` value.
- **Mixed storage value types**: one graph uses one `storage` map with one
  value type; writing both a text and a `u128` value (or another mix) is
  refused, and `null`/arrays/objects have no CoreIR storage value.
- **Negative integer inputs**: graph lowering uses `u128`.
- **Repeated amount `WriteStorage` to one key**: `GraphExecutor` overwrites,
  while CoreIR amount-map `put` accumulates; repeated scalar text/bool writes
  are allowed because `put` overwrites them in both engines.
- **`ReadStorage` before any write of that key**: `GraphExecutor` reads `null`
  while CoreIR returns a typed default. A write inside only one dynamic branch
  is not a definite write after the merge (or in the other branch); it becomes
  definite only when both arms write the key.
- **Connected (dynamic) storage keys**: `WriteStorage` accepts a connected
  `text` key for scalar `text`/`bool` maps (overwriting entries in both
  engines) and refuses connected keys for amount maps because `GraphExecutor`
  overwrites while CoreIR amount-map `put` accumulates. Non-`text` connected
  keys (for example `GetSender` addresses) are refused. `ReadStorage` accepts
  a connected dynamic `text` key only after the same runtime key was definitely
  written on every path reaching the read (outer dominating write, same-branch
  write, or both arms writing the key before a shared-tail read);
  missing/unmatched keys and one-arm-only keys after a merge are refused
  because `GraphExecutor` returns `null` for missing keys while CoreIR returns
  typed defaults.
- **Cycles**.

## Fidelity tests

`tests/graph_lowering_tests.rs` runs each lowered graph through both
`GraphExecutor` (legacy) and the CoreIR reference interpreter and compares:

- final storage (`GraphExecutor` JSON storage vs the CoreIR `storage` map
  with tagged text keys decoded back to strings and typed values — `u128`,
  text, bool — compared as JSON);
- the final value (`GraphExecutor` last `result`/`value` trace output vs the
  `GraphResult` event);
- success, and acceptance of the lowered contract's canonical CBOR by the Lean
  per-build checker (`core_cli check`) when available.

Covered fixtures: `simple_arithmetic` (value 30), `multi_arithmetic` (6),
`storage_rw` (value 42, `stored_value = 42`), `branching_true` /
`branching_false` (string storage `branch_result = "true_path"` /
`"false_path"` through constant `If` folding), plus synthetic graphs for
constant `If` branches (only the active branch is lowered), dynamic `If` on a
stored boolean flag (both true/false outcomes, shared `End`, nested CCL
`if` migration), dynamic `If` branches merging into a shared non-`End` tail
(emitted once after the `If`, both outcomes, CCL round-trip), dynamic `If`
branches with branch-local arithmetic/`ReadStorage` value nodes consumed
inside the branch while a shared-tail read supplies the final result (both
outcomes, GraphExecutor/Lean/CCL fidelity), dynamic branches whose final
result is produced by arithmetic/`Not` nodes inside the arms with conditional
branch-local `GraphResult` events (both outcomes, GraphExecutor/Lean/CCL
fidelity) and branch-value escape refusal, connected
dynamic text write keys on scalar maps (both `GraphExecutor` engines agree on
storage), boolean/string scalar writes, repeated scalar overwrite,
mixed-type refusal, dynamic-key/amount-map and non-text-key refusals, a read →
add arithmetic flow (`42 + 8 = 50`), an empty
`Start → End` no-op, `And`/`Or` truth-table properties and `Not` graphs (CCL
migration and Lean checker included), connected boolean logic (`ReadStorage`
→ `Not` → `And` → `Or`) feeding a dynamic `If` for both true and false branch
outcomes, system access graphs (`GetContractId`/`GetBlockHeight`/
`GetBlockTimestamp` writing storage with environment-driven values, `uses now`
migration and `missing_env` aborts), `EmitEvent` graphs (empty payload events,
`uses emit(...)` and `emit Event()` CCL migration), `Revert` graphs
(interpreter `Reverted` aborts, GraphExecutor trace failure and `revert
"reason"` CCL migration), `HashSha256` graphs (`Map<text, bytes>` storage,
`sha256("abc")` CCL migration, GraphExecutor hex string vs CoreIR `Bytes`
digest comparison), `DecodeProof` graphs with constant proof JSON (text outputs
written to storage and `dormant_since_block` feeding arithmetic, with exact
`Const` bind shape checks), `DormancyOracle` end to end (GraphExecutor vs
interpreter fidelity, exact `VerifySignature` bind shape, valid signature takes
the write branch and tampered signatures skip it), local Resurgence graphs
(`CalculateDormancyScore` defaults and connected inputs with exact
`CheckedBinOp` shape, `NormalizeDeadCoinRisk` clamp thresholds/labels/default
and exact `Const` shape, `EmitDormancyOracleResult` empty event and default or
`DecodeProof`-derived token output with event/storage fidelity and WASM
compilation), and refusal cases for every limitation above including
non-boolean logic inputs, logic nodes inside dynamic branches, legacy
system-access property overrides, dynamic/event-payload/revert inputs,
missing/non-hashable hash inputs, invalid/connected `DecodeProof` proof JSON,
invalid hex/wrong-typed `VerifySignature` inputs, non-`u128`
`CalculateDormancyScore` inputs, connected/invalid `raw_score` and non-text
`EmitDormancyOracleResult` tokens.

Message nodes cannot be compared against `GraphExecutor` because legacy
`CallContract`/`TransferValue` refuse local execution and `GetSender` falls
back to the zero address. Their lowering is instead verified directly: the
`GetSender` zero-address note and `CallerAddress` bind, `CallContract`
value-less messages with text/`sender` recipients, `TransferValue` native
sends with property/arithmetic/`sender` operands and the declared `Native`
coin, runtime queued sends and caller-address aborts in the CoreIR interpreter,
Lean checker acceptance of the canonical CBOR, and CCL migration round-trips.
Refusals cover dynamic/connected/non-identifier methods, connected and
non-empty arguments, missing/non-string/wrong-typed recipients, negative
amounts and message nodes inside dynamic branches.

System access nodes are similarly verified without `GraphExecutor` equality
because the legacy nodes return fallback values (`GetContractId` zero address,
`GetBlockHeight` `0`, `GetBlockTimestamp` local wall clock). Tests compare the
`GraphExecutor` fallbacks with the lowering notes, run the CoreIR interpreter
with explicit `Caller` environments (including `missing_env` aborts for each
field), and check Lean acceptance and CCL migration (`contract_id`,
`block_height`, `now`, `uses now`) round-trips.

## Tests for the CCL conversion

`tests/ccl_migration_tests.rs` runs `graph_to_ccl` over the supported
fixtures (`simple_arithmetic`, `multi_arithmetic`, `storage_rw`,
`branching_true`, `branching_false`, `dormancy_oracle`), checks the canonical
text fixed point, lowerings equal direct `lower_graph` output (modulo
sanitized name), notes are preserved, and the Lean checker accepts the
migrated contract's canonical CBOR. It also checks the refusal reason for
`mixed_storage`, contract identifier sanitization, and the `ccl migrate`/
`ccl format` CLI commands.

## Not yet done

- `artifact build` emits `contract.wasm` through the CoreIR WASM back end
  (`src/core/wasm_backend.rs`) for lowerable graphs, alongside `core.cbor` and
  the deterministic `core_ir` safety-report section. The Lean checker is
  mandatory for lowerable builds (`core-check.json` with `checker_sha256`
  bound in `manifest.validation.core_check_hash`). Graphs outside the CoreIR
  subset record `not_lowerable` with the reason and keep the legacy graph →
  AST → WASM path (for example `mixed_storage`, which mixes `u128` and `text`
  values in one map). Lowerable CoreIR forms the WASM back end
  does not support yet (for example queued sends from `CallContract`/
  `TransferValue`, since `baals-wasm-v1` has no send host function) fail the
  build with a back-end reason instead of falling back. Retiring the legacy
  path waits for the remaining nodes and back-end features.
- Converting the remaining nodes (ChronoNode nodes, network/external Resurgence
  nodes and dynamic `DecodeProof`) comes with the back-end and library work;
  those graphs are refused by both `lower_graph` and `graph_to_ccl` with
  reasons. Local Resurgence nodes (`CalculateDormancyScore`, constant/default
  `NormalizeDeadCoinRisk`, `EmitDormancyOracleResult`) now lower to CoreIR
  arithmetic, constants and the empty `DormancyOracleResult` event. Dynamic
  branches with shared non-`End` tails, branch-local value
  nodes (under a shared-tail result or with conditional branch-local
  `GraphResult` events) now lower, and connected dynamic text write keys work
  for scalar storage maps; a connected dynamic `ReadStorage` key lowers when
  the same runtime key was written earlier by an unconditional scalar
  `WriteStorage`. Constant `DecodeProof` graphs lower to CoreIR
  `Const` binds, and `VerifySignature` lowers to `ExprKind::VerifySignature`
  and `env.baals_verify_signature` (so `DormancyOracle` builds through the
  CoreIR back end). The CoreIR WASM back end supports multiple handlers, typed
  parameters (`uint`/`int`/`bool`/`text`/`address`/`bytes`), linear amount
  operations (`StorageTake`/`AssetMerge`), typestate (`in_state`/`next_state`/
  `SetState`), `int`/`unit` values and keys, and `text`/`address`/`bytes`/
  `u128`/`int`/`bool` storage keys, including bounded `Map<K, V, N>` maps
  (`max_entries` enforced with reserved count/presence keys), but still refuses
  `AssetMint`, non-`anyone` guards, queued sends and unsupported
  parameter/key/value types. CLI `compile` uses the CoreIR back end for
  lowerable graphs and keeps the legacy path for the rest.
