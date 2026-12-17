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
    AbortReason, AssetKind, BinaryOp, Caller, CallerSpec, CoreType, Effect, EmittedEvent, ExprKind,
    Interpreter, Literal, Operand, OutgoingMessage, Stmt, Value, ValueId,
};
use canvas_contracts::nodes::{builtin_node_definitions, NodeRegistry};
use canvas_contracts::types::{
    Connection, ExecutionContext, ExecutionTrace, Port, Position, ValueType, VisualGraph,
    VisualNode,
};
use sha2::{Digest, Sha256};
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
fn dormancy_oracle_lowers_faithfully_with_verify_signature_and_dynamic_branch() {
    let graph = load_fixture("dormancy_oracle");
    assert_lowering_fidelity("dormancy_oracle", &graph);
    let lowered = lower_graph(&graph).unwrap();
    let handler = &lowered.contract.handlers[0];
    assert_eq!(handler.uses.len(), 2);
    assert!(handler
        .uses
        .contains(&Effect::Write(STORAGE_MAP.to_string())));
    assert!(handler
        .uses
        .contains(&Effect::Emit(RESULT_EVENT.to_string())));
    assert!(matches!(
        &handler.body[3],
        Stmt::Bind {
            result: ValueId(3),
            linear: false,
            expr: ExprKind::VerifySignature {
                message: Operand::Var(ValueId(1)),
                signature: Operand::Lit(Literal::Bytes(_)),
                public_key: Operand::Lit(Literal::Bytes(_)),
            },
        }
    ));
    assert!(matches!(
        &handler.body[4],
        Stmt::If {
            condition: Operand::Var(ValueId(3)),
            then_body,
            else_body,
        } if then_body.len() == 1
            && matches!(&then_body[0], Stmt::PutStorage { map, key: Operand::Lit(Literal::Text(key_text)), value: Operand::Var(ValueId(2)) } if map == STORAGE_MAP && key_text == "attestations")
            && else_body.is_empty()
    ));
    assert!(matches!(
        &handler.body[5],
        Stmt::Emit { event, data } if event == RESULT_EVENT && data == &vec![Operand::Var(ValueId(3))]
    ));
    assert!(
        lowered
            .notes
            .iter()
            .any(|note| note.contains("VerifySignature")
                && note.contains("ExprKind::VerifySignature"))
    );

    // The fixture's real Ed25519 signature verifies, taking the true branch.
    let mut interpreter = Interpreter::new(lowered.contract.clone());
    let outcome = interpreter
        .call(&lowered.handler_name, &[], &Caller::anyone())
        .unwrap();
    assert_eq!(
        interpreter
            .storage_value(STORAGE_MAP, &Value::Text("attestations".to_string()))
            .unwrap(),
        Value::UInt(800_000)
    );
    assert!(outcome
        .events
        .iter()
        .any(|event| event.event == RESULT_EVENT && event.data == vec![Value::Bool(true)]));

    // A tampered signature yields false and skips the write.
    let mut tampered = lowered.contract.clone();
    if let Stmt::Bind {
        expr:
            ExprKind::VerifySignature {
                signature: Operand::Lit(Literal::Bytes(bytes)),
                ..
            },
        ..
    } = &mut tampered.handlers[0].body[3]
    {
        bytes[0] ^= 0xff;
    }
    let mut interpreter = Interpreter::new(tampered);
    let outcome = interpreter
        .call(&lowered.handler_name, &[], &Caller::anyone())
        .unwrap();
    assert!(interpreter.storage().is_empty());
    assert!(outcome
        .events
        .iter()
        .any(|event| event.event == RESULT_EVENT && event.data == vec![Value::Bool(false)]));
}

// ---------------------------------------------------------------------------
// Synthetic graphs for edge cases
// ---------------------------------------------------------------------------

fn var(id: u32) -> Operand {
    Operand::Var(ValueId(id))
}

fn lit(value: Literal) -> Operand {
    Operand::Lit(value)
}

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

fn dynamic_if_merge_tail_graph(flag: bool) -> VisualGraph {
    let mut graph = VisualGraph::new("Dynamic Branch Merge Tail");
    let start = Uuid::new_v4();
    let write_flag = Uuid::new_v4();
    let read_flag = Uuid::new_v4();
    let branch = Uuid::new_v4();
    let true_write = Uuid::new_v4();
    let false_write = Uuid::new_v4();
    let merged_write = Uuid::new_v4();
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
    graph.add_node(write_node(merged_write, "merged", serde_json::json!(true)));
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
    connect(&mut graph, true_write, "flow_out", merged_write, "flow_in");
    connect(&mut graph, false_write, "flow_out", merged_write, "flow_in");
    connect(&mut graph, merged_write, "flow_out", end, "flow_in");
    graph
}

#[test]
fn dynamic_if_branches_merge_into_a_shared_tail_and_match_graph_executor() {
    for flag in [true, false] {
        let graph = dynamic_if_merge_tail_graph(flag);
        let name = if flag {
            "dynamic_if_merge_true"
        } else {
            "dynamic_if_merge_false"
        };
        assert_lowering_fidelity(name, &graph);
        let lowered = lower_graph(&graph).unwrap();
        let handler = &lowered.contract.handlers[0];
        let body = &handler.body;
        let if_index = body
            .iter()
            .position(|stmt| matches!(stmt, Stmt::If { .. }))
            .unwrap_or_else(|| panic!("{name}: expected runtime If in body"));
        let tail = &body[if_index + 1..];
        assert!(
            tail.iter().any(|stmt| matches!(
                stmt,
                Stmt::PutStorage {
                    key: Operand::Lit(Literal::Text(key)),
                    value: Operand::Lit(Literal::Bool(true)),
                    ..
                } if key == "merged"
            )),
            "{name}: shared tail should write `merged` after the If: {tail:?}"
        );
        assert_eq!(
            tail.iter()
                .filter(|stmt| matches!(stmt, Stmt::PutStorage { key, .. } if *key == Operand::Lit(Literal::Text("merged".to_string()))))
                .count(),
            1,
            "{name}: shared tail runs once"
        );
        let migrated = canvas_contracts::ccl::graph_to_ccl(&graph).unwrap();
        assert!(migrated.text.contains("if v0 {"), "{}", migrated.text);
        assert!(
            migrated.text.contains("storage.put(\"merged\", true)"),
            "{}",
            migrated.text
        );
        assert_eq!(
            canvas_contracts::ccl::parse_contract(&migrated.text)
                .unwrap()
                .to_core()
                .unwrap(),
            migrated.contract
        );
    }
}

#[test]
fn connected_text_write_key_lowers_scalar_storage_and_matches_graph_executor() {
    let mut graph = VisualGraph::new("Connected Write Key");
    let start = Uuid::new_v4();
    let write_slot = Uuid::new_v4();
    let read_slot = Uuid::new_v4();
    let write_dynamic = Uuid::new_v4();
    let read_dynamic = Uuid::new_v4();
    let end = Uuid::new_v4();
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    graph.add_node(
        flow_node(write_slot, "WriteStorage")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
                Port::new("value", "Value", ValueType::Any).required(),
            ])
            .with_property("key", serde_json::json!("slot"))
            .with_property("value", serde_json::json!("dynamic-key")),
    );
    graph.add_node(
        flow_node(read_slot, "ReadStorage")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("value", "Value", ValueType::Any),
            ])
            .with_property("key", serde_json::json!("slot")),
    );
    graph.add_node(
        flow_node(write_dynamic, "WriteStorage")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
                Port::new("value", "Value", ValueType::Any).required(),
            ])
            .with_property("value", serde_json::json!("written")),
    );
    graph.add_node(
        flow_node(read_dynamic, "ReadStorage")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("value", "Value", ValueType::Any),
            ]),
    );
    graph.add_node(
        VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );
    connect(&mut graph, start, "flow_out", write_slot, "flow_in");
    connect(&mut graph, write_slot, "flow_out", read_slot, "flow_in");
    connect(&mut graph, read_slot, "flow_out", write_dynamic, "flow_in");
    connect(&mut graph, read_slot, "value", write_dynamic, "key");
    connect(
        &mut graph,
        write_dynamic,
        "flow_out",
        read_dynamic,
        "flow_in",
    );
    connect(&mut graph, read_slot, "value", read_dynamic, "key");
    connect(&mut graph, read_dynamic, "flow_out", end, "flow_in");

    assert_lowering_fidelity("connected_write_key", &graph);
    let lowered = lower_graph(&graph).unwrap();
    let body = &lowered.contract.handlers[0].body;
    assert!(
        body.iter().any(|stmt| matches!(
            stmt,
            Stmt::PutStorage {
                key: Operand::Var(_),
                value: Operand::Lit(Literal::Text(value)),
                ..
            } if value == "written"
        )),
        "expected a dynamic-key storage put: {body:?}"
    );
    assert!(lowered
        .notes
        .iter()
        .any(|note| note.contains("connected dynamic text key")));
    assert!(
        body.iter().any(|stmt| matches!(
            stmt,
            Stmt::Bind {
                expr: ExprKind::StorageGet {
                    key: Operand::Var(_),
                    ..
                },
                ..
            }
        )),
        "expected a dynamic-key storage get: {body:?}"
    );
    assert!(lowered
        .notes
        .iter()
        .any(|note| note.contains("ReadStorage") && note.contains("same runtime key")));
    let migrated = canvas_contracts::ccl::graph_to_ccl(&graph).unwrap();
    assert!(
        migrated.text.contains("storage.put(v0, \"written\")"),
        "{}",
        migrated.text
    );
    assert!(
        migrated.text.contains("storage.get(v0)"),
        "{}",
        migrated.text
    );
    assert_eq!(
        canvas_contracts::ccl::parse_contract(&migrated.text)
            .unwrap()
            .to_core()
            .unwrap(),
        migrated.contract
    );
}

#[test]
fn connected_write_key_refuses_amount_maps_and_non_text_keys() {
    let build =
        |key_node: &str, key_port: &str, value: serde_json::Value| {
            let mut graph = VisualGraph::new("Dynamic Key Refusal");
            let start = Uuid::new_v4();
            let key_source = Uuid::new_v4();
            let write = Uuid::new_v4();
            let end = Uuid::new_v4();
            graph.add_node(
                VisualNode::new(start, "Start", Position::new(0.0, 0.0))
                    .with_outputs(vec![Port::new("flow_out", "Flow Out", ValueType::Flow)]),
            );
            graph.add_node(flow_node(key_source, key_node).with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new(key_port, "Value", ValueType::String),
            ]));
            graph.add_node(
                flow_node(write, "WriteStorage")
                    .with_inputs(vec![
                        Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                        Port::new("key", "Key", ValueType::String).required(),
                        Port::new("value", "Value", ValueType::Any).required(),
                    ])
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
            connect(&mut graph, start, "flow_out", key_source, "flow_in");
            connect(&mut graph, key_source, "flow_out", write, "flow_in");
            connect(&mut graph, key_source, key_port, write, "key");
            connect(&mut graph, write, "flow_out", end, "flow_in");
            graph
        };

    let error = lowering_error(&build("GetContractId", "contract_id", serde_json::json!(5)));
    assert!(
        error.contains("amount map with a connected dynamic key")
            && error.contains("GraphExecutor overwrites"),
        "{error}"
    );

    let error = lowering_error(&build("GetSender", "sender", serde_json::json!("value")));
    assert!(
        error.contains("dynamic storage keys must be text") && error.contains("address"),
        "{error}"
    );
}

#[test]
fn connected_read_key_requires_the_same_dynamic_key_written_on_an_unconditional_path() {
    let build =
        |with_unrelated_write: bool| {
            let mut graph = VisualGraph::new("Dynamic Read Key Refusal");
            let start = Uuid::new_v4();
            let source = Uuid::new_v4();
            let write = Uuid::new_v4();
            let read = Uuid::new_v4();
            let end = Uuid::new_v4();
            graph.add_node(
                VisualNode::new(start, "Start", Position::new(0.0, 0.0))
                    .with_outputs(vec![Port::new("flow_out", "Flow Out", ValueType::Flow)]),
            );
            graph.add_node(flow_node(source, "GetContractId"));
            if with_unrelated_write {
                graph.add_node(
                    flow_node(write, "WriteStorage")
                        .with_inputs(vec![
                            Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                            Port::new("key", "Key", ValueType::String).required(),
                            Port::new("value", "Value", ValueType::Any).required(),
                        ])
                        .with_property("key", serde_json::json!("slot"))
                        .with_property("value", serde_json::json!("unrelated")),
                );
            }
            graph.add_node(
                flow_node(read, "ReadStorage")
                    .with_inputs(vec![
                        Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                        Port::new("key", "Key", ValueType::String).required(),
                    ])
                    .with_outputs(vec![
                        Port::new("flow_out", "Flow Out", ValueType::Flow),
                        Port::new("value", "Value", ValueType::Any),
                    ]),
            );
            graph.add_node(
                VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
                    "flow_in",
                    "Flow In",
                    ValueType::Flow,
                )
                .required()]),
            );
            connect(&mut graph, start, "flow_out", source, "flow_in");
            if with_unrelated_write {
                connect(&mut graph, source, "flow_out", write, "flow_in");
                connect(&mut graph, write, "flow_out", read, "flow_in");
            } else {
                connect(&mut graph, source, "flow_out", read, "flow_in");
            }
            connect(&mut graph, source, "contract_id", read, "key");
            connect(&mut graph, read, "flow_out", end, "flow_in");
            graph
        };

    for with_unrelated_write in [false, true] {
        let error = lowering_error(&build(with_unrelated_write));
        assert!(
            error.contains("ReadStorage requires a constant key")
                && error.contains("same runtime text key")
                && error.contains("GraphExecutor reads null"),
            "{error}"
        );
    }
}

fn dynamic_if_branch_values_graph(
    flag: bool,
    shared_read_key: &str,
    else_write_key: &str,
    shared_write_value: Option<serde_json::Value>,
) -> VisualGraph {
    let mut graph = VisualGraph::new("Dynamic Branch Values");
    let start = Uuid::new_v4();
    let write_seed = Uuid::new_v4();
    let condition = Uuid::new_v4();
    let branch = Uuid::new_v4();
    let then_add = Uuid::new_v4();
    let then_read = Uuid::new_v4();
    let then_write = Uuid::new_v4();
    let else_read = Uuid::new_v4();
    let else_write = Uuid::new_v4();
    let shared_read = Uuid::new_v4();
    let end = Uuid::new_v4();
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    let write_node = |id: Uuid, key: &str, value: Option<serde_json::Value>| {
        let node = flow_node(id, "WriteStorage").with_inputs(vec![
            Port::new("flow_in", "Flow In", ValueType::Flow).required(),
            Port::new("key", "Key", ValueType::String).required(),
            Port::new("value", "Value", ValueType::Any).required(),
        ]);
        let node = node.with_property("key", serde_json::json!(key));
        match value {
            Some(value) => node.with_property("value", value),
            None => node,
        }
    };
    let read_node = |id: Uuid, key: &str| {
        flow_node(id, "ReadStorage")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("value", "Value", ValueType::Any),
            ])
            .with_property("key", serde_json::json!(key))
    };
    graph.add_node(write_node(write_seed, "seed", Some(serde_json::json!(5))));
    graph.add_node(
        VisualNode::new(condition, "Not", Position::new(0.0, 0.0))
            .with_inputs(vec![
                Port::new("input", "Input", ValueType::Boolean).required()
            ])
            .with_outputs(vec![Port::new("result", "Result", ValueType::Boolean)])
            .with_property("input", serde_json::json!(!flag)),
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
        flow_node(then_add, "Add")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow),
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
    graph.add_node(read_node(then_read, "seed"));
    graph.add_node(write_node(then_write, "a", None));
    graph.add_node(read_node(else_read, "seed"));
    graph.add_node(write_node(else_write, else_write_key, None));
    if let Some(value) = shared_write_value {
        graph.add_node(write_node(shared_read, shared_read_key, Some(value)));
    } else {
        graph.add_node(read_node(shared_read, shared_read_key));
    }
    graph.add_node(
        VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );
    connect(&mut graph, start, "flow_out", write_seed, "flow_in");
    connect(&mut graph, write_seed, "flow_out", branch, "flow_in");
    connect(&mut graph, condition, "result", branch, "condition");
    connect(&mut graph, branch, "true_flow", then_add, "flow_in");
    connect(&mut graph, then_add, "flow_out", then_read, "flow_in");
    connect(&mut graph, then_read, "flow_out", then_write, "flow_in");
    connect(&mut graph, then_read, "value", then_write, "value");
    connect(&mut graph, branch, "false_flow", else_read, "flow_in");
    connect(&mut graph, else_read, "flow_out", else_write, "flow_in");
    connect(&mut graph, else_read, "value", else_write, "value");
    connect(&mut graph, then_write, "flow_out", shared_read, "flow_in");
    connect(&mut graph, else_write, "flow_out", shared_read, "flow_in");
    connect(&mut graph, shared_read, "flow_out", end, "flow_in");
    graph
}

