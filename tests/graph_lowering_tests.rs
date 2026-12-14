//! Graph → CoreIR lowering tests.
//!
//! The lowerable fixtures are run through both `GraphExecutor` (the legacy
//! graph interpreter) and the Rust CoreIR reference interpreter over the
//! lowered contract; final storage, the final value and success must agree.
//! Lowered contracts are also checked by the Lean per-build checker when
//! `core_cli` is available. Fixtures CoreIR v1 cannot express yet must be
//! refused with a clear reason naming the node and the limitation.

use canvas_contracts::compiler::graph_ir::GraphIR;
use canvas_contracts::compiler::GraphExecutor;
use canvas_contracts::core::graph_lowering::{
    lower_graph, LoweredGraph, HANDLER_NAME, RESULT_EVENT, STORAGE_MAP,
};
use canvas_contracts::core::lean_checker::run_lean_checker;
use canvas_contracts::core::{
    BinaryOp, Caller, CallerSpec, CoreType, Effect, ExprKind, Interpreter, Literal, Operand, Stmt,
    Value, ValueId,
};
use canvas_contracts::nodes::{builtin_node_definitions, NodeRegistry};
use canvas_contracts::types::{
    Connection, ExecutionContext, ExecutionTrace, Port, Position, ValueType, VisualGraph,
    VisualNode,
};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;
use uuid::Uuid;

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn load_fixture(name: &str) -> VisualGraph {
    let path = manifest_dir()
        .join("tests/fixtures")
        .join(format!("{name}.json"));
    let data = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {}", path.display(), e));
    serde_json::from_str(&data)
        .unwrap_or_else(|e| panic!("failed to parse {}: {}", path.display(), e))
}

fn simulate_graph(graph: &VisualGraph) -> (ExecutionTrace, ExecutionContext) {
    let mut registry = NodeRegistry::new();
    for definition in builtin_node_definitions() {
        registry.register_node(definition);
    }
    let executor = GraphExecutor::new(registry);
    executor
        .execute(graph, ExecutionContext::new(1_000_000))
        .expect("GraphExecutor execution")
}

fn lean_cli() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("CANVAS_LEAN_CORE_CLI") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    let exe_name = if cfg!(windows) {
        "core_cli.exe"
    } else {
        "core_cli"
    };
    let built = manifest_dir().join("lean/.lake/build/bin").join(exe_name);
    if built.is_file() {
        return Some(built);
    }
    let lake = std::env::var("LAKE_BIN").unwrap_or_else(|_| "lake".to_string());
    let status = Command::new(&lake)
        .args(["build", "core_cli"])
        .current_dir(manifest_dir().join("lean"))
        .status()
        .ok()?;
    if status.success() && built.is_file() {
        Some(built)
    } else {
        None
    }
}

fn assert_lean_accepts(name: &str, lowered: &LoweredGraph) {
    let Some(cli) = lean_cli() else {
        if std::env::var("CANVAS_REQUIRE_LEAN").as_deref() == Ok("1") {
            panic!("CANVAS_REQUIRE_LEAN=1 but the Lean core_cli runner is not available");
        }
        eprintln!("skipping Lean checker for {name}");
        return;
    };
    let bytes = lowered.contract.canonical_bytes().unwrap();
    let run = run_lean_checker(&cli, &bytes).unwrap();
    assert!(
        run.report.accepted(),
        "Lean checker refused lowered {name}: {:?}",
        run.report
    );
    eprintln!(
        "graph->core->Lean checker accepted {name} ({} canonical CBOR bytes)",
        bytes.len()
    );
}

fn value_to_json(value: &Value) -> serde_json::Value {
    match value {
        Value::Unit => serde_json::Value::Null,
        Value::Bool(flag) => serde_json::json!(flag),
        Value::UInt(number) => {
            serde_json::json!(u64::try_from(*number).expect("graph values fit in u64"))
        }
        Value::Int(number) => serde_json::json!(number),
        Value::Text(text) => serde_json::json!(text),
        Value::Bytes(bytes) => serde_json::json!(bytes),
    }
}

