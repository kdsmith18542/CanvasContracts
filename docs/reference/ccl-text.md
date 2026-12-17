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
  canonical CBOR;
- `from_core.rs` — prints CoreIR v1 back to canonical CCL text and self-checks
  that parsing/lowering the text returns the same CoreIR;
- `migrate.rs` — converts legacy `canvas.graph.v1` graphs to canonical CCL text
  through graph → CoreIR lowering and `from_core`.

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
  invariant <expr>
  handler <name>(<param>: <Type>, ...) [in <State> [-> <State>]]
    by <anyone | role <Role> | actor <name>>
    uses [<effect> [, <effect> ...]]
    [when <expr>]
    [requires <expr>]...
    [ensures <expr>]...
    [limit <expr> <= <bound> per <call|day>]...
  {
    <statement> ...
  }
}
```

- **Types**: `u8`/`u16`/`u32`/`u64`/`u128`/`u256`, `i8`..`i256`, `bool`,
  `bytes`, `text`, `unit`, `Address`, `Address@<chain>`, declared asset names,
  `Map<K, V>`, bounded `Map<K, V, N>` (third numeric argument = CoreIR
  `max_entries`), `Vault<T>`, `Cap<Role>`, `BoundedVec<T, N>`, `Option<T>`,
  `Result<T, E>`, `Decimal<D>`. An `asset` unit must be `u128` in CoreIR v1.
- **Effects**: `read(map)`, `write(map)`, `send(route)`, `emit(Event)`, `now`.
  Effect-free handlers may write `uses` with no effects (canonical) before the
  body block; `uses now` declares the `Now` effect.
- **Guard**: optional `when <expr>` (printed canonically after `uses`, accepted
  before or after `by`/`uses`) is evaluated before the handler body and must
  yield `bool`. A false guard aborts atomically with
  `Reverted("when guard failed")` before any body statement or `next_state`
  runs; a non-boolean guard aborts with `type_mismatch` before the body.
  Guards cannot consume linear asset values (`when` must be non-linear), and
  expressions such as `now` still require their `uses` effect. CoreIR has no
  separate guard node, so lowering emits a leading `Not` bind plus
  `if !guard { revert "when guard failed" } else { }`; `core_to_text` prints
  that equivalent CoreIR form.
- **Specs**: repeatable `requires <expr>` preconditions are evaluated before
  the body (after `when`), and repeatable `ensures <expr>` postconditions are
  evaluated after the body (and before `next_state`/queued sends are
  committed). A false check aborts atomically with
  `Reverted("requires failed")` or `Reverted("ensures failed")`, rolling back
  body storage writes/state; a non-boolean check aborts with `type_mismatch`.
  Both clauses are printed canonically after `when` in declaration order, are
  non-linear (linear values cannot be consumed or referenced), and must
  declare any `uses` effect they rely on (`now`, storage reads). They are
  enforced at run time as equivalent `if !cond { revert ... } else { }` CoreIR
  checks. `old(<expr>)` is allowed inside `ensures`: each occurrence is
  evaluated and bound before the handler body (after pre-body `when`/
  `requires`/`limit` checks) so postconditions can compare post-state values
  with pre-handler storage/environment/parameter values even after body writes.
  `old(...)` may combine literals, parameters, declared storage reads and
  environment reads, must satisfy the same `uses` effects and non-linearity
  rules, cannot see body locals, and cannot be nested; `old(...)` anywhere
  other than `ensures` is refused. `core_to_text` expands the snapshot as a
  pre-body `let` binding/check and round-trips to the same CoreIR. Static
  checking is available through `ccl prove` / `analyze_specs`: a built-in
  conservative linear-arithmetic symbolic checker proves or refutes constant
  and linear spec clauses, plus sign comparisons of nonnegative products of
  unsigned expressions against constants, and reports everything outside that
  fragment as `unproven` (see Spec checking below).
- **Limits**: repeatable `limit <expr> <= <bound> per call|day` clauses
  (printed canonically after `ensures`) are checked before the body, after
  `when`/`requires`. A `per call` limit evaluates the expression and bound and
  aborts atomically with `Reverted("limit exceeded")` if `value > bound`. A
  `per day` limit requires `uses now`, computes the UTC-ish day bucket
  `now / 86_400`, and maintains a generated hidden storage map
  `__limit_<handlerIndex>_<limitIndex>: Map<u128, u128>` (added to the CoreIR
  storage schema and handler `read`/`write` uses, with a collision-avoiding
  trailing `_` when needed) holding the day's total. It checks
  `current_total + value <= bound` (checked add), reverts before updating on
  failure, and stores `value` into the day bucket on success; failed calls roll
  back the counter atomically with the body. `core_to_text` prints the
  equivalent expanded body and hidden counter field, which parse/lower back to
  the same CoreIR. Limits are non-linear, reject signed `int` literals for the
  value/bound, and reject constant violations such as `limit 11 <= 10 per call`
  at lowering time (`limit is statically exceeded`). General abstract
  value-flow/SMT checking of limits is not implemented yet.
- **Storage invariants**: repeatable contract-level `invariant <expr>` clauses
  (printed canonically after the `storage` block, before handlers) are checked
  after every handler body, after any `ensures` checks and before
  `next_state`/queued sends commit. A false invariant aborts atomically with
  `Reverted("invariant failed")`; a non-boolean invariant aborts with
  `type_mismatch`. Because invariants run for every handler, each handler must
  declare any `uses` effects (`read`/`write`, `now`) the invariant expression
  relies on. Invariants are non-linear, cannot reference handler parameters or
  locals, and are lowered into each handler's body as equivalent
  `if !cond { revert "invariant failed" } else { }` CoreIR checks.
- **Statements**:
  - `let <name> = <expr>` — binds a local; linear values cannot be copied with
    `let`;
  - `<map>.put(<key>, <value>)` - writes to a storage map: `uint`/`asset`
    amount maps add with overflow checks, while scalar maps (`text`, `bool`,
    `bytes`, `int`, ...) overwrite the entry and `get` returns a typed default
    (`0`, `false`, empty text/bytes) when missing; inserting a **new** key into
    a bounded `Map<K, V, N>` at capacity aborts with `map_full` (updates to an
    existing key and inserts after a `take` frees an entry succeed);
  - `emit <Event>(<arg>, ...)`;
  - `return <expr>` — the handler's result, the little-endian word a BaaLS
    caller, query or `view_*` call receives (`uint`, `int` or `bool`): 8
    bytes, or 16 for a `uint` of 2^64 or more or an `int` outside the i64
    range, so large values are never truncated.
    Only allowed as the last top-level statement; it lowers to
    `Emit { event: "GraphResult", data: [<expr>] }` and adds
    `uses emit(GraphResult)` if it is missing (a handler with no other
    effect still writes that clause, since `uses` is mandatory), so
    `core_to_text` prints it back in that form;
  - `revert "<reason>"` — aborts the handler call atomically with a constant
    string reason (`Stmt::Revert`); no statement may follow a `revert` in the
    same block;
  - `state <- <State>` — sets the handler typestate explicitly
    (`Stmt::SetState`); the state must be declared in `states` and may also be
    used on handlers without an `in ... -> ...` transition clause (a storage
    map named `state` can still be written as `state.put(...)`);
  - `send <route> to <recipient> <- <asset-expr>` — queues an outgoing
    message carrying a linear asset value (`SendMessage.value = Some(...)`);
    no statement may follow a `send` (messages leave after the handler body),
    though several `send`s may follow each other;
  - `send <route> to <recipient>` — queues a value-less outgoing message
    (`value = None`, for example a contract call);
  - `send <route>(<arg>, ...) to <recipient>` — passes typed call arguments
    (`SendMessage.args`), lowered/evaluated in order after the recipient and
    value and encoded as the callee handler parameters. The canonical printer
    emits parentheses only when arguments are present; `send <route> to
    <recipient>(<arg>, ...)` is accepted as an equivalent input form;
  - `send <route> to <recipient> asset <Asset>(<amount>)` — queues an outgoing
    message transferring an explicit `u128` amount of a declared asset;
    `<amount>` may be any non-linear `u128` expression;
  - `<recipient>` is `sender` (`CallerAddress`), an identifier (parameter or
    local) or a string literal;
  - `if <expr> { <statements> } else { <statements> }` — run-time conditional
    lowered to `Stmt::If`; both blocks are mandatory, branches are printed
    with two-space nested indentation, `send` inside a branch is refused
    (CoreIR sends are handler-level), branch-local names are scoped to the
    branch, and outer linear values cannot be consumed inside a branch (a
    branch-local linear value must be consumed inside its branch).
- **Expressions**: unsigned and negative integer literals (`1_000_000`
  allowed), the explicit signed literal `int(<integer>)` (optional `-`; all
  values must fit in `i128`, so `int(5)` and `int(0)` lower to `Literal::Int`
  instead of `Literal::UInt`), the unit literal `()`, `true`/`false`,
  `"strings"` with `\" \\ \n \t \r \0` escapes,
  `b"<hex>"` bytes, identifiers (parameters or locals), environment reads
  `sender` (the caller address), `contract_id` (the contract identifier),
  `block_height`, `now` (the block timestamp, requiring `uses now`) and
  `payment` (incoming native payment, a linear `Native` value; see Payment
  below), method calls, `+ - * / %` (checked), `== != < <= > >=`, boolean
  connectives `&&` and `||` (eager: both operands are evaluated and must be
  `bool`, otherwise the handler aborts with `type_mismatch`), `!`, and
  parentheses. Precedence from loosest to tightest is `||`, `&&`, comparisons,
  `+ -`, `* / %`, unary `!`, primary; `&&`/`||` associate left. Calls:
  - `map.get(key)` — `StorageGet`;
  - `map.take(key, amount)` — returns a **linear asset** value of the map's
    asset type (`Map<K, Asset>`), aborting at run time if the balance is too
    small;
  - `map.take_all(key)` — returns the whole remaining balance as a **linear
    asset** value (desugars to `map.get(key)` followed by
    `map.take(key, current)`, so it works on any `Map<K, Asset>` including
    empty entries);
  - `Asset.mint(cap, amount)` — returns a linear asset value; requires the
    handler to be `by role <Role>` so `cap` is in scope (`Cap<Role>`);
  - `Asset.merge(a, b)` — checked merge of two amounts, linear result;
  - `Asset.burn(cap, value)` — burns a linear asset value of the named asset,
    consuming it and returning `unit`; requires the handler to be
    `by role <Role>` so `cap` is in scope. It lowers to a non-linear CoreIR
    `Bind { linear: false, expr: AssetBurn { asset, cap, value } }` (for
    example `let burned = Coin.burn(cap, c)`); the value must be a live linear
    value of the same asset;
  - `sha256(expr)` — built-in SHA-256 returning the 32-byte digest as `bytes`;
    accepts `bytes` (raw bytes) or `text` (UTF-8 bytes) and aborts at run time
    with `type_mismatch` (`expected: "bytes or text"`) on other values;
  - `verify_signature(message, signature, public_key)` — built-in Ed25519
    verification returning `bool`; `message` may be `bytes` or `text` (UTF-8),
    `signature` and `public_key` must be `bytes` (`type_mismatch` otherwise),
    and malformed signature/key bytes verify as `false`. It lowers to a
    non-linear `Bind` of `ExprKind::VerifySignature` and prints back through
    `core_to_text`;
  - `view_uint(contract, "method", <arg>, ...)`, `view_int(...)` and
    `view_bool(...)` — read-only call into another contract returning its
    typed result (`ExprKind::ContractView`). `contract` is a 64-hex BaaLS
    contract id (`Address`/text), the method name must be a string literal
    and the arguments are encoded like `send` arguments. The callee cannot
    write storage, send messages or move value, so it cannot reenter state.
    A failing callee, a missing method or a result of another type reverts
    with `VIEW_FAILED`. It compiles to `env.baals_view_contract` on BaaLS
    and to a checked `staticcall` on the EVM, where the callee handler must
    be read-only. Full `u128`/`i128` values cross a
    view intact (see `return`);
  - ChronoNode built-ins (`ExprKind::ChronoQuery`; pure, no `uses` clause),
    checking or reading caller-supplied ChronoNode data:
    - `chrono_verify_proof("<signer>", proof, data)` and
      `chrono_verify_range("<signer>", proofs, chain_id, from, to)` return
      `bool`. The trusted checkpoint signer must be a 32-byte ed25519 key
      written as a hex string literal, so the caller cannot choose who vouches
      for the data. A range covers at most 1000 heights.
    - `chrono_find_event(block, event_type)`, `chrono_tx_by_sender(block,
      address)` and `chrono_tx_by_recipient(block, address)` return compact
      JSON `bytes`.
    - `json_text(document, "field")` and `json_u64(document, "field")` read
      a top-level field as `text` or `u128` (the value must fit u64); the
      field name must be a string literal.
    The reads revert with `CHRONO_QUERY_FAILED` when nothing matches or the
    input is not valid JSON. They compile to `env.baals_chrono_verify_proof`,
    `env.baals_chrono_verify_range` and `env.baals_json_query`; the EVM back
    end refuses them;
  - `old(expr)` — pre-handler snapshot expression, valid only inside
    `ensures` postconditions (see Specs above).