#[test]
fn dynamic_if_branch_local_value_nodes_lower_when_shared_tail_produces_result() {
    for flag in [true, false] {
        let graph = dynamic_if_branch_values_graph(flag, "seed", "b", None);
        let name = if flag {
            "dynamic_branch_values_true"
        } else {
            "dynamic_branch_values_false"
        };
        assert_lowering_fidelity(name, &graph);
        let lowered = lower_graph(&graph).unwrap();
        let handler = &lowered.contract.handlers[0];
        let if_stmt = handler
            .body
            .iter()
            .find_map(|stmt| match stmt {
                Stmt::If {
                    then_body,
                    else_body,
                    ..
                } => Some((then_body, else_body)),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{name}: expected runtime If"));
        assert!(
            if_stmt
                .0
                .iter()
                .any(|stmt| matches!(stmt, Stmt::Bind { .. })),
            "{name}: then branch should contain branch-local value binds: {:?}",
            if_stmt.0
        );
        assert!(
            if_stmt
                .1
                .iter()
                .any(|stmt| matches!(stmt, Stmt::Bind { .. })),
            "{name}: else branch should contain branch-local value binds: {:?}",
            if_stmt.1
        );
        let migrated = canvas_contracts::ccl::graph_to_ccl(&graph).unwrap();
        let tree = canvas_contracts::ccl::parse_contract(&migrated.text).unwrap();
        assert_eq!(tree.canonical_text(), migrated.text);
        assert_eq!(tree.to_core().unwrap(), migrated.contract);
    }
}

#[test]
fn shared_branch_writes_become_definite_only_when_both_arms_write_the_key() {
    for flag in [true, false] {
        let graph = dynamic_if_branch_values_graph(flag, "a", "a", None);
        let name = if flag {
            "dynamic_branch_shared_write_true"
        } else {
            "dynamic_branch_shared_write_false"
        };
        assert_lowering_fidelity(name, &graph);
        let lowered = lower_graph(&graph).unwrap();
        let handler = &lowered.contract.handlers[0];
        let if_stmt = handler
            .body
            .iter()
            .find_map(|stmt| match stmt {
                Stmt::If {
                    then_body,
                    else_body,
                    ..
                } => Some((then_body, else_body)),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{name}: expected runtime If"));
        for (branch, body) in [("then", if_stmt.0), ("else", if_stmt.1)] {
            assert!(
                body.iter().any(|stmt| matches!(
                    stmt,
                    Stmt::PutStorage {
                        key: Operand::Lit(Literal::Text(key)),
                        ..
                    } if key == "a"
                )),
                "{name}: {branch} branch should write key `a`: {body:?}"
            );
        }
        assert!(
            handler.body.iter().any(|stmt| matches!(
                stmt,
                Stmt::Bind {
                    expr: ExprKind::StorageGet {
                        key: Operand::Lit(Literal::Text(key)),
                        ..
                    },
                    ..
                } if key == "a"
            )),
            "{name}: shared tail should read the key both branches wrote: {:?}",
            handler.body
        );
    }
}

#[test]
fn branch_local_write_is_not_definite_for_the_shared_tail() {
    for flag in [true, false] {
        let graph = dynamic_if_branch_values_graph(flag, "a", "b", None);
        let error = lowering_error(&graph);
        assert!(
            error.contains("reads key `a` before any WriteStorage")
                && error.contains("GraphExecutor would read null"),
            "{error}"
        );
    }
}

#[test]
fn shared_tail_amount_write_is_refused_when_only_one_branch_wrote_the_key() {
    let graph = dynamic_if_branch_values_graph(true, "a", "b", Some(serde_json::json!(7)));
    let error = lowering_error(&graph);
    assert!(
        error.contains("writes key `a` more than once")
            && error.contains("amount-map `put` accumulates")
            && error.contains("not lowered"),
        "{error}"
    );
}

fn dynamic_if_branch_dynamic_key_graph(flag: bool) -> VisualGraph {
    let mut graph = VisualGraph::new("Dynamic Branch Keys");
    let start = Uuid::new_v4();
    let write_seed = Uuid::new_v4();
    let read_key = Uuid::new_v4();
    let condition = Uuid::new_v4();
    let branch = Uuid::new_v4();
    let then_write = Uuid::new_v4();
    let then_read = Uuid::new_v4();
    let else_write = Uuid::new_v4();
    let else_read = Uuid::new_v4();
    let shared_read = Uuid::new_v4();
    let end = Uuid::new_v4();
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    graph.add_node(
        flow_node(write_seed, "WriteStorage")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
                Port::new("value", "Value", ValueType::Any).required(),
            ])
            .with_property("key", serde_json::json!("slot"))
            .with_property("value", serde_json::json!("dyn")),
    );
    let read_node = |id: Uuid| {
        flow_node(id, "ReadStorage")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("value", "Value", ValueType::Any),
            ])
    };
    graph.add_node(read_node(read_key).with_property("key", serde_json::json!("slot")));
    graph.add_node(
        VisualNode::new(condition, "Not", Position::new(0.0, 0.0))
            .with_inputs(vec![
                Port::new("input", "Input", ValueType::Boolean).required()
            ])
            .with_outputs(vec![Port::new("result", "Result", ValueType::Boolean)])
            .with_property("input", serde_json::json!(!flag)),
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
    let dynamic_write = |id: Uuid, value: &str| {
        flow_node(id, "WriteStorage")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
                Port::new("value", "Value", ValueType::Any).required(),
            ])
            .with_property("value", serde_json::json!(value))
    };
    graph.add_node(dynamic_write(then_write, "then"));
    graph.add_node(read_node(then_read));
    graph.add_node(dynamic_write(else_write, "else"));
    graph.add_node(read_node(else_read));
    graph.add_node(read_node(shared_read));
    graph.add_node(
        VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );
    connect(&mut graph, start, "flow_out", write_seed, "flow_in");
    connect(&mut graph, write_seed, "flow_out", read_key, "flow_in");
    connect(&mut graph, read_key, "flow_out", branch, "flow_in");
    connect(&mut graph, condition, "result", branch, "condition");
    connect(&mut graph, branch, "true_flow", then_write, "flow_in");
    connect(&mut graph, read_key, "value", then_write, "key");
    connect(&mut graph, then_write, "flow_out", then_read, "flow_in");
    connect(&mut graph, read_key, "value", then_read, "key");
    connect(&mut graph, branch, "false_flow", else_write, "flow_in");
    connect(&mut graph, read_key, "value", else_write, "key");
    connect(&mut graph, else_write, "flow_out", else_read, "flow_in");
    connect(&mut graph, read_key, "value", else_read, "key");
    connect(&mut graph, then_read, "flow_out", shared_read, "flow_in");
    connect(&mut graph, else_read, "flow_out", shared_read, "flow_in");
    connect(&mut graph, read_key, "value", shared_read, "key");
    connect(&mut graph, shared_read, "flow_out", end, "flow_in");
    graph
}

#[test]
fn branch_local_dynamic_key_reads_and_shared_definite_write_merge_lower_faithfully() {
    for flag in [true, false] {
        let graph = dynamic_if_branch_dynamic_key_graph(flag);
        let name = if flag {
            "dynamic_branch_keys_true"
        } else {
            "dynamic_branch_keys_false"
        };
        assert_lowering_fidelity(name, &graph);
        let lowered = lower_graph(&graph).unwrap();
        let handler = &lowered.contract.handlers[0];
        let (then_body, else_body) = handler
            .body
            .iter()
            .find_map(|stmt| match stmt {
                Stmt::If {
                    then_body,
                    else_body,
                    ..
                } => Some((then_body, else_body)),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{name}: expected runtime If"));
        for (branch, body) in [("then", then_body), ("else", else_body)] {
            assert!(
                body.iter().any(|stmt| matches!(
                    stmt,
                    Stmt::PutStorage {
                        key: Operand::Var(_),
                        ..
                    }
                )),
                "{name}: {branch} should dynamically write its key: {body:?}"
            );
            assert!(
                body.iter().any(|stmt| matches!(
                    stmt,
                    Stmt::Bind {
                        expr: ExprKind::StorageGet {
                            key: Operand::Var(_),
                            ..
                        },
                        ..
                    }
                )),
                "{name}: {branch} should read the same dynamic key: {body:?}"
            );
        }
        let shared_position = handler
            .body
            .iter()
            .position(|stmt| {
                matches!(
                    stmt,
                    Stmt::Bind {
                        expr: ExprKind::StorageGet {
                            key: Operand::Var(_),
                            ..
                        },
                        ..
                    }
                )
            })
            .unwrap_or_else(|| panic!("{name}: shared tail should read the dynamic key"));
        assert!(
            handler.body[..shared_position]
                .iter()
                .any(|stmt| matches!(stmt, Stmt::If { .. })),
            "{name}: shared dynamic read must follow the branch merge"
        );
    }
}

fn dynamic_if_final_result_graph(flag: bool) -> VisualGraph {
    let mut graph = VisualGraph::new("Dynamic Branch Final Result");
    let start = Uuid::new_v4();
    let write_seed = Uuid::new_v4();
    let condition = Uuid::new_v4();
    let branch = Uuid::new_v4();
    let then_add = Uuid::new_v4();
    let else_add = Uuid::new_v4();
    let end = Uuid::new_v4();
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    graph.add_node(
        flow_node(write_seed, "WriteStorage")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
                Port::new("value", "Value", ValueType::Any).required(),
            ])
            .with_property("key", serde_json::json!("seed"))
            .with_property("value", serde_json::json!(5)),
    );
    graph.add_node(
        VisualNode::new(condition, "Not", Position::new(0.0, 0.0))
            .with_inputs(vec![
                Port::new("input", "Input", ValueType::Boolean).required()
            ])
            .with_outputs(vec![Port::new("result", "Result", ValueType::Boolean)])
            .with_property("input", serde_json::json!(!flag)),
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
    let add_node = |id: Uuid, a: u64, b: u64| {
        flow_node(id, "Add")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow),
                Port::new("a", "A", ValueType::Integer),
                Port::new("b", "B", ValueType::Integer),
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("result", "Result", ValueType::Integer),
            ])
            .with_property("a", serde_json::json!(a))
            .with_property("b", serde_json::json!(b))
    };
    graph.add_node(add_node(then_add, 1, 2));
    graph.add_node(add_node(else_add, 3, 4));
    graph.add_node(
        VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );
    connect(&mut graph, start, "flow_out", write_seed, "flow_in");
    connect(&mut graph, write_seed, "flow_out", branch, "flow_in");
    connect(&mut graph, condition, "result", branch, "condition");
    connect(&mut graph, branch, "true_flow", then_add, "flow_in");
    connect(&mut graph, branch, "false_flow", else_add, "flow_in");
    connect(&mut graph, then_add, "flow_out", end, "flow_in");
    connect(&mut graph, else_add, "flow_out", end, "flow_in");
    graph
}

#[test]
fn dynamic_if_final_result_branches_emit_conditional_graph_results() {
    for flag in [true, false] {
        let graph = dynamic_if_final_result_graph(flag);
        let name = if flag {
            "dynamic_final_result_true"
        } else {
            "dynamic_final_result_false"
        };
        assert_lowering_fidelity(name, &graph);
        let lowered = lower_graph(&graph).unwrap();
        let handler = &lowered.contract.handlers[0];
        assert!(handler
            .uses
            .contains(&Effect::Emit(RESULT_EVENT.to_string())));
        // The GraphResult event lives inside each branch; there is no
        // top-level trailing event after the If.
        assert!(!matches!(
            handler.body.last(),
            Some(Stmt::Emit { event, .. }) if event == RESULT_EVENT
        ));
        let migrated = canvas_contracts::ccl::graph_to_ccl(&graph).unwrap();
        let tree = canvas_contracts::ccl::parse_contract(&migrated.text).unwrap();
        assert_eq!(tree.canonical_text(), migrated.text);
        assert_eq!(tree.to_core().unwrap(), migrated.contract);
        let mut interpreter = Interpreter::new(lowered.contract.clone());
        let outcome = interpreter
            .call(&lowered.handler_name, &[], &Caller::anyone())
            .unwrap();
        let result = outcome
            .events
            .iter()
            .find(|event| event.event == RESULT_EVENT)
            .unwrap();
        assert_eq!(result.data, vec![Value::UInt(if flag { 3 } else { 7 })]);
    }
}

#[test]
fn dynamic_if_branch_local_values_cannot_escape_the_branch() {
    let mut graph = VisualGraph::new("Branch Escape");
    let start = Uuid::new_v4();
    let write_seed = Uuid::new_v4();
    let condition = Uuid::new_v4();
    let branch = Uuid::new_v4();
    let then_add = Uuid::new_v4();
    let shared_write = Uuid::new_v4();
    let shared_read = Uuid::new_v4();
    let end = Uuid::new_v4();
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    graph.add_node(
        flow_node(write_seed, "WriteStorage")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
                Port::new("value", "Value", ValueType::Any).required(),
            ])
            .with_property("key", serde_json::json!("seed"))
            .with_property("value", serde_json::json!(5)),
    );
    graph.add_node(
        VisualNode::new(condition, "Not", Position::new(0.0, 0.0))
            .with_inputs(vec![
                Port::new("input", "Input", ValueType::Boolean).required()
            ])
            .with_outputs(vec![Port::new("result", "Result", ValueType::Boolean)])
            .with_property("input", serde_json::json!(false)),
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
        flow_node(then_add, "Add")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow),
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
        flow_node(shared_write, "WriteStorage")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
                Port::new("value", "Value", ValueType::Any).required(),
            ])
            .with_property("key", serde_json::json!("escaped")),
    );
    graph.add_node(
        flow_node(shared_read, "ReadStorage")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("value", "Value", ValueType::Any),
            ])
            .with_property("key", serde_json::json!("seed")),
    );
    graph.add_node(
        VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );
    connect(&mut graph, start, "flow_out", write_seed, "flow_in");
    connect(&mut graph, write_seed, "flow_out", branch, "flow_in");
    connect(&mut graph, condition, "result", branch, "condition");
    connect(&mut graph, branch, "true_flow", then_add, "flow_in");
    connect(&mut graph, then_add, "flow_out", shared_write, "flow_in");
    connect(&mut graph, then_add, "result", shared_write, "value");
    connect(&mut graph, branch, "false_flow", shared_write, "flow_in");
    connect(&mut graph, shared_write, "flow_out", shared_read, "flow_in");
    connect(&mut graph, shared_read, "flow_out", end, "flow_in");
    let error = lowering_error(&graph);
    assert!(
        error.contains("branch `then` value output `result`")
            && error.contains("outside the branch"),
        "{error}"
    );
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
fn get_sender_lowers_to_caller_address_and_reports_caller_requirement() {
    let mut graph = VisualGraph::new("Sender Lookup");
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

    let lowered = lower_graph(&graph).unwrap();
    let handler = &lowered.contract.handlers[0];
    assert_eq!(
        handler.body,
        vec![Stmt::Bind {
            result: ValueId(0),
            linear: false,
            expr: ExprKind::CallerAddress,
        }]
    );
    assert!(handler.sends.is_empty());
    assert!(handler.uses.is_empty());
    assert!(lowered.contract.assets.is_empty());
    assert!(
        lowered.notes.iter().any(|note| note.contains("GetSender")
            && note.contains("CallerAddress")
            && note.contains("zero address")),
        "{:?}",
        lowered.notes
    );
    assert_lean_accepts("get_sender", &lowered);

    // GraphExecutor falls back to the zero address, hence the lowering note.
    let (trace, _) = simulate_graph(&graph);
    assert!(trace.success);
    let step = trace
        .steps
        .iter()
        .find(|step| step.node_id == sender)
        .unwrap();
    assert_eq!(
        step.outputs.get("sender"),
        Some(&serde_json::json!(
            "0x0000000000000000000000000000000000000000"
        ))
    );

    // CoreIR requires a caller address and aborts without one.
    let mut interpreter = Interpreter::new(lowered.contract.clone());
    let outcome = interpreter
        .call(
            &lowered.handler_name,
            &[],
            &Caller::anyone().with_address("0xalice"),
        )
        .unwrap();
    assert!(outcome.events.is_empty());
    assert!(outcome.sends.is_empty());
    let mut no_caller = Interpreter::new(lowered.contract.clone());
    assert_eq!(
        no_caller
            .call(&lowered.handler_name, &[], &Caller::anyone())
            .unwrap_err(),
        AbortReason::Unauthorized(HANDLER_NAME.to_string())
    );

    // CCL migration prints the sender bind and round-trips the CoreIR.
    let migrated = canvas_contracts::ccl::graph_to_ccl(&graph).unwrap();
    assert!(
        migrated.text.contains("    let v0 = sender\n"),
        "{}",
        migrated.text
    );
    let tree = canvas_contracts::ccl::parse_contract(&migrated.text).unwrap();
    assert_eq!(tree.canonical_text(), migrated.text);
    assert_eq!(tree.to_core().unwrap(), migrated.contract);
}

