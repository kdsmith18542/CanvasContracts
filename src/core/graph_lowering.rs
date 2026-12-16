//! Lifts legacy `canvas.graph.v1` graphs into CoreIR v1.
//!
//! This is the first slice of the graph migration described in
//! `docs/plan/LANGUAGE_CORE_DESIGN.md`: a one-time converter from today's
//! canvas graphs to CoreIR that reports behaviour the new rules cannot express
//! instead of silently changing it.
//!
//! Supported nodes: `Start`, `End`, `Add`, `Subtract`, `Multiply`, `Divide`,
//! `And`, `Or`, `Not`, `If` (constant conditions are folded while converting
//! flow; a connected boolean condition lowers to a run-time `Stmt::If`),
//! `ReadStorage`, `WriteStorage`, `GetSender`, `GetContractId`,
//! `GetBlockHeight`, `GetBlockTimestamp`, `HashSha256`, `VerifySignature`,
//! `DecodeProof` (constant `proof_json` property folded at compile time),
//! `CalculateDormancyScore`, `NormalizeDeadCoinRisk` (constant/default
//! `raw_score` folded at compile time), `EmitDormancyOracleResult`,
//! `EmitEvent`, `Revert`, `CallContract` and `TransferValue`. The whole graph
//! becomes one handler
//! `main` with `by anyone`, no parameters and no typestate:
//!
//! - arithmetic lowers to checked u128 `CheckedBinOp` statements (legacy i64
//!   wrapping/overflow differences are reported in the lowering notes);
//! - logic nodes lower to eager boolean `And`/`Or`/`Not` expressions; inputs
//!   are boolean properties or connected boolean values;
//! - storage nodes use one CoreIR map `storage: Map<text, V>` where `V` is
//!   `u128` (amount writes), `text` (string writes) or `bool` (boolean
//!   writes), chosen from the graph's write values; mixed value types are
//!   refused. A `WriteStorage` lowers to `put` and a `ReadStorage` to `get`
//!   with a constant text key. Amount maps accumulate with checked addition,
//!   so a key may be written at most once (GraphExecutor overwrites); scalar
//!   text/bool maps are overwritten by `put` and may be written again. Keys
//!   must be written before they are read (a missing `ReadStorage` key is
//!   `null` in `GraphExecutor` but a CoreIR default);
//! - the final value-producing node is reported through a `GraphResult`
//!   event so the handler's output is observable and can be compared with the
//!   `GraphExecutor` trace.
//!
//! Dynamic `If` conditions must be boolean values; both branches are lowered
//! as `Stmt::If` branch bodies, which may merge at a shared node/tail.
//! Branch-local value-producing nodes lower when their values do not escape
//! the branch (with a shared-tail result or conditional branch-local
//! `GraphResult` events). Anything else (mixed storage value types,
//! non-boolean conditions, negative integers, ChronoNode nodes, network
//! Resurgence nodes, dynamic `raw_score` for `NormalizeDeadCoinRisk`, invalid
//! `DecodeProof`/`VerifySignature` inputs, repeated amount writes to one key,
//! reads of unwritten keys) is refused with a message naming the node and the
//! reason.

use super::{
    AssetDecl, AssetKind, AssetTransfer, BinaryOp, CallerSpec, CoreContract, CoreType, Effect,
    ExprKind, Handler, Literal, Operand, SendMessage, Stmt, StorageField, ValueId, CORE_IR_SCHEMA,
};
use crate::compiler::graph_ir::{GraphIR, GraphIRConnection, GraphIRNode};
use crate::types::{NodeId, VisualGraph};
use petgraph::algo::toposort;
use std::collections::{HashMap, HashSet};
use std::fmt;

/// CoreIR map name used for all legacy storage nodes.
pub const STORAGE_MAP: &str = "storage";
/// Event emitted with the final value-producing node's value.
pub const RESULT_EVENT: &str = "GraphResult";
/// Handler name assigned to the lowered graph.
pub const HANDLER_NAME: &str = "main";

const SUPPORTED_NODES: &[&str] = &[
    "Start",
    "End",
    "Add",
    "Subtract",
    "Multiply",
    "Divide",
    "And",
    "Or",
    "Not",
    "If",
    "ReadStorage",
    "WriteStorage",
    "GetSender",
    "GetContractId",
    "GetBlockHeight",
    "GetBlockTimestamp",
    "HashSha256",
    "VerifySignature",
    "DecodeProof",
    "CalculateDormancyScore",
    "NormalizeDeadCoinRisk",
    "EmitDormancyOracleResult",
    "EmitEvent",
    "Revert",
    "CallContract",
    "TransferValue",
];

/// Error raised when a graph cannot be represented faithfully in CoreIR v1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphLoweringError {
    pub message: String,
}

impl GraphLoweringError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for GraphLoweringError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for GraphLoweringError {}

/// Result of lowering one graph: the CoreIR contract, its handler name and
/// migration notes for the signed safety report / human reviewer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredGraph {
    pub contract: CoreContract,
    pub handler_name: String,
    pub notes: Vec<String>,
}

/// Lowers a visual graph to a single-handler CoreIR contract, or explains why
/// it cannot be lowered faithfully yet.
pub fn lower_graph(graph: &VisualGraph) -> Result<LoweredGraph, GraphLoweringError> {
    let mut unsupported: Vec<String> = graph
        .nodes
        .iter()
        .map(|node| node.node_type.clone())
        .filter(|node_type| !SUPPORTED_NODES.contains(&node_type.as_str()))
        .collect();
    unsupported.sort();
    unsupported.dedup();
    if !unsupported.is_empty() {
        return Err(GraphLoweringError::new(format!(
            "graph `{}` uses node types that CoreIR v1 cannot represent yet: {} (supported nodes: {})",
            graph.name,
            unsupported.join(", "),
            SUPPORTED_NODES.join(", ")
        )));
    }

    let ir = GraphIR::from_visual_graph(graph);
    let order = toposort(&ir.graph, None)
        .map_err(|_| GraphLoweringError::new(format!("graph `{}` contains a cycle", graph.name)))?;
    let topo_order: Vec<NodeId> = order.iter().map(|index| ir.graph[*index]).collect();

    let mut lowerer = Lowerer {
        ir: &ir,
        topo_order: topo_order.clone(),
        handled_nodes: HashSet::new(),
        statements: Vec::new(),
        next_id: 0,
        uses: Vec::new(),
        flow: HashMap::new(),
        values: HashMap::new(),
        value_types: HashMap::new(),
        written_keys: Vec::new(),
        possibly_written_keys: Vec::new(),
        dynamic_written_keys: Vec::new(),
        last_value: None,
        storage_used: false,
        storage_written: false,
        storage_value_type: None,
        assets: Vec::new(),
        sends: Vec::new(),
        branch_depth: 0,
        notes: Vec::new(),
    };

    for node_id in topo_order {
        if lowerer.handled_nodes.contains(&node_id) {
            continue;
        }
        let node = ir
            .nodes
            .get(&node_id)
            .ok_or_else(|| GraphLoweringError::new("graph IR is missing a node"))?;
        if !lowerer.is_active(node_id) {
            continue;
        }
        lowerer.lower_node(node)?;
    }

    lowerer.finish(&graph.name)
}

struct Lowerer<'a> {
    ir: &'a GraphIR,
    topo_order: Vec<NodeId>,
    handled_nodes: HashSet<NodeId>,
    statements: Vec<Stmt>,
    next_id: u32,
    uses: Vec<Effect>,
    /// Flow output values by (node, port); missing means false.
    flow: HashMap<(NodeId, String), bool>,
    /// Value operands produced by nodes, by (node, output port).
    values: HashMap<(NodeId, String), Operand>,
    /// CoreIR type of each value operand produced by a node.
    value_types: HashMap<(NodeId, String), CoreType>,
    /// Constant keys definitely written on every path reaching this point.
    written_keys: Vec<String>,
    /// Constant keys written on at least one path reaching this point. Used for
    /// amount-map repeated-write refusal (any possibly repeated write is unsafe
    /// because GraphExecutor overwrites while CoreIR accumulates).
    possibly_written_keys: Vec<String>,
    /// Dynamic text key operands definitely written on the current path. A
    /// later `ReadStorage` with the same operand is guaranteed to find the
    /// entry in both GraphExecutor and CoreIR, avoiding null-vs-default drift.
    /// Branch lowering snapshots this list; joins merge only operands written
    /// by both arms.
    dynamic_written_keys: Vec<Operand>,
    last_value: Option<Operand>,
    storage_used: bool,
    storage_written: bool,
    storage_value_type: Option<CoreType>,
    assets: Vec<AssetDecl>,
    sends: Vec<SendMessage>,
    branch_depth: usize,
    notes: Vec<String>,
}

