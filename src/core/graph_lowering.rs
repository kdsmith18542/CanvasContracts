//! Lifts legacy `canvas.graph.v1` graphs into CoreIR v1.
//!
//! This is the first slice of the graph migration described in
//! `docs/plan/LANGUAGE_CORE_DESIGN.md`: a one-time converter from today's
//! canvas graphs to CoreIR that reports behaviour the new rules cannot express
//! instead of silently changing it.
//!
//! Supported nodes: `Start`, `End`, `Add`, `Subtract`, `Multiply`, `Divide`,
//! `If` (constant conditions only, folded while converting flow), `ReadStorage`
//! and `WriteStorage`. The whole graph becomes one handler `main` with
//! `by anyone`, no parameters and no sends:
//!
//! - arithmetic lowers to checked u128 `CheckedBinOp` statements (legacy i64
//!   wrapping/overflow differences are reported in the lowering notes);
//! - storage nodes use one CoreIR map `storage: Map<text, u128>`; a
//!   `WriteStorage` lowers to `put` and a `ReadStorage` to `get` with a
//!   constant text key. Keys must be written at most once before they are read
//!   (CoreIR `put` accumulates instead of overwriting, and a missing
//!   `ReadStorage` key is `null` in `GraphExecutor` but `0` in CoreIR);
//! - the final value-producing node is reported through a `GraphResult`
//!   event so the handler's output is observable and can be compared with the
//!   `GraphExecutor` trace.
//!
//! Anything else (strings/booleans in storage, run-time `If` conditions,
//! negative integers, crypto/ChronoNode/Resurgence/runtime nodes, repeated
//! writes to one key, reads of unwritten keys) is refused with a message
//! naming the node and the reason.