#[test]
fn transfer_value_lowers_to_native_send_with_sender_recipient() {
    // Start -> GetSender -> TransferValue(recipient=sender, amount=42) -> End
    let mut graph = VisualGraph::new("Transfer Native");
    let start = Uuid::new_v4();
    let sender = Uuid::new_v4();
    let transfer = Uuid::new_v4();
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
        flow_node(transfer, "TransferValue")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("recipient", "Recipient", ValueType::String).required(),
                Port::new("amount", "Amount", ValueType::Integer).required(),
            ])
            .with_property("amount", serde_json::json!(42)),
    );
    graph.add_node(
        VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );
    connect(&mut graph, start, "flow_out", sender, "flow_in");
    connect(&mut graph, sender, "flow_out", transfer, "flow_in");
    connect(&mut graph, sender, "sender", transfer, "recipient");
    connect(&mut graph, transfer, "flow_out", end, "flow_in");

    let lowered = lower_graph(&graph).unwrap();
    let contract = &lowered.contract;
    assert_eq!(contract.assets.len(), 1);
    assert_eq!(contract.assets[0].name, "Native");
    assert_eq!(contract.assets[0].kind, AssetKind::Coin);
    let handler = &contract.handlers[0];
    assert_eq!(
        handler.body,
        vec![Stmt::Bind {
            result: ValueId(0),
            linear: false,
            expr: ExprKind::CallerAddress,
        }]
    );
    assert_eq!(handler.uses, vec![Effect::Send("native".to_string())]);
    assert_eq!(handler.sends.len(), 1);
    assert_eq!(handler.sends[0].route, "native");
    assert_eq!(handler.sends[0].recipient, var(0));
    let transfer_value = handler.sends[0].value.as_ref().unwrap();
    assert_eq!(transfer_value.asset, "Native");
    assert_eq!(transfer_value.amount, lit(Literal::UInt(42)));
    assert!(
        lowered
            .notes
            .iter()
            .any(|note| note.contains("TransferValue")
                && note.contains("`native`")
                && note.contains("coin")),
        "{:?}",
        lowered.notes
    );
    assert_lean_accepts("transfer_value_sender", &lowered);

    let mut interpreter = Interpreter::new(contract.clone());
    let outcome = interpreter
        .call(
            &lowered.handler_name,
            &[],
            &Caller::anyone().with_address("0xalice"),
        )
        .unwrap();
    assert_eq!(
        outcome.sends,
        vec![OutgoingMessage {
            args: vec![],
            route: "native".to_string(),
            recipient: Value::Text("0xalice".to_string()),
            asset: Some("Native".to_string()),
            amount: Some(42),
        }]
    );
    let mut no_caller = Interpreter::new(contract.clone());
    assert_eq!(
        no_caller
            .call(&lowered.handler_name, &[], &Caller::anyone())
            .unwrap_err(),
        AbortReason::Unauthorized(HANDLER_NAME.to_string())
    );

    let migrated = canvas_contracts::ccl::graph_to_ccl(&graph).unwrap();
    for needle in [
        "asset Native: u128",
        "uses send(native)",
        "let v0 = sender",
        "send native to v0 asset Native(42)",
    ] {
        assert!(
            migrated.text.contains(needle),
            "missing {needle:?}:\n{}",
            migrated.text
        );
    }
    let tree = canvas_contracts::ccl::parse_contract(&migrated.text).unwrap();
    assert_eq!(tree.canonical_text(), migrated.text);
    assert_eq!(tree.to_core().unwrap(), migrated.contract);
}

#[test]
fn transfer_value_amount_resolves_connected_arithmetic_and_property_recipient() {
    // Start -> WriteStorage(answer=42) -> ReadStorage(answer) -> Add(read, 8)
    //       -> TransferValue(recipient="0xrecipient", amount=add) -> End
    let mut graph = single_write_graph("answer", serde_json::json!(42));
    let start = graph.nodes[0].id;
    let write = graph.nodes[1].id;
    let read = Uuid::new_v4();
    let add = Uuid::new_v4();
    let transfer = Uuid::new_v4();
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
    graph.add_node(
        flow_node(transfer, "TransferValue")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("recipient", "Recipient", ValueType::String).required(),
                Port::new("amount", "Amount", ValueType::Integer).required(),
            ])
            .with_property("recipient", serde_json::json!("0xrecipient")),
    );
    graph
        .connections
        .retain(|conn| conn.source_node != write || conn.target_node != end);
    connect(&mut graph, write, "flow_out", read, "flow_in");
    connect(&mut graph, read, "flow_out", add, "flow_in");
    connect(&mut graph, read, "value", add, "a");
    connect(&mut graph, add, "flow_out", transfer, "flow_in");
    connect(&mut graph, add, "result", transfer, "amount");
    connect(&mut graph, transfer, "flow_out", end, "flow_in");
    let _ = start;

    let lowered = lower_graph(&graph).unwrap();
    let handler = &lowered.contract.handlers[0];
    assert_eq!(handler.sends.len(), 1);
    assert_eq!(
        handler.sends[0].recipient,
        lit(Literal::Text("0xrecipient".to_string()))
    );
    assert_eq!(handler.sends[0].route, "native");
    let transfer_value = handler.sends[0].value.as_ref().unwrap();
    assert_eq!(transfer_value.asset, "Native");
    assert_eq!(transfer_value.amount, var(1));
    assert_lean_accepts("transfer_value_arithmetic", &lowered);

    let mut interpreter = Interpreter::new(lowered.contract.clone());
    let outcome = interpreter
        .call(&lowered.handler_name, &[], &Caller::anyone())
        .unwrap();
    assert_eq!(
        outcome.sends,
        vec![OutgoingMessage {
            args: vec![],
            route: "native".to_string(),
            recipient: Value::Text("0xrecipient".to_string()),
            asset: Some("Native".to_string()),
            amount: Some(50),
        }]
    );
    let result_event = outcome
        .events
        .iter()
        .find(|event| event.event == RESULT_EVENT)
        .unwrap();
    assert_eq!(result_event.data, vec![Value::UInt(50)]);

    let migrated = canvas_contracts::ccl::graph_to_ccl(&graph).unwrap();
    assert!(
        migrated
            .text
            .contains("send native to \"0xrecipient\" asset Native(v1)"),
        "{}",
        migrated.text
    );
    let tree = canvas_contracts::ccl::parse_contract(&migrated.text).unwrap();
    assert_eq!(tree.canonical_text(), migrated.text);
    assert_eq!(tree.to_core().unwrap(), migrated.contract);
}

#[test]
fn call_contract_lowers_to_valueless_messages_with_text_or_sender_recipients() {
    // Start -> GetSender -> CallContract(ping, "0xaaa")
    //       -> CallContract(pong, sender) -> End
    let mut graph = VisualGraph::new("Call Contracts");
    let start = Uuid::new_v4();
    let sender = Uuid::new_v4();
    let ping = Uuid::new_v4();
    let pong = Uuid::new_v4();
    let end = Uuid::new_v4();
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    graph.add_node(flow_node(sender, "GetSender"));
    let call_node = |id: Uuid, method: &str| {
        flow_node(id, "CallContract")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("contract_address", "Contract Address", ValueType::String).required(),
                Port::new("method", "Method", ValueType::String).required(),
                Port::new(
                    "arguments",
                    "Arguments",
                    ValueType::Array(Box::new(ValueType::Any)),
                ),
            ])
            .with_property("method", serde_json::json!(method))
            .with_property("arguments", serde_json::json!([]))
    };
    graph.add_node(
        call_node(ping, "ping").with_property("contract_address", serde_json::json!("0xaaa")),
    );
    graph.add_node(call_node(pong, "pong"));
    graph.add_node(
        VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );
    connect(&mut graph, start, "flow_out", sender, "flow_in");
    connect(&mut graph, sender, "flow_out", ping, "flow_in");
    connect(&mut graph, ping, "flow_out", pong, "flow_in");
    connect(&mut graph, sender, "sender", pong, "contract_address");
    connect(&mut graph, pong, "flow_out", end, "flow_in");

    let lowered = lower_graph(&graph).unwrap();
    let contract = &lowered.contract;
    assert!(contract.assets.is_empty());
    let handler = &contract.handlers[0];
    assert_eq!(
        handler.body,
        vec![Stmt::Bind {
            result: ValueId(0),
            linear: false,
            expr: ExprKind::CallerAddress,
        }]
    );
    assert_eq!(
        handler.uses,
        vec![
            Effect::Send("ping".to_string()),
            Effect::Send("pong".to_string()),
        ]
    );
    assert_eq!(handler.sends.len(), 2);
    assert_eq!(handler.sends[0].route, "ping");
    assert_eq!(
        handler.sends[0].recipient,
        lit(Literal::Text("0xaaa".to_string()))
    );
    assert_eq!(handler.sends[0].value, None);
    assert_eq!(handler.sends[1].route, "pong");
    assert_eq!(handler.sends[1].recipient, var(0));
    assert_eq!(handler.sends[1].value, None);
    assert!(
        lowered
            .notes
            .iter()
            .filter(|note| note.contains("CallContract")
                && note.contains("success")
                && note.contains("output"))
            .count()
            == 2,
        "{:?}",
        lowered.notes
    );
    assert_lean_accepts("call_contract_messages", &lowered);

    let mut interpreter = Interpreter::new(contract.clone());
    let outcome = interpreter
        .call(
            &lowered.handler_name,
            &[],
            &Caller::anyone().with_address("0xcaller"),
        )
        .unwrap();
    assert_eq!(
        outcome.sends,
        vec![
            OutgoingMessage {
                args: vec![],
                route: "ping".to_string(),
                recipient: Value::Text("0xaaa".to_string()),
                asset: None,
                amount: None,
            },
            OutgoingMessage {
                args: vec![],
                route: "pong".to_string(),
                recipient: Value::Text("0xcaller".to_string()),
                asset: None,
                amount: None,
            },
        ]
    );
    let mut no_caller = Interpreter::new(contract.clone());
    assert_eq!(
        no_caller
            .call(&lowered.handler_name, &[], &Caller::anyone())
            .unwrap_err(),
        AbortReason::Unauthorized(HANDLER_NAME.to_string())
    );

    let migrated = canvas_contracts::ccl::graph_to_ccl(&graph).unwrap();
    for needle in [
        "uses send(ping), send(pong)",
        "let v0 = sender",
        "send ping to \"0xaaa\"",
        "send pong to v0",
    ] {
        assert!(
            migrated.text.contains(needle),
            "missing {needle:?}:\n{}",
            migrated.text
        );
    }
    let tree = canvas_contracts::ccl::parse_contract(&migrated.text).unwrap();
    assert_eq!(tree.canonical_text(), migrated.text);
    assert_eq!(tree.to_core().unwrap(), migrated.contract);
}

fn single_node_graph(
    node_type: &str,
    configure: impl FnOnce(VisualNode) -> VisualNode,
) -> VisualGraph {
    let mut graph = VisualGraph::new("Single Node");
    let start = Uuid::new_v4();
    let node_id = Uuid::new_v4();
    let end = Uuid::new_v4();
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    graph.add_node(configure(flow_node(node_id, node_type)));
    graph.add_node(
        VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );
    connect(&mut graph, start, "flow_out", node_id, "flow_in");
    connect(&mut graph, node_id, "flow_out", end, "flow_in");
    graph
}

fn dynamic_branch_with_node(
    node_type: &str,
    configure: impl FnOnce(VisualNode) -> VisualNode,
) -> VisualGraph {
    let mut graph = VisualGraph::new("Message Branch");
    let start = Uuid::new_v4();
    let write_flag = Uuid::new_v4();
    let read_flag = Uuid::new_v4();
    let branch = Uuid::new_v4();
    let branch_node = configure(flow_node(Uuid::new_v4(), node_type));
    let false_write = Uuid::new_v4();
    let end = Uuid::new_v4();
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
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    graph.add_node(write_node(write_flag, "flag", serde_json::json!(true)));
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
    let branch_node_id = branch_node.id;
    graph.add_node(branch_node);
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
    connect(&mut graph, branch, "true_flow", branch_node_id, "flow_in");
    connect(&mut graph, branch, "false_flow", false_write, "flow_in");
    connect(&mut graph, branch_node_id, "flow_out", end, "flow_in");
    connect(&mut graph, false_write, "flow_out", end, "flow_in");
    graph
}

#[test]
fn message_nodes_refuse_dynamic_inputs_payloads_bad_recipients_and_branches() {
    let contract_node = |method: &str, address: &str| {
        single_node_graph("CallContract", |node| {
            node.with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("contract_address", "Contract Address", ValueType::String).required(),
                Port::new("method", "Method", ValueType::String).required(),
                Port::new(
                    "arguments",
                    "Arguments",
                    ValueType::Array(Box::new(ValueType::Any)),
                ),
            ])
            .with_property("method", serde_json::json!(method))
            .with_property("contract_address", serde_json::json!(address))
        })
    };

    // Dynamic connected method is refused.
    let mut dynamic_method = contract_node("ping", "0xaaa");
    let start = dynamic_method.nodes[0].id;
    let call = dynamic_method.nodes[1].id;
    let end = dynamic_method.nodes[2].id;
    let sender = Uuid::new_v4();
    dynamic_method.add_node(flow_node(sender, "GetSender"));
    dynamic_method
        .connections
        .retain(|conn| !(conn.source_node == start && conn.target_node == call));
    connect(&mut dynamic_method, start, "flow_out", sender, "flow_in");
    connect(&mut dynamic_method, sender, "flow_out", call, "flow_in");
    connect(&mut dynamic_method, sender, "sender", call, "method");
    let _ = end;
    let error = lowering_error(&dynamic_method);
    assert!(
        error.contains("`method` is connected") && error.contains("constant method identifiers"),
        "{error}"
    );

    // Non-identifier method is refused.
    let error = lowering_error(&contract_node("bad-method", "0xaaa"));
    assert!(
        error.contains("`method` `bad-method` is not an identifier"),
        "{error}"
    );

    // Non-empty call arguments are refused.
    let with_arguments = single_node_graph("CallContract", |node| {
        node.with_inputs(vec![
            Port::new("flow_in", "Flow In", ValueType::Flow).required(),
            Port::new("contract_address", "Contract Address", ValueType::String).required(),
            Port::new("method", "Method", ValueType::String).required(),
            Port::new(
                "arguments",
                "Arguments",
                ValueType::Array(Box::new(ValueType::Any)),
            ),
        ])
        .with_property("method", serde_json::json!("ping"))
        .with_property("contract_address", serde_json::json!("0xaaa"))
        .with_property("arguments", serde_json::json!([1, 2]))
    });
    let error = lowering_error(&with_arguments);
    assert!(
        error.contains("non-empty call arguments are not lowered"),
        "{error}"
    );

    // Connected arguments are refused.
    let mut connected_arguments = contract_node("ping", "0xaaa");
    let start = connected_arguments.nodes[0].id;
    let call = connected_arguments.nodes[1].id;
    let sender = Uuid::new_v4();
    connected_arguments.add_node(flow_node(sender, "GetSender"));
    connected_arguments
        .connections
        .retain(|conn| !(conn.source_node == start && conn.target_node == call));
    connect(
        &mut connected_arguments,
        start,
        "flow_out",
        sender,
        "flow_in",
    );
    connect(
        &mut connected_arguments,
        sender,
        "flow_out",
        call,
        "flow_in",
    );
    connect(
        &mut connected_arguments,
        sender,
        "sender",
        call,
        "arguments",
    );
    let error = lowering_error(&connected_arguments);
    assert!(
        error.contains("`arguments` is connected") && error.contains("no payload field"),
        "{error}"
    );

    // TransferValue recipient/amount validation.
    let transfer_node = |recipient: Option<serde_json::Value>, amount: serde_json::Value| {
        single_node_graph("TransferValue", |node| {
            let mut node = node.with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("recipient", "Recipient", ValueType::String).required(),
                Port::new("amount", "Amount", ValueType::Integer).required(),
            ]);
            node = node.with_property("amount", amount);
            if let Some(recipient) = recipient {
                node = node.with_property("recipient", recipient);
            }
            node
        })
    };
    let error = lowering_error(&transfer_node(None, serde_json::json!(5)));
    assert!(error.contains("missing input `recipient`"), "{error}");
    let error = lowering_error(&transfer_node(
        Some(serde_json::json!(7)),
        serde_json::json!(5),
    ));
    assert!(
        error.contains("`recipient` must be a string property or connected text/address value")
            && error.contains("a number"),
        "{error}"
    );
    let error = lowering_error(&transfer_node(
        Some(serde_json::json!("0xaaa")),
        serde_json::json!(-1),
    ));
    assert!(
        error.contains("negative integer -1") && error.contains("input `amount`"),
        "{error}"
    );

    // Connected u128 recipient is refused.
    let mut wrong_recipient_type =
        transfer_node(Some(serde_json::json!("0xaaa")), serde_json::json!(5));
    let start = wrong_recipient_type.nodes[0].id;
    let transfer = wrong_recipient_type.nodes[1].id;
    let end = wrong_recipient_type.nodes[2].id;
    let add = Uuid::new_v4();
    wrong_recipient_type.add_node(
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
    wrong_recipient_type
        .connections
        .retain(|conn| !(conn.source_node == start && conn.target_node == transfer));
    connect(&mut wrong_recipient_type, start, "flow_out", add, "flow_in");
    connect(
        &mut wrong_recipient_type,
        add,
        "flow_out",
        transfer,
        "flow_in",
    );
    connect(
        &mut wrong_recipient_type,
        add,
        "result",
        transfer,
        "recipient",
    );
    let _ = end;
    let error = lowering_error(&wrong_recipient_type);
    assert!(
        error.contains("expected text or address") && error.contains("u128"),
        "{error}"
    );

    // Messages inside dynamic branches are refused.
    let transfer_branch = dynamic_branch_with_node("TransferValue", |node| {
        node.with_inputs(vec![
            Port::new("flow_in", "Flow In", ValueType::Flow).required(),
            Port::new("recipient", "Recipient", ValueType::String).required(),
            Port::new("amount", "Amount", ValueType::Integer).required(),
        ])
        .with_property("recipient", serde_json::json!("0xaaa"))
        .with_property("amount", serde_json::json!(5))
    });
    let error = lowering_error(&transfer_branch);
    assert!(
        error.contains("TransferValue")
            && error.contains("inside a dynamic branch are not supported"),
        "{error}"
    );
    let call_branch = dynamic_branch_with_node("CallContract", |node| {
        node.with_inputs(vec![
            Port::new("flow_in", "Flow In", ValueType::Flow).required(),
            Port::new("contract_address", "Contract Address", ValueType::String).required(),
            Port::new("method", "Method", ValueType::String).required(),
        ])
        .with_property("method", serde_json::json!("ping"))
        .with_property("contract_address", serde_json::json!("0xaaa"))
    });
    let error = lowering_error(&call_branch);
    assert!(
        error.contains("CallContract")
            && error.contains("messages inside a dynamic branch are not supported"),
        "{error}"
    );
}