#[derive(Default)]
struct BranchWrites {
    /// Keys definitely written on this branch's path beyond the outer state.
    definite_keys: Vec<String>,
    /// Keys possibly written on this branch (union for amount-write checks).
    possible_keys: Vec<String>,
    /// Dynamic key operands definitely written on this branch beyond outer.
    definite_dynamic_keys: Vec<Operand>,
}

impl Lowerer<'_> {
    fn incoming(&self, node_id: NodeId, port: &str) -> Option<&GraphIRConnection> {
        self.ir
            .connections
            .iter()
            .find(|conn| conn.target == node_id && conn.target_port == port)
    }

    fn is_active(&self, node_id: NodeId) -> bool {
        let flow_inputs: Vec<&GraphIRConnection> = self
            .ir
            .connections
            .iter()
            .filter(|conn| conn.target == node_id && conn.target_port == "flow_in")
            .collect();
        if flow_inputs.is_empty() {
            return true;
        }
        flow_inputs.iter().any(|conn| {
            self.flow
                .get(&(conn.source, conn.source_port.clone()))
                .copied()
                .unwrap_or(false)
        })
    }

    fn bind(&mut self, linear: bool, expr: ExprKind) -> Operand {
        let id = ValueId(self.next_id);
        self.next_id += 1;
        self.statements.push(Stmt::Bind {
            result: id,
            linear,
            expr,
        });
        Operand::Var(id)
    }

    fn add_effect(&mut self, effect: Effect) {
        if !self.uses.contains(&effect) {
            self.uses.push(effect);
        }
    }

    fn flow_successors(&self, node_id: NodeId, port: &str) -> Vec<NodeId> {
        let mut targets = Vec::new();
        for conn in &self.ir.connections {
            if conn.source == node_id
                && conn.source_port == port
                && conn.target_port == "flow_in"
                && !targets.contains(&conn.target)
            {
                targets.push(conn.target);
            }
        }
        targets
    }

    fn branch_region(&self, if_id: NodeId, port: &str) -> Vec<NodeId> {
        let mut visited: HashSet<NodeId> = HashSet::new();
        let mut stack = self.flow_successors(if_id, port);
        while let Some(node_id) = stack.pop() {
            if !visited.insert(node_id) {
                continue;
            }
            let mut next = self.flow_successors(node_id, "flow_out");
            stack.append(&mut next);
        }
        let mut nodes: Vec<NodeId> = visited.into_iter().collect();
        nodes.sort_by_key(|node_id| {
            self.topo_order
                .iter()
                .position(|id| id == node_id)
                .unwrap_or(usize::MAX)
        });
        nodes
    }

    fn check_branch_value_escapes(
        &self,
        branch_nodes: &[NodeId],
        label: &str,
        branch_name: &str,
    ) -> Result<(), GraphLoweringError> {
        let branch_set: HashSet<NodeId> = branch_nodes.iter().copied().collect();
        for conn in &self.ir.connections {
            if !branch_set.contains(&conn.source) || branch_set.contains(&conn.target) {
                continue;
            }
            let is_flow = conn.source_port == "flow_out"
                || conn.source_port.ends_with("_flow")
                || conn.target_port == "flow_in";
            if !is_flow {
                return Err(GraphLoweringError::new(format!(
                    "{label}: branch `{branch_name}` value output `{}` from node `{}` feeds node `{}` outside the branch; branch-local values cannot escape a dynamic branch",
                    conn.source_port, conn.source, conn.target
                )));
            }
        }
        Ok(())
    }

    fn lower_branch_nodes(
        &mut self,
        if_id: NodeId,
        port: &str,
        branch_nodes: &[NodeId],
        label: &str,
        branch_name: &str,
        allow_value_nodes: bool,
    ) -> Result<(Vec<Stmt>, Option<Operand>, BranchWrites), GraphLoweringError> {
        self.flow
            .insert((if_id, "true_flow".to_string()), port == "true_flow");
        self.flow
            .insert((if_id, "false_flow".to_string()), port == "false_flow");
        let outer_statements = std::mem::take(&mut self.statements);
        let outer_last = self.last_value.clone();
        let outer_written = self.written_keys.clone();
        let outer_possible = self.possibly_written_keys.clone();
        let outer_dynamic = self.dynamic_written_keys.clone();
        self.branch_depth += 1;
        let result = (|| -> Result<(Vec<Stmt>, Option<Operand>), GraphLoweringError> {
            for node_id in branch_nodes {
                if self.handled_nodes.contains(node_id) {
                    continue;
                }
                self.handled_nodes.insert(*node_id);
                let node = self
                    .ir
                    .nodes
                    .get(node_id)
                    .ok_or_else(|| GraphLoweringError::new("graph IR is missing a node"))?
                    .clone();
                if !self.is_active(*node_id) {
                    continue;
                }
                self.lower_node(&node)?;
            }
            let branch_last = self.last_value.clone();
            if branch_last != outer_last && !allow_value_nodes {
                return Err(GraphLoweringError::new(format!(
                    "{label}: branch `{branch_name}` contains a value-producing node; dynamic branches with result values are not lowered yet"
                )));
            }
            Ok((std::mem::take(&mut self.statements), branch_last))
        })();
        self.branch_depth -= 1;
        self.statements = outer_statements;
        self.last_value = outer_last;
        let branch_written = std::mem::replace(&mut self.written_keys, outer_written.clone());
        let branch_possible =
            std::mem::replace(&mut self.possibly_written_keys, outer_possible.clone());
        let branch_dynamic =
            std::mem::replace(&mut self.dynamic_written_keys, outer_dynamic.clone());
        let (statements, last_value) = result?;
        Ok((
            statements,
            last_value,
            BranchWrites {
                definite_keys: branch_written
                    .into_iter()
                    .filter(|key| !outer_written.contains(key))
                    .collect(),
                possible_keys: branch_possible
                    .into_iter()
                    .filter(|key| !outer_possible.contains(key))
                    .collect(),
                definite_dynamic_keys: branch_dynamic
                    .into_iter()
                    .filter(|key| !outer_dynamic.contains(key))
                    .collect(),
            },
        ))
    }

    fn lower_dynamic_if(
        &mut self,
        node: &GraphIRNode,
        condition: Operand,
        label: &str,
    ) -> Result<(), GraphLoweringError> {
        let mut then_nodes = self.branch_region(node.id, "true_flow");
        let false_nodes_all = self.branch_region(node.id, "false_flow");
        let shared: HashSet<NodeId> = then_nodes
            .iter()
            .filter(|id| false_nodes_all.contains(id))
            .copied()
            .collect();
        // Shared nodes are the merge point and tail after it; they must come
        // after every branch-exclusive node in each branch's topological order.
        // Otherwise one branch has branch-specific work after the merge.
        for (branch_name, region) in [("then", &then_nodes), ("else", &false_nodes_all)] {
            if region
                .iter()
                .skip_while(|id| !shared.contains(id))
                .any(|id| !shared.contains(id))
            {
                return Err(GraphLoweringError::new(format!(
                    "{label}: {branch_name} branch has branch-specific nodes after a shared merge node; only branches that converge into a shared tail are lowered"
                )));
            }
        }
        let shared_has_result = shared.iter().any(|id| {
            self.ir
                .nodes
                .get(id)
                .is_some_and(|shared_node| node_produces_result(&shared_node.node_type))
        });
        then_nodes.retain(|id| !shared.contains(id));
        let mut else_nodes = false_nodes_all;
        else_nodes.retain(|id| !shared.contains(id));
        self.check_branch_value_escapes(&then_nodes, label, "then")?;
        self.check_branch_value_escapes(&else_nodes, label, "else")?;

        let branch_has_result = then_nodes.iter().chain(else_nodes.iter()).any(|id| {
            self.ir
                .nodes
                .get(id)
                .is_some_and(|branch_node| node_produces_result(&branch_node.node_type))
        });
        let branch_exclusive: HashSet<NodeId> = then_nodes
            .iter()
            .chain(else_nodes.iter())
            .copied()
            .collect();
        let if_position = self
            .topo_order
            .iter()
            .position(|id| *id == node.id)
            .unwrap_or(usize::MAX);
        let later_other_result = self
            .topo_order
            .iter()
            .skip(if_position.saturating_add(1))
            .any(|id| {
                !branch_exclusive.contains(id)
                    && !shared.contains(id)
                    && self
                        .ir
                        .nodes
                        .get(id)
                        .is_some_and(|later| node_produces_result(&later.node_type))
            });
        let branch_result_mode = branch_has_result && !shared_has_result && !later_other_result;
        let allow_value_nodes = shared_has_result || branch_result_mode;

        let (mut then_body, then_last, then_writes) = self.lower_branch_nodes(
            node.id,
            "true_flow",
            &then_nodes,
            label,
            "then",
            allow_value_nodes,
        )?;
        let (mut else_body, else_last, else_writes) = self.lower_branch_nodes(
            node.id,
            "false_flow",
            &else_nodes,
            label,
            "else",
            allow_value_nodes,
        )?;
        for key in &then_writes.definite_keys {
            if else_writes.definite_keys.contains(key) && !self.written_keys.contains(key) {
                self.written_keys.push(key.clone());
            }
        }
        for key in then_writes
            .possible_keys
            .iter()
            .chain(else_writes.possible_keys.iter())
        {
            if !self.possibly_written_keys.contains(key) {
                self.possibly_written_keys.push(key.clone());
            }
        }
        for key in &then_writes.definite_dynamic_keys {
            if else_writes.definite_dynamic_keys.contains(key)
                && !self.dynamic_written_keys.contains(key)
            {
                self.dynamic_written_keys.push(key.clone());
            }
        }
        if branch_result_mode {
            let mut emitted = false;
            if let Some(value) = then_last {
                then_body.push(Stmt::Emit {
                    event: RESULT_EVENT.to_string(),
                    data: vec![value],
                });
                emitted = true;
            }
            if let Some(value) = else_last {
                else_body.push(Stmt::Emit {
                    event: RESULT_EVENT.to_string(),
                    data: vec![value],
                });
                emitted = true;
            }
            if emitted {
                self.add_effect(Effect::Emit(RESULT_EVENT.to_string()));
            }
            // Branch arms emit their own conditional GraphResult; there is no
            // single outer last value to report after the If.
            self.last_value = None;
        }
        // Both arms are emitted, so the shared tail after the If is reachable
        // whichever run-time condition holds.
        self.flow.insert((node.id, "true_flow".to_string()), true);
        self.flow.insert((node.id, "false_flow".to_string()), true);
        self.statements.push(Stmt::If {
            condition,
            then_body,
            else_body,
        });
        self.notes.push(format!(
            "If node `{}` lowered as a run-time conditional on a boolean value; both branches are emitted",
            node.id
        ));
        Ok(())
    }

    fn lower_node(&mut self, node: &GraphIRNode) -> Result<(), GraphLoweringError> {
        let label = format!("{} node `{}`", node.node_type, node.id);
        match node.node_type.as_str() {
            "Start" => {
                self.flow.insert((node.id, "flow_out".to_string()), true);
            }
            "End" => {}
            "Add" | "Subtract" | "Multiply" | "Divide" => {
                let left = self.resolve_int_input(node, "a")?;
                let right = self.resolve_int_input(node, "b")?;
                let op = match node.node_type.as_str() {
                    "Add" => BinaryOp::Add,
                    "Subtract" => BinaryOp::Sub,
                    "Multiply" => BinaryOp::Mul,
                    "Divide" => BinaryOp::Div,
                    _ => unreachable!("matched arithmetic node types"),
                };
                let result = self.bind(false, ExprKind::CheckedBinOp { op, left, right });
                self.values
                    .insert((node.id, "result".to_string()), result.clone());
                self.value_types.insert(
                    (node.id, "result".to_string()),
                    CoreType::UInt { bits: 128 },
                );
                self.last_value = Some(result);
                self.flow.insert((node.id, "flow_out".to_string()), true);
                self.notes.push(format!(
                    "{} lowered to checked u128 arithmetic (legacy i64 overflow/wrapping semantics are not preserved)",
                    node.node_type
                ));
            }
            "And" | "Or" => {
                let left = self.resolve_bool_input(node, "a")?;
                let right = self.resolve_bool_input(node, "b")?;
                let expr = match node.node_type.as_str() {
                    "And" => ExprKind::And { left, right },
                    "Or" => ExprKind::Or { left, right },
                    _ => unreachable!("matched logic node types"),
                };
                let result = self.bind(false, expr);
                self.values
                    .insert((node.id, "result".to_string()), result.clone());
                self.value_types
                    .insert((node.id, "result".to_string()), CoreType::Bool);
                self.last_value = Some(result);
                self.notes.push(format!(
                    "{} node `{}` lowered to an eager boolean connective (both operands are evaluated; non-boolean runtime values abort with type_mismatch)",
                    node.node_type, node.id
                ));
            }
            "Not" => {
                let operand = self.resolve_bool_input(node, "input")?;
                let result = self.bind(false, ExprKind::Not { operand });
                self.values
                    .insert((node.id, "result".to_string()), result.clone());
                self.value_types
                    .insert((node.id, "result".to_string()), CoreType::Bool);
                self.last_value = Some(result);
                self.notes.push(format!(
                    "Not node `{}` lowered to an eager boolean NOT (non-boolean runtime values abort with type_mismatch)",
                    node.id
                ));
            }
            "If" => {
                if let Some(conn) = self.incoming(node.id, "condition").cloned() {
                    let key = (conn.source, conn.source_port.clone());
                    let condition = self.values.get(&key).cloned().ok_or_else(|| {
                        GraphLoweringError::new(format!(
                            "{}: `condition` is connected to node `{}` output `{}`, which produces no value",
                            label, conn.source, conn.source_port
                        ))
                    })?;
                    let condition_type = self.value_types.get(&key).cloned().ok_or_else(|| {
                        GraphLoweringError::new(format!(
                            "{}: `condition` from node `{}` output `{}` has no known CoreIR type",
                            label, conn.source, conn.source_port
                        ))
                    })?;
                    if !matches!(condition_type, CoreType::Bool) {
                        return Err(GraphLoweringError::new(format!(
                            "{}: `condition` is connected to node `{}` output `{}` of type {}; If expects a boolean condition",
                            label,
                            conn.source,
                            conn.source_port,
                            core_type_label(&condition_type)
                        )));
                    }
                    self.lower_dynamic_if(node, condition, &label)?;
                } else {
                    let condition = match node.properties.get("condition") {
                        Some(serde_json::Value::Bool(flag)) => *flag,
                        Some(serde_json::Value::String(text))
                            if text.eq_ignore_ascii_case("true") =>
                        {
                            true
                        }
                        Some(serde_json::Value::String(text))
                            if text.eq_ignore_ascii_case("false") =>
                        {
                            false
                        }
                        Some(other) => {
                            return Err(GraphLoweringError::new(format!(
                                "{}: `condition` must be a boolean or \"true\"/\"false\", found {}",
                                label,
                                json_kind(other)
                            )));
                        }
                        None => {
                            return Err(GraphLoweringError::new(format!(
                                "{}: missing `condition` property or connection",
                                label
                            )));
                        }
                    };
                    self.flow
                        .insert((node.id, "true_flow".to_string()), condition);
                    self.flow
                        .insert((node.id, "false_flow".to_string()), !condition);
                    self.notes.push(format!(
                        "If node `{}` folded as constant {condition}; the inactive branch was not lowered",
                        node.id
                    ));
                }
            }
            "ReadStorage" => {
                let (key_operand, constant_key) = self.resolve_read_key(node, &label)?;
                if let Some(key) = &constant_key {
                    if !self.written_keys.iter().any(|written| written == key) {
                        return Err(GraphLoweringError::new(format!(
                            "{}: reads key `{key}` before any WriteStorage; GraphExecutor would read null while CoreIR returns a typed default, so this graph is not lowered",
                            label
                        )));
                    }
                }
                let value_type = self.storage_value_type.clone().ok_or_else(|| {
                    let key_description = match &constant_key {
                        Some(key) => format!("key `{key}`"),
                        None => "a dynamic key".to_string(),
                    };
                    GraphLoweringError::new(format!(
                        "{}: reads {key_description} but the storage map value type is unknown",
                        label
                    ))
                })?;
                self.add_effect(Effect::Read(STORAGE_MAP.to_string()));
                self.storage_used = true;
                let result = self.bind(
                    false,
                    ExprKind::StorageGet {
                        map: STORAGE_MAP.to_string(),
                        key: key_operand,
                    },
                );
                if constant_key.is_none() {
                    self.notes.push(format!(
                        "ReadStorage node `{}` uses a connected dynamic text key written earlier with the same runtime key; scalar lookup is safe in both engines",
                        node.id
                    ));
                }
                self.values
                    .insert((node.id, "value".to_string()), result.clone());
                self.values
                    .insert((node.id, "result".to_string()), result.clone());
                self.value_types
                    .insert((node.id, "value".to_string()), value_type.clone());
                self.value_types
                    .insert((node.id, "result".to_string()), value_type);
                self.last_value = Some(result);
                self.flow.insert((node.id, "flow_out".to_string()), true);
            }
            "WriteStorage" => {
                let (key_operand, constant_key) = self.resolve_write_key(node, &label)?;
                let key_desc = constant_key
                    .clone()
                    .unwrap_or_else(|| "dynamic".to_string());
                let connection = self.incoming(node.id, "value").cloned();
                let (value, value_type) = match connection {
                    Some(conn) => {
                        let operand = self
                            .values
                            .get(&(conn.source, conn.source_port.clone()))
                            .cloned()
                            .ok_or_else(|| {
                                GraphLoweringError::new(format!(
                                    "{}: `value` is connected to node `{}` output `{}`, which produces no value",
                                    label, conn.source, conn.source_port
                                ))
                            })?;
                        let ty = self
                            .value_types
                            .get(&(conn.source, conn.source_port.clone()))
                            .cloned()
                            .ok_or_else(|| {
                                GraphLoweringError::new(format!(
                                    "{}: `value` from node `{}` output `{}` has no known CoreIR type",
                                    label, conn.source, conn.source_port
                                ))
                            })?;
                        (operand, ty)
                    }
                    None => {
                        let property = node.properties.get("value").ok_or_else(|| {
                            GraphLoweringError::new(format!(
                                "{}: missing `value` input (no connection and no property)",
                                label
                            ))
                        })?;
                        match property {
                            serde_json::Value::Number(_) => (
                                parse_uint_property(
                                    property,
                                    &format!("{label} (key `{key_desc}`): `value`"),
                                )?,
                                CoreType::UInt { bits: 128 },
                            ),
                            serde_json::Value::String(text) => {
                                (Operand::Lit(Literal::Text(text.clone())), CoreType::Text)
                            }
                            serde_json::Value::Bool(flag) => {
                                (Operand::Lit(Literal::Bool(*flag)), CoreType::Bool)
                            }
                            other => {
                                return Err(GraphLoweringError::new(format!(
                                    "{} (key `{key_desc}`): `value` is {}; CoreIR v1 storage maps hold u128 amounts, text or bool values (null, arrays and objects are not representable)",
                                    label,
                                    json_kind(other)
                                )));
                            }
                        }
                    }
                };
                if let Some(existing) = &self.storage_value_type {
                    if existing != &value_type {
                        return Err(GraphLoweringError::new(format!(
                            "{} (key `{key_desc}`): writes a {} value but storage map `{}` already holds {} values; CoreIR v1 maps have one value type, so mixed-type storage is not lowered",
                            label,
                            core_type_label(&value_type),
                            STORAGE_MAP,
                            core_type_label(existing)
                        )));
                    }
                } else {
                    if !is_amount_map_type(&value_type) {
                        self.notes.push(format!(
                            "storage map `{STORAGE_MAP}` holds {} values (`put` overwrites scalar entries instead of accumulating amounts)",
                            core_type_label(&value_type)
                        ));
                    }
                    self.storage_value_type = Some(value_type.clone());
                }
                if constant_key.is_none() && is_amount_map_type(&value_type) {
                    return Err(GraphLoweringError::new(format!(
                        "{}: writes an amount map with a connected {key_desc} key; GraphExecutor overwrites while CoreIR v1 amount-map `put` accumulates, so this graph is not lowered",
                        label
                    )));
                }
                if let Some(key) = &constant_key {
                    if self
                        .possibly_written_keys
                        .iter()
                        .any(|written| written == key)
                        && self
                            .storage_value_type
                            .as_ref()
                            .is_some_and(is_amount_map_type)
                    {
                        return Err(GraphLoweringError::new(format!(
                            "{}: writes key `{key}` more than once; CoreIR v1 amount-map `put` accumulates rather than overwriting, so this graph is not lowered",
                            label
                        )));
                    }
                    if !self.written_keys.iter().any(|written| written == key) {
                        self.written_keys.push(key.clone());
                    }
                    if !self
                        .possibly_written_keys
                        .iter()
                        .any(|written| written == key)
                    {
                        self.possibly_written_keys.push(key.clone());
                    }
                } else {
                    if !self
                        .dynamic_written_keys
                        .iter()
                        .any(|written| written == &key_operand)
                    {
                        self.dynamic_written_keys.push(key_operand.clone());
                    }
                    self.notes.push(format!(
                        "WriteStorage node `{}` uses a connected dynamic text key; scalar `put` overwrites the key at run time",
                        node.id
                    ));
                }
                self.statements.push(Stmt::PutStorage {
                    map: STORAGE_MAP.to_string(),
                    key: key_operand,
                    value,
                });
                self.add_effect(Effect::Write(STORAGE_MAP.to_string()));
                self.storage_used = true;
                self.storage_written = true;
                self.flow.insert((node.id, "flow_out".to_string()), true);
            }
            "GetSender" => {
                let result = self.bind(false, ExprKind::CallerAddress);
                self.values.insert((node.id, "sender".to_string()), result);
                self.value_types.insert(
                    (node.id, "sender".to_string()),
                    CoreType::Address { chain: None },
                );
                self.flow.insert((node.id, "flow_out".to_string()), true);
                self.notes.push(format!(
                    "GetSender node `{}` lowered to ExprKind::CallerAddress; CoreIR aborts when the caller has no address while GraphExecutor falls back to the zero address",
                    node.id
                ));
            }
            "GetContractId" => {
                if node.properties.contains_key("contract_id") {
                    return Err(GraphLoweringError::new(format!(
                        "{label}: has a `contract_id` property; GraphExecutor would return the property value while CoreIR reads the call environment, so this graph is not lowered"
                    )));
                }
                let result = self.bind(false, ExprKind::ContractId);
                self.values
                    .insert((node.id, "contract_id".to_string()), result);
                self.value_types
                    .insert((node.id, "contract_id".to_string()), CoreType::Text);
                self.flow.insert((node.id, "flow_out".to_string()), true);
                self.notes.push(format!(
                    "GetContractId node `{}` lowered to ExprKind::ContractId; CoreIR aborts with missing_env when the caller environment has no contract_id while GraphExecutor falls back to the zero address",
                    node.id
                ));
            }
            "GetBlockHeight" => {
                if node.properties.contains_key("height") {
                    return Err(GraphLoweringError::new(format!(
                        "{label}: has a `height` property; GraphExecutor would return the property value while CoreIR reads the call environment, so this graph is not lowered"
                    )));
                }
                let result = self.bind(false, ExprKind::BlockHeight);
                self.values.insert((node.id, "height".to_string()), result);
                self.value_types.insert(
                    (node.id, "height".to_string()),
                    CoreType::UInt { bits: 128 },
                );
                self.flow.insert((node.id, "flow_out".to_string()), true);
                self.notes.push(format!(
                    "GetBlockHeight node `{}` lowered to ExprKind::BlockHeight; CoreIR aborts with missing_env when the caller environment has no block_height while GraphExecutor falls back to 0",
                    node.id
                ));
            }
            "GetBlockTimestamp" => {
                let result = self.bind(false, ExprKind::Now);
                self.values
                    .insert((node.id, "timestamp".to_string()), result);
                self.value_types.insert(
                    (node.id, "timestamp".to_string()),
                    CoreType::UInt { bits: 128 },
                );
                self.add_effect(Effect::Now);
                self.flow.insert((node.id, "flow_out".to_string()), true);
                self.notes.push(format!(
                    "GetBlockTimestamp node `{}` lowered to ExprKind::Now with Effect::Now; CoreIR reads the caller environment's deterministic block_timestamp and aborts with missing_env without it while GraphExecutor returns the local wall clock",
                    node.id
                ));
            }
            "HashSha256" => {
                let input = self.resolve_hash_input(node)?;
                let result = self.bind(false, ExprKind::HashSha256 { input });
                self.values.insert((node.id, "hash".to_string()), result);
                self.value_types
                    .insert((node.id, "hash".to_string()), CoreType::Bytes);
                self.flow.insert((node.id, "flow_out".to_string()), true);
                self.notes.push(format!(
                    "HashSha256 node `{}` lowered to ExprKind::HashSha256 returning a 32-byte digest in Bytes (GraphExecutor returns the same digest as a lowercase hex string)",
                    node.id
                ));
            }
            "VerifySignature" => {
                let message = self.resolve_verify_message(node)?;
                let signature = self.resolve_verify_hex_input(node, "signature")?;
                let public_key = self.resolve_verify_hex_input(node, "public_key")?;
                let result = self.bind(
                    false,
                    ExprKind::VerifySignature {
                        message,
                        signature,
                        public_key,
                    },
                );
                self.values
                    .insert((node.id, "result".to_string()), result.clone());
                self.value_types
                    .insert((node.id, "result".to_string()), CoreType::Bool);
                self.last_value = Some(result);
                self.flow.insert((node.id, "flow_out".to_string()), true);
                self.notes.push(format!(
                    "VerifySignature node `{}` lowered to ExprKind::VerifySignature (Ed25519 over the message bytes; constant `signature`/`public_key` properties are hex-decoded bytes and malformed signature/key bytes verify as false)",
                    node.id
                ));
            }
            "DecodeProof" => {
                if let Some(conn) = self.incoming(node.id, "proof_json") {
                    return Err(GraphLoweringError::new(format!(
                        "{}: `proof_json` is connected to node `{}` output `{}`; only a constant string `proof_json` property is supported at compile time",
                        label, conn.source, conn.source_port
                    )));
                }
                let proof_json = node
                    .properties
                    .get("proof_json")
                    .and_then(|value| value.as_str())
                    .ok_or_else(|| {
                        GraphLoweringError::new(format!(
                            "{}: missing string `proof_json` property (DormancyProof JSON)",
                            label
                        ))
                    })?;
                let proof = crate::proof::parse_dormancy_proof_node(proof_json)
                    .map_err(|error| GraphLoweringError::new(format!("{label}: {error}")))?;
                let chain_id = self.bind(
                    false,
                    ExprKind::Const {
                        value: Literal::Text(proof.chain_id),
                    },
                );
                self.values
                    .insert((node.id, "chain_id".to_string()), chain_id);
                self.value_types
                    .insert((node.id, "chain_id".to_string()), CoreType::Text);
                let address = self.bind(
                    false,
                    ExprKind::Const {
                        value: Literal::Text(proof.address),
                    },
                );
                self.values
                    .insert((node.id, "address".to_string()), address);
                self.value_types
                    .insert((node.id, "address".to_string()), CoreType::Text);
                let dormant_since_block = self.bind(
                    false,
                    ExprKind::Const {
                        value: Literal::UInt(proof.dormant_since_block as u128),
                    },
                );
                self.values.insert(
                    (node.id, "dormant_since_block".to_string()),
                    dormant_since_block,
                );
                self.value_types.insert(
                    (node.id, "dormant_since_block".to_string()),
                    CoreType::UInt { bits: 128 },
                );
                self.flow.insert((node.id, "flow_out".to_string()), true);
                self.notes.push(format!(
                    "DecodeProof node `{}` folded constant `proof_json` at compile time into `chain_id`/`address` text constants and a `dormant_since_block` u128 constant (runtime proof JSON decoding needs a BaaLS host function)",
                    node.id
                ));
            }
            "CalculateDormancyScore" => {
                let age = self.resolve_int_input_or_default(node, "age_score", 80)?;
                let liquidity = self.resolve_int_input_or_default(node, "liquidity_score", 70)?;
                let governance = self.resolve_int_input_or_default(node, "governance_score", 60)?;
                let age_weighted = self.bind(
                    false,
                    ExprKind::CheckedBinOp {
                        op: BinaryOp::Mul,
                        left: age,
                        right: Operand::Lit(Literal::UInt(4)),
                    },
                );
                let liquidity_weighted = self.bind(
                    false,
                    ExprKind::CheckedBinOp {
                        op: BinaryOp::Mul,
                        left: liquidity,
                        right: Operand::Lit(Literal::UInt(3)),
                    },
                );
                let governance_weighted = self.bind(
                    false,
                    ExprKind::CheckedBinOp {
                        op: BinaryOp::Mul,
                        left: governance,
                        right: Operand::Lit(Literal::UInt(3)),
                    },
                );
                let age_liquidity = self.bind(
                    false,
                    ExprKind::CheckedBinOp {
                        op: BinaryOp::Add,
                        left: age_weighted,
                        right: liquidity_weighted,
                    },
                );
                let weighted_total = self.bind(
                    false,
                    ExprKind::CheckedBinOp {
                        op: BinaryOp::Add,
                        left: age_liquidity,
                        right: governance_weighted,
                    },
                );
                let score = self.bind(
                    false,
                    ExprKind::CheckedBinOp {
                        op: BinaryOp::Div,
                        left: weighted_total,
                        right: Operand::Lit(Literal::UInt(10)),
                    },
                );
                self.values
                    .insert((node.id, "dormancy_score".to_string()), score);
                self.value_types.insert(
                    (node.id, "dormancy_score".to_string()),
                    CoreType::UInt { bits: 128 },
                );
                self.flow.insert((node.id, "flow_out".to_string()), true);
                self.notes.push(format!(
                    "CalculateDormancyScore node `{}` lowered to checked u128 weighted arithmetic `(age_score * 4 + liquidity_score * 3 + governance_score * 3) / 10` with defaults 80/70/60 for missing inputs and fixed 4/3/3 weights (legacy u64 overflow semantics are not preserved)",
                    node.id
                ));
            }
            "NormalizeDeadCoinRisk" => {
                if let Some(conn) = self.incoming(node.id, "raw_score") {
                    return Err(GraphLoweringError::new(format!(
                        "{}: `raw_score` is connected to node `{}` output `{}`; only a constant integer `raw_score` property (or the default 50) is supported at compile time because CoreIR v1 cannot yield dynamic clamped score/label values from a branch",
                        label, conn.source, conn.source_port
                    )));
                }
                let raw = match node.properties.get("raw_score") {
                    Some(property) => {
                        parse_uint_property_value(property, &format!("{label}: input `raw_score`"))?
                    }
                    None => 50,
                };
                let normalized = raw.min(100);
                let risk_label = if normalized > 80 {
                    "Abandoned"
                } else if normalized > 50 {
                    "Dormant"
                } else {
                    "Active"
                };
                let normalized_operand = self.bind(
                    false,
                    ExprKind::Const {
                        value: Literal::UInt(normalized),
                    },
                );
                let label_operand = self.bind(
                    false,
                    ExprKind::Const {
                        value: Literal::Text(risk_label.to_string()),
                    },
                );
                self.values.insert(
                    (node.id, "normalized_score".to_string()),
                    normalized_operand,
                );
                self.value_types.insert(
                    (node.id, "normalized_score".to_string()),
                    CoreType::UInt { bits: 128 },
                );
                self.values
                    .insert((node.id, "risk_label".to_string()), label_operand);
                self.value_types
                    .insert((node.id, "risk_label".to_string()), CoreType::Text);
                self.flow.insert((node.id, "flow_out".to_string()), true);
                self.notes.push(format!(
                    "NormalizeDeadCoinRisk node `{}` folded constant `raw_score` {raw} at compile time to normalized_score {normalized} and risk_label `{risk_label}`; connected/dynamic `raw_score` inputs are refused",
                    node.id
                ));
            }
            "EmitDormancyOracleResult" => {
                let token = self.resolve_text_input_or_default(node, "token_address", "0x0")?;
                self.statements.push(Stmt::Emit {
                    event: "DormancyOracleResult".to_string(),
                    data: Vec::new(),
                });
                self.add_effect(Effect::Emit("DormancyOracleResult".to_string()));
                self.values.insert((node.id, "token".to_string()), token);
                self.value_types
                    .insert((node.id, "token".to_string()), CoreType::Text);
                self.flow.insert((node.id, "flow_out".to_string()), true);
                self.notes.push(format!(
                    "EmitDormancyOracleResult node `{}` lowered to Stmt::Emit `DormancyOracleResult` with an empty payload matching GraphExecutor; its `token` output mirrors `token_address` (default `0x0`) and score/label/proof_hash inputs are not in the event payload",
                    node.id
                ));
            }
            "EmitEvent" => {
                if let Some(conn) = self.incoming(node.id, "event_name") {
                    return Err(GraphLoweringError::new(format!(
                        "{}: `event_name` is connected to node `{}` output `{}`; only constant event names are supported",
                        label, conn.source, conn.source_port
                    )));
                }
                let event = node
                    .properties
                    .get("event_name")
                    .and_then(|value| value.as_str())
                    .ok_or_else(|| {
                        GraphLoweringError::new(format!(
                            "{}: missing string `event_name` property",
                            label
                        ))
                    })?;
                if !is_identifier_name(event) {
                    return Err(GraphLoweringError::new(format!(
                        "{}: `event_name` `{event}` is not an identifier; CoreIR event names must be constant identifiers",
                        label
                    )));
                }
                let event = event.to_string();
                if let Some(conn) = self.incoming(node.id, "event_data") {
                    return Err(GraphLoweringError::new(format!(
                        "{}: `event_data` is connected to node `{}` output `{}`; GraphExecutor EmitEvent emits an empty payload and graph lowering does not map event payloads",
                        label, conn.source, conn.source_port
                    )));
                }
                match node.properties.get("event_data") {
                    None | Some(serde_json::Value::Null) => {}
                    Some(serde_json::Value::Object(map)) if map.is_empty() => {}
                    Some(other) => {
                        return Err(GraphLoweringError::new(format!(
                            "{}: `event_data` is {}; GraphExecutor EmitEvent emits an empty payload and graph lowering does not map event payloads",
                            label,
                            json_kind(other)
                        )));
                    }
                }
                self.statements.push(Stmt::Emit {
                    event: event.clone(),
                    data: Vec::new(),
                });
                self.add_effect(Effect::Emit(event.clone()));
                self.values.insert(
                    (node.id, "event_name".to_string()),
                    Operand::Lit(Literal::Text(event.clone())),
                );
                self.value_types
                    .insert((node.id, "event_name".to_string()), CoreType::Text);
                self.flow.insert((node.id, "flow_out".to_string()), true);
                self.notes.push(format!(
                    "EmitEvent node `{}` lowered to Stmt::Emit `{event}` with an empty payload (GraphExecutor emits the event name only; event_data payloads are not lowered)",
                    node.id
                ));
            }
            "Revert" => {
                if let Some(conn) = self.incoming(node.id, "reason") {
                    return Err(GraphLoweringError::new(format!(
                        "{}: `reason` is connected to node `{}` output `{}`; only constant revert reasons are supported",
                        label, conn.source, conn.source_port
                    )));
                }
                let reason = node
                    .properties
                    .get("reason")
                    .and_then(|value| value.as_str())
                    .ok_or_else(|| {
                        GraphLoweringError::new(format!(
                            "{}: missing string `reason` property",
                            label
                        ))
                    })?;
                let reason = reason.to_string();
                self.statements.push(Stmt::Revert {
                    reason: reason.clone(),
                });
                self.notes.push(format!(
                    "Revert node `{}` lowered to Stmt::Revert `{reason}`; subsequent flow is unreachable and is not lowered",
                    node.id
                ));
            }
            "CallContract" => {
                if self.branch_depth > 0 {
                    return Err(GraphLoweringError::new(format!(
                        "{label}: messages inside a dynamic branch are not supported (CoreIR sends run after the handler body)"
                    )));
                }
                if let Some(conn) = self.incoming(node.id, "method") {
                    return Err(GraphLoweringError::new(format!(
                        "{}: `method` is connected to node `{}` output `{}`; only constant method identifiers are supported",
                        label, conn.source, conn.source_port
                    )));
                }
                let route = node
                    .properties
                    .get("method")
                    .and_then(|value| value.as_str())
                    .ok_or_else(|| {
                        GraphLoweringError::new(format!(
                            "{}: missing string `method` property",
                            label
                        ))
                    })?;
                if !is_identifier_name(route) {
                    return Err(GraphLoweringError::new(format!(
                        "{}: `method` `{route}` is not an identifier; CoreIR routes must be constant identifiers",
                        label
                    )));
                }
                let route = route.to_string();
                if let Some(conn) = self.incoming(node.id, "arguments") {
                    return Err(GraphLoweringError::new(format!(
                        "{}: `arguments` is connected to node `{}` output `{}`; CoreIR SendMessage has no payload field, so call arguments are not lowered",
                        label, conn.source, conn.source_port
                    )));
                }
                match node.properties.get("arguments") {
                    None | Some(serde_json::Value::Null) => {}
                    Some(serde_json::Value::Array(items)) if items.is_empty() => {}
                    Some(other) => {
                        return Err(GraphLoweringError::new(format!(
                            "{}: `arguments` is {}; CoreIR SendMessage has no payload field, so non-empty call arguments are not lowered",
                            label,
                            json_kind(other)
                        )));
                    }
                }
                let recipient = self.resolve_text_input(node, "contract_address")?;
                self.sends.push(SendMessage {
                    route: route.clone(),
                    recipient,
                    value: None,
                });
                self.add_effect(Effect::Send(route.clone()));
                self.flow.insert((node.id, "flow_out".to_string()), true);
                self.notes.push(format!(
                    "CallContract node `{}` lowered to outgoing message route `{route}`; its `success`/`output` ports are not produced and legacy GraphExecutor refuses local call execution",
                    node.id
                ));
            }
            "TransferValue" => {
                if self.branch_depth > 0 {
                    return Err(GraphLoweringError::new(format!(
                        "{label}: value transfers inside a dynamic branch are not supported (CoreIR sends run after the handler body)"
                    )));
                }
                let amount = self.resolve_int_input(node, "amount")?;
                let recipient = self.resolve_text_input(node, "recipient")?;
                if !self.assets.iter().any(|asset| asset.name == "Native") {
                    self.assets.push(AssetDecl {
                        name: "Native".to_string(),
                        kind: AssetKind::Coin,
                    });
                }
                self.sends.push(SendMessage {
                    route: "native".to_string(),
                    recipient,
                    value: Some(AssetTransfer {
                        asset: "Native".to_string(),
                        amount,
                    }),
                });
                self.add_effect(Effect::Send("native".to_string()));
                self.flow.insert((node.id, "flow_out".to_string()), true);
                self.notes.push(format!(
                    "TransferValue node `{}` lowered to outgoing `native` message transferring asset `Native` (declared as a coin); legacy GraphExecutor refuses local transfers",
                    node.id
                ));
            }
            other => {
                return Err(GraphLoweringError::new(format!(
                    "{}: node type `{other}` is not supported",
                    label
                )));
            }
        }
        Ok(())
    }

    fn resolve_int_input(
        &mut self,
        node: &GraphIRNode,
        port: &str,
    ) -> Result<Operand, GraphLoweringError> {
        let label = format!("{} node `{}`", node.node_type, node.id);
        if let Some(conn) = self.incoming(node.id, port).cloned() {
            let operand = self
                .values
                .get(&(conn.source, conn.source_port.clone()))
                .cloned()
                .ok_or_else(|| {
                    GraphLoweringError::new(format!(
                        "{}: input `{port}` is connected to node `{}` output `{}`, which produces no value",
                        label, conn.source, conn.source_port
                    ))
                })?;
            if let Some(ty) = self
                .value_types
                .get(&(conn.source, conn.source_port.clone()))
            {
                if !matches!(ty, CoreType::UInt { .. }) {
                    return Err(GraphLoweringError::new(format!(
                        "{}: input `{port}` is connected to node `{}` output `{}` of type {}; arithmetic expects u128 values",
                        label,
                        conn.source,
                        conn.source_port,
                        core_type_label(ty)
                    )));
                }
            }
            return Ok(operand);
        }
        let property = node.properties.get(port).ok_or_else(|| {
            GraphLoweringError::new(format!(
                "{}: missing input `{port}` (no connection and no property)",
                label
            ))
        })?;
        parse_uint_property(property, &format!("{label}: input `{port}`"))
    }

    fn resolve_int_input_or_default(
        &mut self,
        node: &GraphIRNode,
        port: &str,
        default: u128,
    ) -> Result<Operand, GraphLoweringError> {
        if self.incoming(node.id, port).is_some() || node.properties.contains_key(port) {
            return self.resolve_int_input(node, port);
        }
        Ok(Operand::Lit(Literal::UInt(default)))
    }

    fn resolve_bool_input(
        &mut self,
        node: &GraphIRNode,
        port: &str,
    ) -> Result<Operand, GraphLoweringError> {
        let label = format!("{} node `{}`", node.node_type, node.id);
        if let Some(conn) = self.incoming(node.id, port).cloned() {
            let operand = self
                .values
                .get(&(conn.source, conn.source_port.clone()))
                .cloned()
                .ok_or_else(|| {
                    GraphLoweringError::new(format!(
                        "{}: input `{port}` is connected to node `{}` output `{}`, which produces no value",
                        label, conn.source, conn.source_port
                    ))
                })?;
            if let Some(ty) = self
                .value_types
                .get(&(conn.source, conn.source_port.clone()))
            {
                if !matches!(ty, CoreType::Bool) {
                    return Err(GraphLoweringError::new(format!(
                        "{}: input `{port}` is connected to node `{}` output `{}` of type {}; logic nodes expect boolean values",
                        label,
                        conn.source,
                        conn.source_port,
                        core_type_label(ty)
                    )));
                }
            }
            return Ok(operand);
        }
        let property = node.properties.get(port).ok_or_else(|| {
            GraphLoweringError::new(format!(
                "{}: missing input `{port}` (no connection and no property)",
                label
            ))
        })?;
        match property {
            serde_json::Value::Bool(flag) => Ok(Operand::Lit(Literal::Bool(*flag))),
            other => Err(GraphLoweringError::new(format!(
                "{}: input `{port}` must be a boolean property or connected boolean value, found {}",
                label,
                json_kind(other)
            ))),
        }
    }

    fn resolve_verify_message(
        &mut self,
        node: &GraphIRNode,
    ) -> Result<Operand, GraphLoweringError> {
        let label = format!("VerifySignature node `{}`", node.id);
        if let Some(conn) = self.incoming(node.id, "message").cloned() {
            let key = (conn.source, conn.source_port.clone());
            let operand = self.values.get(&key).cloned().ok_or_else(|| {
                GraphLoweringError::new(format!(
                    "{}: input `message` is connected to node `{}` output `{}`, which produces no value",
                    label, conn.source, conn.source_port
                ))
            })?;
            if let Some(ty) = self.value_types.get(&key) {
                if !matches!(
                    ty,
                    CoreType::Bytes | CoreType::Text | CoreType::Address { .. }
                ) {
                    return Err(GraphLoweringError::new(format!(
                        "{}: input `message` is connected to node `{}` output `{}` of type {}; VerifySignature message expects bytes or text",
                        label,
                        conn.source,
                        conn.source_port,
                        core_type_label(ty)
                    )));
                }
            }
            return Ok(operand);
        }
        match node.properties.get("message") {
            None | Some(serde_json::Value::Null) => Ok(Operand::Lit(Literal::Bytes(Vec::new()))),
            Some(serde_json::Value::String(text)) => {
                Ok(Operand::Lit(Literal::Text(text.clone())))
            }
            Some(other) => Err(GraphLoweringError::new(format!(
                "{}: input `message` must be a string property or connected bytes/text value, found {}",
                label,
                json_kind(other)
            ))),
        }
    }

    fn resolve_verify_hex_input(
        &mut self,
        node: &GraphIRNode,
        port: &str,
    ) -> Result<Operand, GraphLoweringError> {
        let label = format!("VerifySignature node `{}`", node.id);
        if let Some(conn) = self.incoming(node.id, port).cloned() {
            let key = (conn.source, conn.source_port.clone());
            let operand = self.values.get(&key).cloned().ok_or_else(|| {
                GraphLoweringError::new(format!(
                    "{}: input `{port}` is connected to node `{}` output `{}`, which produces no value",
                    label, conn.source, conn.source_port
                ))
            })?;
            if let Some(ty) = self.value_types.get(&key) {
                if !matches!(ty, CoreType::Bytes) {
                    return Err(GraphLoweringError::new(format!(
                        "{}: input `{port}` is connected to node `{}` output `{}` of type {}; VerifySignature `{port}` expects bytes",
                        label,
                        conn.source,
                        conn.source_port,
                        core_type_label(ty)
                    )));
                }
            }
            return Ok(operand);
        }
        match node.properties.get(port) {
            None | Some(serde_json::Value::Null) => Ok(Operand::Lit(Literal::Bytes(Vec::new()))),
            Some(serde_json::Value::String(text)) => {
                let bytes = hex::decode(text).map_err(|error| {
                    GraphLoweringError::new(format!(
                        "{}: `{port}` property must be hex-encoded bytes: {error}",
                        label
                    ))
                })?;
                Ok(Operand::Lit(Literal::Bytes(bytes)))
            }
            Some(other) => Err(GraphLoweringError::new(format!(
                "{}: `{port}` must be a hex string property or connected bytes value, found {}",
                label,
                json_kind(other)
            ))),
        }
    }

    fn resolve_hash_input(&mut self, node: &GraphIRNode) -> Result<Operand, GraphLoweringError> {
        let label = format!("{} node `{}`", node.node_type, node.id);
        if let Some(conn) = self.incoming(node.id, "input").cloned() {
            let operand = self
                .values
                .get(&(conn.source, conn.source_port.clone()))
                .cloned()
                .ok_or_else(|| {
                    GraphLoweringError::new(format!(
                        "{}: input `input` is connected to node `{}` output `{}`, which produces no value",
                        label, conn.source, conn.source_port
                    ))
                })?;
            if let Some(ty) = self
                .value_types
                .get(&(conn.source, conn.source_port.clone()))
            {
                if !matches!(
                    ty,
                    CoreType::Bytes | CoreType::Text | CoreType::Address { .. }
                ) {
                    return Err(GraphLoweringError::new(format!(
                        "{}: input `input` is connected to node `{}` output `{}` of type {}; hash input expects bytes or text",
                        label,
                        conn.source,
                        conn.source_port,
                        core_type_label(ty)
                    )));
                }
            }
            return Ok(operand);
        }
        let property = node.properties.get("input").ok_or_else(|| {
            GraphLoweringError::new(format!(
                "{}: missing input `input` (no connection and no property)",
                label
            ))
        })?;
        match property {
            serde_json::Value::String(text) => Ok(Operand::Lit(Literal::Text(text.clone()))),
            other => Err(GraphLoweringError::new(format!(
                "{}: input `input` must be a string property or connected bytes/text value, found {}",
                label,
                json_kind(other)
            ))),
        }
    }

    fn resolve_text_input(
        &mut self,
        node: &GraphIRNode,
        port: &str,
    ) -> Result<Operand, GraphLoweringError> {
        let label = format!("{} node `{}`", node.node_type, node.id);
        if let Some(conn) = self.incoming(node.id, port).cloned() {
            let operand = self
                .values
                .get(&(conn.source, conn.source_port.clone()))
                .cloned()
                .ok_or_else(|| {
                    GraphLoweringError::new(format!(
                        "{}: input `{port}` is connected to node `{}` output `{}`, which produces no value",
                        label, conn.source, conn.source_port
                    ))
                })?;
            if let Some(ty) = self
                .value_types
                .get(&(conn.source, conn.source_port.clone()))
            {
                if !matches!(ty, CoreType::Text | CoreType::Address { .. }) {
                    return Err(GraphLoweringError::new(format!(
                        "{}: input `{port}` is connected to node `{}` output `{}` of type {}; expected text or address",
                        label,
                        conn.source,
                        conn.source_port,
                        core_type_label(ty)
                    )));
                }
            }
            return Ok(operand);
        }
        let property = node.properties.get(port).ok_or_else(|| {
            GraphLoweringError::new(format!(
                "{}: missing input `{port}` (no connection and no property)",
                label
            ))
        })?;
        match property {
            serde_json::Value::String(text) => Ok(Operand::Lit(Literal::Text(text.clone()))),
            other => Err(GraphLoweringError::new(format!(
                "{}: input `{port}` must be a string property or connected text/address value, found {}",
                label,
                json_kind(other)
            ))),
        }
    }

    fn resolve_text_input_or_default(
        &mut self,
        node: &GraphIRNode,
        port: &str,
        default: &str,
    ) -> Result<Operand, GraphLoweringError> {
        if self.incoming(node.id, port).is_some() || node.properties.contains_key(port) {
            return self.resolve_text_input(node, port);
        }
        Ok(Operand::Lit(Literal::Text(default.to_string())))
    }

    fn constant_key(&self, node: &GraphIRNode, label: &str) -> Result<String, GraphLoweringError> {
        if let Some(conn) = self.incoming(node.id, "key") {
            return Err(GraphLoweringError::new(format!(
                "{}: `key` is connected to node `{}` output `{}`; ReadStorage requires a constant string key because GraphExecutor reads null for missing keys while CoreIR returns typed defaults",
                label, conn.source, conn.source_port
            )));
        }
        node.properties
            .get("key")
            .and_then(|value| value.as_str())
            .map(str::to_string)
            .ok_or_else(|| {
                GraphLoweringError::new(format!("{}: missing string `key` property", label))
            })
    }

    fn resolve_read_key(
        &mut self,
        node: &GraphIRNode,
        label: &str,
    ) -> Result<(Operand, Option<String>), GraphLoweringError> {
        if let Some(conn) = self.incoming(node.id, "key").cloned() {
            let key = (conn.source, conn.source_port.clone());
            let operand = self.values.get(&key).cloned().ok_or_else(|| {
                GraphLoweringError::new(format!(
                    "{}: `key` is connected to node `{}` output `{}`, which produces no value",
                    label, conn.source, conn.source_port
                ))
            })?;
            let ty = self.value_types.get(&key).cloned().ok_or_else(|| {
                GraphLoweringError::new(format!(
                    "{}: `key` from node `{}` output `{}` has no known CoreIR type",
                    label, conn.source, conn.source_port
                ))
            })?;
            if !matches!(ty, CoreType::Text) {
                return Err(GraphLoweringError::new(format!(
                    "{}: `key` is connected to node `{}` output `{}` of type {}; dynamic storage keys must be text because GraphExecutor storage keys are strings and the CoreIR map key type is text",
                    label,
                    conn.source,
                    conn.source_port,
                    core_type_label(&ty)
                )));
            }
            let constant = match &operand {
                Operand::Lit(Literal::Text(text)) => Some(text.clone()),
                _ => None,
            };
            if constant.is_none() {
                let written_here = self
                    .dynamic_written_keys
                    .iter()
                    .any(|written| written == &operand);
                if !written_here {
                    return Err(GraphLoweringError::new(format!(
                        "{}: `key` is connected to dynamic value from node `{}` output `{}`; ReadStorage requires a constant key or the same runtime text key to have been written earlier on this unconditional path because GraphExecutor reads null for missing keys while CoreIR returns typed defaults",
                        label, conn.source, conn.source_port
                    )));
                }
            }
            return Ok((operand, constant));
        }
        let key = self.constant_key(node, label)?;
        Ok((Operand::Lit(Literal::Text(key.clone())), Some(key)))
    }

    fn resolve_write_key(
        &mut self,
        node: &GraphIRNode,
        label: &str,
    ) -> Result<(Operand, Option<String>), GraphLoweringError> {
        if let Some(conn) = self.incoming(node.id, "key").cloned() {
            let key = (conn.source, conn.source_port.clone());
            let operand = self.values.get(&key).cloned().ok_or_else(|| {
                GraphLoweringError::new(format!(
                    "{}: `key` is connected to node `{}` output `{}`, which produces no value",
                    label, conn.source, conn.source_port
                ))
            })?;
            let ty = self.value_types.get(&key).cloned().ok_or_else(|| {
                GraphLoweringError::new(format!(
                    "{}: `key` from node `{}` output `{}` has no known CoreIR type",
                    label, conn.source, conn.source_port
                ))
            })?;
            if !matches!(ty, CoreType::Text) {
                return Err(GraphLoweringError::new(format!(
                    "{}: `key` is connected to node `{}` output `{}` of type {}; dynamic storage keys must be text because GraphExecutor storage keys are strings and the CoreIR map key type is text",
                    label,
                    conn.source,
                    conn.source_port,
                    core_type_label(&ty)
                )));
            }
            let constant = match &operand {
                Operand::Lit(Literal::Text(text)) => Some(text.clone()),
                _ => None,
            };
            return Ok((operand, constant));
        }
        let key = self.constant_key(node, label)?;
        Ok((Operand::Lit(Literal::Text(key.clone())), Some(key)))
    }

    fn finish(mut self, graph_name: &str) -> Result<LoweredGraph, GraphLoweringError> {
        if let Some(value) = self.last_value.clone() {
            self.statements.push(Stmt::Emit {
                event: RESULT_EVENT.to_string(),
                data: vec![value],
            });
            self.add_effect(Effect::Emit(RESULT_EVENT.to_string()));
            self.notes.push(format!(
                "the final value-producing node is reported through the `{RESULT_EVENT}` event"
            ));
        }
        let mut notes = self.notes;
        if self.storage_written {
            notes.push(format!(
                "handler `{HANDLER_NAME}` writes storage with `by anyone`; add an access-control guard before production use"
            ));
        }
        let storage = if self.storage_used {
            vec![StorageField {
                name: STORAGE_MAP.to_string(),
                ty: CoreType::Map {
                    key: Box::new(CoreType::Text),
                    value: Box::new(
                        self.storage_value_type
                            .clone()
                            .unwrap_or(CoreType::UInt { bits: 128 }),
                    ),
                    max_entries: None,
                },
            }]
        } else {
            Vec::new()
        };
        let handler = Handler {
            name: HANDLER_NAME.to_string(),
            by: CallerSpec::Anyone,
            uses: self.uses,
            in_state: None,
            next_state: None,
            params: Vec::new(),
            body: self.statements,
            sends: self.sends,
        };
        let name = if graph_name.trim().is_empty() {
            "Contract".to_string()
        } else {
            graph_name.to_string()
        };
        let contract = CoreContract {
            schema: CORE_IR_SCHEMA.to_string(),
            name,
            assets: self.assets,
            roles: Vec::new(),
            states: Vec::new(),
            initial_state: None,
            storage,
            handlers: vec![handler],
        };
        Ok(LoweredGraph {
            contract,
            handler_name: HANDLER_NAME.to_string(),
            notes,
        })
    }
}