/// The value `GraphExecutor` produced last, matching legacy WASM `main`
/// returning the last value-producing node.
fn trace_last_value(trace: &ExecutionTrace) -> Option<serde_json::Value> {
    trace.steps.iter().rev().find_map(|step| {
        step.outputs
            .get("result")
            .or_else(|| step.outputs.get("value"))
            .cloned()
    })
}

fn assert_lowering_fidelity(name: &str, graph: &VisualGraph) {
    let (trace, context) = simulate_graph(graph);
    assert!(
        trace.success,
        "GraphExecutor failed for {name}: {:?}",
        trace.error
    );

    let lowered = lower_graph(graph).unwrap_or_else(|e| panic!("lowering {name}: {e}"));
    let mut interpreter = Interpreter::new(lowered.contract.clone());
    let outcome = interpreter
        .call(&lowered.handler_name, &[], &Caller::anyone())
        .unwrap_or_else(|e| panic!("lowered {name} aborted: {e}"));

    // 1. Final value: GraphResult event vs the last value-producing trace step.
    let expected_value = trace_last_value(&trace);
    let result_event = outcome.events.iter().find(|e| e.event == RESULT_EVENT);
    match (&expected_value, result_event) {
        (Some(expected), Some(event)) => {
            assert_eq!(event.data.len(), 1, "{name}: GraphResult arity");
            assert_eq!(
                &value_to_json(&event.data[0]),
                expected,
                "{name}: final value"
            );
        }
        (None, None) => {}
        (expected, event) => panic!(
            "{name}: final value mismatch: GraphExecutor {expected:?}, CoreIR event {event:?}"
        ),
    }

    // 2. Final storage: GraphExecutor key->value map vs CoreIR `storage` map
    //    with text keys encoded as 0x02 || UTF-8 and typed values.
    let mut expected_storage: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    for (key, value) in &context.storage {
        let normalized = match value {
            serde_json::Value::Number(number) => {
                let amount = number.as_u64().unwrap_or_else(|| {
                    panic!("{name}: negative GraphExecutor storage value for `{key}`")
                });
                serde_json::json!(amount)
            }
            other => other.clone(),
        };
        expected_storage.insert(key.clone(), normalized);
    }
    let mut actual_storage: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    if let Some(entries) = interpreter.storage().get(STORAGE_MAP) {
        for (key_bytes, value) in entries {
            assert_eq!(key_bytes.first(), Some(&0x02), "{name}: text key tag");
            let key = String::from_utf8(key_bytes[1..].to_vec()).expect("text key");
            actual_storage.insert(key, value_to_json(value));
        }
    }
    assert_eq!(actual_storage, expected_storage, "{name}: final storage");

    // 3. The lowered contract is accepted by the Lean per-build checker.
    assert_lean_accepts(name, &lowered);

    eprintln!(
        "graph '{name}': GraphExecutor and CoreIR interpreter agree (value {expected_value:?}, storage {actual_storage:?}, {} statements, {} note(s))",
        lowered.contract.handlers[0].body.len(),
        lowered.notes.len()
    );
}

#[test]
fn simple_arithmetic_lowering_matches_graph_executor() {
    assert_lowering_fidelity("simple_arithmetic", &load_fixture("simple_arithmetic"));
}

#[test]
fn multi_arithmetic_lowering_matches_graph_executor() {
    assert_lowering_fidelity("multi_arithmetic", &load_fixture("multi_arithmetic"));
}

#[test]
fn storage_rw_lowering_matches_graph_executor() {
    assert_lowering_fidelity("storage_rw", &load_fixture("storage_rw"));
}