fn logic_property_graph(node_type: &str, properties: &[(&str, bool)]) -> VisualGraph {
    let mut graph = VisualGraph::new("Logic Properties");
    let start = Uuid::new_v4();
    let logic = Uuid::new_v4();
    let end = Uuid::new_v4();
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    let mut node = if node_type == "Not" {
        VisualNode::new(logic, node_type, Position::new(0.0, 0.0))
            .with_inputs(vec![
                Port::new("input", "Input", ValueType::Boolean).required()
            ])
            .with_outputs(vec![Port::new("result", "Result", ValueType::Boolean)])
    } else {
        VisualNode::new(logic, node_type, Position::new(0.0, 0.0))
            .with_inputs(vec![
                Port::new("a", "A", ValueType::Boolean).required(),
                Port::new("b", "B", ValueType::Boolean).required(),
            ])
            .with_outputs(vec![Port::new("result", "Result", ValueType::Boolean)])
    };
    for (port, value) in properties {
        node = node.with_property(*port, serde_json::json!(*value));
    }
    graph.add_node(node);
    graph.add_node(
        VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );
    connect(&mut graph, start, "flow_out", end, "flow_in");
    graph
}

fn write_storage_node(id: Uuid, key: &str, value: serde_json::Value) -> VisualNode {
    flow_node(id, "WriteStorage")
        .with_inputs(vec![
            Port::new("flow_in", "Flow In", ValueType::Flow).required(),
            Port::new("key", "Key", ValueType::String).required(),
            Port::new("value", "Value", ValueType::Any).required(),
        ])
        .with_property("key", serde_json::json!(key))
        .with_property("value", value)
}

#[test]
fn logic_nodes_lower_with_graph_executor_fidelity_and_ccl_roundtrip() {
    for a in [false, true] {
        for b in [false, true] {
            for (node_type, expected) in [("And", a && b), ("Or", a || b)] {
                let graph = logic_property_graph(node_type, &[("a", a), ("b", b)]);
                let name = format!("logic_{node_type}_{a}_{b}");
                assert_lowering_fidelity(&name, &graph);

                let lowered = lower_graph(&graph).unwrap();
                let handler = &lowered.contract.handlers[0];
                assert_eq!(handler.body.len(), 2);
                assert!(matches!(
                    &handler.body[0],
                    Stmt::Bind {
                        result: ValueId(0),
                        linear: false,
                        expr: ExprKind::And { .. } | ExprKind::Or { .. },
                    }
                ));
                assert!(matches!(
                    &handler.body[1],
                    Stmt::Emit { event, .. } if event == RESULT_EVENT
                ));
                assert!(lowered
                    .notes
                    .iter()
                    .any(|note| note.contains(node_type) && note.contains("boolean connective")));

                let mut interpreter = Interpreter::new(lowered.contract.clone());
                let outcome = interpreter
                    .call(&lowered.handler_name, &[], &Caller::anyone())
                    .unwrap();
                let event = outcome
                    .events
                    .iter()
                    .find(|event| event.event == RESULT_EVENT)
                    .unwrap();
                assert_eq!(event.data, vec![Value::Bool(expected)]);

                let migrated = canvas_contracts::ccl::graph_to_ccl(&graph).unwrap();
                let expected_expr = if node_type == "And" {
                    format!("{a} && {b}")
                } else {
                    format!("{a} || {b}")
                };
                assert!(
                    migrated.text.contains(&format!("let v0 = {expected_expr}")),
                    "{}",
                    migrated.text
                );
                let tree = canvas_contracts::ccl::parse_contract(&migrated.text).unwrap();
                assert_eq!(tree.canonical_text(), migrated.text);
                assert_eq!(tree.to_core().unwrap(), migrated.contract);
            }
        }
    }
    for flag in [false, true] {
        let graph = logic_property_graph("Not", &[("input", flag)]);
        let name = format!("logic_Not_{flag}");
        assert_lowering_fidelity(&name, &graph);
        let lowered = lower_graph(&graph).unwrap();
        assert!(matches!(
            &lowered.contract.handlers[0].body[0],
            Stmt::Bind {
                expr: ExprKind::Not { .. },
                ..
            }
        ));
        let mut interpreter = Interpreter::new(lowered.contract.clone());
        let outcome = interpreter
            .call(&lowered.handler_name, &[], &Caller::anyone())
            .unwrap();
        assert_eq!(outcome.events[0].data, vec![Value::Bool(!flag)]);
        let migrated = canvas_contracts::ccl::graph_to_ccl(&graph).unwrap();
        assert!(
            migrated.text.contains(&format!("let v0 = !{flag}")),
            "{}",
            migrated.text
        );
    }
}

fn connected_logic_branch_graph(flag: bool) -> VisualGraph {
    // Start -> WriteStorage(flag) -> ReadStorage(flag) -> If
    // read.value -> Not.input; Not.result -> And.a; And.b=true;
    // And.result -> Or.a; Or.b=false; Or.result -> If.condition;
    // If true -> WriteStorage(ticket=true), false -> WriteStorage(ticket=false) -> End
    let mut graph = VisualGraph::new("Logic Branch");
    let start = Uuid::new_v4();
    let write_flag = Uuid::new_v4();
    let read_flag = Uuid::new_v4();
    let not = Uuid::new_v4();
    let and = Uuid::new_v4();
    let or = Uuid::new_v4();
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
    graph.add_node(write_storage_node(
        write_flag,
        "flag",
        serde_json::json!(flag),
    ));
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
        VisualNode::new(not, "Not", Position::new(0.0, 0.0))
            .with_inputs(vec![
                Port::new("input", "Input", ValueType::Boolean).required()
            ])
            .with_outputs(vec![Port::new("result", "Result", ValueType::Boolean)]),
    );
    graph.add_node(
        VisualNode::new(and, "And", Position::new(0.0, 0.0))
            .with_inputs(vec![
                Port::new("a", "A", ValueType::Boolean).required(),
                Port::new("b", "B", ValueType::Boolean).required(),
            ])
            .with_outputs(vec![Port::new("result", "Result", ValueType::Boolean)])
            .with_property("b", serde_json::json!(true)),
    );
    graph.add_node(
        VisualNode::new(or, "Or", Position::new(0.0, 0.0))
            .with_inputs(vec![
                Port::new("a", "A", ValueType::Boolean).required(),
                Port::new("b", "B", ValueType::Boolean).required(),
            ])
            .with_outputs(vec![Port::new("result", "Result", ValueType::Boolean)])
            .with_property("b", serde_json::json!(false)),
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
    graph.add_node(write_storage_node(
        true_write,
        "ticket",
        serde_json::json!(true),
    ));
    graph.add_node(write_storage_node(
        false_write,
        "ticket",
        serde_json::json!(false),
    ));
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
    connect(&mut graph, read_flag, "value", not, "input");
    connect(&mut graph, not, "result", and, "a");
    connect(&mut graph, and, "result", or, "a");
    connect(&mut graph, or, "result", branch, "condition");
    connect(&mut graph, branch, "true_flow", true_write, "flow_in");
    connect(&mut graph, branch, "false_flow", false_write, "flow_in");
    connect(&mut graph, true_write, "flow_out", end, "flow_in");
    connect(&mut graph, false_write, "flow_out", end, "flow_in");
    graph
}

#[test]
fn connected_logic_nodes_feed_dynamic_if_and_match_graph_executor() {
    for flag in [false, true] {
        let graph = connected_logic_branch_graph(flag);
        let name = if flag {
            "logic_branch_true"
        } else {
            "logic_branch_false"
        };
        assert_lowering_fidelity(name, &graph);

        let lowered = lower_graph(&graph).unwrap();
        let handler = &lowered.contract.handlers[0];
        assert!(matches!(
            &handler.body[0],
            Stmt::PutStorage { map, .. } if map == STORAGE_MAP
        ));
        assert!(matches!(
            &handler.body[1],
            Stmt::Bind {
                expr: ExprKind::StorageGet { .. },
                ..
            }
        ));
        assert!(matches!(
            &handler.body[2],
            Stmt::Bind {
                expr: ExprKind::Not { .. },
                ..
            }
        ));
        assert!(matches!(
            &handler.body[3],
            Stmt::Bind {
                expr: ExprKind::And { .. },
                ..
            }
        ));
        assert!(matches!(
            &handler.body[4],
            Stmt::Bind {
                expr: ExprKind::Or { .. },
                ..
            }
        ));
        assert!(matches!(
            &handler.body[5],
            Stmt::If {
                condition: Operand::Var(ValueId(3)),
                ..
            }
        ));
        for node_type in ["Not", "And", "Or"] {
            assert!(
                lowered
                    .notes
                    .iter()
                    .any(|note| note.contains(node_type) && note.contains("eager boolean")),
                "{:?}",
                lowered.notes
            );
        }

        let mut interpreter = Interpreter::new(lowered.contract.clone());
        let outcome = interpreter
            .call(&lowered.handler_name, &[], &Caller::anyone())
            .unwrap();
        let event = outcome
            .events
            .iter()
            .find(|event| event.event == RESULT_EVENT)
            .unwrap();
        assert_eq!(event.data, vec![Value::Bool(!flag)]);
        assert_eq!(
            interpreter
                .storage_value(STORAGE_MAP, &Value::Text("ticket".to_string()))
                .unwrap(),
            Value::Bool(!flag)
        );

        let migrated = canvas_contracts::ccl::graph_to_ccl(&graph).unwrap();
        for needle in [
            "let v0 = storage.get(\"flag\")",
            "let v1 = !v0",
            "let v2 = v1 && true",
            "let v3 = v2 || false",
            "if v3 {",
        ] {
            assert!(
                migrated.text.contains(needle),
                "missing {needle:?}:\n{}",
                migrated.text
            );
        }
        let expected_ticket = if flag { "false" } else { "true" };
        assert!(
            migrated
                .text
                .contains(&format!("storage.put(\"ticket\", {expected_ticket})")),
            "{}",
            migrated.text
        );
        let tree = canvas_contracts::ccl::parse_contract(&migrated.text).unwrap();
        assert_eq!(tree.canonical_text(), migrated.text);
        assert_eq!(tree.to_core().unwrap(), migrated.contract);
    }
}

#[test]
fn logic_nodes_refuse_non_boolean_inputs_and_dynamic_branches() {
    // A text storage value connected to Not is refused.
    let mut graph = single_write_graph("label", serde_json::json!("hello"));
    let write = graph.nodes[1].id;
    let end = graph.nodes[2].id;
    let read = Uuid::new_v4();
    let not = Uuid::new_v4();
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
            .with_property("key", serde_json::json!("label")),
    );
    graph.add_node(
        VisualNode::new(not, "Not", Position::new(0.0, 0.0))
            .with_inputs(vec![
                Port::new("input", "Input", ValueType::Boolean).required()
            ])
            .with_outputs(vec![Port::new("result", "Result", ValueType::Boolean)]),
    );
    graph
        .connections
        .retain(|conn| conn.source_node != write || conn.target_node != end);
    connect(&mut graph, write, "flow_out", read, "flow_in");
    connect(&mut graph, read, "flow_out", end, "flow_in");
    connect(&mut graph, read, "value", not, "input");
    let error = lowering_error(&graph);
    assert!(
        error.contains("logic nodes expect boolean values") && error.contains("text"),
        "{error}"
    );

    // A string property is not a boolean input.
    let graph = single_node_graph("And", |node| {
        node.with_property("a", serde_json::json!("true"))
            .with_property("b", serde_json::json!(true))
    });
    let error = lowering_error(&graph);
    assert!(
        error.contains("`a` must be a boolean property or connected boolean value")
            && error.contains("a string"),
        "{error}"
    );

    // Missing input property/connection is refused.
    let graph = single_node_graph("Not", |node| node);
    let error = lowering_error(&graph);
    assert!(error.contains("missing input `input`"), "{error}");

    // Value-producing logic nodes inside dynamic branches lower as
    // conditional GraphResult events when no shared-tail result follows.
    let branch = dynamic_branch_with_node("Not", |node| {
        node.with_property("input", serde_json::json!(true))
    });
    assert_lowering_fidelity("logic_not_branch_final_result", &branch);
    let lowered = lower_graph(&branch).unwrap();
    let handler = &lowered.contract.handlers[0];
    let if_stmt = handler
        .body
        .iter()
        .find_map(|stmt| match stmt {
            Stmt::If {
                then_body,
                else_body,
                ..
            } => Some((then_body, else_body)),
            _ => None,
        })
        .expect("runtime If");
    assert!(if_stmt
        .0
        .iter()
        .any(|stmt| matches!(stmt, Stmt::Emit { event, .. } if event == RESULT_EVENT)));
    assert!(if_stmt
        .1
        .iter()
        .any(|stmt| matches!(stmt, Stmt::Emit { event, .. } if event == RESULT_EVENT)));
    let migrated = canvas_contracts::ccl::graph_to_ccl(&branch).unwrap();
    let tree = canvas_contracts::ccl::parse_contract(&migrated.text).unwrap();
    assert_eq!(tree.canonical_text(), migrated.text);
    assert_eq!(tree.to_core().unwrap(), migrated.contract);
}