- **Payment**: `payment` is the incoming native coin sent with the call
  (`ExprKind::Payment` reading `Caller.payment`), a linear value of the
  implicit `Native` asset. It is bound lazily on first use in a handler as a
  linear CoreIR `Bind`, so referencing it twice, dropping it without consuming
  it, or using it in guards/specs (`when`/`requires`/`ensures`/`invariant`/
  `limit`/`old`) is refused. It can be consumed exactly once by a storage
  `put` (amount/asset map), a linear `send ... <- payment`, an asset merge
  (`Native.merge(...)` when `Native` is declared), or `Native.burn(cap,
  payment)` under a `by role` handler, and a missing call environment value
  aborts with `missing_env` (`payment`) in the Rust and Lean interpreters.
  `payment` is a reserved expression word (cannot be a parameter or local
  name). The WASM back end refuses `ExprKind::Payment` because
  `baals-wasm-v1` currently exposes no call-value host function.

## Rules enforced while lowering

The front end refuses a bad program with a message naming the handler and the
rule:

- a linear value must be used exactly once (`take`, `mint`, `merge`, `burn`,
  `payment`): using it twice, dropping it, or copying it with `let` is an
  error;
- `Asset.mint` and `Asset.burn` need `cap` in scope from `by role <Role>`;
  `cap` is only valid as the first argument of those calls; `Asset.burn` also
  requires a live linear value of the named asset;
