# Custom Nodes

Custom nodes let you package reusable canvas behavior as a named node with
typed ports and properties. Today custom-node authoring is a **desktop UI and
Rust library feature** (`CustomNodeCreator` + `nodes::custom`); custom nodes are
not automatically lowered to `baals-wasm-v1` by `compile` / `artifact build`.
To make a custom node deployable, its behavior must be implemented in the
compiler/nodes crate and covered by an official node pack.

## Library API (`canvas_contracts::nodes::custom`)

```rust
use canvas_contracts::nodes::custom::{CustomNodeBuilder, CustomNodeRegistry};

let definition = CustomNodeBuilder::new("my_delay".into(), "Delay".into())
    .description("Example composite custom node".into())
    .category("Custom".into())
    .input("value".into(), "Any".into(), true, "Input value".into())
    .output("out".into(), "Out".into(), "Any".into(), "Output value".into())
    .composite("{}".into()) // or .wasm(...) / .script(...)
    .build();

let mut registry = CustomNodeRegistry::new();
registry.register_node(definition)?;
assert!(registry.get_node("my_delay").is_some());
```

Key types:

- `CustomNodeDefinition`: id, name, description, category, ports, properties and
  `CustomNodeImplementation`.
- `CustomNodePort` / `CustomNodeProperty`: typed interface metadata.
- `CustomNodeImplementation`: `Composite { sub_graph }`, `Wasm { function_name,
  module_info }`, or `Script { language, code }`.
- `CustomNodeRegistry`: `register_node`, `get_node`, `list_nodes`,
  `remove_node` (duplicate ids are rejected), `execute_node`.
- `CustomNodeBuilder`: fluent builder used by the desktop creator.

## Desktop UI

The toolbar's **Custom Node** button opens the `CustomNodeCreator` dialog where
you can define the node id, display name, description, category, input/output
ports and properties, then register it for the current session. Saved projects
store node data as regular graph nodes.

## Current Limitations

- Registering a custom node definition does not emit new WASM bytecode; custom
  implementations are not part of the `baals-wasm-v1` compiler lowering yet.
- Custom nodes are not included in `node-pack.lock`; only official packs are
  resolved and verified for artifacts.
- For deployable contracts, compose the 39 built-in nodes or add the node to the
  compiler plus an official pack (see
  [Node Packs](../reference/node-packs.md)).