fn system_write_graph(node_type: &str, output_port: &str, key: &str) -> VisualGraph {
    let mut graph = VisualGraph::new("System Access");
    let start = Uuid::new_v4();
    let env_node = Uuid::new_v4();
    let write = Uuid::new_v4();
    let end = Uuid::new_v4();
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    graph.add_node(flow_node(env_node, node_type).with_outputs(vec![
        Port::new("flow_out", "Flow Out", ValueType::Flow),
        Port::new(output_port, "Value", ValueType::String),
    ]));
    graph.add_node(
        flow_node(write, "WriteStorage")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
                Port::new("value", "Value", ValueType::Any).required(),
            ])
            .with_property("key", serde_json::json!(key)),
    );
    graph.add_node(
        VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );
    connect(&mut graph, start, "flow_out", env_node, "flow_in");
    connect(&mut graph, env_node, "flow_out", write, "flow_in");
    connect(&mut graph, env_node, output_port, write, "value");
    connect(&mut graph, write, "flow_out", end, "flow_in");
    graph
}

#[test]
fn system_access_nodes_lower_to_environment_reads_with_notes_and_ccl() {
    // GetContractId -> storage.put("id", contract_id)
    let graph = system_write_graph("GetContractId", "contract_id", "id");
    let lowered = lower_graph(&graph).unwrap();
    let handler = &lowered.contract.handlers[0];
    assert_eq!(
        handler.body,
        vec![
            Stmt::Bind {
                result: ValueId(0),
                linear: false,
                expr: ExprKind::ContractId,
            },
            Stmt::PutStorage {
                map: STORAGE_MAP.to_string(),
                key: Operand::Lit(Literal::Text("id".to_string())),
                value: Operand::Var(ValueId(0)),
            },
        ]
    );
    assert_eq!(handler.uses, vec![Effect::Write(STORAGE_MAP.to_string())]);
    assert_eq!(
        lowered.contract.storage[0].ty,
        CoreType::Map {
            key: Box::new(CoreType::Text),
            value: Box::new(CoreType::Text),
            max_entries: None,
        }
    );
    assert!(lowered
        .notes
        .iter()
        .any(|note| note.contains("GetContractId")
            && note.contains("missing_env")
            && note.contains("zero address")));
    assert_lean_accepts("get_contract_id", &lowered);

    let (trace, context) = simulate_graph(&graph);
    assert!(trace.success);
    assert_eq!(
        context.storage.get("id"),
        Some(&serde_json::json!(
            "0x0000000000000000000000000000000000000000"
        ))
    );
    let mut interpreter = Interpreter::new(lowered.contract.clone());
    interpreter
        .call(
            &lowered.handler_name,
            &[],
            &Caller::anyone().with_contract_id("0xcontract"),
        )
        .unwrap();
    assert_eq!(
        interpreter
            .storage_value(STORAGE_MAP, &Value::Text("id".to_string()))
            .unwrap(),
        Value::Text("0xcontract".to_string())
    );
    let missing = Interpreter::new(lowered.contract.clone())
        .call(&lowered.handler_name, &[], &Caller::anyone())
        .unwrap_err();
    assert_eq!(missing, AbortReason::MissingEnv("contract_id".to_string()));

    let migrated = canvas_contracts::ccl::graph_to_ccl(&graph).unwrap();
    for needle in [
        "storage: Map<text, text>",
        "uses write(storage)",
        "let v0 = contract_id",
        "storage.put(\"id\", v0)",
    ] {
        assert!(
            migrated.text.contains(needle),
            "missing {needle:?}:\n{}",
            migrated.text
        );
    }
    let tree = canvas_contracts::ccl::parse_contract(&migrated.text).unwrap();
    assert_eq!(tree.canonical_text(), migrated.text);
    assert_eq!(tree.to_core().unwrap(), migrated.contract);

    // GetBlockHeight -> storage.put("height", block_height)
    let graph = system_write_graph("GetBlockHeight", "height", "height");
    let lowered = lower_graph(&graph).unwrap();
    let handler = &lowered.contract.handlers[0];
    assert_eq!(handler.uses, vec![Effect::Write(STORAGE_MAP.to_string())]);
    assert!(matches!(
        &handler.body[0],
        Stmt::Bind {
            expr: ExprKind::BlockHeight,
            ..
        }
    ));
    assert!(lowered
        .notes
        .iter()
        .any(|note| note.contains("GetBlockHeight")
            && note.contains("missing_env")
            && note.contains("falls back to 0")));
    assert_lean_accepts("get_block_height", &lowered);
    let (trace, context) = simulate_graph(&graph);
    assert!(trace.success);
    assert_eq!(context.storage.get("height"), Some(&serde_json::json!(0)));
    let mut interpreter = Interpreter::new(lowered.contract.clone());
    interpreter
        .call(
            &lowered.handler_name,
            &[],
            &Caller::anyone().with_block_height(99),
        )
        .unwrap();
    assert_eq!(
        interpreter
            .storage_value(STORAGE_MAP, &Value::Text("height".to_string()))
            .unwrap(),
        Value::UInt(99)
    );
    let missing = Interpreter::new(lowered.contract.clone())
        .call(&lowered.handler_name, &[], &Caller::anyone())
        .unwrap_err();
    assert_eq!(missing, AbortReason::MissingEnv("block_height".to_string()));
    let migrated = canvas_contracts::ccl::graph_to_ccl(&graph).unwrap();
    assert!(
        migrated.text.contains("let v0 = block_height"),
        "{}",
        migrated.text
    );
    assert!(
        migrated.text.contains("storage.put(\"height\", v0)"),
        "{}",
        migrated.text
    );
    let tree = canvas_contracts::ccl::parse_contract(&migrated.text).unwrap();
    assert_eq!(tree.to_core().unwrap(), migrated.contract);

    // GetBlockTimestamp -> storage.put("time", now) with uses now
    let graph = system_write_graph("GetBlockTimestamp", "timestamp", "time");
    let lowered = lower_graph(&graph).unwrap();
    let handler = &lowered.contract.handlers[0];
    assert_eq!(
        handler.uses,
        vec![Effect::Now, Effect::Write(STORAGE_MAP.to_string()),]
    );
    assert!(matches!(
        &handler.body[0],
        Stmt::Bind {
            expr: ExprKind::Now,
            ..
        }
    ));
    assert!(lowered
        .notes
        .iter()
        .any(|note| note.contains("GetBlockTimestamp")
            && note.contains("Effect::Now")
            && note.contains("wall clock")));
    assert_lean_accepts("get_block_timestamp", &lowered);
    let (trace, context) = simulate_graph(&graph);
    assert!(trace.success);
    assert!(context
        .storage
        .get("time")
        .and_then(|value| value.as_u64())
        .is_some_and(|timestamp| timestamp > 0));
    let mut interpreter = Interpreter::new(lowered.contract.clone());
    interpreter
        .call(
            &lowered.handler_name,
            &[],
            &Caller::anyone().with_block_timestamp(1234),
        )
        .unwrap();
    assert_eq!(
        interpreter
            .storage_value(STORAGE_MAP, &Value::Text("time".to_string()))
            .unwrap(),
        Value::UInt(1234)
    );
    let missing = Interpreter::new(lowered.contract.clone())
        .call(&lowered.handler_name, &[], &Caller::anyone())
        .unwrap_err();
    assert_eq!(missing, AbortReason::MissingEnv("now".to_string()));
    let migrated = canvas_contracts::ccl::graph_to_ccl(&graph).unwrap();
    for needle in [
        "uses now, write(storage)",
        "let v0 = now",
        "storage.put(\"time\", v0)",
    ] {
        assert!(
            migrated.text.contains(needle),
            "missing {needle:?}:\n{}",
            migrated.text
        );
    }
    let tree = canvas_contracts::ccl::parse_contract(&migrated.text).unwrap();
    assert_eq!(tree.canonical_text(), migrated.text);
    assert_eq!(tree.to_core().unwrap(), migrated.contract);
}

#[test]
fn system_access_nodes_refuse_legacy_property_overrides() {
    let contract_graph = single_node_graph("GetContractId", |node| {
        node.with_property("contract_id", serde_json::json!("0xoverride"))
    });
    let error = lowering_error(&contract_graph);
    assert!(
        error.contains("has a `contract_id` property")
            && error.contains("GraphExecutor would return the property value"),
        "{error}"
    );
    let height_graph = single_node_graph("GetBlockHeight", |node| {
        node.with_property("height", serde_json::json!(77))
    });
    let error = lowering_error(&height_graph);
    assert!(
        error.contains("has a `height` property")
            && error.contains("GraphExecutor would return the property value"),
        "{error}"
    );
}

#[test]
fn emit_event_and_revert_nodes_lower_with_events_aborts_and_ccl() {
    // Start -> EmitEvent(event_name="Paused", event_data={}) -> End
    let mut graph = VisualGraph::new("Emit");
    let start = Uuid::new_v4();
    let emit = Uuid::new_v4();
    let end = Uuid::new_v4();
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    graph.add_node(
        flow_node(emit, "EmitEvent")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("event_name", "Event Name", ValueType::String),
                Port::new(
                    "event_data",
                    "Event Data",
                    ValueType::Object(std::collections::HashMap::new()),
                ),
            ])
            .with_property("event_name", serde_json::json!("Paused"))
            .with_property("event_data", serde_json::json!({})),
    );
    graph.add_node(
        VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );
    connect(&mut graph, start, "flow_out", emit, "flow_in");
    connect(&mut graph, emit, "flow_out", end, "flow_in");

    let lowered = lower_graph(&graph).unwrap();
    let handler = &lowered.contract.handlers[0];
    assert_eq!(
        handler.body,
        vec![Stmt::Emit {
            event: "Paused".to_string(),
            data: Vec::new(),
        }]
    );
    assert_eq!(handler.uses, vec![Effect::Emit("Paused".to_string())]);
    assert!(lowered
        .notes
        .iter()
        .any(|note| note.contains("EmitEvent") && note.contains("empty payload")));
    assert_lean_accepts("emit_event", &lowered);

    let (trace, context) = simulate_graph(&graph);
    assert!(trace.success);
    assert_eq!(context.events.len(), 1);
    assert_eq!(context.events[0].name, "Paused");
    assert!(context.events[0].data.is_empty());
    let mut interpreter = Interpreter::new(lowered.contract.clone());
    let outcome = interpreter
        .call(&lowered.handler_name, &[], &Caller::anyone())
        .unwrap();
    assert_eq!(
        outcome.events,
        vec![EmittedEvent {
            event: "Paused".to_string(),
            data: Vec::new(),
        }]
    );

    let migrated = canvas_contracts::ccl::graph_to_ccl(&graph).unwrap();
    for needle in ["uses emit(Paused)", "emit Paused()"] {
        assert!(
            migrated.text.contains(needle),
            "missing {needle:?}:\n{}",
            migrated.text
        );
    }
    let tree = canvas_contracts::ccl::parse_contract(&migrated.text).unwrap();
    assert_eq!(tree.canonical_text(), migrated.text);
    assert_eq!(tree.to_core().unwrap(), migrated.contract);

    // Start -> Revert(reason="stopped") -> End
    let mut graph = VisualGraph::new("Halt");
    let start = Uuid::new_v4();
    let revert = Uuid::new_v4();
    let end = Uuid::new_v4();
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    graph.add_node(
        flow_node(revert, "Revert")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("reason", "Reason", ValueType::String),
            ])
            .with_property("reason", serde_json::json!("stopped")),
    );
    graph.add_node(
        VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );
    connect(&mut graph, start, "flow_out", revert, "flow_in");
    connect(&mut graph, revert, "flow_out", end, "flow_in");

    let lowered = lower_graph(&graph).unwrap();
    let handler = &lowered.contract.handlers[0];
    assert_eq!(
        handler.body,
        vec![Stmt::Revert {
            reason: "stopped".to_string(),
        }]
    );
    assert!(handler.uses.is_empty());
    assert!(lowered
        .notes
        .iter()
        .any(|note| note.contains("Revert") && note.contains("unreachable")));
    assert_lean_accepts("revert_node", &lowered);

    let (trace, _) = simulate_graph(&graph);
    assert!(!trace.success);
    assert!(
        trace
            .error
            .as_deref()
            .is_some_and(|error| error.contains("stopped")),
        "{:?}",
        trace.error
    );
    let mut interpreter = Interpreter::new(lowered.contract.clone());
    let aborted = interpreter
        .call(&lowered.handler_name, &[], &Caller::anyone())
        .unwrap_err();
    assert_eq!(aborted, AbortReason::Reverted("stopped".to_string()));

    let migrated = canvas_contracts::ccl::graph_to_ccl(&graph).unwrap();
    assert!(
        migrated.text.contains("    revert \"stopped\"\n"),
        "{}",
        migrated.text
    );
    let tree = canvas_contracts::ccl::parse_contract(&migrated.text).unwrap();
    assert_eq!(tree.canonical_text(), migrated.text);
    assert_eq!(tree.to_core().unwrap(), migrated.contract);
}

fn connected_environment_input_graph(
    target_node_type: &str,
    target_port: &str,
    configure: impl FnOnce(VisualNode) -> VisualNode,
) -> VisualGraph {
    let mut graph = VisualGraph::new("Connected Input");
    let start = Uuid::new_v4();
    let sender = Uuid::new_v4();
    let target = Uuid::new_v4();
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    graph.add_node(flow_node(sender, "GetSender"));
    graph.add_node(configure(
        VisualNode::new(target, target_node_type, Position::new(0.0, 0.0))
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new(target_port, "Input", ValueType::String),
            ])
            .with_outputs(vec![Port::new("flow_out", "Flow Out", ValueType::Flow)]),
    ));
    connect(&mut graph, start, "flow_out", sender, "flow_in");
    connect(&mut graph, sender, "flow_out", target, "flow_in");
    connect(&mut graph, sender, "sender", target, target_port);
    graph
}

#[test]
fn emit_event_and_revert_refuse_dynamic_or_payload_inputs() {
    let graph = single_node_graph("EmitEvent", |node| node);
    let error = lowering_error(&graph);
    assert!(
        error.contains("missing string `event_name` property"),
        "{error}"
    );

    let graph = single_node_graph("EmitEvent", |node| {
        node.with_property("event_name", serde_json::json!("Bad Event"))
    });
    let error = lowering_error(&graph);
    assert!(
        error.contains("`event_name` `Bad Event` is not an identifier"),
        "{error}"
    );

    let graph = single_node_graph("EmitEvent", |node| {
        node.with_property("event_name", serde_json::json!("Paused"))
            .with_property("event_data", serde_json::json!({"k": 1}))
    });
    let error = lowering_error(&graph);
    assert!(
        error.contains("`event_data` is an object") && error.contains("empty payload"),
        "{error}"
    );

    let graph = connected_environment_input_graph("EmitEvent", "event_name", |node| node);
    let error = lowering_error(&graph);
    assert!(
        error.contains("`event_name` is connected") && error.contains("constant event names"),
        "{error}"
    );

    let graph = connected_environment_input_graph("EmitEvent", "event_data", |node| {
        node.with_property("event_name", serde_json::json!("Paused"))
    });
    let error = lowering_error(&graph);
    assert!(
        error.contains("`event_data` is connected") && error.contains("empty payload"),
        "{error}"
    );

    let graph = single_node_graph("Revert", |node| node);
    let error = lowering_error(&graph);
    assert!(
        error.contains("missing string `reason` property"),
        "{error}"
    );

    let graph = connected_environment_input_graph("Revert", "reason", |node| node);
    let error = lowering_error(&graph);
    assert!(
        error.contains("`reason` is connected") && error.contains("constant revert reasons"),
        "{error}"
    );
}

