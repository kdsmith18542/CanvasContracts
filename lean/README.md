# Lean 4 CoreIR spec and reference interpreter

Lean 4 model of CoreIR (`canvas.core.v1`) from
[`docs/plan/LANGUAGE_CORE_DESIGN.md`](../docs/plan/LANGUAGE_CORE_DESIGN.md),
mirroring the Rust module in [`src/core/`](../src/core). This is the start of
Phase 2 milestone 1 ("Lean spec and reference interpreter"):

- `CanvasCore/Types.lean` — CoreIR data model (`CoreContract`, `Handler`,
  `Stmt`, `ExprKind`, `Effect`, `CallerSpec`, `CoreType`).
- `CanvasCore/Semantics.lean` — executable reference semantics:
  `Interpreter.call` runs one handler call with `by` guards, typestate
  `in_state`/`next_state`, checked 128-bit signed/unsigned arithmetic,
  linear-value use counting, storage `take`/`put`, capability-gated minting,
  atomic aborts and queued sends; `verifySignature` models Ed25519
  verification as a host oracle (`Caller.verifiedSignatures` triples from the
  scenario JSON `verified_signatures`, with malformed/absent triples false);
  plus small proved facts (`maxU128_add_one_overflows`,
  `checkedSubU_underflow`, `call_keeps_contract`).
- `CanvasCore/Proofs.lean` — machine-checked core-rule lemmas: `authorize`
  capability soundness (capabilities come only from `by role`, `anyone`/actor
  guards grant none), `AssetMint`/`AssetBurn` success requires a declared asset
  and the granted capability, `AssetBurn` returns `unit`, and `evalOperand`,
  `execSend` and `execSends` never change storage, typestate, events,
  capabilities or the contract (message evaluation cannot write state).
- `CanvasCore/Conservation.lean` — asset-conservation proof foundations:
  per-asset storage/live-linear/outgoing-send totals, minted/burned ledgers,
  storage-map put/take delta lemmas, linear-value consumption/removal lemmas,
  and an executable `HandlerAssetClean` static check for tracked linear asset
  flows (send arguments included).
- `CanvasCore/ConservationHandler.lean` — the whole-handler asset
  conservation theorem. `handler_conserves_assets` and
  `runHandlerBody_conserves_assets`: a handler accepted by
  `handlerAssetCheck`, run from storage with unique keys per map in a contract
  with unique storage field names, ends with, for every asset,
  storage + queued send amounts + burned = starting storage + minted, where
  minted/burned are the `assetMint`/`assetBurn` records of that run. Built
  from per-expression (`evalExpr_exprOk`), per-statement (`execStmt_ok`),
  body (`execStatements_ok`) and send (`execSends_ok`) steps; no `sorry`,
  only Lean's standard axioms.
- `CanvasCore/Examples.lean` — the design document's `Token` and `Escrow`
  contracts as CoreIR values; `#guard` checks run the scenarios at compile
  time (mint/transfer conservation, insufficient balance, role checks, actor
  guard, release-once typestate, queued send, atomic abort).
- `CanvasCore/Differential.lean` + `Main.lean` — the Rust ↔ Lean differential
  harness: `core_cli <scenario.json>` decodes the scenario JSON emitted by
  `src/core/differential.rs`, runs the calls on the Lean interpreter and prints
  the normalized outcome JSON. `tests/lean_differential_tests.rs` runs the same
  scenarios on the Rust interpreter and asserts both JSON outcomes are equal
  (Token, Escrow, linear rules, a `signature` scenario covering valid/tampered
  Ed25519 verification and type mismatches, and a 38-call Toolbox contract
  covering every `CoreType`, every expression form and all abort reasons).
- `CanvasCore/Cbor.lean` — canonical CBOR decoder for CoreIR: shortest-form
  arguments only, definite lengths, map keys strictly ascending by encoded
  bytes, valid UTF-8, no tags/indefinite items/trailing bytes.
- `CanvasCore/Checker.lean` — per-build CoreIR checker: decodes canonical CBOR
  into `CoreContract` and checks caller roles/capabilities, declared assets,
  declared storage maps with `uses` effects (`read`/`write`/`send`/`emit`),
  declared states and initial state, parameter bounds, bound-once value IDs
  and exactly-once linear value use, unique handler/storage names and the
  `canvas.core.v1` schema. `core_cli check <core.cbor>` prints a JSON report
  `{"ok": bool, "violations": [{code, handler, detail}], "error": string|null}`
  and exits `0` when accepted, `1` when refused.

## Build

