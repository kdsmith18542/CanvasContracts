# CanvasContracts plan

> Copied from the Claude Doc [CanvasContracts plan](https://claude.ai/artifact/QiSSDLFPN81HgRK6uMyyLR) on 2026-12-14. The Doc may change after this copy; this file is the snapshot kept with the code.

CanvasContracts promises "audit-ready in days": the platform covers most of a smart contract audit by itself, on every major chain, and a human only reviews what's new.

Four moves get there. First, its own contract language, with the canvas and a text form as two views of it, checked once on a shared core. Second, a verified node library, automatic checks, and a signed safety report tied to the exact bundle. Third, one backend per chain that writes that chain's own language, starting with BaaLS, then EVM, Solana and Move. Fourth, cross-chain calls through Chainlink CCIP with caps and a pause that can't be switched off. An AI pre-audit (PCARA) sits on top.

Facts with a link were checked on the web or in the repo on Dec 14, 2026. Lines marked guess, estimate or reasoning were not.

## Goal, users and rivals

CanvasContracts should be the place where someone builds a contract from pre-checked blocks and ships it with a safety report that makes the audit small, not absent.

Your goal, in your words: "easily create smart contracts that can talk to other all other types of contracts with out worry of security on the code/tech side". Today it does that for one chain only: visual graphs compile to WASM for BaaLS, run in a Wasmtime sandbox, and ship as bundles signed with Ed25519 + ML-DSA-65 (checked in the repo today).

**Who it's for, in order:**

1. Teams in your own stack (BaaLS, ChronoNode, Resurgence) who need contracts fast.
2. Builders who know the logic but don't write Solidity or Rust, such as product people, game studios, DAOs.
3. Later, auditors and launchpads who want a machine-checked report before a human looks.

**Rivals (checked on the web, Dec 2026):**

| Rival | What it does | Where CanvasContracts can win |
| --- | --- | --- |
| [OpenZeppelin Contracts + Wizard](https://wizard.openzeppelin.com/) | Free, MIT, the standard audited library; Wizard builds token, governor and account contracts for Solidity, Cairo, Stellar, Stylus and others. Now owned by S&P Global ([Bitbond, Dec 8](https://www.bitbond.com/resources/openzeppelin-alternatives)) | Wizard picks features from a menu; it can't express custom logic. Reuse their audited code as the EVM backend instead of competing with it |
| [thirdweb](https://www.edutrion.com/blog/best-smart-contracts-software-for-small-business), Bitbond Token Tool | No-code deploy of audited templates, from $9/month or $99/token | Templates only. Custom logic plus a safety report is the gap |
| [Certora Prover](https://www.certora.com/prover) | Open-source formal verification against written rules | A tool to use inside our checks, not a rival for builders |
| AI auditors ([Guardian's survey](https://guardian.security/blog/best-ai-tools-smart-contract-auditing/), [Guardix](https://guardix.io/ai-smart-contract-auditor/)) | $200 flat to \~$0.05 per line, hours not weeks; Nethermind's tool found 30% of what its human auditors found across 29 audits | They review code after it is written. We can stop bug classes from being written at all, then use them as one more check |

No rival I found combines custom visual logic, a restricted language, and a signed safety report tied to the exact bundle. That is the opening, and it is narrow: OpenZeppelin and the AI auditors are moving fast.

## One language, every chain

The detailed design of the language, its checks and its first 12 months is in [CanvasContracts language core: design plan](LANGUAGE_CORE_DESIGN.md).

Build CanvasContracts' own contract language as the single source, check it once on a shared core, and give each chain its own backend that writes that chain's native language.

**The shape:** canvas and text are two views of one language. Both compile to one core form where every safety check runs. Each backend then turns the core into the chain's own language, so that chain's compiler, checkers and auditors all work on the output.

**Why our own language, judged on merit.** No existing language gives all of these at once (my assessment, from the languages' own docs):

- **Assets that can't be copied or lost**, as Move does with resource types ([GoldRush](https://goldrush.dev/guides/top-web3-programming-languages)). Double-spends and lost-token bugs become type errors.
- **Declared effects.** Every storage write, external call and value transfer is part of a function's type, so the compiler can enforce safe ordering and the value-flow check is exact.
- **External calls as messages, not nested calls.** Messages are how TON and every cross-chain route already work. On EVM it is a stricter style that removes reentrancy by design. (Reasoning, not tested.)
- **Bounded execution and built-in specs.** No unbounded loops; invariants, pre- and post-conditions live in the code, so the prover and fuzzers know what to check.
- **Capabilities for access control.** A privileged action needs a capability value, so "forgot the owner check" can't compile.
- **A written formal meaning.** The language's meaning is defined in a proof assistant (Lean 4 is my pick), which becomes the reference every backend is tested against.

| Option | Verdict |
| --- | --- |
| **Own language, compiler in Rust, meaning in Lean 4** (my pick) | Only option with every property above; graph and text stay 1:1; biggest effort |
| F# as the language | Excellent for building languages, but an embedded F# DSL can escape its own rules with plain F#, and F# has no asset types or effects. Worth it only as the tool that writes the compiler, and Rust already does that job |
| Move everywhere | Strong asset safety, but no effects or message model, and the Sui and Aptos dialects already differ |
| Solidity everywhere ([Solang](https://github.com/hyperledger-solang/solang) compiles it for Solana, Polkadot and Stellar) | Proves one source can reach many chains, but carries every Solidity bug class with it |

**Single source vs a backend per chain.** It has to be both. Chains differ deeply: Solana's account model, Sui's objects, TON's asynchronous actors, Starknet's field arithmetic. So the language has a portable core plus per-chain modules, each contract declares its targets, and the compiler refuses anything a target can't do safely. That keeps one checked meaning without pretending all chains are alike.

**How this keeps "audit-ready in days" on every chain:**

1. Safety checks and proofs run once, on the core.
2. Each backend writes readable native code (Solidity, Rust, Move, Cairo, Tolk), so each chain's own checkers run on the output too.
3. Every build runs the same test and fuzz inputs on our reference interpreter and on that chain's local VM, and the report shows they agree.
4. Each backend is externally audited once; after that, a new contract only needs review of its own new logic.
5. The report lists results per chain, so a buyer sees exactly what was checked where.

**Target order** (one backend at a time is buildable; all at once is not):

| # | Platform | Output | Why here |
| --- | --- | --- | --- |
| 1 | BaaLS | WASM direct | Your chain, already working |
| 2 | EVM chains (Ethereum, L2s, BNB, Polkadot Hub's EVM) | Solidity on OpenZeppelin parts | Most value and the best tools. Vyper reaches the same EVM, so one EVM output is enough unless users ask. Pin the compiler: Solidity 0.9.0 shipped Dec 8 with breaking changes ([Solidity](https://www.soliditylang.org/)) |
| 3 | Solana | Rust with Anchor | Large ecosystem; its account model shapes the core, so it should come early |
| 4 | Sui and Aptos | Move | Asset types map directly; Move Prover adds a second proof |
| 5 | CosmWasm, Stellar, NEAR | Rust for each SDK | Shares most of the BaaLS WASM work |
| 6 | Starknet | Cairo | Proof-based chain with a different number type |
| 7 | TON | Tolk, now TON's recommended language ([TON docs](https://docs.ton.org/tolk/overview)) | Fully asynchronous; the message model makes it a natural fit |
| Later | Arbitrum Stylus, Polkadot's RISC-V VM, Cardano, Bitcoin layers | Varies | Stylus waits on Arbitrum reopening activations ([notice](https://docs.arbitrum.io/notices/stylus-activation-pause-notice)) |

The other half of "all languages" is calling contracts that already exist. Each backend reads that chain's interface files (ABI, IDL, Move modules), so a graph can call any existing contract on a supported chain. Auditing existing code written in any language is the job of PCARA, below.

## Cross-chain calls

**Cross-chain calls.** Bridges and cross-chain settlement had the largest combined losses among 2026's biggest DeFi incidents: $364.76M across 6 incidents, including Kelp DAO's $293M on Apr 18 ([Guardian](https://guardian.security/blog/defi-hacks-2026-by-vertical/)). Kelp's route on LayerZero had a single verifier, and one forged message released 116,500 rsETH ([LayerZero report](https://layerzero.network/publications/kelpdao-incident-report.pdf)). So CanvasContracts should never build its own bridge. It should wrap one existing layer and make the safe settings impossible to skip.

| Layer | Who verifies a message | Fit |
| --- | --- | --- |
| [Chainlink CCIP 2.0](https://docs.chain.link/ccip/concepts/architecture/key-concepts) (live Sep 28, 2026) | 16-operator committee on every lane, plus optional extra verifiers; per-lane rate limits on token pools | First choice: safest default, fewer chains (79 mainnets per [Protofire](https://protofire.io/guides/cross-chain-messaging), Nov 11) |
| [Hyperlane](https://protofire.io/guides/cross-chain-messaging) | The app picks its security module | Second: 150+ chains, permissionless, good for BaaLS |
| [LayerZero v2](https://guardian.security/blog/layerzero-vs-chainlink-ccip/) | The app picks its verifiers (DVNs) | Only with at least 2 pinned verifiers, never defaults |

**What the cross-chain node enforces, with no way to turn it off:**

- A value cap per call and a rate limit per time window, in both directions. Neither CCIP nor LayerZero sets one for you ([Guardian](https://guardian.security/blog/layerzero-vs-chainlink-ccip/)).
- A pause, with separate keys to pause and to unpause, and admin roles on a multisig.
- At least two independent verifiers, pinned, never inherited from changeable defaults.
- Replay protection and an allowlist of source chains and senders.

For BaaLS itself, a Hyperlane route is the likely bridge in, since Hyperlane lets anyone add a chain. (Guess: I haven't checked how much work a BaaLS Hyperlane integration is.)

## Making audits small, cheap and fast

The centre of the product is peace of mind: the platform covers most of the audit by itself, so a human only reviews the new glue, in days, not months. Skipping the human part entirely isn't honest for anything that holds real value.

The prize is real. Audits are typically $50,000 to $200,000+, with 3 to 6 month waitlists ([Edutrion](https://www.edutrion.com/blog/best-smart-contracts-software-for-small-business), a secondary source). AI audit tools now cost $200 flat to a few thousand dollars and take hours ([Guardix](https://guardix.io/ai-smart-contract-auditor/)), but Nethermind's own tool found 30% of what its human auditors found across 29 audits ([Guardian](https://guardian.security/blog/best-ai-tools-smart-contract-auditing/)).

**The seven layers, each doing part of an auditor's job:**

1. **A graph language that can't express known bugs.** The compiler refuses graphs that would allow reentrancy, unchecked math, a state change with no access-control node, an unchecked external call, or an upgrade with no timelock. These are rules in the compiler, not warnings.
2. **A verified node library.** Each built-in node gets a written spec, a proof where tools allow (Kani for the Rust nodes, Certora or the Solidity SMTChecker for EVM templates), and one external audit. The library is versioned and hashed, and graphs pin node hashes. Audit the library once, reuse it in every contract.
3. **Automatic checks per graph.** Invariants the user states as nodes ("withdrawals never exceed balance"), property fuzzing in the existing simulator, symbolic execution of every path, and a value-flow check that computes the most value that can leave per call and per hour.
4. **A signed safety report tied to the bundle.** It names the bundle hash, compiler and node-library versions, every check and result, and is signed Ed25519 + ML-DSA-65 like the bundle. Builds are reproducible, so anyone can re-run the checks and get the same report. The artifact pipeline already has a safety-report slot to grow from (checked in the README).
5. **AI review.** Your CryptoSec AI idea, or an outside tool, reads the generated code and the report. Its findings go to a person; they never pass or fail a contract alone.
6. **A human audit of the difference only.** Auditors see what the report could not cover: custom nodes, new glue, the economic design. That is the cheap, fast part.
7. **Launch with a seatbelt.** Value caps that rise in stages, a pause, live monitoring, and a bug bounty from day one.

**Suggested rules by value at risk** (my thresholds, for you to adjust):

| Value at risk | Before mainnet |
| --- | --- |
| Testnet or under $10k | Layers 1 to 4 |
| $10k to $1M | Plus AI review, human review of new glue, bounty, staged caps |
| Over $1M, cross-chain, or any custom node | Plus a full external audit of the changed parts and an economic review |

**What no tool replaces:**

- **New logic.** More than half of 340+ Critical findings in Guardian's public reports are logic errors against the protocol's own rules ([Guardian](https://guardian.security/blog/best-ai-tools-smart-contract-auditing/)). Only a person who knows the intent catches those.
- **Economic and oracle attacks.** Tectonic lost $124.47M on Aug 30 to collateral valuation, not a code bug ([Guardian](https://guardian.security/blog/defi-hacks-2026-by-vertical/)).
- **Cross-chain trust choices**, like which verifiers a route relies on.
- **Keys and operations.** Offchain attacks on keys, infrastructure and frontends took 91% of the $10.58B lost in big hacks from Jan 2025 to Nov 10, 2026; contract bugs took 7% ([Guardian](https://guardian.security/blog/crypto-hacks)). Hacken found 77% of Q3 2026 losses came through a supplier, an unapplied public fix, or a part outside the last review ([Hacken](https://hacken.io/insights/q3-2026-report)). A clean report on the code says nothing about these, so the product should also check deploy keys, admin roles and dependency hashes.

**Legal and market expectations (checked where linked):**

- EU MiCA white papers are expected to attach an independent smart contract audit report as an annex ([Global Law Experts](https://globallawexperts.com/news/mica-white-paper-eu)); a CanvasContracts report can support it but likely won't stand in for it.
- Exchanges run their own review of contract code before listing ([Coinbase](https://www.coinbase.com/blog/A-Guide-to-the-Digital-Asset-Listing-Process-at-Coinbase)).
- Insurers and cover providers price unaudited code higher or decline it. (Guess: I did not confirm a written rule.)
- Marketing should never say "no audit needed". If a contract built that way is hacked, that claim becomes a liability. "Audit-ready in days" is honest and still sells.

## AI pre-audit

I suggest an AI pre-audit as an opt-in button, run on every target's generated code. The text language is now part of the language plan above.

**AI pre-audit (your CryptoSec auditor on PCARA/polyglot.guru, or an outside tool):**

- **What it catches well:** known bug patterns, missing checks, odd access control, and a plain-English explanation of what a graph does, which is itself peace of mind for non-coders.
- **What it misses:** about 70% of what human auditors find, on Nethermind's own numbers ([Guardian](https://guardian.security/blog/best-ai-tools-smart-contract-auditing/)), plus economic attacks and anything that depends on intent nobody wrote down.
- **How to fit it in safely:** run it on the generated code, the graph and the safety report together; record the model and version in the report; keep it out of the signed pass or fail, because the same code can get different AI answers twice; treat node labels and comments as untrusted text, since a crafted label could try to steer the AI.
- **Privacy:** sending unreleased contract code to an AI service is a choice users should make, with a local or self-hosted option for teams that can't share code.
- **Business fit:** CanvasContracts becomes a ready customer for PCARA, and each graph comes with a machine-checked report that makes the AI's job narrower and its answers better. (Reasoning, not tested.)

## Post-quantum readiness

Bundles and safety reports are already post-quantum signed; the gaps are network connections, key storage, and chains that can't yet verify post-quantum signatures.

| Area | State | Next step |
| --- | --- | --- |
| Bundle and report signatures | Done: Ed25519 + ML-DSA-65 together, trusted-signer pinning (PR #1, merged) | Sign safety reports the same way |
| Connections to BaaLS, ChronoNode, AI services | Likely classical: the app uses reqwest with rustls-tls, which I believe picks the ring provider, and ring has no ML-KEM (guess, not checked in a build) | Switch to the aws-lc-rs provider, which prefers hybrid X25519MLKEM768 by default since rustls 0.23.48 ([rustls release](https://github.com/rustls/rustls/releases/tag/v/0.23.48)) |
| Signing keys | Files with 600 permissions | OS keychain or hardware key support; separate deploy and release keys; documented rotation |
| Contracts that verify signatures on BaaLS | Ed25519 host function only | Add an ML-DSA verify host function in BaaLS, then a hybrid "verify both" node |
| Contracts on EVM | Accounts sign with secp256k1; no ML-DSA precompile on mainnet. EIP-8355 was declined for the Hegotá upgrade on Oct 8, and the Ethereum Foundation targets full quantum resistance by Dec 2029 ([Ethereum PQ](https://pq.ethereum.org/briefs/eip8355), [Guardian](https://guardian.security/blog/quantum-resistant-crypto-list/)) | Can't fix from our side. Keep admin keys on multisigs, design graphs so the verifier can be swapped later, and add a post-quantum node when a chain offers a precompile |
| Cross-chain messages | Verified by the messaging layer's classical signatures | Out of our hands; record it in the safety report as a stated assumption |

The safety report should list every classical piece a contract depends on, so a buyer sees the quantum exposure plainly.

Post-quantum support differs by chain. NEAR and Algorand offer optional post-quantum signatures on mainnet, Solana targets opt-in post-quantum recovery keys for Mar 31, 2027, and Ethereum, Bitcoin and Solana have none on mainnet today ([Guardian](https://guardian.security/blog/quantum-resistant-crypto-list/), Dec 6). The language should offer a post-quantum verify node on a chain only where that chain really supports one, and the report says plainly when it doesn't.

## Roadmap

About 9 to 12 months to a capped pilot on BaaLS and EVM, then roughly one new chain every 2 to 4 months; reaching all seven targets is a 2 to 3 year effort for a team of three to five. All figures are my estimates.

1. **Finish the base (2 to 3 weeks).** BaaLS host functions so DormancyOracle graphs compile; hybrid ML-KEM connections; tighten the desktop app's file access and CSP; sign safety reports. Gate: DormancyOracle deploys to a local BaaLS node.
2. **Language core (3 to 4 months).** The shared core form, its formal meaning in Lean 4, a reference interpreter, and the text syntax that converts both ways with the canvas. Gate: every existing test graph runs through the new core with identical results.
3. **Platform covers most of the audit (1 to 2 months).** Safety rules as type checks, built-in specs, fuzzing, the value-flow check, reproducible builds, signed safety report v1. Gate: a seeded set of known bugs is refused or flagged.
4. **Trusted core (1 to 2 months).** Specs and proofs for the node library, then one external audit of the language core, library and BaaLS backend. Gate: audit closed with no open high findings.
5. **EVM backend (2 to 3 months).** Solidity on OpenZeppelin parts, Slither and SMTChecker in the report. Gate: the same inputs give the same results on BaaLS and an EVM testnet.
6. **AI pre-audit and cross-chain node (about 3 months).** PCARA button; CCIP for EVM, Hyperlane toward BaaLS, with caps and pause built in.
7. **Pilot launches.** Two or three real contracts on BaaLS and EVM with staged caps, a bug bounty and monitoring.
8. **One backend at a time after that:** Solana, then Move, the WASM family, Starknet and TON, each with its own one-time audit.

## Top risks

The biggest risk is the compiler itself: one bug there would sit in every contract built with it.

- **Compiler bug.** Make the language core, compiler and node library the first thing externally audited, and test every backend against the reference interpreter on many random contracts.
- **A new language is a multi-year bet.** Keep the canvas shipping throughout, grow the language from today's nodes, and only start a new backend once the one before it has real users.
- **False confidence.** Users may read a green report as a full audit. Use the value tiers, plain wording, and caps on by default.
- **Keys and operations.** Most stolen value goes through keys and infrastructure, not contract code. The report should check admin roles, multisigs and deploy keys too.
- **Supply chain of the tool itself.** The product's promise rests on trusting the build. Commits now land straight on main sometimes; for a security product, every change should go through a reviewed PR and releases should be signed and reproducible.
- **Scope creep.** Many 2025 modules (marketplace, community, SDK) are mostly mock code. Park them so they don't spread effort.
- **Platforms move.** Stylus pausing new activations and Solidity 0.9.0's breaking changes show targets change under you; pin compiler versions per backend and keep every target behind the same core.

## Decisions for you

Two choices are settled: the promise is "audit-ready in days", and extra toolchains are fine. The first decision below is the next one; my pick is first in each.

1. **Our own language as the single source:** build it, with message-style external calls and its formal meaning in Lean 4, or keep the graph as the only source and add a plain text form later.
2. **Third target after EVM:** Solana, or Move on Sui and Aptos.
3. **AI pre-audit:** build it with PCARA, plug in an outside tool first, or wait.
4. **External audit of the language core, node library and compiler** after phase 4, the one paid audit that makes every later contract cheaper to review. Cost not quoted yet.

## Sources

Repo: [kdsmith18542/CanvasContracts](https://github.com/kdsmith18542/CanvasContracts) at main 34f61eb (PR #3 still being merged). Web pages are linked where used: OpenZeppelin, Bitbond, Edutrion, Certora, Guardian, Guardix, Arbitrum, Stellar, CosmWasm, Chainlink, Protofire, LayerZero, Hacken, Global Law Experts, Coinbase, Ethereum PQ, rustls.