#[test]
fn hash_sha256_lowers_to_digest_bytes_and_ccl() {
    // Start -> HashSha256(input="abc") -> WriteStorage(digest=hash) -> End
    let mut graph = VisualGraph::new("Hash");
    let start = Uuid::new_v4();
    let hash_node = Uuid::new_v4();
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
        flow_node(hash_node, "HashSha256")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("input", "Input", ValueType::Bytes).required(),
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("hash", "Hash", ValueType::Bytes),
            ])
            .with_property("input", serde_json::json!("abc")),
    );
    graph.add_node(
        flow_node(write, "WriteStorage")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
                Port::new("value", "Value", ValueType::Any).required(),
            ])
            .with_property("key", serde_json::json!("digest")),
    );
    graph.add_node(
        VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );
    connect(&mut graph, start, "flow_out", hash_node, "flow_in");
    connect(&mut graph, hash_node, "flow_out", write, "flow_in");
    connect(&mut graph, hash_node, "hash", write, "value");
    connect(&mut graph, write, "flow_out", end, "flow_in");

    let lowered = lower_graph(&graph).unwrap();
    let handler = &lowered.contract.handlers[0];
    assert_eq!(
        handler.body[0],
        Stmt::Bind {
            result: ValueId(0),
            linear: false,
            expr: ExprKind::HashSha256 {
                input: Operand::Lit(Literal::Text("abc".to_string())),
            },
        }
    );
    assert_eq!(
        handler.body[1],
        Stmt::PutStorage {
            map: STORAGE_MAP.to_string(),
            key: Operand::Lit(Literal::Text("digest".to_string())),
            value: Operand::Var(ValueId(0)),
        }
    );
    assert_eq!(handler.uses, vec![Effect::Write(STORAGE_MAP.to_string())]);
    assert_eq!(
        lowered.contract.storage[0].ty,
        CoreType::Map {
            key: Box::new(CoreType::Text),
            value: Box::new(CoreType::Bytes),
            max_entries: None,
        }
    );
    assert!(lowered.notes.iter().any(|note| note.contains("HashSha256")
        && note.contains("32-byte digest")
        && note.contains("hex string")));
    assert_lean_accepts("hash_sha256", &lowered);

    let expected_digest = Sha256::digest(b"abc").to_vec();
    let (trace, context) = simulate_graph(&graph);
    assert!(trace.success);
    assert_eq!(
        context.storage.get("digest"),
        Some(&serde_json::json!(hex::encode(&expected_digest)))
    );
    let mut interpreter = Interpreter::new(lowered.contract.clone());
    interpreter
        .call(&lowered.handler_name, &[], &Caller::anyone())
        .unwrap();
    assert_eq!(
        interpreter
            .storage_value(STORAGE_MAP, &Value::Text("digest".to_string()))
            .unwrap(),
        Value::Bytes(expected_digest)
    );

    let migrated = canvas_contracts::ccl::graph_to_ccl(&graph).unwrap();
    for needle in [
        "storage: Map<text, bytes>",
        "let v0 = sha256(\"abc\")",
        "storage.put(\"digest\", v0)",
    ] {
        assert!(
            migrated.text.contains(needle),
            "missing {needle:?}:\n{}",
            migrated.text
        );
    }
    let tree = canvas_contracts::ccl::parse_contract(&migrated.text).unwrap();
    assert_eq!(tree.canonical_text(), migrated.text);
    assert_eq!(tree.to_core().unwrap(), migrated.contract);
}

const DORMANCY_PROOF_JSON: &str = r#"{"version":"chrononode:dormancy:v1","chain_id":"bitcoin-light","address":"1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa","dormant_since_block":800000,"current_block":900000,"threshold_blocks":100000}"#;

fn decode_proof_node(id: Uuid) -> VisualNode {
    flow_node(id, "DecodeProof")
        .with_inputs(vec![
            Port::new("flow_in", "Flow In", ValueType::Flow).required(),
            Port::new("proof_json", "Proof JSON", ValueType::String),
        ])
        .with_outputs(vec![
            Port::new("flow_out", "Flow Out", ValueType::Flow),
            Port::new("chain_id", "Chain ID", ValueType::String),
            Port::new("address", "Address", ValueType::String),
            Port::new(
                "dormant_since_block",
                "Dormant Since Block",
                ValueType::Integer,
            ),
        ])
        .with_property("proof_json", serde_json::json!(DORMANCY_PROOF_JSON))
}

#[test]
fn decode_proof_constant_proof_json_lowers_faithfully() {
    // Text outputs: Start -> DecodeProof -> WriteStorage(chain_id/address) -> End
    let mut text_graph = VisualGraph::new("DecodeProof Text");
    let start = Uuid::new_v4();
    let decode = Uuid::new_v4();
    let write_chain = Uuid::new_v4();
    let write_address = Uuid::new_v4();
    let end = Uuid::new_v4();
    let write_node = |id: Uuid, key: &str| {
        flow_node(id, "WriteStorage")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
                Port::new("value", "Value", ValueType::Any).required(),
            ])
            .with_property("key", serde_json::json!(key))
    };
    text_graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    text_graph.add_node(decode_proof_node(decode));
    text_graph.add_node(write_node(write_chain, "chain"));
    text_graph.add_node(write_node(write_address, "address"));
    text_graph.add_node(
        VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );
    connect(&mut text_graph, start, "flow_out", decode, "flow_in");
    connect(&mut text_graph, decode, "flow_out", write_chain, "flow_in");
    connect(&mut text_graph, decode, "chain_id", write_chain, "value");
    connect(
        &mut text_graph,
        write_chain,
        "flow_out",
        write_address,
        "flow_in",
    );
    connect(&mut text_graph, decode, "address", write_address, "value");
    connect(&mut text_graph, write_address, "flow_out", end, "flow_in");

    assert_lowering_fidelity("decode_proof_text", &text_graph);
    let lowered = lower_graph(&text_graph).unwrap();
    assert_eq!(
        lowered.contract.handlers[0].body,
        vec![
            Stmt::Bind {
                result: ValueId(0),
                linear: false,
                expr: ExprKind::Const {
                    value: Literal::Text("bitcoin-light".to_string()),
                },
            },
            Stmt::Bind {
                result: ValueId(1),
                linear: false,
                expr: ExprKind::Const {
                    value: Literal::Text("1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa".to_string()),
                },
            },
            Stmt::Bind {
                result: ValueId(2),
                linear: false,
                expr: ExprKind::Const {
                    value: Literal::UInt(800000),
                },
            },
            Stmt::PutStorage {
                map: STORAGE_MAP.to_string(),
                key: Operand::Lit(Literal::Text("chain".to_string())),
                value: var(0),
            },
            Stmt::PutStorage {
                map: STORAGE_MAP.to_string(),
                key: Operand::Lit(Literal::Text("address".to_string())),
                value: var(1),
            },
        ]
    );
    assert!(lowered.notes.iter().any(|note| note.contains("DecodeProof")
        && note.contains("folded constant `proof_json`")
        && note.contains("host function")));

    // Uint output: Start -> DecodeProof -> Add(dormant_since_block, 1) -> End
    let mut uint_graph = VisualGraph::new("DecodeProof Uint");
    let start = Uuid::new_v4();
    let decode = Uuid::new_v4();
    let add = Uuid::new_v4();
    let end = Uuid::new_v4();
    uint_graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    uint_graph.add_node(decode_proof_node(decode));
    uint_graph.add_node(
        flow_node(add, "Add")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("a", "A", ValueType::Integer).required(),
                Port::new("b", "B", ValueType::Integer).required(),
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("result", "Result", ValueType::Integer),
            ])
            .with_property("b", serde_json::json!(1)),
    );
    uint_graph.add_node(
        VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );
    connect(&mut uint_graph, start, "flow_out", decode, "flow_in");
    connect(&mut uint_graph, decode, "flow_out", add, "flow_in");
    connect(&mut uint_graph, decode, "dormant_since_block", add, "a");
    connect(&mut uint_graph, add, "flow_out", end, "flow_in");

    assert_lowering_fidelity("decode_proof_uint", &uint_graph);
    let lowered = lower_graph(&uint_graph).unwrap();
    assert_eq!(
        lowered.contract.handlers[0].body,
        vec![
            Stmt::Bind {
                result: ValueId(0),
                linear: false,
                expr: ExprKind::Const {
                    value: Literal::Text("bitcoin-light".to_string()),
                },
            },
            Stmt::Bind {
                result: ValueId(1),
                linear: false,
                expr: ExprKind::Const {
                    value: Literal::Text("1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa".to_string()),
                },
            },
            Stmt::Bind {
                result: ValueId(2),
                linear: false,
                expr: ExprKind::Const {
                    value: Literal::UInt(800000),
                },
            },
            Stmt::Bind {
                result: ValueId(3),
                linear: false,
                expr: ExprKind::CheckedBinOp {
                    op: BinaryOp::Add,
                    left: var(2),
                    right: Operand::Lit(Literal::UInt(1)),
                },
            },
            Stmt::Emit {
                event: RESULT_EVENT.to_string(),
                data: vec![var(3)],
            },
        ]
    );
}

#[test]
fn decode_proof_refuses_connected_or_invalid_proof_json() {
    // Connected proof_json.
    let mut graph = VisualGraph::new("DecodeProof Connected");
    let start = Uuid::new_v4();
    let sender = Uuid::new_v4();
    let decode = Uuid::new_v4();
    let end = Uuid::new_v4();
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    graph.add_node(flow_node(sender, "GetSender").with_outputs(vec![
        Port::new("flow_out", "Flow Out", ValueType::Flow),
        Port::new("sender", "Sender", ValueType::String),
    ]));
    graph.add_node(decode_proof_node(decode));
    graph.add_node(
        VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );
    connect(&mut graph, start, "flow_out", sender, "flow_in");
    connect(&mut graph, sender, "flow_out", decode, "flow_in");
    connect(&mut graph, sender, "sender", decode, "proof_json");
    connect(&mut graph, decode, "flow_out", end, "flow_in");
    // A connected proof is read at run time, but only from JSON bytes/text:
    // the sender address is not a proof.
    let error = lowering_error(&graph);
    assert!(
        error.contains("input `proof_json` is connected")
            && error.contains("expected JSON bytes or text"),
        "{error}"
    );

    // Missing property and non-string property.
    let missing = lowering_error(&single_node_graph("DecodeProof", |node| node));
    assert!(
        missing.contains("missing string `proof_json` property"),
        "{missing}"
    );
    let non_string = lowering_error(&single_node_graph("DecodeProof", |node| {
        node.with_property("proof_json", serde_json::json!(7))
    }));
    assert!(
        non_string.contains("missing string `proof_json` property"),
        "{non_string}"
    );

    // Malformed JSON and payloads missing required DormancyProof fields.
    for (proof_json, expected) in [
        ("{not-json", "Invalid proof JSON"),
        ("[]", "Proof JSON must be an object"),
        (r#"{"address":"a","dormant_since_block":1}"#, "chain_id"),
        (r#"{"chain_id":"c","dormant_since_block":1}"#, "address"),
        (r#"{"chain_id":"c","address":"a"}"#, "dormant_since_block"),
    ] {
        let graph = single_node_graph("DecodeProof", |node| {
            node.with_property("proof_json", serde_json::json!(proof_json))
        });
        let error = lowering_error(&graph);
        assert!(
            error.contains("DecodeProof node") && error.contains(expected),
            "proof_json {proof_json:?}: {error}"
        );
    }
}

#[test]
fn hash_sha256_refuses_missing_and_non_hashable_inputs() {
    let graph = single_node_graph("HashSha256", |node| node);
    let error = lowering_error(&graph);
    assert!(error.contains("missing input `input`"), "{error}");

    let graph = single_node_graph("HashSha256", |node| {
        node.with_property("input", serde_json::json!(5))
    });
    let error = lowering_error(&graph);
    assert!(
        error.contains("input `input` must be a string property or connected bytes/text value")
            && error.contains("a number"),
        "{error}"
    );

    let mut graph = VisualGraph::new("Bad Hash Input");
    let start = Uuid::new_v4();
    let add = Uuid::new_v4();
    let hash_node = Uuid::new_v4();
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
    graph.add_node(flow_node(hash_node, "HashSha256").with_inputs(vec![
        Port::new("flow_in", "Flow In", ValueType::Flow).required(),
        Port::new("input", "Input", ValueType::Bytes).required(),
    ]));
    graph.add_node(
        VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );
    connect(&mut graph, start, "flow_out", add, "flow_in");
    connect(&mut graph, add, "flow_out", hash_node, "flow_in");
    connect(&mut graph, add, "result", hash_node, "input");
    connect(&mut graph, hash_node, "flow_out", end, "flow_in");
    let error = lowering_error(&graph);
    assert!(
        error.contains("hash input expects bytes or text") && error.contains("u128"),
        "{error}"
    );
}

fn resurgence_storage_write_node(id: Uuid, key: &str) -> VisualNode {
    flow_node(id, "WriteStorage")
        .with_inputs(vec![
            Port::new("flow_in", "Flow In", ValueType::Flow).required(),
            Port::new("key", "Key", ValueType::String).required(),
            Port::new("value", "Value", ValueType::Any).required(),
        ])
        .with_property("key", serde_json::json!(key))
}

fn emit_dormancy_result_node(id: Uuid) -> VisualNode {
    flow_node(id, "EmitDormancyOracleResult")
        .with_inputs(vec![
            Port::new("flow_in", "Flow In", ValueType::Flow).required(),
            Port::new("token_address", "Token Address", ValueType::String),
            Port::new("dormancy_score", "Dormancy Score", ValueType::Integer),
            Port::new("risk_label", "Risk Label", ValueType::String),
            Port::new("proof_hash", "Proof Hash", ValueType::Bytes),
        ])
        .with_outputs(vec![
            Port::new("flow_out", "Flow Out", ValueType::Flow),
            Port::new("token", "Token", ValueType::String),
        ])
}

fn end_node(id: Uuid) -> VisualNode {
    VisualNode::new(id, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
        "flow_in",
        "Flow In",
        ValueType::Flow,
    )
    .required()])
}

#[test]
fn calculate_dormancy_score_defaults_and_emit_dormancy_result_lower_faithfully() {
    // Start -> CalculateDormancyScore(defaults) -> WriteStorage(score)
    //       -> EmitDormancyOracleResult(Token=0xabc) -> End
    let mut graph = VisualGraph::new("Dormancy Score");
    let start = Uuid::new_v4();
    let calculate = Uuid::new_v4();
    let write = Uuid::new_v4();
    let emit = Uuid::new_v4();
    let end = Uuid::new_v4();
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    graph.add_node(
        flow_node(calculate, "CalculateDormancyScore")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("age_score", "Age Score", ValueType::Integer),
                Port::new("liquidity_score", "Liquidity Score", ValueType::Integer),
                Port::new("governance_score", "Governance Score", ValueType::Integer),
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("dormancy_score", "Dormancy Score", ValueType::Integer),
            ]),
    );
    graph.add_node(resurgence_storage_write_node(write, "score"));
    graph.add_node(
        emit_dormancy_result_node(emit).with_property("token_address", serde_json::json!("0xabc")),
    );
    graph.add_node(end_node(end));
    connect(&mut graph, start, "flow_out", calculate, "flow_in");
    connect(&mut graph, calculate, "flow_out", write, "flow_in");
    connect(&mut graph, calculate, "dormancy_score", write, "value");
    connect(&mut graph, write, "flow_out", emit, "flow_in");
    connect(&mut graph, emit, "flow_out", end, "flow_in");

    assert_lowering_fidelity("calculate_dormancy_score_defaults", &graph);
    let lowered = lower_graph(&graph).unwrap();
    let handler = &lowered.contract.handlers[0];
    assert_eq!(
        handler.body,
        vec![
            Stmt::Bind {
                result: ValueId(0),
                linear: false,
                expr: ExprKind::CheckedBinOp {
                    op: BinaryOp::Mul,
                    left: lit(Literal::UInt(80)),
                    right: lit(Literal::UInt(4)),
                },
            },
            Stmt::Bind {
                result: ValueId(1),
                linear: false,
                expr: ExprKind::CheckedBinOp {
                    op: BinaryOp::Mul,
                    left: lit(Literal::UInt(70)),
                    right: lit(Literal::UInt(3)),
                },
            },
            Stmt::Bind {
                result: ValueId(2),
                linear: false,
                expr: ExprKind::CheckedBinOp {
                    op: BinaryOp::Mul,
                    left: lit(Literal::UInt(60)),
                    right: lit(Literal::UInt(3)),
                },
            },
            Stmt::Bind {
                result: ValueId(3),
                linear: false,
                expr: ExprKind::CheckedBinOp {
                    op: BinaryOp::Add,
                    left: var(0),
                    right: var(1),
                },
            },
            Stmt::Bind {
                result: ValueId(4),
                linear: false,
                expr: ExprKind::CheckedBinOp {
                    op: BinaryOp::Add,
                    left: var(3),
                    right: var(2),
                },
            },
            Stmt::Bind {
                result: ValueId(5),
                linear: false,
                expr: ExprKind::CheckedBinOp {
                    op: BinaryOp::Div,
                    left: var(4),
                    right: lit(Literal::UInt(10)),
                },
            },
            Stmt::PutStorage {
                map: STORAGE_MAP.to_string(),
                key: lit(Literal::Text("score".to_string())),
                value: var(5),
            },
            Stmt::Emit {
                event: "DormancyOracleResult".to_string(),
                data: Vec::new(),
            },
        ]
    );
    assert_eq!(
        handler.uses,
        vec![
            Effect::Write(STORAGE_MAP.to_string()),
            Effect::Emit("DormancyOracleResult".to_string()),
        ]
    );
    assert!(lowered
        .notes
        .iter()
        .any(|note| note.contains("CalculateDormancyScore")
            && note.contains("defaults 80/70/60")
            && note.contains("4/3/3")));
    assert!(lowered
        .notes
        .iter()
        .any(|note| note.contains("EmitDormancyOracleResult") && note.contains("empty payload")));

    // GraphExecutor score is (80*4 + 70*3 + 60*3) / 10 = 71 and it emits the
    // empty DormancyOracleResult event; the lowered interpreter does the same.
    let (trace, context) = simulate_graph(&graph);
    assert!(trace.success, "{:?}", trace.error);
    assert_eq!(context.storage.get("score"), Some(&serde_json::json!(71)));
    assert_eq!(context.events.len(), 1);
    assert_eq!(context.events[0].name, "DormancyOracleResult");
    assert!(context.events[0].data.is_empty());
    let mut interpreter = Interpreter::new(lowered.contract.clone());
    let outcome = interpreter
        .call(&lowered.handler_name, &[], &Caller::anyone())
        .unwrap();
    assert_eq!(
        interpreter
            .storage_value(STORAGE_MAP, &Value::Text("score".to_string()))
            .unwrap(),
        Value::UInt(71)
    );
    assert_eq!(
        outcome.events,
        vec![EmittedEvent {
            event: "DormancyOracleResult".to_string(),
            data: Vec::new(),
        }]
    );

    // The lowered CoreIR forms compile through the BaaLS WASM back end.
    let _module = canvas_contracts::core::wasm_backend::compile_core_contract(&lowered.contract)
        .expect("resurgence arithmetic/event lowering should compile to WASM");

    let migrated = canvas_contracts::ccl::graph_to_ccl(&graph).unwrap();
    for needle in [
        "let v0 = 80 * 4",
        "let v5 = v4 / 10",
        "storage.put(\"score\", v5)",
        "emit DormancyOracleResult()",
        "uses write(storage), emit(DormancyOracleResult)",
    ] {
        assert!(
            migrated.text.contains(needle),
            "missing {needle:?}:\n{}",
            migrated.text
        );
    }
    let tree = canvas_contracts::ccl::parse_contract(&migrated.text).unwrap();
    assert_eq!(tree.canonical_text(), migrated.text);
    assert_eq!(tree.to_core().unwrap(), migrated.contract);
}

