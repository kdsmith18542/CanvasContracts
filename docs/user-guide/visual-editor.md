# Visual Editor Guide

> **Current scope:** The desktop editor is a React + `@xyflow/react` canvas in a
> Tauri 1.8 shell. It exposes all **39 built-in node types** (see
> [Node Types](node-types.md)). Nodes that the BaaLS WASM backend cannot lower
> yet still edit, validate and simulate, but `Compile` / artifact build will
> refuse them with an explanatory error. See [plan.md](../../plan.md) for exact
> capability status.

## Layout

```
┌──────────────────────────────── Toolbar ────────────────────────────────┐
│ Canvas Contracts  [Registry] [Marketplace] [Custom Node] [AI Assistant] │
│ [Debug] [Monitor] [History] [Proofs] [Audit] [Validate] [Simulate]      │
│ [Compile] [Deploy] [Save] [Load] [Settings]                             │
├──────────────┬───────────────────────────────┬──────────────────────────┤
│ Node Palette │          Canvas               │ Side panel / Properties  │
│ (39 nodes,   │  drag nodes, connect ports,   │ AI, Debug, Monitor,      │
│  grouped by  │  pan/zoom, minimap, gas       │ History, Proofs, Audit   │
│  category)   │  heatmap toggle               │ or selected node props   │
└──────────────┴───────────────────────────────┴──────────────────────────┘
```

### Toolbar

| Control | Action |
|---------|--------|
| **Registry** | Opens the registry layout (`/canvas/projects`) with Projects, Templates, Node Packs and BaaLS Explorer navigation |
| **Marketplace** | Toggles the sample marketplace view |
| **Custom Node** | Opens the custom-node creator dialog |
| **AI Assistant / Debug / Monitor / History / Proofs / Audit** | Toggle the corresponding right-hand panel. **AI Assistant** runs the local rule-based pre-audit (`analyze_patterns`) on the current graph when you click **Analyze**; results are advisory and outside the signed safety report. **Monitor** runs the real compile-backed deployment plan and measured compile profile for the current graph (replica bounds editable), includes **Staged Rollouts** controls for blue/green or canary slots (create, deploy current graph, activate, roll back, record canary split metadata; private key prompted per deploy and never stored), and refreshes deployed contract state via Tauri `monitor_contract_state`; mock client results are marked `MOCK` and mock rollout deployments are refused |
| **Validate** | Calls Tauri `validate_graph` for the current graph |
| **Simulate** | Calls Tauri `compile_contract` and reports WASM size/gas estimate |
| **Compile** | Compiles the graph via Tauri `compile_contract` and reports success/errors |
| **Deploy** | Prompts for a private key, compiles if needed and calls Tauri `deploy_contract` |
| **Save / Load** | Persist/restore the project through `ProjectService` |
| **Settings** | Placeholder button |

### Node Palette

Nodes are grouped by category (Control, Logic, Arithmetic, State, Crypto, BaaLS
Runtime, ChronoNode, Resurgence). Drag a node onto the canvas to add it; each
entry shows the node name and a short description. See
[Node Types](node-types.md) for all 39 nodes, gas costs and BaaLS support.

### Canvas

- Drag from an output port to a compatible input port to connect nodes.
- Select a node to open the **Properties Panel** and edit its properties.
- Pan/zoom controls and a minimap sit in the bottom corners; the **Gas Heatmap
  Visualizer** toggle overlays gas cost by node.

### Properties Panel

Shows selected node metadata and editable properties. Changes update the graph
store (`useCanvasStore`) and participate in undo/redo.

### Artifact Registry, WIT ABI, Safety Report & ChronoNode Archive

Generate an audit bundle from the **Audit** panel (or the equivalent CLI
`artifact build`) to populate the desktop session registry. The **Registry**
pages load real records through Tauri (`list_artifacts` / `get_artifact`):

- **Projects** lists built artifacts with links to graph, WASM, manifest, WIT
  ABI and safety report views.
- **Source Graph** shows the canonical node list/connection count.
- **WASM Artifact** shows real manifest/ABI/WIT hashes, size, validation and
  archive metadata plus the generated WIT files.
- **WIT Interface** shows the actual WIT package, hash, ABI method schemas and
  generated `.wit` file contents.
- **Security Report** shows the signed safety report fields: runtime/WASM
  metrics, warnings/errors, imports/exports, trust assumptions, CoreIR and
  value-flow sections.
- **ChronoNode Archive** shows live status, storage pointer, content hash and
  checkpoint id. The **Archive to ChronoNode** button calls the Tauri
  `archive_artifact` command, which submits the packed bundle to the configured
  ChronoNode endpoint (`CANVAS_CHRONONODE_URL` or `[chrononode] api_url`);
  network or configuration errors are shown inline, and no mock receipt is
  ever fabricated.

## Workflow

1. **Build** — add nodes and configure properties (for example `WriteStorage`
   key/value or `If` condition). Connect `flow_out` to `flow_in` along the
   execution path.
2. **Validate** — toolbar **Validate** or `canvas-contracts validate --input
   graph.json`. Checks required inputs, port types, cycles and reachability.
3. **Simulate** — toolbar **Simulate** or `canvas-contracts simulate --graph
   graph.json` runs the graph executor and prints a step/gas trace. Use the
   Debug panel for breakpoint-style stepping (see [Debugging](debugging.md)).
4. **Compile** — toolbar **Compile** or `canvas-contracts compile --input
   graph.json --output out.wasm`. Only `baals-wasm-v1`-compatible nodes succeed.
5. **Artifact & Deploy** — for verifiable deploys use the CLI `artifact
   build/sign/verify` then `deploy --manifest ...` (see
   [Deployment](../deployment/README.md) and the [CLI reference](../reference/cli.md)).
   For local iteration against an explicit mock node, set
   `baals.node_url = "mock"` (mock results are never written as receipts).

## Keyboard & Mouse

| Input | Action |
|-------|--------|
| `Ctrl+Z` | Undo |
| `Ctrl+Y` / `Ctrl+Shift+Z` | Redo |
| Drag node | Move |
| Drag port → port | Create connection |
| Click node | Select and open Properties |
| Mouse wheel | Zoom canvas |
| Drag canvas | Pan |

## Security Notes

- Editing controls expose configuration, not runtime policy enforcement; add an
  explicit auth guard (for example `VerifySignature` + `If`) before state
  changes in production contracts.
- The **Deploy** dialog prompts for a private key in the UI; prefer the CLI
  `deploy --manifest ... --key <file> --trusted-signers <file>` flow for real
  deployments so keys stay in files and signatures are enforced.
- Mock deployments never update receipts; only verified artifacts deploy to a
  real BaaLS node.

## Next Steps

- [Node Types](node-types.md) — full reference, gas and BaaLS support
- [Custom Nodes](custom-nodes.md) — custom node builder and limitations
- [Debugging](debugging.md) — simulation traces and debugger API/panel
- [Deployment](../deployment/README.md) — verifiable artifact workflow
- [Registry & Node Packs](../reference/node-packs.md)