- assets, roles, states, storage fields and names must be declared (and not
  duplicated); `initial`, `in`/`->` and explicit `state <- <State>` states must
  exist;
- storage operations need matching `uses` effects: `get`/`take` require
  `read(map)` or `write(map)`, `put` requires `write(map)`, `emit` requires
  `emit(Event)`, `send` requires `send(route)`;
- bounded maps (`Map<K, V, N>`) enforce `max_entries = N` at run time in the
  Rust and Lean interpreters (aborting new-key inserts with `map_full`) and in
  the CoreIR WASM back end (trapping the call atomically) using reserved
  count/presence keys; existing-key updates at capacity and inserts after
  `take` frees an entry are allowed;
- `send ... <- <expr>` needs a linear asset value; `send ... asset
  Asset(<amount>)` needs a declared asset and a non-linear `u128` amount;
  value-less sends only need the `send(route)` effect;
- reading `now` requires the `now` effect in `uses`; `sender`, `contract_id`,
  `block_height`, `now`, `payment` and `cap` are reserved expression words and
  cannot be parameter or local names;
- `revert` requires a string literal reason and terminates its block (no
  statement may follow it).

The resulting CoreIR is then re-checked independently by the Lean per-build
checker over the canonical CBOR (`core_cli check`, see
[`core-ir.md`](core-ir.md)).

