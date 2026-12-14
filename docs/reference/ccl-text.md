# CCL text syntax

CCL is the text form of a Canvas Contracts contract: canvas and text are meant
to be two views of one tree, with the text file as the source of truth
([`docs/plan/LANGUAGE_CORE_DESIGN.md`](../plan/LANGUAGE_CORE_DESIGN.md)). The
first slice lives in [`src/ccl/`](../../src/ccl):

- `lexer.rs` / `parser.rs` — tokenizer and recursive-descent parser into the
  `ast::Contract` syntax tree (line/column errors);
- `printer.rs` — one canonical formatter and `text_hash()` (`sha256:<hex>` of
  the canonical text; comments and whitespace never change the hash);
- `lower.rs` — lowers the tree to CoreIR v1 (`core::CoreContract`), enforcing
  the source-level rules below before the Lean per-build checker runs on the
  canonical CBOR.

## Example

```rust
contract Token {
  asset Coin: u128
  role Minter

  storage {
    balances: Map<Address, Coin>
  }

  handler transfer(to: Address, amount: u128)
    by anyone
    uses write(balances)
  {
    let c = balances.take(sender, amount)
    balances.put(to, c)
  }

  handler mint(to: Address, amount: u128)
    by role Minter
    uses write(balances)
  {
    balances.put(to, Coin.mint(cap, amount))
  }
}
```

Lowering this text produces exactly the CoreIR `Token` contract used by the
Rust/Lean interpreters and the per-build checker. Comments (`// ...`,
`/* ... */`) and whitespace are ignored; `canonical_text()` prints the single
canonical style (two-space indentation, no comments, decimal integers without
separators, lowercase hex bytes) and `parse(canonical_text(ast)) == ast`.

## Accepted grammar

```text
contract <Name> {
  asset <Name>: <Type>
  role <Name> [, <Name> ...]
  states <State> [| <State> ...]
  initial <State>
  storage { <field>: <Type> ... }
  handler <name>(<param>: <Type>, ...) [in <State> [-> <State>]]
    by <anyone | role <Role> | actor <name>>
    uses <effect> [, <effect> ...]
  {
    <statement> ...
  }
}
```

- **Types**: `u8`/`u16`/`u32`/`u64`/`u128`/`u256`, `i8`..`i256`, `bool`,
  `bytes`, `text`, `unit`, `Address`, `Address@<chain>`, declared asset names,
  `Map<K, V>`, `Vault<T>`, `Cap<Role>`, `BoundedVec<T, N>`, `Option<T>`,
  `Result<T, E>`, `Decimal<D>`. An `asset` unit must be `u128` in CoreIR v1.
- **Effects**: `read(map)`, `write(map)`, `send(route)`, `emit(Event)`, `now`.
- **Statements**:
  - `let <name> = <expr>` — binds a local; linear values cannot be copied with
    `let`;
  - `<map>.put(<key>, <value>)` — writes to a storage map;
  - `emit <Event>(<arg>, ...)`;
  - `send <route> to <recipient> <- <asset-expr>` — queues an outgoing
    message carrying a linear asset value; no statement may follow a `send`
    (messages leave after the handler body), though several `send`s may follow
    each other.
- **Expressions**: unsigned and negative integer literals (`1_000_000`
  allowed), `true`/`false`, `"strings"` with `\" \\ \n \t \r \0` escapes,
  `b"<hex>"` bytes, identifiers (parameters or locals), `sender` (the caller
  address), method calls, `+ - * / %` (checked), `== != < <= > >=`, `!`, and
  parentheses. Calls:
  - `map.get(key)` — `StorageGet`;
  - `map.take(key, amount)` — returns a **linear asset** value of the map's
    asset type (`Map<K, Asset>`), aborting at run time if the balance is too
    small;
  - `Asset.mint(cap, amount)` — returns a linear asset value; requires the
    handler to be `by role <Role>` so `cap` is in scope (`Cap<Role>`);
  - `Asset.merge(a, b)` — checked merge of two amounts, linear result.

## Rules enforced while lowering

The front end refuses a bad program with a message naming the handler and the
rule:

- a linear value must be used exactly once (`take`, `mint`, `merge`): using it
  twice, dropping it, or copying it with `let` is an error;
- `Asset.mint` needs `cap` in scope from `by role <Role>`; `cap` is only valid
  as its first argument;
- assets, roles, states, storage fields and names must be declared (and not
  duplicated); `initial` and `in`/`->` states must exist;
- storage operations need matching `uses` effects: `get`/`take` require
  `read(map)` or `write(map)`, `put` requires `write(map)`, `emit` requires
  `emit(Event)`, `send` requires `send(route)`;
- `send` needs a linear asset value.

The resulting CoreIR is then re-checked independently by the Lean per-build
checker over the canonical CBOR (`core_cli check`, see
[`core-ir.md`](core-ir.md)).

## Not in CoreIR v1 yet

The design document's sketches include `ensures`/`requires`/`invariant` specs,
`limit ... per day`, `when` guards, `payment` (incoming value), scalar storage
fields with actor names (`by buyer` without `actor`) and `held.take_all()`.
These are not part of CoreIR v1 and are reported as unsupported (parser
errors such as `` `ensures` clauses are not part of CoreIR v1 yet ``), not
silently ignored. Logical `&&`/`||` are likewise not in CoreIR v1.

## Tests

`tests/ccl_text_tests.rs` covers Token and Escrow from the design document
(parse, canonical format round-trip, text hash stability, lowering equal to
the hand-written CoreIR fixtures, interpreter runs, Lean checker acceptance)
and an `AllTypes` contract exercising every type, literal and expression form.
It also checks source-level refusals for dropped/reused/copied linear values,
missing capabilities, undeclared names/types/maps/states/roles, missing
effects, statements after `send`, non-linear sends, duplicate handlers and
unsupported clauses.
