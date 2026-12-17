# CoreIR v1 (`canvas.core.v1`)

CoreIR is the shared, typed core form described in
[`docs/plan/LANGUAGE_CORE_DESIGN.md`](../plan/LANGUAGE_CORE_DESIGN.md). Every
front end (canvas or text) is meant to lower to it, every safety check runs on
it, and every back end translates it. The Rust implementation lives in
[`src/core/`](../../src/core).

> **Status (Phase 2):** the CoreIR data model, canonical CBOR encoding and hash,
> the executable Rust reference interpreter (`src/core/`), the Lean 4 reference
> semantics with Token/Escrow scenarios (`lean/`, Lean 4.36.0, `lake build`),
> the Rust ↔ Lean differential harness (`src/core/differential.rs` +
> `lean/CanvasCore/Differential.lean`), and the per-build Lean checker over
> canonical CBOR (`lean/CanvasCore/Cbor.lean`, `Checker.lean`,
> `core_cli check`), the CCL text front end (parser, canonical
> formatter, lowering to CoreIR, self-checked CoreIR printing and graph to CCL
> migration; see [`ccl-text.md`](ccl-text.md)) and the graph → CoreIR migration
> slice (arithmetic, boolean `And`/`Or`/`Not`, constant/run-time `If`, typed
> `Map<text, u128 | text | bool>` storage, environment reads `GetSender`/
> `GetContractId`/`GetBlockHeight`/`GetBlockTimestamp`, `HashSha256`,
> `VerifySignature`, constant `DecodeProof`, local Resurgence nodes
> (`CalculateDormancyScore`, constant/default `NormalizeDeadCoinRisk`,
> `EmitDormancyOracleResult`), `EmitEvent`, `Revert`, `CallContract` and
> `TransferValue` messages; see [`graph-migration.md`](graph-migration.md)) are
> implemented and tested. `artifact build` emits canonical `core.cbor` for
> lowerable graphs, records a deterministic `core_ir` safety-report section,
> requires the Lean `core_cli` checker (see below), and emits `contract.wasm`
> through the CoreIR WASM back end (`src/core/wasm_backend.rs`,
> `baals-wasm-v1`). Still to come: converting the remaining graph node types
> (ChronoNode nodes, network/external Resurgence nodes and dynamic
> `DecodeProof`), extending the WASM back end to the rest of CoreIR (sends,
> bounded-map `max_entries`, `AssetMint`, `AssetBurn`, `Payment`), and
> retiring the legacy graph → AST → WASM fallback for non-lowerable graphs.

## Data model

| Type | Purpose |
|------|---------|
| `CoreContract` | `schema`, `name`, `assets`, `roles`, `states`, optional `initial_state`, `storage`, `handlers` |
| `Handler` | `by` guard, `uses` effects, optional `in_state`/`next_state`, `params`, A-normal `body`, queued `sends` |
| `Stmt` | `Bind { result, linear, expr }`, `PutStorage { map, key, value }`, `SetState { state }`, `Emit { event, data }`, `Revert { reason }`, `If { condition, then_body, else_body }` (run-time bool branch; branch-local binds are scoped) |
| `ExprKind` | `Const`, `Param`, `CallerAddress`, `ContractId`, `BlockHeight`, `Now`, `Payment`, `CheckedBinOp`, `Compare`, `And`, `Or`, `Not`, `HashSha256`, `VerifySignature`, `ChronoQuery`, `StorageGet`, `StorageTake`, `AssetMint`, `AssetMerge`, `AssetBurn`, `ContractView` |
| `Effect` | `Read(field)`, `Write(field)`, `Send(route)`, `Emit(event)`, `Now` |
| `CallerSpec` | `Anyone`, `Role(name)` (brings `Cap<Role>` into scope), `Actor(name)` |
| `CoreType` | unsigned/signed ints, `Decimal<D>`, `Bool`, `Bytes`, `Text`, `Address@chain`, `Asset`, `Vault`, `Cap<Role>`, `Map`, `BoundedVec`, `Option`, `Result` (no floats, no null) |

Bodies are first order and in A-normal form: every intermediate value is bound
to a `ValueId`. `Bind { linear: true, .. }` marks a linear value (a coin, vault
or payment) that must be consumed exactly once. Every storage operation names
its map and key; every mint names its asset and capability role.

## Canonical bytes and hash

`CoreContract::canonical_bytes()` encodes the contract with **deterministic
CBOR** (RFC 8949 core deterministic encoding):

- shortest-form integer arguments (major types 0 and 1);
- definite lengths only; no tags, floats or indefinite items;
- maps are definite-length with keys sorted bytewise by their *encoded* form
  (RFC 8949 section 4.2.1), so insertion order never changes the bytes;
- duplicate map keys are rejected (`CborError::DuplicateMapKey`);
- structs are CBOR maps with text keys; `None` option fields are omitted;
- tagged enums are CBOR arrays `["tag", payload...]`;
- `u128`/`i128` literals are 16-byte big-endian byte strings inside their tag.

`CoreContract::core_ir_hash()` returns `sha256:<hex>` of the canonical bytes.
The safety report is meant to carry this hash so a bundle proves which core
form it came from.