Requires a Lean 4 toolchain matching [`lean-toolchain`](lean-toolchain)
(`leanprover/lean4:v4.36.0`). With [elan](https://github.com/leanprover/elan):

```bash
cd lean
lake build
```

Expected output ends with `Build completed successfully`; a failing `#guard`
or theorem fails the build. `lake build` also builds
`lean/.lake/build/bin/core_cli` (`.exe` on Windows).

With `core_cli` built, the differential tests compare both interpreters:

```bash
cargo test --test lean_differential_tests -- --nocapture
# enforce the Lean runner (fail instead of skipping when it is missing):
CANVAS_REQUIRE_LEAN=1 cargo test --test lean_differential_tests
```

The tests look for `CANVAS_LEAN_CORE_CLI`, then
`lean/.lake/build/bin/core_cli[.exe]`, then try `lake build core_cli` using
`LAKE_BIN` or `lake` on `PATH`. Without a Lean toolchain they print a skip
line and pass unless `CANVAS_REQUIRE_LEAN=1`.

The per-build checker uses the same runner:

```bash
cargo test --test lean_checker_tests -- --nocapture
# or directly on canonical bytes:
lean/.lake/build/bin/core_cli check core.cbor
```

`tests/lean_checker_tests.rs` checks that valid Token, Escrow, `AllTypes`,
`IfContract`, `Logic`, `Environment`, `Events`, `Hashing` and `Signature`
contracts (covering every `CoreType`, `Literal`, `Effect` and expression form,
including `verify_signature`) are accepted, that deliberately corrupted core
forms (including a `verify_signature` operand with an unbound value) are
refused with the expected violation codes (`linear_dropped`,
`linear_used_twice`,
`missing_effect`, `undeclared_storage_map`, `capability_not_granted`,
`unknown_role`, `undeclared_asset`, `undeclared_storage_asset`,
`param_out_of_range`, `missing_value`, `duplicate_binding`,
`duplicate_handler`, `duplicate_storage_field`, `undeclared_state`,
`undeclared_initial_state`, `unsupported_schema`), and that non-canonical or
truncated CBOR is refused before checking.

## Not yet done

- Full proofs of the six core rules and of the checker itself (handler-body
  checker soundness/completeness and linear-use checker proofs).
  `CanvasCore/Proofs.lean` now covers access-control
  capability provenance, mint/burn capability and declared-asset checks,
  checked-amount bounds and conservation (`checkedAddU`/`checkedSubU`/
  `checkedMulU`, mint/merge results), linear-use consumption/abort behavior,
  typestate guard/transition and handler arity/authorization/linear-drop rules,
  message-evaluation isolation from storage/state, messages-after-commit
  (`execSend`/`execSends` only append to the queue; returned storage/events/
  state are post-body values), checker violation lemmas for linear reuse,
  undeclared storage reads, missing read effects and missing `now` effects,
  expression-level honest-effects preservation (`PreservesWorld`:
  `evalOperand_preserves_world_fields`, `evalExpr_preserves_world_fields`),
  bounded execution (`execStmt`/`execStatements` are total well-founded
  definitions; `ite_branch_size_lt`, `execStatements_nil`,
  `execStatements_cons_ok`, `execStmt_ite_ok`), and statement-level effect
  preservation (`Meta`: `evalOperands_preserves_world_fields`,
  `execStmt_preserves_meta`, `execStatements_preserves_meta` show statements
  never change contract, capabilities or queued sends), top-level checker
  completeness lemmas (unsupported schema, undeclared initial state,
  undeclared storage asset via the total structural `checkCoreType`), and
  handler-body effect violation lemmas for the total `checkStmt`/`checkStmts`
  (undeclared map, missing `write(map)`/`emit(event)` effects, undeclared
  state), violation-preservation soundness for `checkExpr`/`checkStmt`/
  `checkStmts`/`checkSend`, and linear-drop fold lemmas
  (`foldl_addViolation_preserves_violations`, `linearDropped_mem_foldl`),
  checker contract/handler state invariants, and handler-level completeness
  for unknown roles, undeclared in/next states, linear drops after body/sends,
  missing send effects and undeclared send assets, lifted to `checkContract`
  via `checkContract_rejects_handler_violation`; duplicate-binding
  completeness over total `stmtBindIds`/`stmtBindIdsList` (two bind locations
  with the same ID, including nested branches, yield `duplicateBinding`); and
  branch linear-balance completeness (`branchOuterBalanced` false yields
  `unbalancedBranchLinear` for then/else in `checkStmt`, `checkHandler` and
  `checkContract`); branch-local linear-drop completeness
  (`mem_branchLinearViolations_dropped` and statement/handler/contract
  lifting for then/else branches); and checker acceptance soundness
  (`checkContract contract = []` implies the schema, initial/storage assets,
  handler roles/states, linear/send/duplicate/branch/body-step invariants,
  aggregated in `checkContract_accepts_core_invariants` and
  `checkContract_accepts_handler_invariants`); and duplicate-name
  completeness/soundness for handlers and storage fields
  (`duplicateNames_mem_of_occurs_twice`, `duplicateNames_sound`, reject and
  acceptance-uniqueness lemmas); and expression/operand completeness
  (param range, missing value, assetMint/Burn/Merge asset and capability
  violations).
- Wire the `lean` job into any new CI runners as needed; the existing CI
  workflow builds `core_cli` before the Lean-dependent Rust tests.