## Not in CoreIR v1 yet

The design document's sketches also include scalar storage fields with actor
names (`by buyer` without `actor`) and SMT/value-flow verification. Those are
not part of CoreIR v1 and are reported as unsupported, not silently ignored.
`when` guards, `requires`/`ensures` pre/postconditions (with `old(...)`
pre-state snapshots), contract-level storage `invariant` clauses,
`limit ... per call|day` clauses and `payment` linear call values are modeled
and lowered (see above). Spec clauses can be checked statically with the
bundled conservative linear-arithmetic solver (`ccl prove`); general value-flow
analysis is implemented as `ccl analyze`, while general non-linear/bit-vector
spec reasoning and handler-level `invariant` remain unsupported (`invariant` is
contract-level and refused inside handlers with a message). Payment and
asset-burning contracts are refused by the WASM back end until BaaLS provides
call-value and capability host functions.

## Printing CoreIR back to text

`canvas_contracts::ccl::core_to_text(&CoreContract)` reconstructs the CCL
syntax tree and prints one canonical text; it self-checks that
`parse(text).to_core() == core`, so it refuses rather than silently changing a
contract whose CoreIR hash would move. It prints every contract currently
produced by the CCL front end and graph lowering (Token, Escrow, `AllTypes`,
`StorageValues` with `Map<text, text>` / `Map<text, bool>`, bounded
`Map<text, u128, 4>`, `Branch`, the
`Messaging` contract with value-less and inline-asset sends, `Logic` with
`&&`/`||`/`!`, `System` with `contract_id`/`block_height`/`now`, `Halt` with
`revert`, `Hash` with `sha256`, `Verifier` with
`verify_signature(message, signature, public_key)`, explicit
`state <- <State>` transitions, `()` unit literals and `int(N)` signed
literals, pure handlers with empty `uses`, and the migrated arithmetic/
storage/branching/message/logic/system/event/revert/hash/`DormancyOracle`
fixtures and local Resurgence node graphs).