#[test]
fn branching_fixtures_lower_with_string_storage_and_match_graph_executor() {
    for (fixture, expected) in [
        ("branching_true", "true_path"),
        ("branching_false", "false_path"),
    ] {
        let graph = load_fixture(fixture);
        assert_lowering_fidelity(fixture, &graph);
        let lowered = lower_graph(&graph).unwrap();
        let field = &lowered.contract.storage[0];
        assert_eq!(field.name, STORAGE_MAP);
        assert_eq!(
            field.ty,
            CoreType::Map {
                key: Box::new(CoreType::Text),
                value: Box::new(CoreType::Text),
                max_entries: None,
            },
            "{fixture}: storage map value type"
        );
        let handler = &lowered.contract.handlers[0];
        assert_eq!(
            handler.body,
            vec![Stmt::PutStorage {
                map: STORAGE_MAP.to_string(),
                key: Operand::Lit(Literal::Text("branch_result".to_string())),
                value: Operand::Lit(Literal::Text(expected.to_string())),
            }],
            "{fixture}: body"
        );
        assert!(lowered
            .notes
            .iter()
            .any(|note| note.contains("holds text values") && note.contains("overwrites")));
        assert!(lowered
            .notes
            .iter()
            .any(|note| note.contains("by anyone") && note.contains("access-control")));
        let mut interpreter = Interpreter::new(lowered.contract.clone());
        interpreter
            .call(&lowered.handler_name, &[], &Caller::anyone())
            .unwrap();
        assert_eq!(
            interpreter
                .storage_value(STORAGE_MAP, &Value::Text("branch_result".to_string()))
                .unwrap(),
            Value::Text(expected.to_string())
        );
    }
}

#[test]
fn lowered_simple_arithmetic_has_expected_coreir_shape() {
    let graph = load_fixture("simple_arithmetic");
    let lowered = lower_graph(&graph).unwrap();
    assert_eq!(lowered.handler_name, HANDLER_NAME);
    assert_eq!(lowered.contract.name, "Simple Arithmetic");
    assert_eq!(lowered.contract.schema, "canvas.core.v1");
    assert!(lowered.contract.storage.is_empty());
    assert_eq!(lowered.contract.handlers.len(), 1);
    let handler = &lowered.contract.handlers[0];
    assert_eq!(handler.name, "main");
    assert_eq!(handler.by, CallerSpec::Anyone);
    assert!(handler.params.is_empty());
    assert_eq!(handler.uses, vec![Effect::Emit(RESULT_EVENT.to_string())]);
    assert_eq!(
        handler.body,
        vec![
            Stmt::Bind {
                result: ValueId(0),
                linear: false,
                expr: ExprKind::CheckedBinOp {
                    op: BinaryOp::Add,
                    left: Operand::Lit(Literal::UInt(10)),
                    right: Operand::Lit(Literal::UInt(20)),
                },
            },
            Stmt::Emit {
                event: RESULT_EVENT.to_string(),
                data: vec![Operand::Var(ValueId(0))],
            },
        ]
    );
    assert!(lowered
        .notes
        .iter()
        .any(|note| note.contains("checked u128 arithmetic")));
    assert!(lowered
        .notes
        .iter()
        .any(|note| note.contains("GraphResult")));
}

#[test]
fn lowered_storage_rw_notes_the_missing_access_control_guard() {
    let graph = load_fixture("storage_rw");
    let lowered = lower_graph(&graph).unwrap();
    assert!(lowered
        .notes
        .iter()
        .any(|note| note.contains("by anyone") && note.contains("access-control")));
    let handler = &lowered.contract.handlers[0];
    assert_eq!(handler.uses[0], Effect::Write(STORAGE_MAP.to_string()));
    assert_eq!(handler.uses[1], Effect::Read(STORAGE_MAP.to_string()));
    assert_eq!(handler.uses[2], Effect::Emit(RESULT_EVENT.to_string()));
    assert_eq!(lowered.contract.storage.len(), 1);
    assert_eq!(lowered.contract.storage[0].name, STORAGE_MAP);
    assert_eq!(
        lowered.contract.storage[0].ty,
        CoreType::Map {
            key: Box::new(CoreType::Text),
            value: Box::new(CoreType::UInt { bits: 128 }),
            max_entries: None,
        }
    );
}

fn lowering_error(graph: &VisualGraph) -> String {
    lower_graph(graph)
        .expect_err("graph should not be lowerable")
        .message
}

#[test]
fn fixtures_coreir_v1_cannot_express_are_refused_with_reasons() {
    let dormancy = lowering_error(&load_fixture("dormancy_oracle"));
    assert!(
        dormancy.contains("cannot represent yet")
            && dormancy.contains("DecodeProof")
            && dormancy.contains("VerifySignature"),
        "{dormancy}"
    );
}