use super::{
    BinaryOp, CallerSpec, CoreContract, CoreType, Effect, ExprKind, Handler, Literal, Operand,
    Stmt, StorageField, ValueId, CORE_IR_SCHEMA,
};
use crate::compiler::graph_ir::{GraphIR, GraphIRConnection, GraphIRNode};
use crate::types::{NodeId, VisualGraph};
use petgraph::algo::toposort;
use std::collections::HashMap;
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
    "If",
    "ReadStorage",
    "WriteStorage",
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

    let mut lowerer = Lowerer {
        ir: &ir,
        statements: Vec::new(),
        next_id: 0,
        uses: Vec::new(),
        flow: HashMap::new(),
        values: HashMap::new(),
        written_keys: Vec::new(),
        last_value: None,
        storage_used: false,
        notes: Vec::new(),
    };

    for node_index in order {
        let node_id = ir.graph[node_index];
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
    statements: Vec<Stmt>,
    next_id: u32,
    uses: Vec<Effect>,
    /// Flow output values by (node, port); missing means false.
    flow: HashMap<(NodeId, String), bool>,
    /// Value operands produced by nodes, by (node, output port).
    values: HashMap<(NodeId, String), Operand>,
    written_keys: Vec<String>,
    last_value: Option<Operand>,
    storage_used: bool,
    notes: Vec<String>,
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
                self.last_value = Some(result);
                self.flow.insert((node.id, "flow_out".to_string()), true);
                self.notes.push(format!(
                    "{} lowered to checked u128 arithmetic (legacy i64 overflow/wrapping semantics are not preserved)",
                    node.node_type
                ));
            }
            "If" => {
                if let Some(conn) = self.incoming(node.id, "condition") {
                    return Err(GraphLoweringError::new(format!(
                        "{}: `condition` is connected to node `{}` output `{}`; CoreIR v1 handlers are straight-line and cannot lower run-time branching",
                        label, conn.source, conn.source_port
                    )));
                }
                let condition = match node.properties.get("condition") {
                    Some(serde_json::Value::Bool(flag)) => *flag,
                    Some(serde_json::Value::String(text)) if text.eq_ignore_ascii_case("true") => {
                        true
                    }
                    Some(serde_json::Value::String(text)) if text.eq_ignore_ascii_case("false") => {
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
            "ReadStorage" => {
                let key = self.constant_key(node, &label)?;
                if !self.written_keys.iter().any(|written| written == &key) {
                    return Err(GraphLoweringError::new(format!(
                        "{}: reads key `{key}` before any WriteStorage; GraphExecutor would read null while CoreIR reads 0, so this graph is not lowered",
                        label
                    )));
                }
                self.add_effect(Effect::Read(STORAGE_MAP.to_string()));
                self.storage_used = true;
                let result = self.bind(
                    false,
                    ExprKind::StorageGet {
                        map: STORAGE_MAP.to_string(),
                        key: Operand::Lit(Literal::Text(key)),
                    },
                );
                self.values
                    .insert((node.id, "value".to_string()), result.clone());
                self.values
                    .insert((node.id, "result".to_string()), result.clone());
                self.last_value = Some(result);
                self.flow.insert((node.id, "flow_out".to_string()), true);
            }
            "WriteStorage" => {
                let key = self.constant_key(node, &label)?;
                let connection = self.incoming(node.id, "value").cloned();
                let value = match connection {
                    Some(conn) => self
                        .values
                        .get(&(conn.source, conn.source_port.clone()))
                        .cloned()
                        .ok_or_else(|| {
                            GraphLoweringError::new(format!(
                                "{}: `value` is connected to node `{}` output `{}`, which produces no value",
                                label, conn.source, conn.source_port
                            ))
                        })?,
                    None => {
                        let property = node.properties.get("value").ok_or_else(|| {
                            GraphLoweringError::new(format!(
                                "{}: missing `value` input (no connection and no property)",
                                label
                            ))
                        })?;
                        match property {
                            serde_json::Value::Number(_) => parse_uint_property(
                                property,
                                &format!("{label} (key `{key}`): `value`"),
                            )?,
                            other => {
                                return Err(GraphLoweringError::new(format!(
                                    "{} (key `{key}`): `value` is {}; CoreIR v1 storage maps hold u128 amounts only (strings, booleans and null are not representable yet)",
                                    label,
                                    json_kind(other)
                                )));
                            }
                        }
                    }
                };
                if self.written_keys.iter().any(|written| written == &key) {
                    return Err(GraphLoweringError::new(format!(
                        "{}: writes key `{key}` more than once; CoreIR v1 `put` accumulates amounts rather than overwriting, so this graph is not lowered",
                        label
                    )));
                }
                self.statements.push(Stmt::PutStorage {
                    map: STORAGE_MAP.to_string(),
                    key: Operand::Lit(Literal::Text(key.clone())),
                    value,
                });
                self.written_keys.push(key);
                self.add_effect(Effect::Write(STORAGE_MAP.to_string()));
                self.storage_used = true;
                self.flow.insert((node.id, "flow_out".to_string()), true);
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
            return self
                .values
                .get(&(conn.source, conn.source_port.clone()))
                .cloned()
                .ok_or_else(|| {
                    GraphLoweringError::new(format!(
                        "{}: input `{port}` is connected to node `{}` output `{}`, which produces no value",
                        label, conn.source, conn.source_port
                    ))
                });
        }
        let property = node.properties.get(port).ok_or_else(|| {
            GraphLoweringError::new(format!(
                "{}: missing input `{port}` (no connection and no property)",
                label
            ))
        })?;
        parse_uint_property(property, &format!("{label}: input `{port}`"))
    }

    fn constant_key(&self, node: &GraphIRNode, label: &str) -> Result<String, GraphLoweringError> {
        if let Some(conn) = self.incoming(node.id, "key") {
            return Err(GraphLoweringError::new(format!(
                "{}: `key` is connected to node `{}` output `{}`; only constant string keys are supported in CoreIR v1 graph lowering",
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
        if !self.written_keys.is_empty() {
            notes.push(format!(
                "handler `{HANDLER_NAME}` writes storage with `by anyone`; add an access-control guard before production use"
            ));
        }
        let storage = if self.storage_used {
            vec![StorageField {
                name: STORAGE_MAP.to_string(),
                ty: CoreType::Map {
                    key: Box::new(CoreType::Text),
                    value: Box::new(CoreType::UInt { bits: 128 }),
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
            sends: Vec::new(),
        };
        let name = if graph_name.trim().is_empty() {
            "Contract".to_string()
        } else {
            graph_name.to_string()
        };
        let contract = CoreContract {
            schema: CORE_IR_SCHEMA.to_string(),
            name,
            assets: Vec::new(),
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
    match value {
        serde_json::Value::Number(number) => {
            if let Some(value) = number.as_u64() {
                return Ok(Operand::Lit(Literal::UInt(value as u128)));
            }
            if let Some(value) = number.as_i64() {
                if value < 0 {
                    return Err(GraphLoweringError::new(format!(
                        "{context}: negative integer {value} is not supported (CoreIR v1 graph lowering uses u128 values)"
                    )));
                }
                return Ok(Operand::Lit(Literal::UInt(value as u128)));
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