Forms CoreIR v1 allows but CCL text cannot express faithfully are returned as
`CoreToTextError` with a reason: asset kind `vault`, send recipients that are
neither bindings/parameters nor text literals, sends declaring an undeclared
asset, and names that are not CCL identifiers. Explicit `SetState` prints as
`state <- <State>`, `Literal::Unit` prints as `()`, and non-negative
`Literal::Int` values print as `int(N)` (negative values print as `-N`).
`let` bindings of literals and parameters lower to explicit CoreIR `Bind`
nodes (`Const`/`Param`) and round-trip through `core_to_text`; `take_all`
prints as the equivalent `get`+`take` CoreIR form (each form lowers to the
same CoreIR).

## Graph → CCL migration

`canvas_contracts::ccl::graph_to_ccl(&VisualGraph)` runs
[`graph_lowering::lower_graph`](graph-migration.md), rewrites a graph title
that is not a CCL identifier with `contract_identifier` (recording a note in
`notes`), and prints canonical CCL via `core_to_text`. Unsupported graphs,
unsupported nodes and lowering limitations are refused with the lowering
reason (never silently changed). The result carries `contract`, `text`,
`text_hash`, `handler_name` and `notes`.

```rust
use canvas_contracts::ccl::graph_to_ccl;

let migrated = graph_to_ccl(&graph)?;
println!("{}", migrated.text);
let tree = canvas_contracts::ccl::parse_contract(&migrated.text)?;
let core = tree.to_core()?; // == migrated.contract
```

`tests/fixtures/storage_rw.json` migrates to:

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

CLI:

```bash
canvas-contracts ccl compile --input contract.ccl --out contract.wasm [--check]
canvas-contracts ccl format --input contract.ccl
canvas-contracts ccl migrate --input tests/fixtures/storage_rw.json
canvas-contracts ccl migrate --input tests/fixtures/storage_rw.json --out storage_rw.ccl --json
canvas-contracts ccl check-upgrade --old v1.ccl --new v2.ccl [--json]
canvas-contracts ccl analyze --input contract.ccl [--json]
canvas-contracts ccl prove --input contract.ccl [--json]
```