#[test]
fn calculate_dormancy_score_accepts_connected_inputs_and_refuses_non_integer_inputs() {
    // Start -> Add(10, 20) -> CalculateDormancyScore(age=result, liq=70, gov=60)
    //       -> WriteStorage(score) -> End
    let mut graph = VisualGraph::new("Connected Dormancy Score");
    let start = Uuid::new_v4();
    let add = Uuid::new_v4();
    let calculate = Uuid::new_v4();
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
            .with_property("a", serde_json::json!(10))
            .with_property("b", serde_json::json!(20)),
    );
    graph.add_node(
        flow_node(calculate, "CalculateDormancyScore")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("age_score", "Age Score", ValueType::Integer),
                Port::new("liquidity_score", "Liquidity Score", ValueType::Integer),
                Port::new("governance_score", "Governance Score", ValueType::Integer),
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("dormancy_score", "Dormancy Score", ValueType::Integer),
            ])
            .with_property("liquidity_score", serde_json::json!(70))
            .with_property("governance_score", serde_json::json!(60)),
    );
    graph.add_node(resurgence_storage_write_node(write, "score"));
    graph.add_node(end_node(end));
    connect(&mut graph, start, "flow_out", add, "flow_in");
    connect(&mut graph, add, "flow_out", calculate, "flow_in");
    connect(&mut graph, add, "result", calculate, "age_score");
    connect(&mut graph, calculate, "flow_out", write, "flow_in");
    connect(&mut graph, calculate, "dormancy_score", write, "value");
    connect(&mut graph, write, "flow_out", end, "flow_in");

    assert_lowering_fidelity("calculate_dormancy_score_connected", &graph);
    let (trace, context) = simulate_graph(&graph);
    assert!(trace.success, "{:?}", trace.error);
    assert_eq!(context.storage.get("score"), Some(&serde_json::json!(51)));
    let lowered = lower_graph(&graph).unwrap();
    assert!(matches!(
        &lowered.contract.handlers[0].body[1],
        Stmt::Bind {
            result: ValueId(1),
            expr: ExprKind::CheckedBinOp {
                op: BinaryOp::Mul,
                left: Operand::Var(ValueId(0)),
                right: Operand::Lit(Literal::UInt(4)),
            },
            ..
        }
    ));

    // A connected non-u128 input is refused instead of silently falling back
    // to the legacy default.
    let graph = connected_environment_input_graph("CalculateDormancyScore", "age_score", |node| {
        node.with_outputs(vec![
            Port::new("flow_out", "Flow Out", ValueType::Flow),
            Port::new("dormancy_score", "Dormancy Score", ValueType::Integer),
        ])
    });
    let error = lowering_error(&graph);
    assert!(
        error.contains("input `age_score` is connected")
            && error.contains("of type address")
            && error.contains("arithmetic expects u128 values"),
        "{error}"
    );

    let graph = single_node_graph("CalculateDormancyScore", |node| {
        node.with_property("age_score", serde_json::json!("high"))
    });
    let error = lowering_error(&graph);
    assert!(
        error.contains("input `age_score`")
            && error.contains("expected a non-negative integer")
            && error.contains("a string"),
        "{error}"
    );
}

fn normalize_dead_coin_graph(raw_score: Option<u64>, output_port: &str) -> VisualGraph {
    let mut graph = VisualGraph::new("Normalize Dead Coin Risk");
    let start = Uuid::new_v4();
    let normalize = Uuid::new_v4();
    let write = Uuid::new_v4();
    let end = Uuid::new_v4();
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    let normalize_node = flow_node(normalize, "NormalizeDeadCoinRisk")
        .with_inputs(vec![
            Port::new("flow_in", "Flow In", ValueType::Flow).required(),
            Port::new("raw_score", "Raw Score", ValueType::Integer),
        ])
        .with_outputs(vec![
            Port::new("flow_out", "Flow Out", ValueType::Flow),
            Port::new("normalized_score", "Normalized Score", ValueType::Integer),
            Port::new("risk_label", "Risk Label", ValueType::String),
        ]);
    graph.add_node(match raw_score {
        Some(raw) => normalize_node.with_property("raw_score", serde_json::json!(raw)),
        None => normalize_node,
    });
    graph.add_node(resurgence_storage_write_node(write, "out"));
    graph.add_node(end_node(end));
    connect(&mut graph, start, "flow_out", normalize, "flow_in");
    connect(&mut graph, normalize, "flow_out", write, "flow_in");
    connect(&mut graph, normalize, output_port, write, "value");
    connect(&mut graph, write, "flow_out", end, "flow_in");
    graph
}

#[test]
fn normalize_dead_coin_risk_folds_constant_default_and_threshold_labels() {
    for (raw_score, output_port, expected) in [
        (Some(85), "normalized_score", Value::UInt(85)),
        (Some(85), "risk_label", Value::Text("Abandoned".to_string())),
        (Some(75), "risk_label", Value::Text("Dormant".to_string())),
        (Some(50), "risk_label", Value::Text("Active".to_string())),
        (Some(150), "normalized_score", Value::UInt(100)),
        (None, "risk_label", Value::Text("Active".to_string())),
    ] {
        let graph = normalize_dead_coin_graph(raw_score, output_port);
        let name = format!(
            "normalize_{}_{}",
            raw_score
                .map(|raw| raw.to_string())
                .unwrap_or_else(|| "default".to_string()),
            output_port
        );
        assert_lowering_fidelity(&name, &graph);
        let lowered = lower_graph(&graph).unwrap();
        let mut interpreter = Interpreter::new(lowered.contract.clone());
        interpreter
            .call(&lowered.handler_name, &[], &Caller::anyone())
            .unwrap();
        assert_eq!(
            interpreter
                .storage_value(STORAGE_MAP, &Value::Text("out".to_string()))
                .unwrap(),
            expected,
            "normalize score {raw_score:?} output {output_port}"
        );
    }

    let graph = normalize_dead_coin_graph(Some(85), "normalized_score");
    let lowered = lower_graph(&graph).unwrap();
    assert_eq!(
        lowered.contract.handlers[0].body,
        vec![
            Stmt::Bind {
                result: ValueId(0),
                linear: false,
                expr: ExprKind::Const {
                    value: Literal::UInt(85),
                },
            },
            Stmt::Bind {
                result: ValueId(1),
                linear: false,
                expr: ExprKind::Const {
                    value: Literal::Text("Abandoned".to_string()),
                },
            },
            Stmt::PutStorage {
                map: STORAGE_MAP.to_string(),
                key: lit(Literal::Text("out".to_string())),
                value: var(0),
            },
        ]
    );
    assert!(lowered
        .notes
        .iter()
        .any(|note| note.contains("NormalizeDeadCoinRisk")
            && note.contains("raw_score` 85")
            && note.contains("normalized_score 85")
            && note.contains("`Abandoned`")));

    let graph = normalize_dead_coin_graph(Some(85), "risk_label");
    let migrated = canvas_contracts::ccl::graph_to_ccl(&graph).unwrap();
    for needle in [
        "let v0 = 85",
        "let v1 = \"Abandoned\"",
        "storage.put(\"out\", v1)",
    ] {
        assert!(
            migrated.text.contains(needle),
            "missing {needle:?}:\n{}",
            migrated.text
        );
    }
    let tree = canvas_contracts::ccl::parse_contract(&migrated.text).unwrap();
    assert_eq!(tree.canonical_text(), migrated.text);
    assert_eq!(tree.to_core().unwrap(), migrated.contract);
}

#[test]
fn normalize_dead_coin_risk_refuses_connected_or_invalid_raw_score() {
    // Start -> Add(10, 20) -> NormalizeDeadCoinRisk(raw_score=result) -> End
    let mut graph = VisualGraph::new("Dynamic Normalize");
    let start = Uuid::new_v4();
    let add = Uuid::new_v4();
    let normalize = Uuid::new_v4();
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
            .with_property("a", serde_json::json!(10))
            .with_property("b", serde_json::json!(20)),
    );
    graph.add_node(
        flow_node(normalize, "NormalizeDeadCoinRisk")
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("raw_score", "Raw Score", ValueType::Integer),
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("normalized_score", "Normalized Score", ValueType::Integer),
                Port::new("risk_label", "Risk Label", ValueType::String),
            ]),
    );
    graph.add_node(end_node(end));
    connect(&mut graph, start, "flow_out", add, "flow_in");
    connect(&mut graph, add, "flow_out", normalize, "flow_in");
    connect(&mut graph, add, "result", normalize, "raw_score");
    connect(&mut graph, normalize, "flow_out", end, "flow_in");

    let error = lowering_error(&graph);
    assert!(
        error.contains("NormalizeDeadCoinRisk node")
            && error.contains("`raw_score` is connected")
            && error.contains("only a constant integer `raw_score` property")
            && error.contains("default 50")
            && error.contains("dynamic clamped score/label values"),
        "{error}"
    );

    let graph = single_node_graph("NormalizeDeadCoinRisk", |node| {
        node.with_property("raw_score", serde_json::json!(-1))
    });
    let error = lowering_error(&graph);
    assert!(
        error.contains("input `raw_score`") && error.contains("negative integer -1"),
        "{error}"
    );
}

#[test]
fn emit_dormancy_oracle_result_default_token_and_event_lower_faithfully() {
    // Start -> EmitDormancyOracleResult(default token) -> WriteStorage(token) -> End
    let mut graph = VisualGraph::new("Emit Dormancy Oracle Result");
    let start = Uuid::new_v4();
    let emit = Uuid::new_v4();
    let write = Uuid::new_v4();
    let end = Uuid::new_v4();
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    graph.add_node(emit_dormancy_result_node(emit));
    graph.add_node(resurgence_storage_write_node(write, "token"));
    graph.add_node(end_node(end));
    connect(&mut graph, start, "flow_out", emit, "flow_in");
    connect(&mut graph, emit, "flow_out", write, "flow_in");
    connect(&mut graph, emit, "token", write, "value");
    connect(&mut graph, write, "flow_out", end, "flow_in");

    assert_lowering_fidelity("emit_dormancy_result_default_token", &graph);
    let lowered = lower_graph(&graph).unwrap();
    let handler = &lowered.contract.handlers[0];
    assert_eq!(
        handler.body,
        vec![
            Stmt::Emit {
                event: "DormancyOracleResult".to_string(),
                data: Vec::new(),
            },
            Stmt::PutStorage {
                map: STORAGE_MAP.to_string(),
                key: lit(Literal::Text("token".to_string())),
                value: lit(Literal::Text("0x0".to_string())),
            },
        ]
    );
    assert_eq!(
        handler.uses,
        vec![
            Effect::Emit("DormancyOracleResult".to_string()),
            Effect::Write(STORAGE_MAP.to_string()),
        ]
    );
    assert!(lowered
        .notes
        .iter()
        .any(|note| note.contains("EmitDormancyOracleResult")
            && note.contains("empty payload")
            && note.contains("default `0x0`")));

    let (trace, context) = simulate_graph(&graph);
    assert!(trace.success, "{:?}", trace.error);
    assert_eq!(
        context.storage.get("token"),
        Some(&serde_json::json!("0x0"))
    );
    assert_eq!(context.events.len(), 1);
    assert_eq!(context.events[0].name, "DormancyOracleResult");
    assert!(context.events[0].data.is_empty());
    let mut interpreter = Interpreter::new(lowered.contract.clone());
    let outcome = interpreter
        .call(&lowered.handler_name, &[], &Caller::anyone())
        .unwrap();
    assert_eq!(
        interpreter
            .storage_value(STORAGE_MAP, &Value::Text("token".to_string()))
            .unwrap(),
        Value::Text("0x0".to_string())
    );
    assert_eq!(
        outcome.events,
        vec![EmittedEvent {
            event: "DormancyOracleResult".to_string(),
            data: Vec::new(),
        }]
    );

    let _module = canvas_contracts::core::wasm_backend::compile_core_contract(&lowered.contract)
        .expect("dormancy result event/storage lowering should compile to WASM");

    let migrated = canvas_contracts::ccl::graph_to_ccl(&graph).unwrap();
    for needle in [
        "emit DormancyOracleResult()",
        "storage.put(\"token\", \"0x0\")",
        "uses emit(DormancyOracleResult), write(storage)",
    ] {
        assert!(
            migrated.text.contains(needle),
            "missing {needle:?}:\n{}",
            migrated.text
        );
    }
    let tree = canvas_contracts::ccl::parse_contract(&migrated.text).unwrap();
    assert_eq!(tree.canonical_text(), migrated.text);
    assert_eq!(tree.to_core().unwrap(), migrated.contract);
}

#[test]
fn emit_dormancy_oracle_result_lowers_dynamic_text_token_and_refuses_non_text_token() {
    // Start -> DecodeProof(address) -> EmitDormancyOracleResult(token=address)
    //       -> WriteStorage(token) -> End
    let mut graph = VisualGraph::new("Dormancy Token From Proof");
    let start = Uuid::new_v4();
    let decode = Uuid::new_v4();
    let emit = Uuid::new_v4();
    let write = Uuid::new_v4();
    let end = Uuid::new_v4();
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    graph.add_node(decode_proof_node(decode));
    graph.add_node(emit_dormancy_result_node(emit));
    graph.add_node(resurgence_storage_write_node(write, "token"));
    graph.add_node(end_node(end));
    connect(&mut graph, start, "flow_out", decode, "flow_in");
    connect(&mut graph, decode, "flow_out", emit, "flow_in");
    connect(&mut graph, decode, "address", emit, "token_address");
    connect(&mut graph, emit, "flow_out", write, "flow_in");
    connect(&mut graph, emit, "token", write, "value");
    connect(&mut graph, write, "flow_out", end, "flow_in");

    assert_lowering_fidelity("emit_dormancy_result_from_proof", &graph);
    let lowered = lower_graph(&graph).unwrap();
    let body = &lowered.contract.handlers[0].body;
    assert!(matches!(
        &body[3],
        Stmt::Emit { event, data } if event == "DormancyOracleResult" && data.is_empty()
    ));
    assert!(matches!(
        &body[4],
        Stmt::PutStorage {
            map,
            key: Operand::Lit(Literal::Text(key)),
            value: Operand::Var(ValueId(1)),
        } if map == STORAGE_MAP && key == "token"
    ));

    let (trace, context) = simulate_graph(&graph);
    assert!(trace.success, "{:?}", trace.error);
    assert_eq!(
        context.storage.get("token"),
        Some(&serde_json::json!("1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa"))
    );
    assert_eq!(context.events.len(), 1);
    assert_eq!(context.events[0].name, "DormancyOracleResult");

    let graph = single_node_graph("EmitDormancyOracleResult", |node| {
        node.with_property("token_address", serde_json::json!(7))
    });
    let error = lowering_error(&graph);
    assert!(
        error.contains("input `token_address` must be a string property")
            && error.contains("a number"),
        "{error}"
    );

    // Start -> Add -> EmitDormancyOracleResult(token_address=Add.result) -> End
    let mut graph = VisualGraph::new("Bad Emit Dormancy Token");
    let start = Uuid::new_v4();
    let add = Uuid::new_v4();
    let emit = Uuid::new_v4();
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
    graph.add_node(emit_dormancy_result_node(emit));
    graph.add_node(end_node(end));
    connect(&mut graph, start, "flow_out", add, "flow_in");
    connect(&mut graph, add, "flow_out", emit, "flow_in");
    connect(&mut graph, add, "result", emit, "token_address");
    connect(&mut graph, emit, "flow_out", end, "flow_in");
    let error = lowering_error(&graph);
    assert!(
        error.contains("input `token_address` is connected")
            && error.contains("of type u128")
            && error.contains("expected text or address"),
        "{error}"
    );
}