fn node_produces_result(node_type: &str) -> bool {
    matches!(
        node_type,
        "Add"
            | "Subtract"
            | "Multiply"
            | "Divide"
            | "And"
            | "Or"
            | "Not"
            | "ReadStorage"
            | "VerifySignature"
    )
}

fn is_identifier_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn is_amount_map_type(ty: &CoreType) -> bool {
    matches!(ty, CoreType::UInt { .. } | CoreType::Asset(_))
}

fn core_type_label(ty: &CoreType) -> &'static str {
    match ty {
        CoreType::Unit => "unit",
        CoreType::Bool => "bool",
        CoreType::UInt { .. } => "u128",
        CoreType::Int { .. } => "int",
        CoreType::Decimal { .. } => "decimal",
        CoreType::Bytes => "bytes",
        CoreType::Text => "text",
        CoreType::Address { .. } => "address",
        CoreType::Asset(_) => "asset",
        CoreType::Vault(_) => "vault",
        CoreType::Cap(_) => "cap",
        CoreType::Map { .. } => "map",
        CoreType::BoundedVec { .. } => "bounded_vec",
        CoreType::Option(_) => "option",
        CoreType::Result(_, _) => "result",
    }
}

fn json_kind(value: &serde_json::Value) -> &'static str {
    match value {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "a boolean",
        serde_json::Value::Number(_) => "a number",
        serde_json::Value::String(_) => "a string",
        serde_json::Value::Array(_) => "an array",
        serde_json::Value::Object(_) => "an object",
    }
}

fn parse_uint_property(
    value: &serde_json::Value,
    context: &str,
) -> Result<Operand, GraphLoweringError> {
    Ok(Operand::Lit(Literal::UInt(parse_uint_property_value(
        value, context,
    )?)))
}

fn parse_uint_property_value(
    value: &serde_json::Value,
    context: &str,
) -> Result<u128, GraphLoweringError> {
    match value {
        serde_json::Value::Number(number) => {
            if let Some(value) = number.as_u64() {
                return Ok(value as u128);
            }
            if let Some(value) = number.as_i64() {
                if value < 0 {
                    return Err(GraphLoweringError::new(format!(
                        "{context}: negative integer {value} is not supported (CoreIR v1 graph lowering uses u128 values)"
                    )));
                }
                return Ok(value as u128);
            }
            Err(GraphLoweringError::new(format!(
                "{context}: number {number} must be a non-negative integer"
            )))
        }
        other => Err(GraphLoweringError::new(format!(
            "{context}: expected a non-negative integer, found {}",
            json_kind(other)
        ))),
    }
}