`ccl compile` parses, lowers to CoreIR, compiles through the CoreIR WASM back
end (multiple handlers, typed parameters, typestate and storage maps) and
validates the module against `baals-wasm-v1`; `--check` additionally requires
the Lean `core_cli` checker to accept the canonical CoreIR, and `--json`
prints a report with the CoreIR/WASM hashes, exports, imports and size.
`ccl format` parses a CCL file and prints its canonical text. `ccl migrate`
prints canonical CCL text and writes notes to stderr; `--out` also writes the
text to a file, and `--json` emits `{ "contract", "handler", "text",
"text_hash", "core_ir_hash", "notes" }`.

## Upgrade compatibility

`canvas_contracts::core::schema::check_schema_compatibility(&old, &new)`
(CLI `ccl check-upgrade --old old.ccl --new new.ccl [--json]`) compares two
lowered CoreIR contracts and accepts only storage/typestate-compatible
upgrades:

- old storage fields must keep their exact order, names and types; new fields
  may only be appended after all old fields;
- old states must keep their exact order and names; new states may only be
  appended at the end;
- the effective initial state (`initial <State>`, or the first declared state
  when omitted) must not change;
- duplicate storage field or state names in the new schema are refused.

Any removal, reorder, rename, retype, duplicate or initial-state change is a
violation: the library sets `compatible: false` and lists violation messages,
text CLI mode prints `incompatible: ...` on stderr and exits non-zero, and
JSON mode prints `{ "schema": "canvas.schema-compat.v1", "old_contract",
"new_contract", "old_core_ir_hash", "new_core_ir_hash", "compatible",
"storage_fields_before", "storage_fields_after", "added_fields",
"added_states", "violations" }` before exiting non-zero. Generated per-day
limit counter maps are part of the lowered CoreIR storage and therefore take
part in the same ordering rules. The same check is available on bundles with
`canvas-contracts artifact verify --manifest <new> --upgrade-from <previous>`
(see [CLI reference](cli.md#artifact-verify)); both artifacts must have
lowered, internally consistent CoreIR, and incompatible upgrades fail
verification with the violation list.

## Value-flow analysis

`canvas_contracts::ccl::analyze_value_flow(&Contract)` lowers the contract and
runs the conservative CoreIR abstract interpreter (`core::value_flow`),
returning `CclValueFlowReport` (`canvas.ccl-value-flow.v1`) with the contract
text/CoreIR hashes, each handler's outgoing sends and per-asset per-call total
bounds, and one `LimitFlow` per declared `limit ... per call|day` clause. The
CLI exposes it as `ccl analyze --input contract.ccl [--json]`.

The analysis is an over-approximation: `u128` bindings carry inclusive
`[min, max]` intervals; parameters and storage reads are arbitrary `u128`
values; checked arithmetic uses saturating interval operations; `if` branches
are joined unless the condition is a constant boolean; `StorageTake` /
`AssetMint` take their `amount` interval; `AssetMerge` adds both operands.
Limit comparison uses the handler's per-asset per-call total bounds and the
limit's statically evaluated constant bound:

- `within_limit`: no value-bearing sends, or every asset total has a proven
  upper bound no larger than the constant bound;
- `exceeds_limit`: some asset total has a lower bound larger than the constant
  bound (one call necessarily exceeds it);
- `unproven`: the limit bound is non-constant, or the outgoing interval is not
  proven within the bound.

`max_outgoing` is JSON `null` when a total can exceed `u128::MAX`; all `u128`
fields are decimal strings (`bound` may be `null` for dynamic bounds). For
`per day` limits the comparison is against one call's outgoing flow; the daily
cumulative cap itself remains enforced by the generated runtime counter map,
so `within_limit` does not by itself prove the daily counter unnecessary. This
is a static abstract interpretation, not an SMT proof: values that are dynamic
or straddle the bound are reported `unproven`, never silently passed. Graph
artifacts that lower to CoreIR embed the CoreIR `value_flow` report in their
signed `safety-report.json`; the CCL `limit` comparisons are attached by
`ccl::value_flow` / `ccl analyze`.

## Spec checking

`canvas_contracts::ccl::analyze_specs(&Contract)` (CLI `ccl prove`) checks
`requires`, `ensures` and contract-level `invariant` clauses. It lowers the
contract to validate it and include the CoreIR hash, then symbolically executes
each handler body over a bounded loop-free fragment: numeric parameters,
locals, storage reads/writes (amount maps accumulate, scalar maps overwrite),
`if` branches and `old(...)` pre-state snapshots become exact linear
expressions where possible; assumptions come from `when`/`requires` and active
path conditions.

Each clause gets one of three statuses in `canvas.ccl-spec.v1`:

- `proven`: the negation of the goal is unsatisfiable under the current
  assumptions, decided by a Fourier-Motzkin linear-arithmetic satisfiability
  procedure over rationals (sound for integers too);
- `refuted`: either the goal formula itself is unsatisfiable/constant false,
  or the bounded model-checking pass found a concrete `SpecCounterexample`
  (`handler`, `args`, `caller_roles`, `abort_reason`) on an `ensures` or
  `invariant` clause (the CLI exits non-zero when any clause is refuted);
- `unproven`: outside the supported fragment (non-linear arithmetic, dynamic
  storage keys, hashing/signature predicates, overflow-abort reasoning), the
  constraint/DNF cap was hit, no counterexample was found in the bounded
  sample, or no proof was found. Unproven is never treated as a pass.

For each `unproven` `ensures`/`invariant` clause, a bounded model-checking
pass clones the contract keeping only that clause, lowers it to CoreIR, and
runs the reference interpreter over up to 64 deterministic parameter samples
(`uint` values `0,1,2,3,5,10,11`, signed values around zero, booleans, common
text/address/bytes values, role callers for `by role` handlers) starting from
empty/default storage and standard block environment values. Inputs that stop
at `when`/`requires` or other aborts are ignored; reaching the isolated clause
with its failure revert reason yields `refuted` with the concrete interpreter
witness. `requires` clauses are assumptions and are only checked for
constant-false/tautology, not refuted by sampling. Limits: no initial-storage
sampling, no `by actor` handler sampling, bounded parameter domains, and BMC is
skipped for a clause kind if a handler body itself reverts with that exact
reserved reason.

This is a solver-backed constant/linear spec check plus a conservative sign
abstraction for products of unsigned nonnegative expressions compared with
constants (for example `amount * amount >= 0` is proven and
`amount * amount >= amount` stays unproven), plus bounded concrete interpreter
counterexample search. It is not a full external SMT integration (no model
generation for reals, bit-vectors, quantifiers or general nonlinear
arithmetic).

## Tests

`tests/ccl_text_tests.rs` (31 tests) covers Token and Escrow from the design
document (parse, canonical format round-trip, text hash stability, lowering
equal to the hand-written CoreIR fixtures, interpreter runs, Lean checker
acceptance), an `AllTypes` contract exercising every type, literal and
expression form, a `StorageValues` contract with `Map<text, text>` and
`Map<text, bool>` maps (defaults, overwrite semantics, atomic type-mismatch
abort), a `Branch` contract with `if`/`else` (canonical nested printing,
branch-local binds with sequential value IDs, runtime branching, both
outcomes, non-bool condition abort, send/linear branch refusals), a `Messaging`
contract with value-less sends, string/`sender` recipients, `asset
Native(amount)` transfers and runtime queued-send checks (plus a pure handler
with empty `uses`), a `Logic` contract covering `&&`/`||`/`!` precedence,
truth tables, eager evaluation and non-boolean aborts, a `System` contract
covering `contract_id`, `block_height` and `now` (with `uses now`, missing
environment aborts and reserved-name refusals), a `Halt` contract covering
`revert "reason"` (nested in `if` branches, atomic `Reverted` aborts,
statements-after-revert and non-string reason refusals), a `Hash` contract
covering `sha256` on text/bytes/nested digests and non-hashable abort/arity
refusals, a `Verifier` contract covering `verify_signature` on valid/tampered
Ed25519 inputs, message/signature type mismatch aborts and arity refusals, and
CoreIR → CCL text → CoreIR round-trips that preserve the exact
CoreIR hash and pass the Lean checker (plus refusal cases for non-representable
forms). It also checks
source-level refusals for dropped/reused/copied linear values, missing
capabilities, undeclared names/types/maps/states/roles/assets, missing effects,
statements after `send`, non-linear sends, malformed send syntax, duplicate
handlers and unsupported clauses.

`tests/ccl_migration_tests.rs` (9 tests) checks graph → CCL migration for
`simple_arithmetic`, `multi_arithmetic`, `storage_rw`, `branching_true`,
`branching_false` and `dormancy_oracle` (canonical text, parser fixed point,
CoreIR equality with direct lowering, notes preserved, Lean checker
acceptance; the branching fixtures produce `storage: Map<text, text>` with
`storage.put("branch_result", "true_path" | "false_path")`, and
`dormancy_oracle` prints `verify_signature`, the guarded `storage.put` and
`emit GraphResult`), refusal of `mixed_storage` with its lowering reason,
contract-name sanitization, and the `ccl migrate` / `ccl format` CLI
commands (text, `--json`, `--out`, errors). It also runs `ccl compile` on a
two-handler, parameterised, typestate CCL contract (with and without
`--check`), executes the emitted WASM for both handlers, checks the
fail-closed `main` fallback, and verifies that a back-end refusal fails
without writing a WASM file. It also runs `ccl check-upgrade` on compatible
(appended field/state, JSON/text reports) and incompatible (retyped field, JSON
report plus non-zero exit and stderr) contract pairs; `src/core/schema.rs`
unit tests cover identical, appended, reordered/renamed/retyped/removed
storage fields, reordered/removed/duplicated states, initial-state changes and
CCL-style type descriptions. `tests/ccl_text_tests.rs` adds value-flow coverage
(interval bounds, arithmetic sends, per-asset totals, within/exceeds/unproven
limit comparisons, daily limits, dynamic bounds, value-less handlers and JSON
decimal-string bounds); `tests/ccl_migration_tests.rs` runs `ccl analyze` in
JSON and text modes plus malformed CCL refusal. It also drives `simulate --method --arg
--storage --json` over a compiled CCL contract across both handlers, feeding
the first call's emitted storage into the second call and checking typed
argument decoding and rejection paths. The CCL tests also cover `let` binds of
literals/parameters (`Bind` `Const`/`Param` round-trip), `take_all()`
linear-asset desugaring/execution, explicit `state <- <State>` transitions
(including a storage map named `state`, round-trip, interpreter state change
and undeclared-state refusal), `()`/`int(N)` literals (storage/events,
compiler range errors and CoreIR round-trip), and `when` guards (canonical
printing, early-revert CoreIR shape/round-trip, atomic false-guard abort,
non-boolean `type_mismatch`, missing `now` effect and linear-guard refusals),
`requires`/`ensures` specs (canonical clause order, check placement around the
body, CoreIR/CCL round-trip, atomic abort/rollback for false preconditions
and postconditions, non-linear/consumed-linear refusals and effect checks),
and contract-level storage invariants (canonical placement after storage,
post-handler checks in every handler, CoreIR/CCL round-trip, atomic
storage/typestate rollback, effect requirements, parameter/local rejection and
nested-linear rejection), and `limit` clauses (per-call checks, generated
per-day counters with day rollover and atomic failure rollback, `uses now`
requirement, canonical/CoreIR/CCL round-trips, hidden-map collision avoidance,
static constant/signed-literal validation, linearity and malformed clause
errors), and `old(...)` postconditions (pre-body snapshot binding ordering,
interpreter updates across calls, old-state failure rollback, CoreIR/CCL
round-trip, nested/outside-ensures/linear/effect refusals), `payment`
linear call values (storage/send consumption, missing-payment abort, double
use/drop/spec/reserved-name refusals, CoreIR/CCL round-trip), and `burn`
(role-capability burn lowering, interpreter balance reduction and unauthorized
abort, missing-cap/double-burn/non-linear/wrong-asset refusals, CoreIR/CCL
round-trip and non-linear CoreIR refusal).
