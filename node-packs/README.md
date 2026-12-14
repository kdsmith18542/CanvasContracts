# Official Node Packs

Each JSON file in this directory is an official `canvas.nodepack.v1` manifest
compiled into the Canvas Contracts binary. Node packs describe the node types a
graph may use, their category, gas cost, BaaLS host imports, WIT dependencies
and security metadata.

Artifact bundles pin the packs used by a graph in `node-pack.lock`; its hash is
recorded in `canvas.contract.json` under `source.node_pack_lock_hash`.

See [docs/reference/node-packs.md](../docs/reference/node-packs.md) for the
schema, validation rules, lock-file format and CLI commands.