// ---------------------------------------------------------------------------
// Synthetic graphs for edge cases
// ---------------------------------------------------------------------------

fn flow_node(id: Uuid, node_type: &str) -> VisualNode {
    VisualNode::new(id, node_type, Position::new(0.0, 0.0))
        .with_inputs(vec![
            Port::new("flow_in", "Flow In", ValueType::Flow).required()
        ])
        .with_outputs(vec![Port::new("flow_out", "Flow Out", ValueType::Flow)])
}

fn connect(
    graph: &mut VisualGraph,
    source: Uuid,
    source_port: &str,
    target: Uuid,
    target_port: &str,
) {
    graph.add_connection(Connection::new(
        Uuid::new_v4(),
        source,
        source_port,
        target,
        target_port,
    ));
}

fn constant_if_graph(condition: bool) -> VisualGraph {
    let mut graph = VisualGraph::new("Constant Branch");
    let start = Uuid::new_v4();
    let branch = Uuid::new_v4();
    let write_x = Uuid::new_v4();
    let write_y = Uuid::new_v4();
    let end = Uuid::new_v4();

    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    graph.add_node(
        VisualNode::new(branch, "If", Position::new(0.0, 0.0))
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("condition", "Condition", ValueType::Boolean),
            ])
            .with_outputs(vec![
                Port::new("true_flow", "True Flow", ValueType::Flow),
                Port::new("false_flow", "False Flow", ValueType::Flow),
            ])
            .with_property("condition", serde_json::json!(condition)),
    );
    graph.add_node(
        flow_node(write_x, "WriteStorage")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
                Port::new("value", "Value", ValueType::Any).required(),
            ])
            .with_property("key", serde_json::json!("x"))
            .with_property("value", serde_json::json!(7)),
    );
    graph.add_node(
        flow_node(write_y, "WriteStorage")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
                Port::new("value", "Value", ValueType::Any).required(),
            ])
            .with_property("key", serde_json::json!("y"))
            .with_property("value", serde_json::json!(8)),
    );
    graph.add_node(
        VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );

    connect(&mut graph, start, "flow_out", branch, "flow_in");
    connect(&mut graph, branch, "true_flow", write_x, "flow_in");
    connect(&mut graph, branch, "false_flow", write_y, "flow_in");
    connect(&mut graph, write_x, "flow_out", end, "flow_in");
    connect(&mut graph, write_y, "flow_out", end, "flow_in");
    graph
}

#[test]
fn constant_if_branches_lower_faithfully_and_inactive_branch_is_skipped() {
    let true_graph = constant_if_graph(true);
    assert_lowering_fidelity("constant_if_true", &true_graph);
    let lowered = lower_graph(&true_graph).unwrap();
    let handler = &lowered.contract.handlers[0];
    assert_eq!(handler.body.len(), 1, "only the active branch is lowered");
    assert!(matches!(
        &handler.body[0],
        Stmt::PutStorage { key: Operand::Lit(Literal::Text(key)), .. } if key == "x"
    ));
    assert!(lowered
        .notes
        .iter()
        .any(|note| note.contains("constant true")));

    let false_graph = constant_if_graph(false);
    assert_lowering_fidelity("constant_if_false", &false_graph);
    let lowered = lower_graph(&false_graph).unwrap();
    let handler = &lowered.contract.handlers[0];
    assert_eq!(handler.body.len(), 1);
    assert!(matches!(
        &handler.body[0],
        Stmt::PutStorage { key: Operand::Lit(Literal::Text(key)), .. } if key == "y"
    ));
}

