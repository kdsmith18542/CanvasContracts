# Node-Pack Registry

Node packs are versioned manifests that describe a set of built-in graph nodes
together with their category, gas cost, BaaLS host imports, WIT dependencies
and security metadata. Official packs live in [`node-packs/`](../../node-packs)
and are compiled into the `canvas-contracts` binary, so the registry works from
any working directory.

This implements Phase 6 of the
[Verifiable Artifact Pipeline spec](../CanvasContracts_Verifiable_WASM_Artifact_Pipeline_Tech_Spec.md).

## Official packs

| Pack | Nodes | Purpose |
|------|-------|---------|
| `@canvas/core` | 10 | Start/End, If, And/Or/Not, Add/Subtract/Multiply/Divide |
| `@canvas/baals-storage` | 2 | ReadStorage, WriteStorage |
| `@canvas/crypto-ed25519` | 2 | VerifySignature, HashSha256 |
| `@canvas/proof-json` | 1 | DecodeProof |
| `@canvas/baals-runtime` | 9 | Sender/contract/block context, EmitEvent, Revert, CallContract, ReadCallResult, TransferValue |
| `@canvas/chrononode` | 7 | ChronoNode block/checkpoint/proof/archive query and extract nodes |
| `@canvas/resurgence-dormancy` | 7 | Dormancy checks, scoring, proof generation and oracle result nodes |
| `@canvas/governance` | 1 | CheckGovernanceDormancy |

Every built-in node type is provided by exactly one official pack; the test
suite enforces this.

## Manifest format (`canvas.nodepack.v1`)

```json
{
  "schema": "canvas.nodepack.v1",
  "name": "@canvas/baals-storage",
  "version": "1.0.0",
  "description": "BaaLS contract storage read/write nodes",
  "wit_dependencies": ["baals:contract@1.0.0"],
  "nodes": [
    {
      "type": "ReadStorage",
      "category": "State",
      "gas": 100,
      "imports": ["env.baals_storage_read"],
      "security": { "read_only": true, "requires_auth_guard": false }
    },
    {
      "type": "WriteStorage",
      "category": "State",
      "gas": 200,
      "imports": ["env.baals_storage_write"],
      "security": { "read_only": false, "requires_auth_guard": true }
    }
  ]
}
```

### Validation

`NodePackRegistry` validates every manifest before use:

- `schema` must be `canvas.nodepack.v1`; `name` must be `@scope/name`
  (lowercase letters, digits and hyphens); `version` must be `MAJOR.MINOR.PATCH`.
- `description` must be non-empty and `nodes` must be non-empty and unique by
  `type`.
- `wit_dependencies` must be non-empty and each entry must have the form
  `namespace:name@version`; it must be available in the compiler
  (`baals:contract@1.0.0` today).
- Every node must exist in the compiler's built-in node catalogue, with the
  same `category` and `gas` cost the compiler uses. This is what keeps a pack
  manifest from drifting away from the node implementations.
- `imports` must name real BaaLS host imports (`env.<function>` from the
  `baals-wasm-v1` profile).
- A node marked `read_only: true` cannot also require an auth guard.
- No node type may be claimed by two packs in the same registry.

`NodePackManifest::security_metadata()` derives a summary used by the CLI and
frontend: node counts, which nodes require an auth guard, and which host
imports the pack uses.

## Lock file (`canvas.nodepack.lock.v1`)

Artifact builds resolve the packs used by the graph and write `node-pack.lock`
into the bundle:

```json
{
  "packs": [
    {
      "manifest_hash": "sha256:...",
      "name": "@canvas/baals-storage",
      "nodes": ["ReadStorage", "WriteStorage"],
      "version": "1.0.0"
    },
    {
      "manifest_hash": "sha256:...",
      "name": "@canvas/core",
      "nodes": ["Add", "And", "Divide", "End", "If", "Multiply", "Not", "Or", "Start", "Subtract"],
      "version": "1.0.0"
    }
  ],
  "schema": "canvas.nodepack.lock.v1"
}
```

- Only packs providing a node type used by the graph are pinned.
- Entries are sorted by pack name; each `manifest_hash` is the SHA-256 of the
  canonical JSON manifest (keys sorted recursively).
- The lock's canonical hash is stored in the artifact manifest as
  `source.node_pack_lock_hash`.
- `artifact verify` recomputes the lock hash and additionally checks every
  entry against the official registry (name, version, manifest hash and node
  list), so a rewritten lock file is rejected even if the manifest was rebuilt
  to match it.

## CLI

```bash
# List official packs (human-readable or JSON)
canvas-contracts nodepack list
canvas-contracts nodepack list --json

# Validate a manifest file against the compiler node catalogue
canvas-contracts nodepack validate --manifest node-packs/core.json

# Resolve packs for a graph and print (or write) its lock file
canvas-contracts nodepack lock --input tests/fixtures/storage_rw.json
canvas-contracts nodepack lock --input tests/fixtures/storage_rw.json --out node-pack.lock
```

`artifact build` runs the same resolver automatically.

## Rust API

```rust
use canvas_contracts::node_packs::{
    resolve_lock_for_graph, NodePackManifest, NodePackRegistry,
};

let registry = NodePackRegistry::official()?;
let pack = registry.pack_for_node("WriteStorage").unwrap();
assert_eq!(pack.manifest.name, "@canvas/baals-storage");

let lock = resolve_lock_for_graph(&graph)?;
let lock_hash = lock.hash()?;
registry.validate_lock(&lock)?;
```

## Adding a pack

1. Add `node-packs/<name>.json` following the schema above.
2. Register it in `OFFICIAL_NODE_PACKS` in `src/node_packs/registry.rs` (or
   load it with `NodePackManifest::from_path` + `NodePackRegistry::from_manifests`
   for custom registries).
3. Run `canvas-contracts nodepack validate --manifest node-packs/<name>.json`.
4. Run `cargo test`; the coverage test requires every built-in node to belong
   to exactly one official pack and every pack to match compiler category/gas.