#[test]
fn unsupported_node_types_are_listed() {
    for node_type in ["ReadCallResult", "CalculateDormancyScore_unknown"] {
        let graph = single_node_graph(node_type, |node| node);
        let error = lowering_error(&graph);
        assert!(
            error.contains("cannot represent yet") && error.contains(node_type),
            "{error}"
        );
    }
    // Nodes that lower still refuse inputs they cannot take on-chain.
    let error = lowering_error(&single_node_graph("CheckTokenAge", |node| node));
    assert!(error.contains("missing input `current_block`"), "{error}");
}

#[test]
fn verify_signature_defaults_empty_inputs_to_false_and_refuses_bad_properties() {
    let graph = single_node_graph("VerifySignature", |node| node);
    assert_lowering_fidelity("verify_signature_empty", &graph);

    let bad_hex = single_node_graph("VerifySignature", |node| {
        node.with_property("signature", serde_json::json!("not-hex"))
    });
    let error = lowering_error(&bad_hex);
    assert!(
        error.contains("`signature` property must be hex-encoded bytes"),
        "{error}"
    );

    let bad_type = single_node_graph("VerifySignature", |node| {
        node.with_property("public_key", serde_json::json!(7))
    });
    let error = lowering_error(&bad_type);
    assert!(
        error.contains("`public_key` must be a hex string property or connected bytes value")
            && error.contains("a number"),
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

// ---- ChronoNode, Resurgence and call-argument nodes on-chain ----

/// A one-leaf `chrononode-proof-v1` proof for `doge` height 7 signed by `key`.
fn signed_chrono_proof(key: &ed25519_dalek::SigningKey, hash: [u8; 32]) -> String {
    use ed25519_dalek::Signer;
    let (chain, height, backend, pointer) = ("doge", 7u64, "fs", "b/7");
    let tag = b"chrononode:v1:block";
    let mut h = Sha256::new();
    h.update((tag.len() as u16).to_be_bytes());
    h.update(tag);
    h.update((chain.len() as u16).to_be_bytes());
    h.update(chain);
    h.update(height.to_be_bytes());
    h.update(hash);
    h.update((backend.len() as u16).to_be_bytes());
    h.update(backend);
    h.update((pointer.len() as u16).to_be_bytes());
    h.update(pointer);
    let root: [u8; 32] = h.finalize().into();
    serde_json::json!({
        "version": "chrononode-proof-v1", "chain_id": chain, "height": height,
        "block_hash": hex::encode(hash), "storage_backend": backend,
        "storage_pointer": pointer, "proof": [],
        "checkpoint": {"checkpoint_id": "c", "start_height": 0, "end_height": 9,
            "root": hex::encode(root),
            "signer_pubkey": hex::encode(key.verifying_key().to_bytes()),
            "signature": hex::encode(key.sign(&root).to_bytes())},
    })
    .to_string()
}

fn call_input_node(id: Uuid, name: &str, value_type: &str, value: serde_json::Value) -> VisualNode {
    let mut node = VisualNode::new(id, "CallInput", Position::new(0.0, 0.0))
        .with_outputs(vec![Port::new("value", "Value", ValueType::Any)]);
    node.properties
        .insert("name".to_string(), serde_json::json!(name));
    node.properties
        .insert("value_type".to_string(), serde_json::json!(value_type));
    node.properties.insert("value".to_string(), value);
    node
}

/// Start -> VerifyChronoProof(proof = CallInput `proof`) -> End.
fn chrono_proof_graph(proof: &str, signer: Option<&str>, block_hash: [u8; 32]) -> VisualGraph {
    let start = Uuid::new_v4();
    let input = Uuid::new_v4();
    let verify = Uuid::new_v4();
    let mut graph = single_node_graph("VerifyChronoProof", |mut node| {
        node.id = verify;
        node.properties.insert(
            "data".to_string(),
            serde_json::json!(hex::encode(block_hash)),
        );
        if let Some(signer) = signer {
            node.properties
                .insert("trusted_signer".to_string(), serde_json::json!(signer));
        }
        node
    });
    let _ = start;
    graph.add_node(call_input_node(
        input,
        "proof",
        "text",
        serde_json::json!(proof),
    ));
    connect(&mut graph, input, "value", verify, "proof");
    graph
}

fn step_output(trace: &ExecutionTrace, node_type: &str, port: &str) -> serde_json::Value {
    trace
        .steps
        .iter()
        .rev()
        .find(|step| step.node_type == node_type)
        .and_then(|step| step.outputs.get(port).cloned())
        .unwrap_or_else(|| panic!("no {node_type}.{port} in trace"))
}

/// Runs the compiled `main` in the local WASM runtime and returns the
/// GraphResult payload.
fn run_compiled(lowered: &LoweredGraph, args: &[Vec<u8>]) -> Result<Vec<u8>, String> {
    let module = canvas_contracts::core::wasm_backend::compile_core_contract(&lowered.contract)?;
    let runtime =
        canvas_contracts::wasm::WasmRuntime::new(&canvas_contracts::config::Config::default())
            .unwrap();
    let result = runtime
        .call_with_storage(
            &module.wasm_bytes,
            HANDLER_NAME,
            args,
            serde_json::json!({}),
            1_000_000,
            &BTreeMap::new(),
        )
        .map_err(|error| error.to_string())?;
    let event = result
        .events
        .iter()
        .find(|event| event.name == format!("0x{}", hex::encode(RESULT_EVENT)))
        .ok_or("no GraphResult event")?;
    let data = event.data["data"].as_str().unwrap();
    Ok(hex::decode(data.trim_start_matches("0x")).unwrap())
}

#[test]
fn chrono_proof_from_a_call_argument_verifies_against_a_pinned_signer() {
    let key = ed25519_dalek::SigningKey::from_bytes(&[9u8; 32]);
    let signer = hex::encode(key.verifying_key().to_bytes());
    let hash = [0x42; 32];
    let proof = signed_chrono_proof(&key, hash);
    let forged = signed_chrono_proof(&ed25519_dalek::SigningKey::from_bytes(&[8u8; 32]), hash);

    // Without a pinned signer the graph is refused: a caller could self-sign.
    let error = lower_graph(&chrono_proof_graph(&proof, None, hash))
        .unwrap_err()
        .to_string();
    assert!(error.contains("trusted_signer"), "{error}");

    for (candidate, expected) in [(&proof, true), (&forged, false)] {
        let graph = chrono_proof_graph(candidate, Some(&signer), hash);
        let (trace, _) = simulate_graph(&graph);
        assert!(trace.success, "{:?}", trace.error);
        assert_eq!(
            step_output(&trace, "VerifyChronoProof", "valid"),
            serde_json::json!(expected)
        );

        let lowered = lower_graph(&graph).unwrap();
        let handler = &lowered.contract.handlers[0];
        assert_eq!(handler.params.len(), 1);
        assert_eq!(handler.params[0].name, "proof");
        assert_eq!(handler.params[0].ty, CoreType::Text);
        let outcome = Interpreter::new(lowered.contract.clone())
            .call(
                HANDLER_NAME,
                &[Value::Text(candidate.to_string())],
                &Caller::anyone(),
            )
            .unwrap();
        let event = outcome
            .events
            .iter()
            .find(|e| e.event == RESULT_EVENT)
            .unwrap();
        assert_eq!(event.data, vec![Value::Bool(expected)]);
        assert_eq!(
            run_compiled(&lowered, &[candidate.as_bytes().to_vec()]).unwrap(),
            vec![1, u8::from(expected)],
            "compiled WASM agrees"
        );
        assert_lean_accepts("chrono_proof_graph", &lowered);
    }
}

#[test]
fn chrono_block_reads_and_resurgence_checks_lower_and_match_graph_executor() {
    let block =
        r#"{"transactions":[{"from":"0xAB","to":"cd","n":1},{"sender":"ef","recipient":"ab"}]}"#;
    let dormancy = r#"{"chain_id":"bitcoin","address":"1abc","dormant_since_block":420}"#;

    // Start -> FetchChronoBlock -> ExtractTxBySender -> DecodeProof(CallInput)
    //       -> CheckTokenAge -> CheckTokenActivityWindow -> End
    let mut graph = VisualGraph::new("Chrono Reads");
    let ids: Vec<Uuid> = (0..7).map(|_| Uuid::new_v4()).collect();
    let (start, fetch, extract, decode, age, window, end) =
        (ids[0], ids[1], ids[2], ids[3], ids[4], ids[5], ids[6]);
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    let mut fetch_node = flow_node(fetch, "FetchChronoBlock");
    fetch_node
        .properties
        .insert("chain_id".to_string(), serde_json::json!("doge"));
    fetch_node
        .properties
        .insert("height".to_string(), serde_json::json!(7));
    graph.add_node(fetch_node);
    let mut extract_node = flow_node(extract, "ExtractTxBySender");
    extract_node
        .properties
        .insert("sender".to_string(), serde_json::json!("0xab"));
    graph.add_node(extract_node);
    graph.add_node(flow_node(decode, "DecodeProof"));
    let input = Uuid::new_v4();
    graph.add_node(call_input_node(
        input,
        "dormancy",
        "text",
        serde_json::json!(dormancy),
    ));
    let mut age_node = flow_node(age, "CheckTokenAge");
    age_node
        .properties
        .insert("token_address".to_string(), serde_json::json!("1abc"));
    age_node
        .properties
        .insert("current_block".to_string(), serde_json::json!(1000));
    graph.add_node(age_node);
    let mut window_node = flow_node(window, "CheckTokenActivityWindow");
    for (key, value) in [
        ("token_address", serde_json::json!("1abc")),
        ("window_start", serde_json::json!(400)),
        ("window_end", serde_json::json!(500)),
    ] {
        window_node.properties.insert(key.to_string(), value);
    }
    graph.add_node(window_node);
    graph.add_node(
        VisualNode::new(end, "End", Position::new(0.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );
    for pair in ids.windows(2) {
        connect(&mut graph, pair[0], "flow_out", pair[1], "flow_in");
    }
    connect(&mut graph, fetch, "block_data", extract, "block_data");
    connect(&mut graph, input, "value", decode, "proof_json");
    connect(
        &mut graph,
        decode,
        "dormant_since_block",
        age,
        "last_activity_block",
    );
    connect(
        &mut graph,
        decode,
        "dormant_since_block",
        window,
        "last_activity_block",
    );

    let lowered = lower_graph(&graph).unwrap();
    let params: Vec<(String, CoreType)> = lowered.contract.handlers[0]
        .params
        .iter()
        .map(|param| (param.name.clone(), param.ty.clone()))
        .collect();
    assert_eq!(
        params,
        vec![
            (format!("{fetch}_block_data"), CoreType::Bytes),
            ("dormancy".to_string(), CoreType::Text),
        ]
    );
    assert!(lowered
        .notes
        .iter()
        .any(|note| note.contains("cannot fetch during consensus")));
    assert_lean_accepts("chrono_reads_graph", &lowered);

    let args = [
        Value::Bytes(block.as_bytes().to_vec()),
        Value::Text(dormancy.to_string()),
    ];
    let mut interpreter = Interpreter::new(lowered.contract.clone());
    let outcome = interpreter
        .call(HANDLER_NAME, &args, &Caller::anyone())
        .unwrap();
    let event = outcome
        .events
        .iter()
        .find(|e| e.event == RESULT_EVENT)
        .unwrap();
    // The last value is the activity window check: 420 is in 400..=500.
    assert_eq!(event.data, vec![Value::Bool(true)]);
    assert_eq!(
        run_compiled(
            &lowered,
            &[block.as_bytes().to_vec(), dormancy.as_bytes().to_vec()]
        )
        .unwrap(),
        vec![1, 1]
    );

    // The same intermediate values as GraphExecutor (with the block and the
    // proof supplied locally, as the deployed contract receives them).
    let mut local = graph.clone();
    let fetch_index = local.nodes.iter().position(|n| n.id == fetch).unwrap();
    let block_json: serde_json::Value = serde_json::from_str(block).unwrap();
    local.nodes[fetch_index] = call_input_node(fetch, "block", "bytes", block_json);
    // The stand-in has no flow ports and outputs `value`: rewire around it.
    local
        .connections
        .retain(|conn| conn.source_node != fetch && conn.target_node != fetch);
    connect(&mut local, start, "flow_out", extract, "flow_in");
    connect(&mut local, fetch, "value", extract, "block_data");
    let (trace, _) = simulate_graph(&local);
    assert!(trace.success, "{:?}", trace.error);
    let expected_txs: serde_json::Value =
        serde_json::from_str(r#"[{"from":"0xAB","to":"cd","n":1}]"#).unwrap();
    assert_eq!(
        step_output(&trace, "ExtractTxBySender", "transactions"),
        expected_txs
    );
    assert_eq!(
        step_output(&trace, "CheckTokenAge", "age_blocks"),
        serde_json::json!(580)
    );
    assert_eq!(
        step_output(&trace, "CheckTokenActivityWindow", "active"),
        serde_json::json!(true)
    );

    // A proof missing a field reverts on-chain like GraphExecutor errors.
    let error = interpreter
        .call(
            HANDLER_NAME,
            &[
                Value::Bytes(block.as_bytes().to_vec()),
                Value::Text(r#"{"chain_id":"bitcoin"}"#.to_string()),
            ],
            &Caller::anyone(),
        )
        .unwrap_err();
    assert_eq!(
        error,
        AbortReason::Reverted("CHRONO_QUERY_FAILED".to_string())
    );
}

#[test]
fn resurgence_scores_that_do_not_lower_are_refused_and_constant_proofs_fold() {
    let graph = single_node_graph("CheckGovernanceDormancy", |mut node| {
        for (key, value) in [
            ("token_address", serde_json::json!("t")),
            ("activity_window", serde_json::json!(10)),
            ("current_block", serde_json::json!(100)),
            ("last_governance_block", serde_json::json!(50)),
        ] {
            node.properties.insert(key.to_string(), value);
        }
        node
    });
    let lowered = lower_graph(&graph).unwrap();
    let outcome = Interpreter::new(lowered.contract.clone())
        .call(HANDLER_NAME, &[], &Caller::anyone())
        .unwrap();
    assert_eq!(outcome.events[0].data, vec![Value::Bool(true)]);

    // Using the capped score is refused, not approximated.
    let mut scored = graph.clone();
    let governance = scored
        .nodes
        .iter()
        .find(|node| node.node_type == "CheckGovernanceDormancy")
        .unwrap()
        .id;
    let write = Uuid::new_v4();
    scored.add_node(write_storage_node(write, "score", serde_json::json!(0)));
    connect(&mut scored, governance, "governance_score", write, "value");
    let error = lower_graph(&scored).unwrap_err().to_string();
    assert!(error.contains("governance_score"), "{error}");

    let proof = single_node_graph("GenerateDormancyProof", |mut node| {
        node.properties
            .insert("chain_id".to_string(), serde_json::json!("doge"));
        node.properties
            .insert("token_address".to_string(), serde_json::json!("D1"));
        node.properties
            .insert("dormancy_score".to_string(), serde_json::json!(77));
        node.properties.insert(
            "evidence_sources".to_string(),
            serde_json::json!(["b", "a", "b"]),
        );
        node
    });
    let (trace, _) = simulate_graph(&proof);
    assert!(trace.success, "{:?}", trace.error);
    let lowered = lower_graph(&proof).unwrap();
    let outcome = Interpreter::new(lowered.contract.clone())
        .call(HANDLER_NAME, &[], &Caller::anyone())
        .unwrap();
    assert_eq!(
        outcome.events[0].data,
        vec![Value::Text(
            step_output(&trace, "GenerateDormancyProof", "proof_hash")
                .as_str()
                .unwrap()
                .to_string()
        )]
    );
}