#[test]
fn dynamic_if_condition_is_refused() {
    let mut graph = VisualGraph::new("Dynamic Branch");
    let start = Uuid::new_v4();
    let add = Uuid::new_v4();
    let branch = Uuid::new_v4();
    let end = Uuid::new_v4();
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    graph.add_node(
        flow_node(add, "Add")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("a", "A", ValueType::Integer),
                Port::new("b", "B", ValueType::Integer),
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("result", "Result", ValueType::Integer),
            ])
            .with_property("a", serde_json::json!(1))
            .with_property("b", serde_json::json!(2)),
    );
    graph.add_node(
        VisualNode::new(branch, "If", Position::new(0.0, 0.0))
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow),
                Port::new("condition", "Condition", ValueType::Boolean),
            ])
            .with_outputs(vec![
                Port::new("true_flow", "True Flow", ValueType::Flow),
                Port::new("false_flow", "False Flow", ValueType::Flow),
            ]),
    );
    graph.add_node(
        VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )]),
    );
    connect(&mut graph, start, "flow_out", add, "flow_in");
    connect(&mut graph, add, "flow_out", branch, "flow_in");
    connect(&mut graph, add, "result", branch, "condition");
    connect(&mut graph, branch, "true_flow", end, "flow_in");

    let error = lowering_error(&graph);
    assert!(
        error.contains("If expects a boolean condition") && error.contains("u128"),
        "{error}"
    );
}

fn dynamic_if_graph(flag: bool) -> VisualGraph {
    let mut graph = VisualGraph::new("Dynamic Branch");
    let start = Uuid::new_v4();
    let write_flag = Uuid::new_v4();
    let read_flag = Uuid::new_v4();
    let branch = Uuid::new_v4();
    let true_write = Uuid::new_v4();
    let false_write = Uuid::new_v4();
    let end = Uuid::new_v4();
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    let write_node = |id: Uuid, key: &str, value: serde_json::Value| {
        flow_node(id, "WriteStorage")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
                Port::new("value", "Value", ValueType::Any).required(),
            ])
            .with_property("key", serde_json::json!(key))
            .with_property("value", value)
    };
    graph.add_node(write_node(write_flag, "flag", serde_json::json!(flag)));
    graph.add_node(
        flow_node(read_flag, "ReadStorage")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("value", "Value", ValueType::Any),
            ])
            .with_property("key", serde_json::json!("flag")),
    );
    graph.add_node(
        VisualNode::new(branch, "If", Position::new(0.0, 0.0))
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow),
                Port::new("condition", "Condition", ValueType::Boolean),
            ])
            .with_outputs(vec![
                Port::new("true_flow", "True Flow", ValueType::Flow),
                Port::new("false_flow", "False Flow", ValueType::Flow),
            ]),
    );
    graph.add_node(write_node(true_write, "ticket", serde_json::json!(true)));
    graph.add_node(write_node(false_write, "ticket", serde_json::json!(false)));
    graph.add_node(
        VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );
    connect(&mut graph, start, "flow_out", write_flag, "flow_in");
    connect(&mut graph, write_flag, "flow_out", read_flag, "flow_in");
    connect(&mut graph, read_flag, "flow_out", branch, "flow_in");
    connect(&mut graph, read_flag, "value", branch, "condition");
    connect(&mut graph, branch, "true_flow", true_write, "flow_in");
    connect(&mut graph, branch, "false_flow", false_write, "flow_in");
    connect(&mut graph, true_write, "flow_out", end, "flow_in");
    connect(&mut graph, false_write, "flow_out", end, "flow_in");
    graph
}

