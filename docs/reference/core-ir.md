# CoreIR v1 (`canvas.core.v1`)

CoreIR is the shared, typed core form described in
[`docs/plan/LANGUAGE_CORE_DESIGN.md`](../plan/LANGUAGE_CORE_DESIGN.md). Every
front end (canvas or text) is meant to lower to it, every safety check runs on
it, and every back end translates it. The Rust implementation lives in
[`src/core/`](../../src/core).

> **Status (Phase 2):** the CoreIR data model, canonical CBOR encoding and hash,
> the executable Rust reference interpreter (`src/core/`) and the Lean 4
> reference semantics with Token/Escrow scenarios (`lean/`, Lean 4.36.0,
> `lake build`) are implemented and tested. Still to come: the per-build Lean
> checker, the differential Rust/Lean harness, graph → CoreIR lowering and the
> CCL text syntax.

## Data model

| Type | Purpose |
|------|---------|
| `CoreContract` | `schema`, `name`, `assets`, `roles`, `states`, optional `initial_state`, `storage`, `handlers` |
| `Handler` | `by` guard, `uses` effects, optional `in_state`/`next_state`, `params`, A-normal `body`, queued `sends` |
| `Stmt` | `Bind { result, linear, expr }`, `PutStorage { map, key, value }`, `SetState { state }`, `Emit { event, data }` |
| `ExprKind` | `Const`, `Param`, `CallerAddress`, `CheckedBinOp`, `Compare`, `Not`, `StorageGet`, `StorageTake`, `AssetMint`, `AssetMerge` |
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

## Reference interpreter

`core::Interpreter` executes one handler call at a time and enforces the core
rules that the Lean semantics will define:

- **Guards:** `by anyone` always passes; `by role R` requires the caller to hold
  `R` and grants only `Cap<R>`; `by actor A` requires the caller address to
  match `caller.actors[A]`; `in_state` must equal the current typestate.
- **Checked arithmetic:** unsigned and signed `Add`/`Sub`/`Mul`/`Div`/`Rem`
  abort with `Overflow`, `Underflow` or `DivideByZero` instead of wrapping.
- **Linear values:** a value bound with `linear: true` must be consumed exactly
  once by a later operand (storage put, send, merge). Reusing it aborts with
  `LinearUsedTwice`; leaving it unconsumed aborts with `LinearDropped`.
- **Storage:** `StorageTake { map, key, amount }` removes an amount and aborts
  with `InsufficientBalance { map, available, requested }` if the balance is
  too small; `PutStorage` adds a `uint` into the map entry with a checked add.
- **Capabilities:** `AssetMint` requires the capability role named in the
  expression to have been granted by the handler's `by role` guard.
- **Typestate:** `SetState` and `next_state` must name a declared state; a
  handler with `in_state` refuses to run in any other state (`WrongState`).
- **Atomicity and messages:** the handler body runs against a working copy of
  storage and state. Outgoing `sends` are evaluated after the body and only
  returned in `HandlerOutcome` when the whole call succeeds. Any abort discards
  storage, state, events and queued messages.

The tests build the design document's `Token` and `Escrow` examples in CoreIR
and cover conservation on mint/transfer, insufficient-balance atomicity,
minter-role checks, overflow/underflow/division by zero, dropped and reused
linear coins, actor guards, typestate transitions and queued sends.

## Lean 4 reference semantics

[`lean/`](../../lean) holds the Lean 4 model of the same CoreIR (`CanvasCore.Types`)
and an executable reference interpreter (`CanvasCore.Semantics`) that mirrors
the Rust rules: guards, checked 128-bit arithmetic (signed division truncated
toward zero), linear-value use counting, storage maps keyed by tagged
big-endian/UTF-8 bytes, capability-gated minting, typestate and atomic queued
sends. `CanvasCore.Examples` defines the same `Token` and `Escrow` contracts in
Lean and checks their scenarios at compile time with `#guard`; a few small
facts are proved (`maxU128_add_one_overflows`, `checkedSubU_underflow`,
`call_keeps_contract`).

```bash
cd lean && lake build   # Lean 4.36.0 via elan; pinned in lean/lean-toolchain
```

Run `lake build` in `lean/` alongside `cargo test`; a failing `#guard` or
theorem fails the build. The per-build checker (re-checking the CBOR emitted
by Rust) and a differential harness that runs identical contracts and calls
through both interpreters are the next Phase 2 steps.

```rust
use canvas_contracts::core::{Caller, Interpreter, Value};

let caller = Caller::anyone().with_role("Minter");
let outcome = interpreter.call("mint", &[Value::Text("alice".into()), Value::UInt(100)], &caller)?;
```
