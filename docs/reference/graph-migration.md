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
parameters, no typestate and no sends. `lowered.notes` records migration
decisions for the safety report / human reviewer.

| Graph node | CoreIR lowering |
|------------|-----------------|
| `Start`, `End` | flow bookkeeping only |
| `Add`, `Subtract`, `Multiply`, `Divide` | `CheckedBinOp` statements on `u128` values (inputs from connections or non-negative integer properties) |
| `If` | constant `condition` property (bool or `"true"`/`"false"`): the active flow branch is lowered, the inactive branch is skipped (matching `GraphExecutor`), with a note |
| `WriteStorage` | `storage.put(<constant text key>, <value>)` on `storage: Map<text, u128>` |
| `ReadStorage` | `storage.get(<constant text key>)`; requires the key to have been written earlier in the lowered handler |

- The final value-producing node (the value legacy WASM `main` returned) is
  reported through an `emit GraphResult(<value>)` event so the handler's output
  is observable and comparable with `GraphExecutor`.
- `uses` collects `write(storage)`, `read(storage)` and `emit(GraphResult)` as
  used; the lowered contract passes the Lean per-build checker.
- Graphs that write storage get a note that `main` is `by anyone` and needs an
  access-control guard before production use.
- Arithmetic is noted as checked `u128` arithmetic: legacy `i64` wrapping and
  overflow behaviour is not preserved.

## Refused with a reason (not silently changed)

`lower_graph` returns `GraphLoweringError` naming the node and limitation for:

- **Unsupported node types**: `DecodeProof`, `VerifySignature`, ChronoNode,
  Resurgence, `CallContract`, `TransferValue`, `GetSender`, `HashSha256`, logic
  nodes, etc. (the `dormancy_oracle` fixture is refused listing `DecodeProof`
  and `VerifySignature`). They need CoreIR operations that do not exist yet
  (crypto/proof/system access, messages, value transfer, boolean connectives).
- **Run-time `If` conditions** (a connected `condition` input): CoreIR v1
  handlers are straight-line and cannot lower dynamic branching.
- **Non-integer storage values**: `branching_true` / `branching_false` write
  the strings `"true_path"` / `"false_path"`; CoreIR v1 storage maps hold
  `u128` amounts only (strings, booleans, null are not representable).
- **Negative integer inputs**: graph lowering uses `u128`.
- **Repeated `WriteStorage` to one key**: `GraphExecutor` overwrites, while
  CoreIR `put` accumulates amounts.
- **`ReadStorage` before any write of that key**: `GraphExecutor` reads `null`
  while CoreIR reads `0`.
- **Connected (dynamic) keys** for storage nodes; only constant string keys are
  supported.
- **Cycles**.

## Fidelity tests

`tests/graph_lowering_tests.rs` runs each lowered graph through both
`GraphExecutor` (legacy) and the CoreIR reference interpreter and compares:

- final storage (`GraphExecutor` JSON storage vs the CoreIR `storage` map
  with tagged text keys decoded back to strings);
- the final value (`GraphExecutor` last `result`/`value` trace output vs the
  `GraphResult` event);
- success, and acceptance of the lowered contract's canonical CBOR by the Lean
  per-build checker (`core_cli check`) when available.

Covered fixtures: `simple_arithmetic` (value 30), `multi_arithmetic` (6),
`storage_rw` (value 42, `stored_value = 42`), plus synthetic graphs for
constant `If` branches (only the active branch is lowered), a read → add
arithmetic flow (`42 + 8 = 50`), an empty `Start → End` no-op, and refusal
cases for every limitation above.

## Tests for the CCL conversion

`tests/ccl_migration_tests.rs` runs `graph_to_ccl` over the supported
fixtures, checks the canonical text fixes point, lowerings equal direct
`lower_graph` output (modulo sanitized name), notes are preserved, and the Lean
checker accepts the migrated contract's canonical CBOR. It also checks the
refusal reasons for `branching_true`, `branching_false` and `dormancy_oracle`,
contract identifier sanitization, and the `ccl migrate`/`ccl format` CLI
commands.

## Not yet done

- `artifact build` still compiles WASM through the legacy graph → AST → WASM
  pipeline, but it now lowers supported graphs to CoreIR and emits `core.cbor`
  plus the deterministic `core_ir` safety-report section, runs the Lean checker
  when `core_cli` is available (`core-check.json` bound in
  `manifest.validation.core_check_hash`), and records `not_lowerable` with the
  reason otherwise. Replacing the WASM path with the CoreIR back end waits for
  the remaining nodes.
- Converting the remaining nodes (crypto/proof/system access, messages, value
  transfer, strings/bools in storage, dynamic branching) comes with the
  back-end and library work; those graphs are refused by both `lower_graph`
  and `graph_to_ccl` with reasons.