#[test]
fn dynamic_if_on_boolean_storage_condition_lowers_and_matches_graph_executor() {
    for flag in [true, false] {
        let graph = dynamic_if_graph(flag);
        let name = if flag {
            "dynamic_if_true"
        } else {
            "dynamic_if_false"
        };
        assert_lowering_fidelity(name, &graph);
        let lowered = lower_graph(&graph).unwrap();
        assert_eq!(
            lowered.contract.storage[0].ty,
            CoreType::Map {
                key: Box::new(CoreType::Text),
                value: Box::new(CoreType::Bool),
                max_entries: None,
            }
        );
        let handler = &lowered.contract.handlers[0];
        let if_stmt = handler
            .body
            .iter()
            .find(|stmt| matches!(stmt, Stmt::If { .. }))
            .unwrap_or_else(|| panic!("{name}: expected runtime If in body"));
        match if_stmt {
            Stmt::If {
                then_body,
                else_body,
                ..
            } => {
                assert_eq!(then_body.len(), 1);
                assert_eq!(else_body.len(), 1);
                assert!(matches!(
                    &then_body[0],
                    Stmt::PutStorage { key, value, .. }
                        if *key == Operand::Lit(Literal::Text("ticket".to_string()))
                            && *value == Operand::Lit(Literal::Bool(true))
                ));
                assert!(matches!(
                    &else_body[0],
                    Stmt::PutStorage { key, value, .. }
                        if *key == Operand::Lit(Literal::Text("ticket".to_string()))
                            && *value == Operand::Lit(Literal::Bool(false))
                ));
            }
            _ => unreachable!(),
        }
        assert!(lowered
            .notes
            .iter()
            .any(|note| note.contains("run-time conditional") && note.contains("both branches")));
        let mut interpreter = Interpreter::new(lowered.contract.clone());
        let outcome = interpreter
            .call(&lowered.handler_name, &[], &Caller::anyone())
            .unwrap();
        assert_eq!(outcome.events[0].data, vec![Value::Bool(flag)]);
        assert_eq!(
            interpreter
                .storage_value(STORAGE_MAP, &Value::Text("flag".to_string()))
                .unwrap(),
            Value::Bool(flag)
        );
        assert_eq!(
            interpreter
                .storage_value(STORAGE_MAP, &Value::Text("ticket".to_string()))
                .unwrap(),
            Value::Bool(flag)
        );

        // CCL migration prints the runtime branch and round-trips it.
        let migrated = canvas_contracts::ccl::graph_to_ccl(&graph).unwrap();
        assert!(migrated.text.contains("if v0 {"), "{}", migrated.text);
        assert!(migrated.text.contains("} else {"), "{}", migrated.text);
        let tree = canvas_contracts::ccl::parse_contract(&migrated.text).unwrap();
        assert_eq!(tree.canonical_text(), migrated.text);
        assert_eq!(tree.to_core().unwrap(), migrated.contract);
        assert_eq!(
            migrated.contract.handlers[0].body,
            lowered.contract.handlers[0].body
        );
    }
}

fn single_write_graph(key: &str, value: serde_json::Value) -> VisualGraph {
    let mut graph = VisualGraph::new("Single Write");
    let start = Uuid::new_v4();
    let write = Uuid::new_v4();
    let end = Uuid::new_v4();
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    graph.add_node(
        flow_node(write, "WriteStorage")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
                Port::new("value", "Value", ValueType::Any).required(),
            ])
            .with_property("key", serde_json::json!(key))
            .with_property("value", value),
    );
    graph.add_node(
        VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );
    connect(&mut graph, start, "flow_out", write, "flow_in");
    connect(&mut graph, write, "flow_out", end, "flow_in");
    graph
}

#[test]
fn scalar_storage_values_lower_and_overwrite() {
    for (name, value, expected_type, expected_value) in [
        (
            "bool",
            serde_json::json!(true),
            CoreType::Bool,
            Value::Bool(true),
        ),
        (
            "string",
            serde_json::json!("hello"),
            CoreType::Text,
            Value::Text("hello".to_string()),
        ),
    ] {
        let graph = single_write_graph(name, value);
        assert_lowering_fidelity(name, &graph);
        let lowered = lower_graph(&graph).unwrap();
        let field = &lowered.contract.storage[0];
        assert_eq!(
            field.ty,
            CoreType::Map {
                key: Box::new(CoreType::Text),
                value: Box::new(expected_type),
                max_entries: None,
            }
        );
        let mut interpreter = Interpreter::new(lowered.contract.clone());
        interpreter
            .call(&lowered.handler_name, &[], &Caller::anyone())
            .unwrap();
        assert_eq!(
            interpreter
                .storage_value(STORAGE_MAP, &Value::Text(name.to_string()))
                .unwrap(),
            expected_value
        );
    }

    // Null, arrays and objects are still refused with their JSON kind.
    for (value, kind) in [
        (serde_json::Value::Null, "null"),
        (serde_json::json!([1, 2]), "an array"),
        (serde_json::json!({"a": 1}), "an object"),
    ] {
        let error = lowering_error(&single_write_graph("bad", value));
        assert!(
            error.contains("bad") && error.contains(kind) && error.contains("text or bool"),
            "{error}"
        );
    }
}

