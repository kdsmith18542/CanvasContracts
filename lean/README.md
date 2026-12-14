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

## Build

Requires a Lean 4 toolchain matching [`lean-toolchain`](lean-toolchain)
(`leanprover/lean4:v4.36.0`). With [elan](https://github.com/leanprover/elan):

```bash
cd lean
lake build
```

Expected output ends with `Build completed successfully`; a failing `#guard`
or theorem fails the build. Run this in CI alongside `cargo test` (the
workflow file needs a `lean` job, which requires a token with `workflow`
scope to edit).

## Not yet done

- Per-build checker: parse the canonical CoreIR bytes emitted by Rust and
  re-check the core rules (translation validation).
- Differential harness that runs the same CoreIR contract and transaction
  history through the Rust and Lean interpreters and compares outcomes.
- Proofs of the six core rules (asset conservation, honest effects, no write
  after send, capabilities, typestate, bounded execution); the current
  theorems only cover arithmetic overflow/underflow and contract preservation.
