# CanvasContracts language core: design plan

> Copied from the Claude Doc [CanvasContracts language core: design plan](https://claude.ai/artifact/FSkdzPpShnLRf5qnwDGLpU) on 2026-12-14. The Doc may change after this copy; this file is the snapshot kept with the code.

Build a small contract language (working name CCL) whose type checker makes the big bug classes impossible, with one typed core form that every chain's back end reads, and its exact meaning written in Lean 4 as a reference interpreter that also runs every test.

The design in one paragraph: a contract is a set of handlers. Each handler declares who may call it, what it reads and writes, and what it sends. Its body is an atomic state change, and anything that leaves the contract goes out as a message after the state is saved, so reentrancy has nowhere to happen. Tokens and native coins are linear values: the compiler refuses any path that copies one or lets one disappear. Loops are bounded, maths is checked, and upgrades must keep the old storage meaning.

Three layers of trust, from strongest to weakest:

1. **Proven once in Lean 4:** the language's own rules (assets are conserved, effects are honest, no write happens after a message leaves). Every build's core form is re-checked by a small Lean-built checker, so a bug in the Rust front end can't slip an unchecked program through.
2. **Checked automatically per contract:** user specs by SMT solver, value-flow limits, fuzzing, storage-upgrade diff, and the same inputs run on the Lean interpreter and on each chain's real VM.
3. **Audited once per back end:** the translation to each chain (Solidity, Rust, Move, Cairo, Tolk) is tested heavily and audited by outside firms, not proven at first.

The compiler stays in Rust, next to the code you already have. Lean 4 holds the spec, the interpreter, the proofs and the checker.

Facts with a link were checked on the web on Dec 14, 2026. Lines marked guess, estimate or reasoning were not. This plan builds on the [CanvasContracts plan](CANVASCONTRACTS_PLAN.md).

## What a contract looks like

The text form reads like a small Rust, and each line maps to a block on the canvas. Every handler states four things before its body: its caller (`by`), its effects (`uses`), its state rules (`in`), and any limits. Leave one out and it doesn't compile. The syntax below is a sketch to argue over, not final.

### A token

```rust
contract Token {
  asset Coin: u128            // linear: can be split and merged, never copied or dropped
  role Minter

  storage {
    balances: Map<Address, Coin>
  }

  handler transfer(to: Address, amount: u128)
    by anyone
    uses write(balances)
    ensures total(balances) == old(total(balances))
  {
    let c = balances.take(sender, amount)   // aborts if the sender has less
    balances.put(to, c)                     // forget this line and it won't compile: Coin dropped
  }

  handler mint(to: Address, amount: u128)
    by role Minter                          // brings `cap: Cap<Minter>` into scope
    uses write(balances)
    limit amount <= 1_000_000 per day        // enforced at run time, used by the value-flow check
  {
    balances.put(to, Coin.mint(cap, amount))
  }
}
```

What this rules out: minting without the role (no `Cap<Minter>`, no `Coin.mint`), losing tokens on a forgotten branch, overflow (checked maths aborts), and a transfer that changes total supply (the `ensures` line goes to the solver).

### An escrow

```rust
contract Escrow {
  states Open | Released | Refunded         // typestate: each handler says which state it runs in

  storage {
    buyer: Address, seller: Address, arbiter: Address
    held: Vault<Native>                     // ETH, SOL, BAALS... whatever the chain's coin is
    deadline: Time
  }

  handler deposit() in Open
    by buyer
    uses write(held)
  {
    held.merge(payment)                     // `payment` is the coin sent with the call, also linear
  }

  handler release() in Open -> Released
    by arbiter
    uses write(held), send
  {
    send seller <- held.take_all()          // queued, leaves only after state is saved
  }

  handler refund() in Open -> Refunded
    by buyer when now > deadline
    uses write(held), send
  {
    send buyer <- held.take_all()
  }
}
```

What this rules out: releasing twice (no handler runs in `Released`), the buyer pulling funds before the deadline, and the classic reentrancy drain (the state is already `Released` before the coins leave).

### A cross-chain payout with value limits

```rust
contract Treasury {
  role Operator, Guardian, Admin

  route Payouts via ccip to chain("base") contract(Receiver)
    verifiers >= 2
    cap 10_000 USDC per call, 50_000 USDC per day
    pause by role Guardian, unpause by role Admin

  storage { vault: Vault<USDC> }

  handler pay(to: Address@base, amount: u128)
    by role Operator
    uses write(vault), send(Payouts)
  {
    let c = vault.take(amount)
    send Payouts.deliver(to, c)              // checked against the caps at compile time where it can, always at run time
  }

  on reply Payouts.deliver(result)
    uses write(vault)
  {
    match result {
      Delivered => {},
      Bounced(c) => vault.merge(c),          // linearity forces you to handle money that comes back
    }
  }
}
```

What this rules out: a route with one verifier, a route without caps or a pause, sending to a chain the route doesn't name, and quietly losing funds when a cross-chain message fails. The caps and pause live in generated code the user can't edit out.

## Types, assets, effects and upgrades

Six rules carry the safety promise. Each is a type rule the checker enforces, not a lint.

| Rule | What the checker enforces | Bug class it removes |
| --- | --- | --- |
| Linear assets | A value of an `asset` type, `Vault`, `payment` or a bounced message must be used exactly once: stored, sent, merged or burned with a capability. Borrowed from Move's abilities (no copy, no drop) | Double spend, lost funds, unhandled refunds |
| Declared effects | `uses` lists every `read(field)`, `write(field)`, `send(route)`, `emit(event)`, `now`. A handler can only call library functions whose effects fit inside its own | Hidden state changes, surprise outside calls |
| Messages after commit | A body can't read a reply in the same step. Outgoing messages are queued and leave only after storage is saved; replies arrive in a separate `on reply` handler | Reentrancy, read-only reentrancy on stale state |
| Capabilities | Every handler needs a `by` clause. Privileged library calls (`mint`, `pause`, `upgrade`, `set_role`) need a `Cap<Role>` value that only a `by role` clause or `init` can create | Missing owner checks, unprotected admin functions |
| Typestate | `in State -> State` on handlers; a call in the wrong state aborts, and internal calls are checked at compile time. Borrowed from Obsidian and Flint | Double release, use after close, init twice |
| Bounded execution | No recursion. Loops only over `BoundedVec<T, N>`, `0..N` with constant `N`, or a map with a declared `max_entries` | Gas exhaustion and lockups |

### Values and maths

- Unsigned and signed integers from 8 to 256 bits, all checked: overflow, underflow and divide by zero abort the whole handler. Wrapping maths only through named functions such as `wrapping_add`.
- `Decimal<D>` for prices and rates, with the rounding direction stated at every division (`div_down`, `div_up`). Rounding bugs are a common audit finding, so the default is "say which way". (Reasoning, not counted.)
- `Address@chain` carries its chain, so a Base address can't be passed where a Solana one is expected.
- No floating point, no null, no implicit casts. `Option` and `Result` with exhaustive `match`.

### Errors and atomicity

A handler either finishes and saves everything, or aborts and saves nothing. Abort reasons are typed enum values, so the safety report can list every way a handler can fail.

### Specs live in the code

`requires`, `ensures`, `invariant` (on storage, checked after every handler) and `old(...)` follow the Move Prover's style. A spec the solver proves is marked proven. One it can't decide is fuzzed and marked unproven in the report, never silently passed.

### Upgrades and storage layout

Contracts are immutable unless they say otherwise. An upgradable contract declares `upgradable by role Admin with timelock 2 days`, and the upgrade handler is generated, so nobody hand-writes a proxy.

Storage is a versioned schema. Version 2 may add fields and add enum variants at the end; it may not reorder, retype, rename or remove a field. Anything else needs a typed `migrate from v1` function, which must be total and must conserve every asset. The compiler compares the new schema with the one recorded in the previous bundle's safety report and refuses unexplained differences. This is the same rule upgrade auditors check by hand today.

Per chain, the schema lands as:

- **EVM:** one [ERC-7201](https://eips.ethereum.org/EIPS/eip-7201) namespaced struct per contract, the namespace id derived from the contract name, behind a generated UUPS proxy. OpenZeppelin 5 uses the same pattern ([OpenZeppelin](https://docs.openzeppelin.com/contracts/5.x/upgradeable)).
- **Sui:** a version field on every shared object, checked by every handler, because an upgraded Sui package leaves the old version callable ([Jumpstart Blockchain](https://jumpstartblockchain.com/article/how-move-on-aptos-and-sui-differs-from-solidity)).
- **Aptos:** the `compatible` upgrade policy, which already refuses layout changes.
- **BaaLS, Solana, others:** an explicit schema version stored next to the data, checked on load.

## The core form and the back ends

Every contract, from canvas or text, becomes one typed core form (CoreIR). All safety checks run on it, the Lean interpreter runs it, and each back end translates it. CoreIR is deliberately dull so that it is easy to prove things about and easy to translate.

### What CoreIR is

- **Handlers, not functions:** each handler is a guard (caller, state, `requires`, limits), then a straight-line atomic state change, then a list of outgoing messages. This is Scilla's "communicating automata" shape and Michelson's "return the operations, run them after" shape.
- **First order, A-normal form:** every intermediate value is named, no closures, no dynamic dispatch. The target of every call is known when compiling.
- **Every operation carries its effect and its storage key.** That lets the Solana back end work out which accounts a handler touches, and lets Sui list the objects up front.
- **Linear variables are marked**, so the checker can count uses without redoing type inference.
- **Canonical bytes:** deterministic CBOR, hashed with SHA-256. That hash goes in the safety report, so anyone can prove which core form a bundle came from.

Calling a contract that wasn't written in CCL goes through a typed interface imported from that chain's own files (Solidity ABI, Anchor IDL, Move module, Tolk ABI). Such calls are always messages, and the report marks them as trusting outside code.

### How each chain maps

Outgoing messages need care on chains whose calls are synchronous. On EVM, Solana and Move chains, the back end saves storage, sets a lock that blocks every write handler, makes the call, then runs the reply handler in the same transaction. Read-only `query` calls are allowed where the chain has synchronous reads.

| Chain (output) | Storage | Messages and replies | Assets and roles | What it can't express |
| --- | --- | --- | --- | --- |
| BaaLS (WASM direct) | Host storage functions, schema version stored | BaaLS cross-contract call; reply run after | Ledger in contract storage; roles in storage | Post-quantum verify until BaaLS adds an ML-DSA host function |
| EVM (Solidity on OpenZeppelin) | ERC-7201 namespaced struct | `call` after save, lock, reply inline | ERC-20 and ERC-721 from OpenZeppelin; `AccessControl` | Post-quantum signature checks (no precompile); large loops hit gas |
| Solana (Rust with Anchor) | Accounts and PDAs derived from storage keys | CPI after save; Solana itself limits reentrancy (from memory, recheck) | SPL tokens; roles as PDA accounts | Unbounded maps (every account must be known up front); tight compute limit |
| Sui and Aptos (Move) | Sui objects; Aptos resources | Static calls after save | Move resources one to one; capability structs | Calling a contract chosen at run time; Sui and Aptos need two back ends ([Sui](https://www.sui.io/blog/sui-vs-aptos-move-object-account-model)) |
| CosmWasm, Stellar, NEAR (Rust per SDK) | Each SDK's storage | CosmWasm sub-messages with reply and NEAR callbacks match the model natively (from memory) | Native or CW20 tokens | Varies by SDK; NEAR replies arrive in a later block |
| Starknet (Cairo) | Cairo storage | `call_contract` after save | Cairo token standards | Native field maths needs care; costs differ |
| TON (Tolk) | Cells, with size limits | Fully asynchronous; bounce maps to `Bounced` replies | Jettons | No synchronous `query` at all, so the compiler refuses it for TON ([TON docs](https://docs.ton.org/languages/tolk/overview)) |

A contract lists its targets. If it uses something a target can't do, the compiler refuses that target with a plain message, rather than translating it into something weaker.

### Where Lean could take over later

For EVM, two Lean 4 projects now exist that could make the back end provable rather than only tested: Nethermind's EVM and Yul semantics in Lean ([Nethermind, Feb 6](https://www.nethermind.io/blog/a-trustworthy-formal-model-of-evm-yul-in-lean)) and a verified Yul-to-bytecode compiler written in Lean 4 ([powdr](https://github.com/powdr-labs/yul-compiler)). A second EVM back end that emits Yul could reuse both. That is year two, not the pilot.

## Safety checks and proofs

Each property sits in exactly one trust level, and the safety report says which, so nobody reads "checked" as "proven".

| Property | How it's guaranteed | Level |
| --- | --- | --- |
| Type soundness (well-typed core programs don't get stuck) | Progress and preservation theorems | Proven in Lean, once |
| Asset conservation | Linear typing; theorem that total of each asset is unchanged except by `mint` and `burn` with a capability | Proven in Lean, once |
| No write after a message leaves; no reentrant write | Semantics queues messages; theorem over the core | Proven in Lean, once |
| Effects are honest | Theorem: a handler touches only what `uses` lists | Proven in Lean, once |
| Access control | Theorem: privileged operations need a capability, capabilities only come from `by` or `init` | Proven in Lean, once |
| This build's core form obeys all the above | A small checker, written and proven in Lean, re-checks the Rust front end's output | Checked on every build |
| User specs (`requires`, `ensures`, `invariant`) | SMT solver (Z3 or cvc5) on the core form; undecided ones fuzzed and marked unproven | Checked per contract |
| Value leaving per call and per day | Abstract interpretation over the core, compared with the declared `limit` and route caps | Checked per contract |
| Gas and compute bounds | Bounded loops give a static upper bound per target | Checked per contract (estimate quality) |
| Upgrade keeps storage meaning | Schema diff against the previous signed report | Checked per contract |
| Back end translates correctly | Differential testing plus one outside audit per back end | Tested and audited, not proven |
| Generated code passes the chain's own tools | Slither and SMTChecker (EVM), Move Prover (Move), clippy and Anchor checks (Solana) | Checked per contract |
| Business intent, economics, oracles, keys | Not covered | Human review of the new parts |

### Why a Lean checker on every build

Proving the whole Rust front end correct is years of work. Instead, the Rust compiler does the hard part (parsing, inference, lowering), and a small Lean program re-checks its output against the proven rules. If the Rust side has a bug, the build fails instead of shipping. This idea is called translation validation. The checker is perhaps 2,000 to 4,000 lines of Lean (guess), small enough to audit line by line.

### How differential testing works

The Lean definition of the language is executable, so it doubles as the reference interpreter.

1. **Per contract:** the user's tests, plus fuzzed call sequences, run on the Lean interpreter and on each target's local VM (Wasmtime with the BaaLS host, an EVM test node, Solana's program test harness, Move unit tests, and so on). The two runs must agree on final storage (mapped back through the schema), events, outgoing messages, and success or abort. Agreement goes in the report.
2. **Per compiler release:** a generator writes thousands of random well-typed contracts and transaction histories. Any disagreement is a compiler bug and blocks the release. Fe's team is doing similar cross-language comparisons to harden its new compiler ([Fe 26](https://blog.fe-lang.org/posts/fe26-a-fresh-start)).
3. **Seeded bugs:** a fixed set of known exploits (reentrancy drain, missing owner check, rounding theft, storage collision on upgrade, unbounded loop, bridge message replay) must each be refused or flagged. This set grows with every public incident worth adding.

### What stays with the per-back-end audit

The translation patterns themselves: the EVM lock and reply ordering, Solana account constraints, Move object handling, TON bounce handling. Each back end gets one outside audit, then any change to it needs a new review of the changed pattern only.

## The signed safety report

The report is a JSON file, signed with Ed25519 and ML-DSA-65 together like today's bundles, and it names the exact bundle and every tool version, so anyone can rebuild and get the same bytes.

```json
{
  "schema": "canvascontracts/safety-report/v1",
  "bundle_sha256": "…",
  "core_ir_sha256": "…",
  "source": { "text_sha256": "…", "canvas_layout_sha256": "…" },
  "toolchain": {
    "compiler": "ccl 0.3.0+<git sha>",
    "lean_spec": "<git sha>", "lean_checker": "<sha256>",
    "node_library": "<sha256>", "solver": "z3 <version>"
  },
  "targets": [
    { "chain": "evm", "output_sha256": "…", "native_tools": ["solc <pinned>", "slither <v>"],
      "differential": { "runs": 20000, "mismatches": 0 } }
  ],
  "checks": [
    { "id": "asset-conservation", "level": "proven-in-lean", "status": "pass" },
    { "id": "spec:transfer.ensures#1", "level": "smt", "status": "proven" },
    { "id": "spec:pay.invariant#2", "level": "fuzz", "status": "unproven", "runs": 50000 }
  ],
  "value_limits": { "per_call": "10000 USDC", "per_day": "50000 USDC" },
  "upgrade": { "previous_report_sha256": "…", "schema_diff": "append-only" },
  "trust_assumptions": [
    "CCIP lane verifiers (classical signatures)",
    "EVM admin keys are secp256k1 (not post-quantum)"
  ],
  "not_covered": ["business logic intent", "oracle and economic design", "key management"],
  "signatures": { "ed25519": "…", "ml_dsa_65": "…", "signer_key_id": "…" }
}
```

The rules that make it trustworthy:

- **What gets signed:** the report serialised with RFC 8785 canonical JSON, prefixed with the domain string `canvascontracts/safety-report/v1`, so a report signature can never be replayed as a bundle signature.
- **Both signatures required.** A verifier that accepts either one alone defeats the post-quantum half. Signer keys are pinned the same way PR #1 pinned bundle signers.
- **Report and bundle point at each other:** the report holds the bundle hash, and the bundle manifest holds the report hash.
- **Quantum exposure is listed.** Every classical piece the contract depends on (chain account keys, bridge verifiers, oracle signatures) goes in `trust_assumptions`.
- **AI pre-audit results sit outside the signed pass or fail**, in an attached, separately hashed file with the model and version, because the same code can get different AI answers twice.
- **Optional timestamp:** a dual-signed post-quantum timestamp on the report hash proves when the report existed. Your myship.store stamp service could provide it.
- **SHA-256 stays** for hashing. Quantum attacks only halve its preimage strength to about 128 bits, which is still considered safe (reasoning from standard guidance, not rechecked today).

## Canvas and text, both ways

The text file is the source of truth; the canvas is a live view of it, with node positions kept in a small layout file beside it. Neither form can say something the other can't.

- **One tree underneath.** Both views edit the same syntax tree. Each tree node gets a stable id when created, kept in the layout file (never in the code), so moving a node on the canvas never changes the code, and editing text never scrambles the layout.
- **Every canvas block is a language construct or a library function.** Today's node set (Start, If, ReadStorage, WriteStorage, Add, CallContract, TransferValue, EmitEvent, Revert, the Chrono and Resurgence nodes) becomes the first standard library, each with its effect signature. A custom node is just a function written in text, which appears on the canvas as a block.
- **Canvas shows the rules.** Linear values draw as thick wires that must end somewhere; a dangling one is red. Effects show as badges on each handler. Messages draw on a separate lane at the end of the handler, which makes "nothing happens after it leaves" visible.
- **One formatter.** Text is always printed in one canonical style, so the same contract always has the same text hash.
- **Tested both ways:** property tests check that parse then print gives back the same tree, and that canvas to text to canvas gives back the same graph and layout. These run in CI on every existing test graph plus generated ones.
- **Migration:** a one-time converter turns today's `canvas.graph.v1.json` files into text. Graphs that rely on behaviour the new rules forbid (an outside call followed by a write, say) are reported, not silently changed.

## What the compiler is written in

Keep the compiler in Rust and use Lean 4 for the spec, the interpreter, the proofs and the per-build checker.

| Part | Language | Why |
| --- | --- | --- |
| Parser, type checker, lowering, back ends, CLI | Rust | The existing 20,000 lines, Wasmtime and wasm-encoder, BaaLS, the Tauri desktop app, and the Solana and Move toolchains are all Rust. One build system, one hiring pool |
| Language definition, reference interpreter, proofs | Lean 4 | Lean is both a proof assistant and a fast programming language, so the spec runs as the interpreter. The Ethereum world's newest formal work is in Lean 4 (Nethermind, powdr, and the Blanc stack, whose proofs were written by AI agents in 15 days under one author's direction per its [Oct 2026 paper](https://arxiv.org/abs/2610.19764)) |
| Per-build core-form checker | Lean 4, compiled to a native binary the Rust compiler calls | Small, proven, independent of the Rust code it checks |
| Spec solving | Z3 or cvc5 behind a Rust interface | Mature, and both produce results the Lean side can later re-check |
| Canvas editor | TypeScript and React, as today | No change |

The rejected options: writing the whole compiler in Lean (small hiring pool, weak ecosystem for code generation), OCaml or F# (a third language with no payoff over Rust), and Rust-only with proofs left for later (then "proven" never happens, and the audit promise rests on testing alone).

## Milestones for the first 12 months

With two Rust engineers, one of them owning the Lean work with AI help, a capped pilot on BaaLS and EVM lands around month 10 to 12. Every span and effort figure below is my estimate, not a quote. Month 0 starts after the base fixes in the [CanvasContracts plan](CANVASCONTRACTS_PLAN.md) (about 2 to 3 weeks).

**A capped pilot on BaaLS and EVM in about 12 months.** Months from the start of language work; all spans are estimates. (The Claude Doc shows this as a timeline chart.)

| Workstream | Months |
| --- | --- |
| Lean spec and reference interpreter | 0 to 2 |
| Text syntax, parser, type checker | 1 to 4 |
| Lean checker for every build | 3 to 5 |
| BaaLS back end, graph migration | 4 to 6 |
| Specs, solver, value flow, report v1 | 5 to 7 |
| Lean proofs of the core rules | 4 to 8 |
| EVM back end (Solidity) | 6 to 9 |
| Outside audit | 9 to 10.5 |
| **Capped pilot on BaaLS and EVM** | 10 to 12 |

The language rules and the Lean spec come first, because every later step is tested against them. The proofs run alongside the build, and the outside audit waits for both back ends.

| Milestone | Effort (person-months, guess) | Done when |
| --- | --- | --- |
| Lean spec and reference interpreter | 2 | The three example contracts above run in the Lean interpreter |
| Text syntax, parser, type checker | 4 to 5 | The six rules refuse every seeded bad program; good ones type-check |
| Lean checker for every build | 2 | Rust output that breaks a rule is refused by the checker, tested with deliberately corrupted core forms |
| BaaLS back end, graph migration | 2 to 3 | Every existing test graph converts, compiles and matches the interpreter; DormancyOracle deploys to a local BaaLS node |
| Specs, solver, value flow, report v1 | 3 | Seeded exploits refused or flagged; signed report v1 reproduces byte for byte |
| Lean proofs of the core rules | 3 to 4 | Soundness, asset conservation, no write after send, honest effects, access control proven |
| EVM back end (Solidity) | 3 to 4 | 10,000+ random contracts agree between the interpreter and an EVM test node; Slither clean on generated code |
| Outside audit | Paid, not staff time | No open high-severity findings |
| Capped pilot | 2 | Two or three real contracts live with staged caps, bounty and monitoring |

Total: roughly 21 to 26 person-months of engineering, plus the audit fee (guess).

## Prior art and what to borrow

No existing language has all six rules, but each rule has been tried somewhere, which lowers the risk of the design.

| Language | Status (checked Dec 14) | Borrow | Leave |
| --- | --- | --- | --- |
| [Move](https://aptos.dev/network/blockchain/move) (Sui, Aptos) | Live on both chains; dialects differ in storage model | Abilities for linear assets, capability structs, Move Prover spec style | Static-only calls as the whole story; global storage |
| [Scilla](https://scilla.readthedocs.io/en/latest/intro.html) (Zilliqa) | Live on Zilliqa (status not rechecked) | Handlers as atomic transitions that end in messages; pure vs effectful split | Its intermediate-level syntax |
| [Fe 26](https://blog.fe-lang.org/posts/fe26-a-fresh-start) (EVM) | Relaunched Mar 31, 2026; not production-ready | `uses` effect clauses and `msg` and `recv` handlers, very close to this plan; watch it as a possible EVM back-end target later | EVM-only design |
| [Flint](https://github.com/flintlang/flint) (EVM) | Alpha, research | Caller protections, typestate, asset trait | Assets as a trait rather than real linear types |
| [Obsidian](https://dl.acm.org/doi/fullHtml/10.1145/3417516) | Research; core calculus proven sound | Typestate with linear assets, and proving the core calculus first | Permission system complexity |
| [Sway](https://docs.fuel.network/docs/sway/blockchain-development/purity) (Fuel) | Live | `storage(read, write)` effect annotations | Fuel-specific model |
| Michelson ([Mi-Cho-Coq](https://docs.nomadic-labs.com/nomadic-labs-knowledge-center/untitled)) | Live on Tezos, formal semantics in Coq | Contracts return operations to run afterwards; a proof library next to the language | Stack-machine syntax |
| [Tolk](https://docs.ton.org/languages/tolk/overview) (TON) | TON's recommended language | Typed message layouts; it's our TON output language | Cell-level detail in the source |
| [ERC-7201](https://eips.ethereum.org/EIPS/eip-7201) | Standard, used by OpenZeppelin 5 | Namespaced storage for EVM upgrades | Hand-maintained slot comments |
| Lean EVM work ([Nethermind](https://www.nethermind.io/blog/a-trustworthy-formal-model-of-evm-yul-in-lean), [powdr](https://github.com/powdr-labs/yul-compiler), [Blanc](https://arxiv.org/abs/2610.19764)) | Published 2026 | Year-two route to a proven EVM back end | Not needed for the pilot |

The closest rival in spirit is Fe: it has effects and message handlers, but it targets EVM only, has no linear assets, and says itself that it isn't ready for production. A comparison of Solidity and Move verification found Move's design makes proofs easier ([FMBC 2025](https://drops.dagstuhl.de/storage/01oasics/oasics-vol129-fmbc2025/html/OASIcs.FMBC.2025.3/OASIcs.FMBC.2025.3.html)), which supports building the core around Move-style assets.

## Top risks

The biggest design risk is that the strict message rule refuses popular DeFi patterns on EVM; the biggest delivery risk is the Lean work.

1. **Composability on EVM.** Flash loans and swap callbacks (a pool calling you back mid-swap) depend on re-entering a contract during an outside call, which the message rule forbids. Mitigation: Move's "hot potato" pattern, a value with no abilities that must be repaid before the handler ends, plus reply handlers. Some patterns will still be impossible, and the docs should say which. (Reasoning; needs a prototype to confirm.)
2. **Lean proofs slip.** People who can write Lean proofs are scarce. Mitigation: keep the core small, prove the rules in the order the report needs them, write the proofs in-house with AI help, and have the outside audit review how each rule is stated in Lean, not only the code. The Blanc paper shows AI-written Lean proofs at real scale, but also that one expert directed them, so a wrongly stated rule is the main danger.
3. **A back-end bug hits every contract.** Mitigation: differential testing on every release, seeded exploits, one outside audit per back end, and the report naming the back-end version so affected contracts can be found fast.
4. **Chains break the "one atomic step" picture.** NEAR replies come in a later block, and TON is asynchronous throughout, so state can change between a message and its reply. Mitigation: the language already treats replies as separate handlers; the per-target refusal list makes the remaining gaps explicit.
5. **Run-time overhead on EVM.** Locks, checked maths and cap counters cost gas. Guess: a few thousand gas per handler; measure in month 7 and optimise the generated patterns, never by dropping a check.
6. **Adoption.** A new language asks people to learn something. Mitigation: the canvas, readable generated Solidity that existing auditors already know, and examples for the common contract types first.
7. **Others close the gap.** Fe is adding effects and messages, Move already has assets. The defence is the combination (every chain, signed reports, canvas) rather than any single feature.

## Decisions made

All four were decided on Dec 14, 2026.

1. **How outside calls work: decided Dec 14, messages only.** Contracts send messages after state is saved and may make read-only queries, so reentrancy can't exist. Direct write calls are not part of the language; on EVM the back end still uses the generated lock only to run a reply inline.
2. **License for the compiler, spec and checker: decided Dec 14, MIT or Apache-2.0.** The dual license Rust itself uses. It keeps the repo's current MIT license and adds Apache's patent grant, so auditors and buyers can inspect the compiler behind every report. Money comes from hosted checks, signed reports and audit help. Moving from MIT to the dual license needs a LICENSE-APACHE file and a Cargo.toml change in its own PR.
3. **Who writes the Lean proofs: decided Dec 14, in-house with AI.** One of the team owns the Lean spec and proofs, with AI writing drafts. Because a proof of a wrongly stated rule still passes, each rule also gets a plain-English statement and a set of seeded bad programs it must refuse in the reference interpreter, and the outside audit reviews the Lean statements themselves. If the proofs fall more than a month behind the milestones, revisit bringing in a part-time specialist.
4. **Today's graphs: decided Dec 14, move all to the new rules.** There is one compiler path. Every existing graph is converted to the new language; a graph that breaks a rule is refused with a message saying which rule and what to change. The old graph-to-WASM path is removed once the BaaLS back end passes every existing test (milestone 4).