#[test]
fn mixed_storage_value_types_are_refused() {
    let mut graph = single_write_graph("name", serde_json::json!("hello"));
    let first_write = graph.nodes[1].id;
    let end = graph.nodes[2].id;
    let second_write = Uuid::new_v4();
    graph.add_node(
        flow_node(second_write, "WriteStorage")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
                Port::new("value", "Value", ValueType::Any).required(),
            ])
            .with_property("key", serde_json::json!("count"))
            .with_property("value", serde_json::json!(7)),
    );
    graph
        .connections
        .retain(|conn| conn.source_node != first_write || conn.target_node != end);
    connect(&mut graph, first_write, "flow_out", second_write, "flow_in");
    connect(&mut graph, second_write, "flow_out", end, "flow_in");
    let error = lowering_error(&graph);
    assert!(
        error.contains("count")
            && error.contains("writes a u128 value")
            && error.contains("already holds text values")
            && error.contains("mixed-type storage"),
        "{error}"
    );
}

#[test]
fn repeated_scalar_storage_write_overwrites_in_both_engines() {
    let mut graph = single_write_graph("label", serde_json::json!("first"));
    let first_write = graph.nodes[1].id;
    let end = graph.nodes[2].id;
    let second_write = Uuid::new_v4();
    graph.add_node(
        flow_node(second_write, "WriteStorage")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
                Port::new("value", "Value", ValueType::Any).required(),
            ])
            .with_property("key", serde_json::json!("label"))
            .with_property("value", serde_json::json!("second")),
    );
    graph
        .connections
        .retain(|conn| conn.source_node != first_write || conn.target_node != end);
    connect(&mut graph, first_write, "flow_out", second_write, "flow_in");
    connect(&mut graph, second_write, "flow_out", end, "flow_in");
    assert_lowering_fidelity("repeated_text_write", &graph);
    let lowered = lower_graph(&graph).unwrap();
    let handler_name = lowered.handler_name;
    let mut interpreter = Interpreter::new(lowered.contract);
    interpreter
        .call(&handler_name, &[], &Caller::anyone())
        .unwrap();
    assert_eq!(
        interpreter
            .storage_value(STORAGE_MAP, &Value::Text("label".to_string()))
            .unwrap(),
        Value::Text("second".to_string())
    );
}

#[test]
fn negative_integer_arithmetic_inputs_are_refused() {
    let mut graph = VisualGraph::new("Negative");
    let start = Uuid::new_v4();
    let add = Uuid::new_v4();
    let end = Uuid::new_v4();
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    graph.add_node(
        flow_node(add, "Add")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("a", "A", ValueType::Integer),
                Port::new("b", "B", ValueType::Integer),
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("result", "Result", ValueType::Integer),
            ])
            .with_property("a", serde_json::json!(-1))
            .with_property("b", serde_json::json!(2)),
    );
    graph.add_node(
        VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );
    connect(&mut graph, start, "flow_out", add, "flow_in");
    connect(&mut graph, add, "flow_out", end, "flow_in");
    let error = lowering_error(&graph);
    assert!(error.contains("negative integer -1"), "{error}");
}

#[test]
fn repeated_write_to_one_key_is_refused() {
    let mut graph = single_write_graph("x", serde_json::json!(1));
    let start = graph.nodes[0].id;
    let first_write = graph.nodes[1].id;
    let end = graph.nodes[2].id;
    let second_write = Uuid::new_v4();
    graph.add_node(
        flow_node(second_write, "WriteStorage")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
                Port::new("value", "Value", ValueType::Any).required(),
            ])
            .with_property("key", serde_json::json!("x"))
            .with_property("value", serde_json::json!(2)),
    );
    // Re-route first_write -> second_write -> end.
    graph
        .connections
        .retain(|conn| conn.source_node != first_write || conn.target_node != end);
    connect(&mut graph, first_write, "flow_out", second_write, "flow_in");
    connect(&mut graph, second_write, "flow_out", end, "flow_in");
    let _ = start;
    let error = lowering_error(&graph);
    assert!(
        error.contains("writes key `x` more than once") && error.contains("accumulates"),
        "{error}"
    );
}

