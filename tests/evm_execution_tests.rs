use canvas_contracts::{
    core::{
        graph_lowering::lower_graph, AbortReason, AssetDecl, AssetKind, Caller, CallerSpec,
        CoreContract, CoreType, Effect, EmittedEvent, ExprKind, Handler, Interpreter, Operand,
        Param, Stmt, StorageField, Value, ValueId,
    },
    evm::compile_core_to_solidity,
    types::VisualGraph,
};
use serde_json::{json, Value as JsonValue};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const DEPLOYER: &str = "0x00000000000000000000000000000000000000ee";
const ALICE: &str = "0x0000000000000000000000000000000000000001";
const BOB: &str = "0x0000000000000000000000000000000000000002";
const CAROL: &str = "0x0000000000000000000000000000000000000003";

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn harness_available() -> bool {
    repo_root()
        .join("frontend/node_modules/@ethereumjs/evm")
        .exists()
        && repo_root()
            .join("frontend/scripts/evm_harness.cjs")
            .exists()
}

fn run_evm(source: &str, calls: &[JsonValue], storage_reads: &[JsonValue]) -> Option<JsonValue> {
    if !harness_available() {
        eprintln!("skipping EVM execution check: frontend npm dependencies are not installed");
        return None;
    }
    let request = json!({
        "source": source,
        "deployCaller": DEPLOYER,
        "calls": calls,
        "storageReads": storage_reads,
    });
    let mut child = Command::new("node")
        .arg(repo_root().join("frontend/scripts/evm_harness.cjs"))
        .current_dir(repo_root().join("frontend"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("node must be installed for EVM execution tests");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(request.to_string().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "EVM harness failed:\n{}\nsource:\n{source}",
        String::from_utf8_lossy(&output.stderr)
    );
    Some(serde_json::from_slice(&output.stdout).expect("harness stdout must be JSON"))
}

fn value_json(value: &Value) -> JsonValue {
    match value {
        Value::Unit => JsonValue::Null,
        Value::Bool(value) => json!(value),
        Value::UInt(value) => json!(value.to_string()),
        Value::Int(value) => json!(value.to_string()),
        Value::Text(value) => json!(value),
        Value::Bytes(value) => json!(format!("0x{}", hex::encode(value))),
    }
}

fn event_json(event: &EmittedEvent) -> JsonValue {
    json!({
        "name": event.event,
        "values": event.data.iter().map(value_json).collect::<Vec<_>>(),
    })
}

fn assert_same_events(evm: &JsonValue, expected: &[EmittedEvent], label: &str) {
    let actual = evm["logs"]
        .as_array()
        .unwrap_or_else(|| panic!("{label}: logs must be an array: {evm}"));
    let expected = expected.iter().map(event_json).collect::<Vec<_>>();
    assert_eq!(
        actual, &expected,
        "{label}: EVM logs differ from CoreIR events"
    );
}

fn expected_revert_reason(abort: &AbortReason) -> Option<String> {
    match abort {
        AbortReason::Reverted(reason) => Some(reason.clone()),
        AbortReason::WrongState { .. } => Some("wrong state".to_string()),
        AbortReason::InsufficientBalance { .. } => Some("insufficient balance".to_string()),
        _ => None,
    }
}

fn run_transfer_call(
    interpreter: &mut Interpreter,
    evm_result: &JsonValue,
    name: &str,
    args: &[Value],
    caller_address: &str,
    label: &str,
) {
    let caller = Caller::anyone().with_address(caller_address);
    let outcome = interpreter.call(name, args, &caller);
    let evm_call = &evm_result["calls"][evm_result["calls"].as_array().unwrap().len() - 1];
    assert_eq!(evm_call["name"], name, "{label}");
    match outcome {
        Ok(outcome) => {
            assert_eq!(
                evm_call["ok"], true,
                "{label}: EVM should succeed: {evm_call}"
            );
            assert_eq!(evm_call["revertReason"], JsonValue::Null, "{label}");
            assert_same_events(evm_call, &outcome.events, label);
        }
        Err(abort) => {
            assert_eq!(
                evm_call["ok"], false,
                "{label}: EVM should abort: {evm_call}"
            );
            if let Some(reason) = expected_revert_reason(&abort) {
                assert_eq!(evm_call["revertReason"], reason, "{label}");
            }
            assert_eq!(
                evm_call["logs"].as_array().unwrap().len(),
                0,
                "{label}: reverted EVM calls must not emit logs"
            );
        }
    }
}

#[test]
fn lowered_fixture_events_match_between_coreir_and_evm() {
    for fixture in ["simple_arithmetic", "storage_rw"] {
        let path = repo_root().join(format!("tests/fixtures/{fixture}.json"));
        let graph: VisualGraph =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let lowered = lower_graph(&graph).unwrap();
        let mut interpreter = Interpreter::new(lowered.contract.clone());
        let outcome = interpreter.call("main", &[], &Caller::anyone()).unwrap();
        let compiled = compile_core_to_solidity(&lowered.contract).unwrap();
        let evm = run_evm(
            &compiled.source,
            &[json!({"name": "main", "args": []})],
            &[],
        );
        let Some(evm) = evm else { return };
        assert_eq!(evm["calls"][0]["ok"], true, "{fixture}: {evm}");
        assert_same_events(&evm["calls"][0], &outcome.events, fixture);
    }
}

fn token_contract() -> CoreContract {
    CoreContract::new("Token")
        .with_assets(vec![AssetDecl {
            name: "Coin".to_string(),
            kind: AssetKind::Coin,
        }])
        .with_storage(vec![StorageField {
            name: "balances".to_string(),
            ty: CoreType::Map {
                key: Box::new(CoreType::Address { chain: None }),
                value: Box::new(CoreType::Asset("Coin".to_string())),
                max_entries: None,
            },
        }])
        .with_handler(Handler {
            name: "fund".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Write("balances".to_string())],
            in_state: None,
            next_state: None,
            params: vec![
                Param {
                    name: "to".to_string(),
                    ty: CoreType::Address { chain: None },
                },
                Param {
                    name: "amount".to_string(),
                    ty: CoreType::UInt { bits: 128 },
                },
            ],
            body: vec![
                Stmt::PutStorage {
                    map: "balances".to_string(),
                    key: Operand::Param(0),
                    value: Operand::Param(1),
                },
                Stmt::Emit {
                    event: "Funded".to_string(),
                    data: vec![Operand::Param(0), Operand::Param(1)],
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "transfer".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Write("balances".to_string())],
            in_state: None,
            next_state: None,
            params: vec![
                Param {
                    name: "to".to_string(),
                    ty: CoreType::Address { chain: None },
                },
                Param {
                    name: "amount".to_string(),
                    ty: CoreType::UInt { bits: 128 },
                },
            ],
            body: vec![
                Stmt::Bind {
                    result: ValueId(0),
                    linear: false,
                    expr: ExprKind::CallerAddress,
                },
                Stmt::Bind {
                    result: ValueId(1),
                    linear: true,
                    expr: ExprKind::StorageTake {
                        map: "balances".to_string(),
                        key: Operand::Var(ValueId(0)),
                        amount: Operand::Param(1),
                    },
                },
                Stmt::PutStorage {
                    map: "balances".to_string(),
                    key: Operand::Param(0),
                    value: Operand::Var(ValueId(1)),
                },
                Stmt::Emit {
                    event: "Moved".to_string(),
                    data: vec![
                        Operand::Var(ValueId(0)),
                        Operand::Param(0),
                        Operand::Param(1),
                    ],
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "balance_of".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![],
            in_state: None,
            next_state: None,
            params: vec![Param {
                name: "owner".to_string(),
                ty: CoreType::Address { chain: None },
            }],
            body: vec![
                Stmt::Bind {
                    result: ValueId(0),
                    linear: false,
                    expr: ExprKind::StorageGet {
                        map: "balances".to_string(),
                        key: Operand::Param(0),
                    },
                },
                Stmt::Emit {
                    event: "Balance".to_string(),
                    data: vec![Operand::Param(0), Operand::Var(ValueId(0))],
                },
            ],
            sends: vec![],
        })
}

#[test]
fn token_transfer_events_storage_and_insufficient_balance_match_evm() {
    let contract = token_contract();
    let compiled = compile_core_to_solidity(&contract).unwrap();
    let calls = json!([
        {"name": "fund", "args": [ALICE, "500"], "caller": DEPLOYER},
        {"name": "fund", "args": [BOB, "100"], "caller": DEPLOYER},
        {"name": "transfer", "args": [ALICE, "100"], "caller": BOB},
        {"name": "balance_of", "args": [ALICE]},
        {"name": "balance_of", "args": [BOB]},
        {"name": "transfer", "args": [CAROL, "1"], "caller": BOB},
        {"name": "balance_of", "args": [ALICE]},
    ]);
    let reads = json!([
        {"keyType": "address", "key": ALICE, "slotIndex": 0, "valueType": "uint128"},
        {"keyType": "address", "key": BOB, "slotIndex": 0, "valueType": "uint128"},
        {"keyType": "address", "key": CAROL, "slotIndex": 0, "valueType": "uint128"},
    ]);
    let Some(evm) = run_evm(
        &compiled.source,
        calls.as_array().unwrap(),
        reads.as_array().unwrap(),
    ) else {
        return;
    };
    assert_eq!(evm["calls"].as_array().unwrap().len(), 7);

    let mut interpreter = Interpreter::new(contract);
    run_transfer_call(
        &mut interpreter,
        &json!({"calls": [evm["calls"][0]]}),
        "fund",
        &[Value::Text(ALICE.to_string()), Value::UInt(500)],
        DEPLOYER,
        "fund",
    );
    run_transfer_call(
        &mut interpreter,
        &json!({"calls": [evm["calls"][1]]}),
        "fund",
        &[Value::Text(BOB.to_string()), Value::UInt(100)],
        DEPLOYER,
        "fund bob",
    );
    run_transfer_call(
        &mut interpreter,
        &json!({"calls": [evm["calls"][2]]}),
        "transfer",
        &[Value::Text(ALICE.to_string()), Value::UInt(100)],
        BOB,
        "transfer",
    );
    run_transfer_call(
        &mut interpreter,
        &json!({"calls": [evm["calls"][3]]}),
        "balance_of",
        &[Value::Text(ALICE.to_string())],
        DEPLOYER,
        "balance_of alice",
    );
    run_transfer_call(
        &mut interpreter,
        &json!({"calls": [evm["calls"][4]]}),
        "balance_of",
        &[Value::Text(BOB.to_string())],
        DEPLOYER,
        "balance_of bob",
    );
    run_transfer_call(
        &mut interpreter,
        &json!({"calls": [evm["calls"][5]]}),
        "transfer",
        &[Value::Text(CAROL.to_string()), Value::UInt(1)],
        BOB,
        "transfer insufficient",
    );
    run_transfer_call(
        &mut interpreter,
        &json!({"calls": [evm["calls"][6]]}),
        "balance_of",
        &[Value::Text(ALICE.to_string())],
        DEPLOYER,
        "balance_of alice after failed transfer",
    );

    assert_eq!(
        interpreter
            .balance("balances", &Value::Text(ALICE.to_string()))
            .unwrap(),
        600
    );
    assert_eq!(
        interpreter
            .balance("balances", &Value::Text(BOB.to_string()))
            .unwrap(),
        0
    );
    assert_eq!(
        interpreter
            .balance("balances", &Value::Text(CAROL.to_string()))
            .unwrap(),
        0
    );
    assert_eq!(evm["storage"][0]["value"], "600");
    assert_eq!(evm["storage"][1]["value"], "0");
    assert_eq!(evm["storage"][2]["value"], "0");
}

fn gate_contract() -> CoreContract {
    let mut contract = CoreContract::new("Gate")
        .with_states(&["Open", "Closed"])
        .with_handler(Handler {
            name: "close".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Emit("Closed".to_string())],
            in_state: Some("Open".to_string()),
            next_state: Some("Closed".to_string()),
            params: vec![],
            body: vec![Stmt::Emit {
                event: "Closed".to_string(),
                data: vec![],
            }],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "reopen".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Emit("Reopened".to_string())],
            in_state: Some("Closed".to_string()),
            next_state: None,
            params: vec![],
            body: vec![
                Stmt::SetState {
                    state: "Open".to_string(),
                },
                Stmt::Emit {
                    event: "Reopened".to_string(),
                    data: vec![],
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "ping".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Emit("Ping".to_string())],
            in_state: None,
            next_state: None,
            params: vec![],
            body: vec![Stmt::Emit {
                event: "Ping".to_string(),
                data: vec![],
            }],
            sends: vec![],
        });
    contract.initial_state = Some("Closed".to_string());
    contract
}

#[test]
fn typestate_guards_transitions_and_set_state_match_evm() {
    let contract = gate_contract();
    let compiled = compile_core_to_solidity(&contract).unwrap();
    let calls = json!([
        {"name": "close", "args": []},
        {"name": "ping", "args": []},
        {"name": "reopen", "args": []},
        {"name": "close", "args": []},
        {"name": "reopen", "args": []},
        {"name": "close", "args": []},
        {"name": "close", "args": []},
    ]);
    let reads = json!([
        {"kind": "direct", "slotIndex": 0, "valueType": "uint256"},
    ]);
    let Some(evm) = run_evm(
        &compiled.source,
        calls.as_array().unwrap(),
        reads.as_array().unwrap(),
    ) else {
        return;
    };
    let mut interpreter = Interpreter::new(contract.clone());
    let names = [
        "close", "ping", "reopen", "close", "reopen", "close", "close",
    ];
    for (index, name) in names.iter().enumerate() {
        run_transfer_call(
            &mut interpreter,
            &json!({"calls": [evm["calls"][index]]}),
            name,
            &[],
            DEPLOYER,
            &format!("gate call {index} {name}"),
        );
    }
    assert_eq!(interpreter.state(), Some("Closed"));
    assert_eq!(evm["storage"][0]["value"], "1");
}
