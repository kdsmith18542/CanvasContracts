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
  atomic aborts and queued sends; plus small proved facts
  (`maxU128_add_one_overflows`, `checkedSubU_underflow`, `call_keeps_contract`).
- `CanvasCore/Examples.lean` — the design document's `Token` and `Escrow`
  contracts as CoreIR values; `#guard` checks run the scenarios at compile
  time (mint/transfer conservation, insufficient balance, role checks, actor
  guard, release-once typestate, queued send, atomic abort).
- `CanvasCore/Differential.lean` + `Main.lean` — the Rust ↔ Lean differential
  harness: `core_cli <scenario.json>` decodes the scenario JSON emitted by
  `src/core/differential.rs`, runs the calls on the Lean interpreter and prints
  the normalized outcome JSON. `tests/lean_differential_tests.rs` runs the same
  scenarios on the Rust interpreter and asserts both JSON outcomes are equal
  (Token, Escrow, linear-use rules, and a 31-call Toolbox contract covering
  every `CoreType`, every expression form and all abort reasons).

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

## Not yet done

- Per-build checker: parse the canonical CBOR emitted by Rust and re-check the
  core rules (translation validation).
- Proofs of the six core rules (asset conservation, honest effects, no write
  after send, capabilities, typestate, bounded execution); the current
  theorems only cover arithmetic overflow/underflow and contract preservation.
- A CI `lean` job: the workflow file needs an edit with a token that has
  `workflow` scope (see `plan.md`).