#[test]
fn read_before_write_is_refused() {
    let mut graph = VisualGraph::new("Read First");
    let start = Uuid::new_v4();
    let read = Uuid::new_v4();
    let end = Uuid::new_v4();
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    graph.add_node(
        flow_node(read, "ReadStorage")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("value", "Value", ValueType::Any),
            ])
            .with_property("key", serde_json::json!("missing")),
    );
    graph.add_node(
        VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );
    connect(&mut graph, start, "flow_out", read, "flow_in");
    connect(&mut graph, read, "flow_out", end, "flow_in");
    let error = lowering_error(&graph);
    assert!(
        error.contains("reads key `missing` before any WriteStorage"),
        "{error}"
    );
}

#[test]
fn read_value_connected_to_arithmetic_flows_through_lowering() {
    // Start -> WriteStorage(answer=42) -> ReadStorage(answer) -> Add(read, 8) -> End
    let mut graph = single_write_graph("answer", serde_json::json!(42));
    let start = graph.nodes[0].id;
    let write = graph.nodes[1].id;
    let read = Uuid::new_v4();
    let add = Uuid::new_v4();
    let end = graph.nodes[2].id;

    graph.add_node(
        flow_node(read, "ReadStorage")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("value", "Value", ValueType::Any),
            ])
            .with_property("key", serde_json::json!("answer")),
    );
    graph.add_node(
        flow_node(add, "Add")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("a", "A", ValueType::Integer),
                Port::new("b", "B", ValueType::Integer),
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("result", "Result", ValueType::Integer),
            ])
            .with_property("b", serde_json::json!(8)),
    );
    graph
        .connections
        .retain(|conn| conn.source_node != write || conn.target_node != end);
    connect(&mut graph, write, "flow_out", read, "flow_in");
    connect(&mut graph, read, "flow_out", add, "flow_in");
    connect(&mut graph, read, "value", add, "a");
    connect(&mut graph, add, "flow_out", end, "flow_in");
    let _ = start;

    assert_lowering_fidelity("read_write_add", &graph);
    let lowered = lower_graph(&graph).unwrap();
    // 42 + 8 must be the final GraphResult value.
    let mut interpreter = Interpreter::new(lowered.contract.clone());
    let outcome = interpreter
        .call(&lowered.handler_name, &[], &Caller::anyone())
        .unwrap();
    let result_event = outcome
        .events
        .iter()
        .find(|event| event.event == RESULT_EVENT)
        .unwrap();
    assert_eq!(result_event.data[0], Value::UInt(50));
}

#[test]
fn unsupported_node_types_are_listed() {
    let mut graph = VisualGraph::new("Unsupported Nodes");
    let start = Uuid::new_v4();
    let sender = Uuid::new_v4();
    let end = Uuid::new_v4();
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    graph.add_node(flow_node(sender, "GetSender"));
    graph.add_node(
        VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );
    connect(&mut graph, start, "flow_out", sender, "flow_in");
    connect(&mut graph, sender, "flow_out", end, "flow_in");
    let error = lowering_error(&graph);
    assert!(
        error.contains("cannot represent yet") && error.contains("GetSender"),
        "{error}"
    );
}

#[test]
fn empty_start_to_end_graph_lowers_to_a_valid_noop_handler() {
    let mut graph = VisualGraph::new("No-op");
    let start = Uuid::new_v4();
    let end = Uuid::new_v4();
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    graph.add_node(
        VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );
    connect(&mut graph, start, "flow_out", end, "flow_in");

    let lowered = lower_graph(&graph).unwrap();
    assert!(lowered.contract.handlers[0].body.is_empty());
    assert!(lowered.contract.handlers[0].uses.is_empty());
    assert!(lowered.contract.storage.is_empty());
    assert_lowering_fidelity("noop", &graph);

    // GraphIR sanity: the flow connection is present.
    let ir = GraphIR::from_visual_graph(&graph);
    assert_eq!(ir.connections.len(), 1);
}