```rust
use canvas_contracts::core::CoreContract;

let contract = CoreContract::new("Token");
let bytes = contract.canonical_bytes().unwrap();   // deterministic CBOR
let hash = contract.core_ir_hash().unwrap();       // "sha256:..."
```

Encoding primitives are tested against RFC 8949 Appendix A vectors; CoreIR hash
tests check stability and sensitivity to contract changes.

## Storage schema compatibility

`core::schema::check_schema_compatibility(&old, &new)` checks that a new
contract version preserves the old storage meaning: old storage fields must
keep their exact order, names and types (new fields may only be appended at
the end), old states must keep their exact order (new states may only be
appended), the effective initial state (`initial_state`, or the first declared
state when omitted) must stay the same, and duplicate field/state names are
refused. It returns a deterministic `SchemaCompatibility` report with
`compatible`, field counts, `added_fields`, `added_states` and `violations`.
The CLI exposes the same check as `ccl check-upgrade --old <old.ccl> --new
<new.ccl> [--json]`; the JSON report uses schema `canvas.schema-compat.v1`.

## Static value-flow analysis

`core::value_flow::analyze_value_flow(&CoreContract)` computes conservative
outgoing value-flow bounds per handler (`ValueFlowReport`, schema
`canvas.value-flow.v1`): each `SendMessage` gets a `SendFlow` with `route`,
optional `asset` and inclusive `[min, max]` (`u128` decimal strings in JSON),
and value-bearing sends are summed per asset into `AssetFlowTotal` bounds
(`max: null` means the total can exceed `u128::MAX`). The abstract domain is
intervals over `u128`: literals are exact, parameters/storage reads/environment
reads are `[0, u128::MAX]`, checked arithmetic uses saturating interval
operations, `if` joins branches unless the condition is a constant boolean,
`StorageTake`/`AssetMint` keep their `amount` interval and `AssetMerge` adds
both operands. `ccl::value_flow` attaches CCL `limit` comparisons using
statically evaluated constant bounds (`within_limit`, `exceeds_limit`,
`unproven`); see [CCL text syntax](ccl-text.md#value-flow-analysis) and CLI
`ccl analyze`. For graphs that lower to CoreIR, `artifact build` embeds the
deterministic `value_flow` report in `safety-report.json` (and therefore under
the signed report hash); `artifact verify` recomputes it from the graph's
canonical CoreIR and rejects a missing or tampered section, while
`not_lowerable` reports must omit it.
`artifact verify --manifest <new> --upgrade-from <previous>` applies the same
check to two artifact bundles (manifest paths or packed archives) after
verifying the new bundle and checking both bundles' graph/safety-report/
`core.cbor` consistency; incompatible upgrades fail with the joined violation
messages and compatible verification prints the added fields/states.

## Reference interpreter

`core::Interpreter` executes one handler call at a time and enforces the core
rules that the Lean semantics will define:

- **Guards:** `by anyone` always passes; `by role R` requires the caller to hold
  `R` and grants only `Cap<R>`; `by actor A` requires the caller address to
  match `caller.actors[A]`; `in_state` must equal the current typestate.
- **Checked arithmetic:** unsigned and signed `Add`/`Sub`/`Mul`/`Div`/`Rem`
  abort with `Overflow`, `Underflow` or `DivideByZero` instead of wrapping.
  Signed division and remainder truncate toward zero; `i128::MIN / -1` and
  `i128::MIN % -1` both abort with `Overflow` in the Rust and Lean
  interpreters (and trap in the WASM back end).
- **Environment reads:** `CallerAddress` reads `caller.address` (aborting
  `unauthorized` when missing); `ContractId`, `BlockHeight`, `Now` and
  `Payment` read `caller.contract_id` (text), `caller.block_height` (uint),
  `caller.block_timestamp` (uint) and `caller.payment` (uint), aborting with
  `missing_env` (`name` = `contract_id`, `block_height`, `now` or `payment`)
  when the call environment omits them. `Payment` is bound as a linear value in
  CCL (`payment`) and consumed exactly once; it is not an effect. The Lean
  checker and CCL front end require any handler reading `Now` to declare the
  `Now` effect (`uses now`).
- **Boolean connectives:** `And { left, right }`, `Or { left, right }` and
  `Not { operand }` evaluate their operands eagerly (both operands of `And`/
  `Or` are evaluated and consumed before the result is computed; there is no
  short-circuiting). Non-boolean operands abort with `type_mismatch`
  (`expected: "bool"`), checking `left` before `right` for `And`/`Or`.
- **SHA-256:** `HashSha256 { input }` hashes a `Bytes` value as raw bytes or a
  `Text` value as its UTF-8 bytes and returns the 32-byte digest as `Bytes`
  (the Lean reference interpreter implements SHA-256 in pure Lean and is
  checked against Rust `sha2` by differential tests). Other operand types
  abort with `type_mismatch` (`expected: "bytes or text"`).
- **Ed25519 `VerifySignature`:** `VerifySignature { message, signature,
  public_key }` (CBOR/JSON tag `verify_signature`) evaluates `message` as
  `Bytes` or UTF-8 `Text`, requires `Bytes` for `signature` and `public_key`
  (other types abort `type_mismatch` with `expected: "bytes"`), and returns a
  `Bool`: true when the Ed25519 signature is valid, false for an invalid
  signature or malformed signature/public-key bytes. Rust verifies with
  `ed25519-dalek`; the Lean reference semantics models verification as a BaaLS
  host oracle (`Caller.verifiedSignatures`), and differential scenarios supply
  the actually-valid triple in `CallerJson.verified_signatures` so both
  interpreters agree.
- **Read-only views `ContractView`:** `ContractView { contract, method, args,
  returns }` (CBOR `["contract_view", contract, method, [args], returns]`)
  runs `method` on another contract read-only and yields its result typed
  `returns` (`uint`, `int` or `bool`). The interpreters take answers from
  the host (`Caller.views` in Rust, `Caller.viewResults` in Lean, and
  `CallerJson.views` in differential scenarios): a matching answer of the
  declared type is the result, a failed callee or another type reverts
  `VIEW_FAILED`, and an unanswered view aborts `missing_env("contract_view")`.
  The CoreIR WASM back end calls `env.baals_view_contract`, which runs the
  callee with storage writes, nested calls and value refused and its side
  effects discarded, so a view cannot reenter the caller's state. The view
  reads the callee's result: 8 bytes, or 16 for a uint/int beyond 64 bits.
  The EVM back end compiles it to a checked `staticcall` of
  `method(<arg types>)` (see [EVM back end](evm-backend.md)).
- **Linear values:** a value bound with `linear: true` must be consumed exactly
  once by a later operand (storage put, send, merge, burn). Reusing it aborts
  with `LinearUsedTwice`; leaving it unconsumed aborts with `LinearDropped`.
- **Typed storage maps:** each `Map<K, V>` storage field stores values of its
  declared `V`. `uint` and `asset` maps are amount maps: missing keys read
  `0`, `PutStorage` adds a `uint` with checked addition (overflow aborts) and
  `StorageTake` subtracts with an insufficient-balance abort. Scalar maps
  (`text`, `bool`, `bytes`, `int`, `unit`, `address`) overwrite on
  `PutStorage`, return typed defaults when missing (`false`, `""`, empty
  bytes, `0`) and abort with a type mismatch on wrong-typed puts or `take`.
  A map with `max_entries: Some(max)` enforces capacity when `PutStorage`
  inserts a **new** key (aborting with `MapFull { map, max }` / JSON
  `map_full` when the map already holds `max` entries); updates to an existing
  key are allowed at capacity, and `StorageTake` freeing an entry makes room
  again. CCL spells bounded maps `Map<K, V, N>`. Rust and Lean interpreters
  enforce this in lockstep, and the CoreIR WASM back end enforces the same
  rule with reserved count/presence keys (see
  [`WASM back end`](#wasm-back-end-baals-wasm-v1)); a capacity violation traps
  the WASM call (atomic rollback), while the reference interpreters return
  `MapFull { map, max }` / `map_full`.
- **Conditionals:** `Stmt::If { condition, then_body, else_body }` evaluates a
  boolean operand and executes one branch with the same frame (storage,
  typestate, events, env); a non-boolean condition aborts with `type_mismatch`.
  Branch-local bindings are scoped to their branch.
- **Storage amounts:** `StorageTake { map, key, amount }` removes an amount and aborts
  with `InsufficientBalance { map, available, requested }` if the balance is
  too small; `PutStorage` adds a `uint` into the map entry with a checked add.
- **Capabilities:** `AssetMint` and `AssetBurn` require their asset to be
  declared and the capability role named in the expression to have been
  granted by the handler's `by role` guard. `AssetBurn { asset, cap, value }`
  consumes `value` as a `uint` operand (normally a linear binding) and yields
  `unit`; a non-`uint` value aborts with `type_mismatch`.
- **Typestate:** `SetState` and `next_state` must name a declared state; a
  handler with `in_state` refuses to run in any other state (`WrongState`).
- **Atomicity and messages:** the handler body runs against a working copy of
  storage and state. Outgoing `sends` are evaluated after the body and only
  returned in `HandlerOutcome` when the whole call succeeds. Any abort discards
  storage, state, events and queued messages. `Stmt::Revert { reason }` is an
  explicit abort: the call fails with `Reverted(reason)` (JSON `reverted` with
  the constant `reason`) and nothing from the call is committed.

The tests build the design document's `Token` and `Escrow` examples in CoreIR
and cover conservation on mint/transfer, insufficient-balance atomicity,
minter-role checks, overflow/underflow/division by zero, dropped and reused
linear coins, actor guards, typestate transitions and queued sends.

## Lean 4 reference semantics

[`lean/`](../../lean) holds the Lean 4 model of the same CoreIR (`CanvasCore.Types`)
and an executable reference interpreter (`CanvasCore.Semantics`) that mirrors
the Rust rules: guards, checked 128-bit arithmetic (signed division/remainder
truncated toward zero, with `i128::MIN / -1` and `i128::MIN % -1` rejecting as
overflow), linear-value use counting, storage maps keyed by tagged
big-endian/UTF-8 bytes, capability-gated minting/burning, typestate and atomic
queued sends. `CanvasCore.Examples` defines the same `Token` and `Escrow` contracts in
Lean and checks their scenarios at compile time with `#guard`.
`CanvasCore.Proofs` proves access-control and capability lemmas
(`authorize_capabilities_sound`: every granted capability is the handler's
`by role`; `anyone`/actor guards grant none; successful `AssetMint`/`AssetBurn`
requires a declared asset and the granted capability; successful `AssetBurn`
returns `unit`), checked-amount bounds/conservation (`checkedAddU_le_max`,
`checkedAddU_ge_left`/`_ge_right`, `checkedSubU_conserves`/`_le_left`,
`checkedMulU_le_max`, `evalExpr_assetMint_result` returning exactly the amount
operand, and `evalExpr_assetMerge_result` returning the checked sum), linear
use (`evalOperand_var_linear_consumes_once`, `_consumed_aborts`,
`_not_consumed_missing`, `evalOperand_lit_preserves_linear`), typestate/guard
and handler rules (`runCall_wrong_state`, `runCall_ok_in_state`,
`runCall_in_state_matches`, `runHandlerBody_unauthorized`,
`runHandlerBody_arity_mismatch`, `runHandlerBody_linear_dropped_of_body`,
`runHandlerBody_ok_next_state`, `runHandlerBody_ok_no_next_state`,
`runHandlerBody_ok_unknown_next_state`, `runCall_ok_next_state`,
`Interpreter_call_unknown_handler`), message-evaluation isolation
(`evalOperand`, `execSend` and `execSends` never modify storage, typestate,
events, capabilities or the contract), messages-after-commit
(`execSend_appends_sends`, `execSends_appends_sends`,
`runHandlerBody_messages_after_commit`: sends only append to the queue and the
returned storage/events/state are the post-body values), and checker
effect/linear violation lemmas (`useOperand_preserves_violations`,
`useOperand_linear_reuse_violation`,
`checkStorageRead_undeclared_map`, `checkStorageRead_missing_read_effect`,
`checkExpr_now_missing_effect`), and expression-level honest-effects
preservation (`PreservesWorld`: `evalOperand_preserves_world_fields` and
`evalExpr_preserves_world_fields` show no expression can change contract,
capabilities, typestate, queued sends or emitted events; only storage can
change, via `StorageTake`), and bounded execution: `execStmt`/`execStatements`
are total by well-founded recursion on `sizeOf` instead of `partial def`,
`ite_branch_size_lt` proves the `If` branch measure decreases, and
`execStatements_nil`, `execStatements_cons_ok` and `execStmt_ite_ok` show
loop-free execution is structural and an `If` executes exactly one branch.
Statement-level effect preservation is proved by `Meta` and
`evalOperands_preserves_world_fields`/`execStmt_preserves_meta`/
`execStatements_preserves_meta`: successful statements never change the
contract, granted capabilities or queued send list (only storage, typestate,
events, env and linear bookkeeping may change). Checker completeness lemmas
cover the top-level contract rules: `checkContract_rejects_unsupported_schema`,
`checkContract_rejects_undeclared_initial_state`,
`checkCoreType_undeclared_asset` and
`checkContract_rejects_storage_undeclared_asset` (using
`mem_foldl_append_of_mem`), and `checkCoreType` is now a total structural
definition. `checkStmt`/`checkStmts` are also total (well-founded on `sizeOf`),
with handler-body effect violation lemmas:
`foldl_useOperand_preserves_violations`,
`checkStmt_putStorage_undeclared_map`,
`checkStmt_putStorage_missing_write_effect`,
`checkStmt_setState_undeclared` and `checkStmt_emit_missing_effect`.
Violation-preservation soundness is proved for `useOperand`,
`checkStorageRead`, `checkExpr`, `checkStmt`, `checkStmts`, `checkSend` and
fold helpers (`foldl_checkStmt_preserves_violations`,
`foldl_checkSend_preserves_violations`); linear-drop completeness is exposed
by `foldl_addViolation_preserves_violations` and
`linearDropped_mem_foldl`. Checker state invariants
(`useOperand_contract`/`_handler`, `checkExpr_contract`/`_handler`,
`checkStmt_contract`/`_handler`, `checkSend_contract`/`_handler` and fold
variants) show checking never changes the contract or handler being checked.
`checkHandler` is factored into `handlerStart`, `handlerAfterBody`,
`handlerAfterSends` and `finalizeHandlerCheck` (same behavior); handler-level
completeness lemmas show unknown-role, undeclared in/next-state,
linear-dropped, missing `send(route)` effect and undeclared send-asset
violations reach `checkHandler`, and `checkContract_rejects_handler_violation`
(with corollaries) lifts any of them to `checkContract` when the handler is in
`contract.handlers`. `stmtBindIds`/`stmtBindIdsList` are total well-founded
definitions; duplicate-binding completeness (`duplicateNatIds_mem_of_occurs_twice`,
`checkHandler_duplicate_binding_of_allBindIds`,
`checkHandler_duplicate_binding_of_two_stmts`,
`checkHandler_duplicate_binding_of_two_binds` and
`checkContract_rejects_handler_duplicate_binding`) shows two bind locations
(including nested branches) with the same value ID produce
`Violation.duplicateBinding`. Branch checking is factored into
`branchOuterIds`, `branchOuterLinearLive`/`_Consumed`, `branchOuterBalanced`
and `branchLinearViolations`; branch linear-balance completeness
(`branchOuterBalanced_eq_false_of_live`/`_of_consumed`,
`checkStmt_ite_unbalanced_then`/`_else`,
`checkHandler_ite_unbalanced_then`/`_else`,
`checkContract_rejects_ite_unbalanced_then`/`_else`) shows a then/else
branch whose filtered outer linear state fails `branchOuterBalanced` yields
`Violation.unbalancedBranchLinear` in `checkStmt`/`checkHandler`/`checkContract`.
Branch-local dropped linear values are covered by `branchLocalIds` and
`mem_branchLinearViolations_dropped` (a branch-local bound ID still in
`linearLive` yields `Violation.linearDropped`), lifted through
`checkStmt_ite_local_linear_dropped_then`/`_else`,
`checkHandler_ite_local_linear_dropped_then`/`_else` and
`checkContract_rejects_ite_local_linear_dropped_then`/`_else`.
Acceptance soundness (`checkContract contract = []`) is proved for the
covered rule classes: `checkContract_accepts_schema`,
`checkContract_accepts_initial_state`, `checkContract_accepts_storage_asset`,
`checkContract_accepts_handler` and `checkContract_accepts_no_handler_violation`,
plus `checkContract_accepts_handler_role`, `_handler_in_state`/`_next_state`,
`_no_linear_live`, `_handler_send_effect`/`_send_asset`,
`_no_duplicate_bindings`,
`checkContract_accepts_ite_balanced_then`/`_else`,
`checkContract_accepts_ite_no_local_linear_dropped_then`/`_else`,
`checkContract_accepts_no_body_step_violation`, and aggregated
`checkContract_accepts_core_invariants` /
`checkContract_accepts_handler_invariants`. Duplicate-name checking is also
covered: `duplicateNames_mem_of_occurs_twice` and `duplicateNames_sound`
(decomposition into two occurrences), reject lemmas
`checkContract_rejects_duplicate_handler_names`/`_storage_field_names`, and
acceptance uniqueness `checkContract_accepts_no_duplicate_handler_names`/
`_storage_names` plus `checkContract_accepts_handler_names_distinct`/
`_storage_names_distinct`. Expression/operand completeness is covered by
`useOperand_param_out_of_range`, `useOperand_missing_value`/`_linear`,
`checkExpr_param_out_of_range`,
`checkExpr_assetMint_undeclared_asset`/`_capability_not_granted`,
`checkExpr_assetMerge_undeclared_asset` and the matching
`checkExpr_assetBurn_*` lemmas. `CanvasCore.Semantics` proves the arithmetic
and contract facts (`maxU128_add_one_overflows`, `checkedSubU_underflow`,
`checkedRemI_min_neg_one_overflows`, `call_keeps_contract`).

```bash
cd lean && lake build   # Lean 4.36.0 via elan; pinned in lean/lean-toolchain
```

Run `lake build` in `lean/` alongside `cargo test`; a failing `#guard` or
theorem fails the build.

## Differential harness (Rust ↔ Lean)

`src/core/differential.rs` defines a JSON `Scenario` (`contract`,
`initial_balances`, `calls` with handler, `Value` args and caller) and a
normalized `ScenarioOutcome` (`results` per call with ok/state/sends/events/
error, final `state`, sorted storage snapshot with hex-encoded tagged keys and
typed `value` objects — uint amounts as decimal strings, text, bool, bytes).
`run_scenario` executes it on the Rust interpreter. In Lean,
`CanvasCore.Differential` decodes the same JSON, runs `Interpreter.call` and
prints the same outcome shape via the `core_cli` executable
(`lean/Main.lean`). `128`-bit amounts are decimal strings on the wire because
`serde_json` numbers are 64-bit.

`tests/lean_differential_tests.rs` serializes each scenario, runs
`lean/.lake/build/bin/core_cli`, and asserts the Lean JSON equals the Rust
JSON for:

- **token** — mint, transfers, insufficient balance, unauthorized mint,
  unknown handler (6 calls);
- **escrow** — actor guard, arbiter-only release, queued send + event,
  release-once typestate, atomic abort (6 calls);
- **linear_rules** — dropped and reused linear coins leave storage untouched
  (3 calls);
- **toolbox** - every `CoreType` variant, every expression form (including
  linear `Payment` with caller payment values and missing-payment abort, and
  linear `AssetBurn` with authorized burn and unauthorized abort), abort
  reasons, `u128`/`i128` edge cases, truncated signed division and remainder
  (including `i128::MIN % -1` overflow) and key encodings for
  bytes/text/bool/int keys (38 calls).
- **typed_storage** - `Map<text, text>` and `Map<text, bool>` defaults,
  overwrites, wrong-type put/take aborts and atomic failure (12 calls).
- **bounded_maps** - `Map<text, u128, 2>` and `Map<text, text, 1>` fill to
  capacity, reject new keys with `map_full`, allow existing-key updates, and
  free capacity when `take` removes an entry (9 calls).
- **conditional** — `Stmt::If` true/false branch execution with branch-local
  binds/events/storage, non-boolean condition abort (4 calls).
- **messages** — value-less outgoing calls, `Native` asset transfers with
  literal/parameter/`CallerAddress`/arithmetic operands, and a send amount
  type mismatch that aborts atomically before any message is queued (4 calls).
- **logic** — eager `And`/`Or`/`Not` truth tables, left/right non-boolean
  `type_mismatch` aborts, and eager evaluation of the right operand even when
  the left side already decides the result (8 calls).
- **environment** — `ContractId`/`BlockHeight`/`Now` reads, environment-based
  branching and `missing_env` aborts for each field (6 calls).
- **events** — `Stmt::Emit` with empty and operand payloads, `Stmt::Revert`
  after a storage write (atomic abort leaves storage untouched), revert inside
  an `If` branch and the non-reverting branch (5 calls).
- **hash** — `HashSha256` over text, empty bytes, a parameter bytes value and
  a 64-byte multi-block message matching Rust `sha2`, plus the non-hashable
  operand `type_mismatch` abort (5 calls).
- **signature** — `VerifySignature` with a real valid Ed25519 signature,
  tampered signature, malformed bytes, text and bytes messages, and the
  non-message/non-bytes `type_mismatch` aborts (6 calls; 105 total across all
  scenarios).

The tests skip with a printed line when no Lean runner is built; set
`CANVAS_REQUIRE_LEAN=1` to make a missing runner fail.

## Per-build Lean checker

Translation validation: the Rust front end emits canonical CBOR, and a small
Lean program re-checks the core form before a build is accepted.

- `lean/CanvasCore/Cbor.lean` decodes the deterministic CBOR subset emitted by
  `src/core/cbor.rs` and **refuses non-canonical input**: non-minimal integer
  arguments, indefinite lengths, map keys not strictly ascending by encoded
  bytes (including duplicates), invalid UTF-8, tags, undefined simple values,
  trailing bytes and truncation.
- `lean/CanvasCore/Checker.lean` maps the CBOR to `CoreContract` and checks:
  - `by role` names a declared role; only that role's capability is in scope,
    and `assetMint … cap` must use a capability in scope;
  - every asset referenced by handlers, storage types and sends is declared;
  - storage operations target declared `Map` fields with matching `uses`
    effects (`StorageGet`/`StorageTake` need `read(m)` or `write(m)`;
    `PutStorage` needs `write(m)`);
  - every `emit`/`send` has its `Emit(event)`/`Send(route)` effect and every
    `Now` expression is covered by the `Now` effect (`uses now`);
  - `in_state`, `next_state`, `setState` and `initial_state` name declared
    states;
  - parameters are in range, value IDs are bound before use and only once
    (including across `If` branches), and every linear value is consumed
    exactly once;
  - inside `If`, branch-local linear values must be consumed inside their
    branch, outer linear state must be unchanged by either branch
    (`unbalanced_branch_linear`), and same-named effects/storage rules apply
    to both branch bodies;
  - handler and storage-field names are unique and the schema is
    `canvas.core.v1`.
- `core_cli check <core.cbor>` (Lean `Main.lean`) prints
  `{"ok": bool, "violations": [{"code", "handler", "detail"}], "error": string|null}`
  and exits `0` when accepted, `1` when refused. The Rust client is
  `core::lean_checker::run_lean_checker(cli, cbor) -> CheckerRun`.
- `tests/lean_checker_tests.rs` accepts valid Token, Escrow, `AllTypes`,
  `IfContract`, `Logic`, `Environment`, `Events` and `Hashing` contracts (the
  `AllTypes` contract uses every `CoreType`, `Literal`, `Effect` and expression
  form), refuses 22 deliberately corrupted core forms with the expected
  violation codes, and refuses non-canonical/truncated CBOR.

### WASM back end (`baals-wasm-v1`)

`core::wasm_backend::compile_core_contract` compiles a CoreIR contract into
deterministic WASM bytes (generated WAT lowered with `wat::parse_str`). The
supported subset is:

- one or more handlers with unique names (`memory` is reserved), each with a
  `by anyone` guard and no queued sends;
- handler parameters of type `uint`, `int`, `bool`, `text`, `address` or
  `bytes` (other parameter types are refused with reasons);
- storage maps with key types `text`/`address` (UTF-8), `bytes` (raw),
  `u128`/`int` (16-byte little-endian; `int` keys are two's complement),
  or `bool` (one byte), values `u128`/asset, `int`, `text`/address, `bool`,
  `bytes` or `unit`, including bounded `Map<K, V, N>` maps (`max_entries`);
- handler typestate: `states`/`initial_state`, `in_state` guards, `next_state`
  and `SetState` transitions persisted under the reserved key
  `\0canvas.typestate` (UTF-8 state names); wrong or undeclared states trap;
- `Bind` of `Const` (`unit`/`bool`/`uint`/`int`/`text`/`bytes`), `Param`,
  `CheckedBinOp` (checked `u128` or signed `i128` add/sub/mul/div/rem with
  matching signedness; mixed types trap), `Compare` (equality across supported
  types; ordering on matching `uint`/`int`/`text`; unit equality only),
  `And`/`Or`/`Not`, `CallerAddress`, `ContractId`,
  `BlockHeight`, `Now`, `Payment` (refused: no BaaLS call-value host
  function), `HashSha256`, `VerifySignature` (`env.baals_verify_signature`,
  arguments `pubkey_ptr, pubkey_len, msg_ptr, msg_len, sig_ptr, sig_len`,
  returning 1 only for a valid signature), `StorageGet`, `StorageTake` and
  `AssetMerge` (checked addition for a declared asset), including
  `linear: true` binds, plus `PutStorage`, `Emit`, `Revert` and run-time `If`.

Values live in 24-byte slots in linear memory (16-byte payload plus tag:
`0` unit, `1` bool, `2` uint, `3` int, `4` text, `5` bytes). `u128`/`i128`
values use two little-endian i64 limbs; signed arithmetic uses generated
`$i128_*` helpers that trap on overflow, underflow, division by zero,
`MIN / -1`/`MIN % -1` and type mismatches. Unit values have a zero payload and
compare equal only with another unit. Storage uses the
`env.baals_storage_*` host functions with keys
`<map name> 0x00 <encoded key>` (text/address UTF-8, bytes raw, uint
16-byte little-endian, int 16-byte little-endian two's complement, bool one
byte). Scalar `int` maps overwrite (default zero, encoded as 16 zero bytes) and
`unit` maps store empty values. Typestate uses `$state_check` and
`$state_set` over the reserved `\0canvas.typestate` key. Amount maps
read-modify-write with checked
addition; `StorageTake` subtracts with checked underflow, deletes the key with
`env.baals_storage_remove` when the remaining balance is zero, and yields the
taken amount; scalar maps overwrite and return typed defaults when missing.
Values encode as 16-byte little-endian u128, one byte bool, or raw text/bytes.

Bounded maps maintain two internal NUL-prefixed reserved keys because the BaaLS
host exposes no key-existence, map-size or iteration primitive:
`\0canvas.map_count\0<map name>` stores a 4-byte little-endian entry count, and
`\0canvas.map_present\0<map name> 0x00 <encoded key>` stores a non-empty 1-byte
presence marker for each occupied key. `PutStorage` of a new key checks the
count against `max_entries` before writing (trapping when full), increments the
count and writes the marker; updates to existing keys leave the count
unchanged. `StorageTake` deleting a zero-balance entry also deletes its marker
and decrements the count. The marker distinguishes a stored empty scalar
(`""` or empty bytes) from a missing key. These keys are internal to the WASM
back end and do not change CoreIR storage snapshots, which contain only the
declared maps. The helpers are emitted only for bounded-map operations, so
unbounded maps and existing golden WASM stay unchanged. Events
use the UTF-8 event name as topic and tag-prefixed operands as data (`tag`,
then 16 bytes uint/int, 1 byte bool, a 4-byte little-endian length followed by
raw text/bytes, or no payload for unit). `Revert` calls `env.baals_revert` and returns from the handler
so the runtime observes the recorded reason instead of a trap.

Each handler is exported under its CoreIR name with the BaaLS ABI
`(args_ptr: i32, args_len: i32) -> i32`, writing the last top-level
`GraphResult` uint or bool low limb (otherwise `0`) as an 8-byte little-endian
i64 at offset 0 and returning `8`. A single parameterless handler named `main`
keeps the original `$main_impl` module bytes; when no handler is named `main`,
a fail-closed `main` export traps so BaaLS's fallback dispatch for unknown
methods cannot run an unrelated handler.

Call arguments use BaaLS's bincode encoding of `Vec<Vec<u8>>`: a little-endian
`u64` count, then per argument a little-endian `u64` length followed by raw
bytes. Each argument's raw bytes are canonical for its parameter type:
16-byte little-endian limbs for `uint`/`int` (two's complement for `int`), one
byte `0`/`1` for `bool`, raw UTF-8 for `text`/`address`, and raw bytes for
`bytes`. The decoder traps on wrong
argument count, wrong length, non-`0`/`1` bools, trailing bytes, arithmetic or
bounds overflow, or arguments overlapping the static data region; `text` and
`bytes` payloads are copied out of the argument buffer before the handler runs.

Address reads (`CallerAddress`/`ContractId`) hex-encode the 32 bytes written by
the host into 64-character text. Unsupported CoreIR forms (`AssetMint`,
`AssetBurn`, `Payment`, non-`anyone` guards, sends, decimal/unsupported
keys/values, unsupported parameter types) are refused with reasons. The module
uses fixed buffers, a bump allocator and the 16-page `baals-wasm-v1` memory
cap. Unit tests run compiled modules through wasmtime for multi-handler
dispatch and the fail-closed fallback, parameter decoding and arity/width/bool
traps, unsigned and signed arithmetic, `int`/`unit` storage/keys/params/events,
typed storage (including linear `StorageTake`/`AssetMerge` and typed map
keys), bounded-map capacity across inserts, updates, zero values and
take/refill,
typestate guards/transitions, branches, logic, environment reads, hashing,
events, revert and refusal cases.

### Artifact build integration

`artifact build` lowers the graph with `graph_lowering::lower_graph`:

- When lowering succeeds, the bundle carries `core.cbor` (the exact canonical
  CBOR, SHA-256 = `core_ir_hash`) and `safety-report.json` gains a
  deterministic `core_ir` section:
  `{ "status": "lowered", "contract", "handler", "core_ir_hash",
  "cbor_size_bytes", "notes" }`. `contract.wasm` is emitted by the CoreIR WASM
  back end (recorded as a note); if the back end refuses the lowered form the
  build fails with `CoreIR WASM back end failed` rather than falling back.
- When the graph cannot lower yet, the section records
  `{ "status": "not_lowerable", "reason": "<lowering error>" }` and no
  `core.cbor` is written; the legacy graph → AST → WASM pipeline still builds
  the WASM artifact (for example `mixed_storage`, whose mixed-type storage
  values CoreIR v1 maps cannot represent).
- The Lean `core_cli` checker is required for every lowerable build. It is
  located through `CANVAS_LEAN_CORE_CLI`, next to the `canvas-contracts`
  executable (so release archives ship `core_cli(.exe)` alongside the CLI), or
  at `lean/.lake/build/bin/core_cli(.exe)`. The build runs `core_cli check` on
  `core.cbor`, fails if the checker is missing, refuses, or cannot run, and
  writes `core-check.json` (`canvas.core-check.v1`: `core_ir_hash`, `checker`,
  `checker_sha256`, `accepted`, `exit_code`, `violations`, `error`). Its
  canonical JSON hash is bound in `manifest.validation.core_check_hash`
  (covered by the manifest signature).
- `safety-report.json` stays reproducible across machines: the
  environment-dependent checker outcome lives only in the signed sidecar
  binding, while `core_ir` is deterministic (the checker binary's SHA-256 is
  recorded in `core-check.json` instead of copying the large executable into
  each bundle).
- `artifact verify` checks that `graph.canonical.json` is the canonical form
  of `graph.json`, re-derives the graph's canonical CoreIR, requires
  `core.cbor`, `core_ir` notes/size and `core_ir_hash` to match byte for byte,
  and requires a lowered bundle to bind `manifest.validation.core_check_hash`
  with a valid `core-check.json` (schema, matching `core_ir_hash`, well-formed
  `checker_sha256`, accepted/empty violations). A `not_lowerable` report is
  accepted only when lowering actually fails and its `reason` matches the
  lowering error, with no lowered metadata, notes or stray `core.cbor`.
- `safety-report.json` carries a deterministic, sorted `trust_assumptions`
  array derived from the graph nodes and compiled WASM imports:
  `"Ed25519 signature verification (classical)"` for `VerifySignature` /
  `env.baals_verify_signature` and `"SHA-256 hashing"` for `HashSha256` /
  `env.baals_hash_sha256`.
- `artifact verify` also performs a deterministic rebuild: it compiles the
  canonical graph through the CoreIR/legacy selection and requires
  `contract.wasm` to match byte for byte, re-derives `abi.json`'s canonical
  hash and the gas estimate, checks `node-pack.lock` still matches the graph's
  node packs, cross-checks safety-report/manifest status (`pass`),
  warnings/errors, target profile, runtime limits, WASM size/imports/exports/
  memory pages, forbidden features, graph summary counts and the
  `trust_assumptions` list (which must be present and match the derived
  sorted list). `ArtifactVerifyOutput` exposes `core_ir_hash` and
  `core_check_hash`.

`tests/artifact_coreir_tests.rs` (22 tests) covers the emitted CoreIR, the
checker sidecar/hash binding and checker binary hash, `not_lowerable`
reporting/reason binding, reproducible WASM/ABI/graph rebuild rejections,
safety-report status checks, trust-assumption derivation/tamper refusals,
tamper/missing/foreign-hash rejections, built WASM execution, the lowered
`dormancy_oracle` artifact (VerifySignature + value-flow embedding) and the
CLI build/verify flow.

### CLI compile integration

`Compiler::compile_with_coreir` and the CLI `compile` command use the same
selection: graphs that lower with `graph_lowering::lower_graph` are compiled by
the CoreIR WASM back end (the result metadata records `backend = "coreir"` and
`core_ir_hash`), while graphs outside the lowering subset fall back to the
legacy graph → AST → WASM pipeline (`backend = "legacy"`). A graph that lowers
but uses a CoreIR form the WASM back end refuses fails with the back-end
reason, matching `artifact build`. Constant `DecodeProof` nodes lower to
CoreIR `Const` binds for `chain_id`/`address` (text) and `dormant_since_block`
(`u128`), and `VerifySignature` lowers to `ExprKind::VerifySignature`, so
`DormancyOracle` now compiles through the CoreIR path. `tests/compiler_coreir_tests.rs`
checks that `storage_rw` and `dormancy_oracle` compile byte-identically to the
CoreIR back end via both the library helper and the CLI, and that
`mixed_storage` keeps the legacy fallback.

```rust
use canvas_contracts::core::{Caller, Interpreter, Value};

let caller = Caller::anyone().with_role("Minter");
let outcome = interpreter.call("mint", &[Value::Text("alice".into()), Value::UInt(100)], &caller)?;
```
