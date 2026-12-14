# Debugging Contracts

Canvas Contracts offers two levels of debugging: graph simulation traces from
the CLI and interactive breakpoint debugging in the library and desktop UI.

## Simulation Trace (CLI)

```bash
canvas-contracts simulate --graph tests/fixtures/dormancy_oracle.json
```

`simulate --graph` runs the toposort `GraphExecutor` without compiling to WASM
and logs every step:

- node type, node id, step number
- gas consumed and duration (ms)
- step error (if any), then overall success/total gas and failure reason

`simulate --contract out.wasm` (or `--contract contract.wasm`) runs the compiled
WASM in the wasmtime runtime with fuel metering and prints gas used, output JSON
and emitted events. Use it to check real host-call behavior (storage, events,
revert) before deploying.

## Interactive Debugger

Library API (`canvas_contracts::debugger`):

```rust
use canvas_contracts::debugger::{DebugConfig, DebugSession};
use canvas_contracts::nodes::{builtin_node_definitions, NodeRegistry};

let mut registry = NodeRegistry::new();
for definition in builtin_node_definitions() {
    registry.register_node(definition);
}

let mut session = DebugSession::new(graph, registry);
session.add_breakpoint(node_id, None)?; // optional condition
session.start_debug(&DebugConfig::default())?;
session.step_next()?;       // run one node
session.continue_execution()?;

let trace = session.get_trace();
let variables = session.get_variables();
```

- `add_breakpoint(node_id, condition)` / `remove_breakpoint(node_id)`
- `start_debug(&DebugConfig)` → `DebugState`
- `step_next()` / `continue_execution()` → `DebugState`
- `get_trace()`, `get_breakpoints()`, `get_state()`, `get_variables()`
- `DebuggerUtils::analyze_performance(&trace)` — per-node hotspots and totals.

Desktop UI: the **Debug** toolbar panel starts a debug session for the current
graph and exposes Step, Continue and Trace views backed by the Tauri commands
`debug_start`, `debug_step`, `debug_continue`, `debug_get_trace`.

> Note: the Tauri debug commands expose the session trace/variables; stepping
> advances the session state rather than re-running a live WASM instance. Use
> `simulate --contract` for full compiled-WASM execution traces.

## Tips

- Validate first (`validate --input graph.json` or the toolbar Validate button)
  to catch missing required inputs and cycles.
- For divide-by-zero or gas exhaustion failures, reduce `--gas-limit` to test
  metering (`tests/` includes arithmetic gas exhaustion coverage).
- Contract-level debugging: use `wasm inspect --wasm contract.wasm` to see
  imports/exports and `wasm validate` for profile violations.
