use canvas_contracts::{
    ccl::parse_contract,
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
const DAVE: &str = "0x0000000000000000000000000000000000000004";
const EVE: &str = "0x0000000000000000000000000000000000000005";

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

fn run_evm_with_options(
    source: &str,
    calls: &[JsonValue],
    storage_reads: &[JsonValue],
    block: Option<JsonValue>,
) -> Option<JsonValue> {
    let mut request = json!({
        "source": source,
        "deployCaller": DEPLOYER,
        "calls": calls,
        "storageReads": storage_reads,
    });
    if let Some(block) = block {
        request["block"] = block;
    }
    run_evm_request(&request)
}

fn run_evm_request(request: &JsonValue) -> Option<JsonValue> {
    if !harness_available() {
        eprintln!("skipping EVM execution check: frontend npm dependencies are not installed");
        return None;
    }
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
        "EVM harness failed:\n{}\nsource:\n{}",
        String::from_utf8_lossy(&output.stderr),
        request["source"].as_str().unwrap_or("<none>")
    );
    Some(serde_json::from_slice(&output.stdout).expect("harness stdout must be JSON"))
}

fn run_evm(source: &str, calls: &[JsonValue], storage_reads: &[JsonValue]) -> Option<JsonValue> {
    run_evm_with_options(source, calls, storage_reads, None)
}

fn value_json(value: &Value) -> JsonValue {
    match value {
        // The generated EVM code represents unit as uint8(0); the harness
        // decodes that ABI word as the string "0".
        Value::Unit => json!("0"),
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
        AbortReason::MapFull { .. } => Some("map full".to_string()),
        _ => None,
    }
}

fn compare_call_outcome(
    interpreter: &mut Interpreter,
    evm_call: &JsonValue,
    name: &str,
    args: &[Value],
    caller: &Caller,
    label: &str,
) {
    let outcome = interpreter.call(name, args, caller);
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

fn run_transfer_call(
    interpreter: &mut Interpreter,
    evm_result: &JsonValue,
    name: &str,
    args: &[Value],
    caller_address: &str,
    label: &str,
) {
    let caller = Caller::anyone().with_address(caller_address);
    let evm_call = &evm_result["calls"][evm_result["calls"].as_array().unwrap().len() - 1];
    compare_call_outcome(interpreter, evm_call, name, args, &caller, label);
}

fn check_call(
    interpreter: &mut Interpreter,
    evm: &JsonValue,
    index: usize,
    name: &str,
    args: &[Value],
    caller: &str,
    label: &str,
) {
    run_transfer_call(
        interpreter,
        &json!({"calls": [evm["calls"][index].clone()]}),
        name,
        args,
        caller,
        label,
    );
}

fn core_map_len(interpreter: &Interpreter, map: &str) -> usize {
    interpreter
        .storage()
        .get(map)
        .map_or(0, |entries| entries.len())
}

fn core_map_contains_text(interpreter: &Interpreter, map: &str, text: &str) -> bool {
    let mut key = vec![0x02];
    key.extend_from_slice(text.as_bytes());
    interpreter
        .storage()
        .get(map)
        .is_some_and(|entries| entries.contains_key(&key))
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
        // The handler's result comes back as its ABI return word.
        let result = outcome
            .events
            .iter()
            .rev()
            .find(|event| event.event == "GraphResult")
            .and_then(|event| match event.data.as_slice() {
                [Value::UInt(value)] => Some(*value),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{fixture}: no uint result"));
        assert_eq!(
            evm["calls"][0]["returnValue"],
            format!("0x{result:064x}"),
            "{fixture}"
        );
        // A read-only handler is a `view` and returns the result instead of
        // logging it; every other event still matches.
        let read_only = compiled.source.contains("function main() external view");
        let expected: Vec<EmittedEvent> = outcome
            .events
            .iter()
            .filter(|event| !(read_only && event.event == "GraphResult"))
            .cloned()
            .collect();
        assert_eq!(read_only, fixture == "simple_arithmetic", "{fixture}");
        assert_same_events(&evm["calls"][0], &expected, fixture);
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

fn bounded_balances_contract() -> CoreContract {
    CoreContract::new("BoundedBalances")
        .with_assets(vec![AssetDecl {
            name: "Coin".to_string(),
            kind: AssetKind::Coin,
        }])
        .with_storage(vec![StorageField {
            name: "balances".to_string(),
            ty: CoreType::Map {
                key: Box::new(CoreType::Address { chain: None }),
                value: Box::new(CoreType::Asset("Coin".to_string())),
                max_entries: Some(2),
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
                    name: "owner".to_string(),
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
            name: "withdraw".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![
                Effect::Write("balances".to_string()),
                Effect::Emit("Withdrawn".to_string()),
            ],
            in_state: None,
            next_state: None,
            params: vec![Param {
                name: "amount".to_string(),
                ty: CoreType::UInt { bits: 128 },
            }],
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
                        amount: Operand::Param(0),
                    },
                },
                Stmt::Emit {
                    event: "Withdrawn".to_string(),
                    data: vec![Operand::Var(ValueId(0)), Operand::Var(ValueId(1))],
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "balance_of".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Read("balances".to_string())],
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
fn bounded_amount_map_capacity_updates_take_and_zero_entries_match_evm() {
    let contract = bounded_balances_contract();
    let compiled = compile_core_to_solidity(&contract).unwrap();
    let calls = json!([
        {"name": "fund", "args": [ALICE, "10"]},
        {"name": "fund", "args": [BOB, "20"]},
        {"name": "fund", "args": [CAROL, "5"]},
        {"name": "fund", "args": [ALICE, "5"]},
        {"name": "withdraw", "args": ["15"], "caller": ALICE},
        {"name": "fund", "args": [CAROL, "5"]},
        {"name": "withdraw", "args": ["0"], "caller": ALICE},
        {"name": "withdraw", "args": ["20"], "caller": BOB},
        {"name": "fund", "args": [DAVE, "0"]},
        {"name": "withdraw", "args": ["0"], "caller": DAVE},
        {"name": "fund", "args": [EVE, "7"]},
        {"name": "withdraw", "args": ["100"], "caller": CAROL},
        {"name": "balance_of", "args": [CAROL]},
        {"name": "balance_of", "args": [EVE]},
        {"name": "balance_of", "args": [ALICE]},
    ]);
    let reads = json!([
        {"keyType": "address", "key": CAROL, "slotIndex": 0, "valueType": "uint128"},
        {"keyType": "address", "key": EVE, "slotIndex": 0, "valueType": "uint128"},
        {"keyType": "address", "key": ALICE, "slotIndex": 0, "valueType": "uint128"},
        {"keyType": "address", "key": BOB, "slotIndex": 0, "valueType": "uint128"},
        {"keyType": "address", "key": DAVE, "slotIndex": 0, "valueType": "uint128"},
        {"keyType": "address", "key": CAROL, "slotIndex": 1, "valueType": "bool"},
        {"keyType": "address", "key": EVE, "slotIndex": 1, "valueType": "bool"},
        {"keyType": "address", "key": ALICE, "slotIndex": 1, "valueType": "bool"},
        {"keyType": "address", "key": BOB, "slotIndex": 1, "valueType": "bool"},
        {"keyType": "address", "key": DAVE, "slotIndex": 1, "valueType": "bool"},
        {"kind": "direct", "slotIndex": 2, "valueType": "uint256"},
    ]);
    let Some(evm) = run_evm(
        &compiled.source,
        calls.as_array().unwrap(),
        reads.as_array().unwrap(),
    ) else {
        return;
    };
    let mut interpreter = Interpreter::new(contract);
    let alice = Value::Text(ALICE.to_string());
    let bob = Value::Text(BOB.to_string());
    let carol = Value::Text(CAROL.to_string());
    let dave = Value::Text(DAVE.to_string());
    let eve = Value::Text(EVE.to_string());
    check_call(
        &mut interpreter,
        &evm,
        0,
        "fund",
        &[alice.clone(), Value::UInt(10)],
        DEPLOYER,
        "fund alice",
    );
    check_call(
        &mut interpreter,
        &evm,
        1,
        "fund",
        &[bob.clone(), Value::UInt(20)],
        DEPLOYER,
        "fund bob",
    );
    check_call(
        &mut interpreter,
        &evm,
        2,
        "fund",
        &[carol.clone(), Value::UInt(5)],
        DEPLOYER,
        "fund carol full",
    );
    check_call(
        &mut interpreter,
        &evm,
        3,
        "fund",
        &[alice.clone(), Value::UInt(5)],
        DEPLOYER,
        "fund existing while full",
    );
    check_call(
        &mut interpreter,
        &evm,
        4,
        "withdraw",
        &[Value::UInt(15)],
        ALICE,
        "withdraw alice all",
    );
    check_call(
        &mut interpreter,
        &evm,
        5,
        "fund",
        &[carol.clone(), Value::UInt(5)],
        DEPLOYER,
        "fund carol after free",
    );
    check_call(
        &mut interpreter,
        &evm,
        6,
        "withdraw",
        &[Value::UInt(0)],
        ALICE,
        "take zero from missing key",
    );
    check_call(
        &mut interpreter,
        &evm,
        7,
        "withdraw",
        &[Value::UInt(20)],
        BOB,
        "withdraw bob all",
    );
    check_call(
        &mut interpreter,
        &evm,
        8,
        "fund",
        &[dave.clone(), Value::UInt(0)],
        DEPLOYER,
        "fund dave zero entry",
    );
    check_call(
        &mut interpreter,
        &evm,
        9,
        "withdraw",
        &[Value::UInt(0)],
        DAVE,
        "take zero removes zero entry",
    );
    check_call(
        &mut interpreter,
        &evm,
        10,
        "fund",
        &[eve.clone(), Value::UInt(7)],
        DEPLOYER,
        "fund eve after zero entry freed",
    );
    check_call(
        &mut interpreter,
        &evm,
        11,
        "withdraw",
        &[Value::UInt(100)],
        CAROL,
        "withdraw carol insufficient",
    );
    check_call(
        &mut interpreter,
        &evm,
        12,
        "balance_of",
        std::slice::from_ref(&carol),
        DEPLOYER,
        "balance carol",
    );
    check_call(
        &mut interpreter,
        &evm,
        13,
        "balance_of",
        std::slice::from_ref(&eve),
        DEPLOYER,
        "balance eve",
    );
    check_call(
        &mut interpreter,
        &evm,
        14,
        "balance_of",
        std::slice::from_ref(&alice),
        DEPLOYER,
        "balance alice",
    );

    assert_eq!(interpreter.balance("balances", &carol).unwrap(), 5);
    assert_eq!(interpreter.balance("balances", &eve).unwrap(), 7);
    assert_eq!(interpreter.balance("balances", &alice).unwrap(), 0);
    assert_eq!(core_map_len(&interpreter, "balances"), 2);
    assert!(core_map_contains_text(&interpreter, "balances", CAROL));
    assert!(core_map_contains_text(&interpreter, "balances", EVE));
    for gone in [ALICE, BOB, DAVE] {
        assert!(!core_map_contains_text(&interpreter, "balances", gone));
    }
    assert_eq!(evm["storage"][0]["value"], "5");
    assert_eq!(evm["storage"][1]["value"], "7");
    for index in 2..5 {
        assert_eq!(evm["storage"][index]["value"], "0", "slot read {index}");
    }
    assert_eq!(evm["storage"][5]["value"], true);
    assert_eq!(evm["storage"][6]["value"], true);
    for index in 7..10 {
        assert_eq!(
            evm["storage"][index]["value"], false,
            "presence read {index}"
        );
    }
    assert_eq!(evm["storage"][10]["value"], "2", "bounded map entry count");
}

fn bounded_flags_contract() -> CoreContract {
    CoreContract::new("BoundedFlags")
        .with_storage(vec![StorageField {
            name: "flags".to_string(),
            ty: CoreType::Map {
                key: Box::new(CoreType::Address { chain: None }),
                value: Box::new(CoreType::Bool),
                max_entries: Some(1),
            },
        }])
        .with_handler(Handler {
            name: "set".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Write("flags".to_string())],
            in_state: None,
            next_state: None,
            params: vec![
                Param {
                    name: "owner".to_string(),
                    ty: CoreType::Address { chain: None },
                },
                Param {
                    name: "flag".to_string(),
                    ty: CoreType::Bool,
                },
            ],
            body: vec![
                Stmt::PutStorage {
                    map: "flags".to_string(),
                    key: Operand::Param(0),
                    value: Operand::Param(1),
                },
                Stmt::Emit {
                    event: "FlagSet".to_string(),
                    data: vec![Operand::Param(0), Operand::Param(1)],
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "flag_of".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Read("flags".to_string())],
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
                        map: "flags".to_string(),
                        key: Operand::Param(0),
                    },
                },
                Stmt::Emit {
                    event: "Flag".to_string(),
                    data: vec![Operand::Param(0), Operand::Var(ValueId(0))],
                },
            ],
            sends: vec![],
        })
}

#[test]
fn bounded_scalar_map_zero_value_entry_is_present_and_blocks_new_keys() {
    let contract = bounded_flags_contract();
    let compiled = compile_core_to_solidity(&contract).unwrap();
    let calls = json!([
        {"name": "set", "args": [ALICE, false]},
        {"name": "set", "args": [BOB, true]},
        {"name": "set", "args": [ALICE, true]},
        {"name": "flag_of", "args": [ALICE]},
        {"name": "set", "args": [ALICE, false]},
        {"name": "flag_of", "args": [ALICE]},
        {"name": "flag_of", "args": [BOB]},
    ]);
    let reads = json!([
        {"keyType": "address", "key": ALICE, "slotIndex": 0, "valueType": "bool"},
        {"keyType": "address", "key": BOB, "slotIndex": 0, "valueType": "bool"},
        {"keyType": "address", "key": ALICE, "slotIndex": 1, "valueType": "bool"},
        {"keyType": "address", "key": BOB, "slotIndex": 1, "valueType": "bool"},
        {"kind": "direct", "slotIndex": 2, "valueType": "uint256"},
    ]);
    let Some(evm) = run_evm(
        &compiled.source,
        calls.as_array().unwrap(),
        reads.as_array().unwrap(),
    ) else {
        return;
    };
    let mut interpreter = Interpreter::new(contract);
    let alice = Value::Text(ALICE.to_string());
    let bob = Value::Text(BOB.to_string());
    check_call(
        &mut interpreter,
        &evm,
        0,
        "set",
        &[alice.clone(), Value::Bool(false)],
        DEPLOYER,
        "set alice false",
    );
    check_call(
        &mut interpreter,
        &evm,
        1,
        "set",
        &[bob.clone(), Value::Bool(true)],
        DEPLOYER,
        "set bob while full",
    );
    check_call(
        &mut interpreter,
        &evm,
        2,
        "set",
        &[alice.clone(), Value::Bool(true)],
        DEPLOYER,
        "update existing alice",
    );
    check_call(
        &mut interpreter,
        &evm,
        3,
        "flag_of",
        std::slice::from_ref(&alice),
        DEPLOYER,
        "read alice true",
    );
    check_call(
        &mut interpreter,
        &evm,
        4,
        "set",
        &[alice.clone(), Value::Bool(false)],
        DEPLOYER,
        "set alice false again",
    );
    check_call(
        &mut interpreter,
        &evm,
        5,
        "flag_of",
        std::slice::from_ref(&alice),
        DEPLOYER,
        "read alice present false",
    );
    check_call(
        &mut interpreter,
        &evm,
        6,
        "flag_of",
        std::slice::from_ref(&bob),
        DEPLOYER,
        "read bob missing false",
    );

    assert_eq!(core_map_len(&interpreter, "flags"), 1);
    assert!(core_map_contains_text(&interpreter, "flags", ALICE));
    assert!(!core_map_contains_text(&interpreter, "flags", BOB));
    assert_eq!(evm["storage"][0]["value"], false, "alice stored false");
    assert_eq!(evm["storage"][1]["value"], false, "bob missing default");
    assert_eq!(evm["storage"][2]["value"], true, "alice presence marker");
    assert_eq!(evm["storage"][3]["value"], false, "bob presence marker");
    assert_eq!(evm["storage"][4]["value"], "1", "scalar map entry count");
}

fn environment_contract() -> CoreContract {
    CoreContract::new("Environment")
        .with_handler(Handler {
            name: "env_ids".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Emit("Addresses".to_string())],
            in_state: None,
            next_state: None,
            params: vec![],
            body: vec![
                bind(0, ExprKind::ContractId),
                bind(1, ExprKind::CallerAddress),
                Stmt::Emit {
                    event: "Addresses".to_string(),
                    data: vec![Operand::Var(ValueId(0)), Operand::Var(ValueId(1))],
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "env_clock".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Now, Effect::Emit("Clock".to_string())],
            in_state: None,
            next_state: None,
            params: vec![],
            body: vec![
                bind(0, ExprKind::BlockHeight),
                bind(1, ExprKind::Now),
                Stmt::Emit {
                    event: "Clock".to_string(),
                    data: vec![Operand::Var(ValueId(0)), Operand::Var(ValueId(1))],
                },
            ],
            sends: vec![],
        })
}

#[test]
fn contract_id_block_height_and_timestamp_match_evm_header() {
    let contract = environment_contract();
    let compiled = compile_core_to_solidity(&contract).unwrap();
    assert!(compiled.source.contains("address(this)"));
    let calls = json!([
        {"name": "env_ids", "args": [], "caller": ALICE},
        {"name": "env_clock", "args": []},
    ]);
    let block = json!({"number": "12345", "timestamp": "1700000000"});
    let Some(evm) = run_evm_with_options(
        &compiled.source,
        calls.as_array().unwrap(),
        &[],
        Some(block),
    ) else {
        return;
    };
    let deployed = evm["deployed"].as_str().unwrap().to_string();
    let mut interpreter = Interpreter::new(contract);
    let caller = Caller::anyone()
        .with_address(ALICE)
        .with_contract_id(&deployed)
        .with_block_height(12345)
        .with_block_timestamp(1_700_000_000);
    let outcome = interpreter.call("env_ids", &[], &caller).unwrap();
    assert_eq!(evm["calls"][0]["ok"], true, "{evm}");
    assert_same_events(&evm["calls"][0], &outcome.events, "env_ids");
    assert_eq!(
        evm["calls"][0]["logs"][0]["values"],
        json!([deployed, ALICE])
    );
    let outcome = interpreter.call("env_clock", &[], &caller).unwrap();
    assert_eq!(evm["calls"][1]["ok"], true, "{evm}");
    assert_same_events(&evm["calls"][1], &outcome.events, "env_clock");
    assert_eq!(
        evm["calls"][1]["logs"][0]["values"],
        json!(["12345", "1700000000"])
    );
}

fn role_contract() -> CoreContract {
    CoreContract::new("RoleGate")
        .with_roles(&["Minter", "Guardian"])
        .with_handler(Handler {
            name: "minter_only".to_string(),
            by: CallerSpec::Role("Minter".to_string()),
            uses: vec![Effect::Emit("Mined".to_string())],
            in_state: None,
            next_state: None,
            params: vec![Param {
                name: "amount".to_string(),
                ty: CoreType::UInt { bits: 128 },
            }],
            body: vec![Stmt::Emit {
                event: "Mined".to_string(),
                data: vec![Operand::Param(0)],
            }],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "guardian_only".to_string(),
            by: CallerSpec::Role("Guardian".to_string()),
            uses: vec![Effect::Emit("Guarded".to_string())],
            in_state: None,
            next_state: None,
            params: vec![],
            body: vec![Stmt::Emit {
                event: "Guarded".to_string(),
                data: vec![],
            }],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "anyone".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Emit("Pong".to_string())],
            in_state: None,
            next_state: None,
            params: vec![],
            body: vec![Stmt::Emit {
                event: "Pong".to_string(),
                data: vec![],
            }],
            sends: vec![],
        })
}

#[test]
fn role_guards_match_access_control_membership_and_admin() {
    const MINTER_ROLE: &str = "0x6e58ad548d72b425ea94c15f453bf26caddb061d82b2551db7fdd3cefe0e9940";
    const GUARDIAN_ROLE: &str =
        "0x424560fc12b0242dae8bb63e27dad69d2589059728e8daf9b2ff8557998f3402";
    let contract = role_contract();
    let compiled = compile_core_to_solidity(&contract).unwrap();
    assert!(compiled
        .source
        .contains("import \"@openzeppelin/contracts/access/AccessControl.sol\";"));
    assert!(compiled
        .source
        .contains("contract CanvasRoleGate is AccessControl {"));
    assert!(compiled
        .source
        .contains("_grantRole(DEFAULT_ADMIN_ROLE, msg.sender);"));
    assert!(compiled
        .source
        .contains("onlyRole(keccak256(bytes(\"Minter\")))"));
    assert!(compiled
        .source
        .contains("onlyRole(keccak256(bytes(\"Guardian\")))"));
    let calls = json!([
        {"name": "minter_only", "args": ["5"], "caller": ALICE},
        {"name": "guardian_only", "args": [], "caller": ALICE},
        {"name": "grantRole", "args": [MINTER_ROLE, ALICE], "caller": DEPLOYER},
        {"name": "hasRole", "args": [MINTER_ROLE, ALICE]},
        {"name": "minter_only", "args": ["5"], "caller": ALICE},
        {"name": "guardian_only", "args": [], "caller": ALICE},
        {"name": "grantRole", "args": [GUARDIAN_ROLE, ALICE], "caller": DEPLOYER},
        {"name": "guardian_only", "args": [], "caller": ALICE},
        {"name": "revokeRole", "args": [MINTER_ROLE, ALICE], "caller": DEPLOYER},
        {"name": "minter_only", "args": ["5"], "caller": ALICE},
        {"name": "guardian_only", "args": [], "caller": ALICE},
        {"name": "anyone", "args": [], "caller": ALICE},
        {"name": "grantRole", "args": [GUARDIAN_ROLE, BOB], "caller": ALICE},
        {"name": "hasRole", "args": [GUARDIAN_ROLE, BOB]},
        {"name": "revokeRole", "args": [GUARDIAN_ROLE, ALICE], "caller": DEPLOYER},
        {"name": "guardian_only", "args": [], "caller": ALICE},
    ]);
    let Some(evm) = run_evm(&compiled.source, calls.as_array().unwrap(), &[]) else {
        return;
    };
    let mut interpreter = Interpreter::new(contract);
    let caller = |roles: &[&str]| {
        let mut caller = Caller::anyone().with_address(ALICE);
        for role in roles {
            caller = caller.with_role(role);
        }
        caller
    };
    let none = caller(&[]);
    let minter = caller(&["Minter"]);
    let guardian = caller(&["Guardian"]);
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][0],
        "minter_only",
        &[Value::UInt(5)],
        &none,
        "minter before grant",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][1],
        "guardian_only",
        &[],
        &none,
        "guardian before grant",
    );
    for index in [2usize, 6, 8, 14] {
        assert_eq!(evm["calls"][index]["ok"], true, "admin call {index}: {evm}");
    }
    assert_eq!(evm["calls"][2]["logs"][0]["name"], "RoleGranted");
    assert_eq!(
        evm["calls"][2]["logs"][0]["values"][0], MINTER_ROLE,
        "generated keccak256 role id must match OpenZeppelin's role id"
    );
    let has_role = |index: usize| {
        let value = evm["calls"][index]["returnValue"].as_str().unwrap();
        assert_eq!(value.len(), 66, "hasRole returns one ABI word");
        value == format!("0x{}1", "0".repeat(63))
    };
    assert!(has_role(3), "minter role is present after grant");
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][4],
        "minter_only",
        &[Value::UInt(5)],
        &minter,
        "minter after grant",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][5],
        "guardian_only",
        &[],
        &none,
        "guardian without role",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][7],
        "guardian_only",
        &[],
        &guardian,
        "guardian after grant",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][9],
        "minter_only",
        &[Value::UInt(5)],
        &none,
        "minter after revoke",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][10],
        "guardian_only",
        &[],
        &guardian,
        "guardian remains after minter revoke",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][11],
        "anyone",
        &[],
        &none,
        "anyone remains open",
    );
    assert_eq!(
        evm["calls"][12]["ok"], false,
        "non-admin cannot grant roles"
    );
    assert!(!has_role(13), "failed grant must not assign the role");
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][15],
        "guardian_only",
        &[],
        &none,
        "guardian after revoke",
    );
}

#[test]
fn actor_guards_map_to_dedicated_access_control_roles() {
    const ACTOR_ROLE: &str = "0xe780941ef12e6bdde6267f22407d0cc9eaa1fc602bc589fce373c9b5be0e39ef";
    const ACTOR_CCL: &str = r#"
contract ActorGate {
  handler buyer_only()
    by actor buyer
    uses emit(Buyer)
  {
    emit Buyer(sender)
  }

  handler anyone()
    by anyone
    uses emit(Open)
  {
    emit Open(sender)
  }
}
"#;
    let contract = parse_contract(ACTOR_CCL).expect("actor CCL must parse");
    let core = contract.to_core().expect("actor CCL must lower");
    let compiled = compile_core_to_solidity(&core).unwrap();
    assert!(compiled
        .source
        .contains("import \"@openzeppelin/contracts/access/AccessControl.sol\";"));
    assert!(compiled
        .source
        .contains("contract CanvasActorGate is AccessControl {"));
    assert!(compiled
        .source
        .contains("_grantRole(DEFAULT_ADMIN_ROLE, msg.sender);"));
    assert!(compiled
        .source
        .contains("onlyRole(keccak256(bytes(\"canvas.actor:buyer\")))"));
    let calls = json!([
        {"name": "buyer_only", "args": [], "caller": ALICE},
        {"name": "grantRole", "args": [ACTOR_ROLE, ALICE], "caller": DEPLOYER},
        {"name": "hasRole", "args": [ACTOR_ROLE, ALICE]},
        {"name": "buyer_only", "args": [], "caller": ALICE},
        {"name": "buyer_only", "args": [], "caller": BOB},
        {"name": "anyone", "args": [], "caller": BOB},
        {"name": "grantRole", "args": [ACTOR_ROLE, BOB], "caller": ALICE},
        {"name": "hasRole", "args": [ACTOR_ROLE, BOB]},
        {"name": "revokeRole", "args": [ACTOR_ROLE, ALICE], "caller": DEPLOYER},
        {"name": "buyer_only", "args": [], "caller": ALICE},
        {"name": "anyone", "args": [], "caller": ALICE},
        {"name": "grantRole", "args": [ACTOR_ROLE, BOB], "caller": DEPLOYER},
        {"name": "buyer_only", "args": [], "caller": BOB},
    ]);
    let Some(evm) = run_evm(&compiled.source, calls.as_array().unwrap(), &[]) else {
        return;
    };
    let mut interpreter = Interpreter::new(core);
    let no_mapping = |address: &str| Caller::anyone().with_address(address);
    let mapped = |address: &str, expected: &str| {
        let mut caller = Caller::anyone().with_address(address);
        caller
            .actors
            .insert("buyer".to_string(), expected.to_string());
        caller
    };
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][0],
        "buyer_only",
        &[],
        &no_mapping(ALICE),
        "actor guard before grant",
    );
    for index in [1usize, 8, 11] {
        assert_eq!(evm["calls"][index]["ok"], true, "admin call {index}: {evm}");
    }
    assert_eq!(
        evm["calls"][2]["returnValue"],
        format!("0x{}1", "0".repeat(63)),
        "actor role grant is visible through hasRole"
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][3],
        "buyer_only",
        &[],
        &mapped(ALICE, ALICE),
        "buyer is alice",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][4],
        "buyer_only",
        &[],
        &mapped(BOB, ALICE),
        "bob is not the mapped buyer",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][5],
        "anyone",
        &[],
        &no_mapping(BOB),
        "anyone remains open",
    );
    assert_eq!(
        evm["calls"][6]["ok"], false,
        "non-admin cannot grant actor role"
    );
    assert_eq!(
        evm["calls"][7]["returnValue"],
        format!("0x{}", "0".repeat(64)),
        "failed actor grant must not assign the role"
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][9],
        "buyer_only",
        &[],
        &no_mapping(ALICE),
        "actor role after revoke",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][10],
        "anyone",
        &[],
        &no_mapping(ALICE),
        "anyone after revoke",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][12],
        "buyer_only",
        &[],
        &mapped(BOB, BOB),
        "admin can rebind actor role to bob",
    );
}

#[test]
fn ccl_token_role_mint_and_transfer_execute_on_evm() {
    const MINTER_ROLE: &str = "0x6e58ad548d72b425ea94c15f453bf26caddb061d82b2551db7fdd3cefe0e9940";
    const TOKEN_CCL: &str = r#"
contract Token {
  asset Coin: u128
  role Minter

  storage {
    balances: Map<Address, Coin>
  }

  handler transfer(to: Address, amount: u128)
    by anyone
    uses write(balances), emit(Moved)
  {
    let c = balances.take(sender, amount)
    balances.put(to, c)
    emit Moved(sender, to, amount)
  }

  handler mint(to: Address, amount: u128)
    by role Minter
    uses write(balances), emit(Minted)
  {
    balances.put(to, Coin.mint(cap, amount))
    emit Minted(to, amount)
  }

  handler balance_of(who: Address)
    by anyone
    uses read(balances), emit(Balance)
  {
    emit Balance(who, balances.get(who))
  }
}
"#;
    let contract = parse_contract(TOKEN_CCL).expect("token CCL must parse");
    let core = contract.to_core().expect("token CCL must lower");
    let compiled = compile_core_to_solidity(&core).unwrap();
    assert!(compiled.source.contains(
        "function mint(address p0, uint128 p1) external onlyRole(keccak256(bytes(\"Minter\")))"
    ));
    let calls = json!([
        {"name": "transfer", "args": [ALICE, "5"], "caller": BOB},
        {"name": "mint", "args": [ALICE, "100"], "caller": BOB},
        {"name": "grantRole", "args": [MINTER_ROLE, BOB], "caller": DEPLOYER},
        {"name": "hasRole", "args": [MINTER_ROLE, BOB]},
        {"name": "mint", "args": [ALICE, "100"], "caller": BOB},
        {"name": "transfer", "args": [BOB, "40"], "caller": ALICE},
        {"name": "balance_of", "args": [ALICE]},
        {"name": "balance_of", "args": [BOB]},
        {"name": "transfer", "args": [CAROL, "100"], "caller": BOB},
        {"name": "balance_of", "args": [BOB]},
        {"name": "revokeRole", "args": [MINTER_ROLE, BOB], "caller": DEPLOYER},
        {"name": "mint", "args": [ALICE, "1"], "caller": BOB},
        {"name": "balance_of", "args": [ALICE]},
        {"name": "balance_of", "args": [CAROL]},
    ]);
    let reads = json!([
        {"keyType": "address", "key": ALICE, "slotIndex": 1, "valueType": "uint128"},
        {"keyType": "address", "key": BOB, "slotIndex": 1, "valueType": "uint128"},
        {"keyType": "address", "key": CAROL, "slotIndex": 1, "valueType": "uint128"},
    ]);
    let Some(evm) = run_evm(
        &compiled.source,
        calls.as_array().unwrap(),
        reads.as_array().unwrap(),
    ) else {
        return;
    };
    let mut interpreter = Interpreter::new(core);
    let alice = Caller::anyone().with_address(ALICE);
    let bob = Caller::anyone().with_address(BOB);
    let deployer = Caller::anyone().with_address(DEPLOYER);
    let bob_minter = Caller::anyone().with_address(BOB).with_role("Minter");
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][0],
        "transfer",
        &[Value::Text(ALICE.to_string()), Value::UInt(5)],
        &bob,
        "transfer before mint",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][1],
        "mint",
        &[Value::Text(ALICE.to_string()), Value::UInt(100)],
        &bob,
        "mint without Minter role",
    );
    assert_eq!(evm["calls"][2]["ok"], true, "admin grant must succeed");
    assert_eq!(
        evm["calls"][3]["returnValue"],
        format!("0x{}1", "0".repeat(63)),
        "granted Minter role must be visible"
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][4],
        "mint",
        &[Value::Text(ALICE.to_string()), Value::UInt(100)],
        &bob_minter,
        "mint with Minter role",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][5],
        "transfer",
        &[Value::Text(BOB.to_string()), Value::UInt(40)],
        &alice,
        "transfer from alice to bob",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][6],
        "balance_of",
        &[Value::Text(ALICE.to_string())],
        &deployer,
        "balance alice",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][7],
        "balance_of",
        &[Value::Text(BOB.to_string())],
        &deployer,
        "balance bob",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][8],
        "transfer",
        &[Value::Text(CAROL.to_string()), Value::UInt(100)],
        &bob_minter,
        "transfer insufficient bob",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][9],
        "balance_of",
        &[Value::Text(BOB.to_string())],
        &deployer,
        "balance bob after failed transfer",
    );
    assert_eq!(evm["calls"][10]["ok"], true, "admin revoke must succeed");
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][11],
        "mint",
        &[Value::Text(ALICE.to_string()), Value::UInt(1)],
        &bob,
        "mint after Minter revoke",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][12],
        "balance_of",
        &[Value::Text(ALICE.to_string())],
        &deployer,
        "balance alice final",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][13],
        "balance_of",
        &[Value::Text(CAROL.to_string())],
        &deployer,
        "balance carol final",
    );
    assert_eq!(
        interpreter
            .balance("balances", &Value::Text(ALICE.to_string()))
            .unwrap(),
        60
    );
    assert_eq!(
        interpreter
            .balance("balances", &Value::Text(BOB.to_string()))
            .unwrap(),
        40
    );
    assert_eq!(
        interpreter
            .balance("balances", &Value::Text(CAROL.to_string()))
            .unwrap(),
        0
    );
    assert_eq!(evm["storage"][0]["value"], "60");
    assert_eq!(evm["storage"][1]["value"], "40");
    assert_eq!(evm["storage"][2]["value"], "0");
}

#[test]
fn ccl_token_role_burn_executes_and_preserves_balances_on_evm() {
    const MINTER_ROLE: &str = "0x6e58ad548d72b425ea94c15f453bf26caddb061d82b2551db7fdd3cefe0e9940";
    const BURNABLE_CCL: &str = r#"
contract Burnable {
  asset Coin: u128
  role Minter

  storage {
    balances: Map<Address, Coin>
  }

  handler mint(to: Address, amount: u128)
    by role Minter
    uses write(balances), emit(Minted)
  {
    balances.put(to, Coin.mint(cap, amount))
    emit Minted(to, amount)
  }

  handler burn(from: Address, amount: u128)
    by role Minter
    uses write(balances), emit(Burned)
  {
    let c = balances.take(from, amount)
    let burned = Coin.burn(cap, c)
    emit Burned(from, amount, burned)
  }

  handler balance_of(who: Address)
    by anyone
    uses read(balances), emit(Balance)
  {
    emit Balance(who, balances.get(who))
  }
}
"#;
    let contract = parse_contract(BURNABLE_CCL).expect("burnable CCL must parse");
    let core = contract.to_core().expect("burnable CCL must lower");
    let compiled = compile_core_to_solidity(&core).unwrap();
    assert!(compiled.source.contains(
        "function burn(address p0, uint128 p1) external onlyRole(keccak256(bytes(\"Minter\")))"
    ));
    assert!(compiled.source.contains("uint8 v1 = uint8(0);"));
    let calls = json!([
        {"name": "mint", "args": [ALICE, "100"], "caller": BOB},
        {"name": "grantRole", "args": [MINTER_ROLE, BOB], "caller": DEPLOYER},
        {"name": "hasRole", "args": [MINTER_ROLE, BOB]},
        {"name": "mint", "args": [ALICE, "100"], "caller": BOB},
        {"name": "burn", "args": [ALICE, "40"], "caller": BOB},
        {"name": "balance_of", "args": [ALICE]},
        {"name": "burn", "args": [ALICE, "100"], "caller": BOB},
        {"name": "balance_of", "args": [ALICE]},
        {"name": "burn", "args": [ALICE, "60"], "caller": BOB},
        {"name": "balance_of", "args": [ALICE]},
        {"name": "revokeRole", "args": [MINTER_ROLE, BOB], "caller": DEPLOYER},
        {"name": "burn", "args": [ALICE, "1"], "caller": BOB},
        {"name": "balance_of", "args": [ALICE]},
    ]);
    let reads = json!([
        {"keyType": "address", "key": ALICE, "slotIndex": 1, "valueType": "uint128"},
    ]);
    let Some(evm) = run_evm(
        &compiled.source,
        calls.as_array().unwrap(),
        reads.as_array().unwrap(),
    ) else {
        return;
    };
    let mut interpreter = Interpreter::new(core);
    let bob = Caller::anyone().with_address(BOB);
    let deployer = Caller::anyone().with_address(DEPLOYER);
    let bob_minter = Caller::anyone().with_address(BOB).with_role("Minter");
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][0],
        "mint",
        &[Value::Text(ALICE.to_string()), Value::UInt(100)],
        &bob,
        "mint without Minter role",
    );
    assert_eq!(evm["calls"][1]["ok"], true, "admin grant must succeed");
    assert_eq!(
        evm["calls"][2]["returnValue"],
        format!("0x{}1", "0".repeat(63)),
        "granted Minter role must be visible"
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][3],
        "mint",
        &[Value::Text(ALICE.to_string()), Value::UInt(100)],
        &bob_minter,
        "mint with Minter role",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][4],
        "burn",
        &[Value::Text(ALICE.to_string()), Value::UInt(40)],
        &bob_minter,
        "burn 40 with Minter role",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][5],
        "balance_of",
        &[Value::Text(ALICE.to_string())],
        &deployer,
        "balance after burn 40",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][6],
        "burn",
        &[Value::Text(ALICE.to_string()), Value::UInt(100)],
        &bob_minter,
        "over-burn must fail atomically",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][7],
        "balance_of",
        &[Value::Text(ALICE.to_string())],
        &deployer,
        "balance after failed over-burn",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][8],
        "burn",
        &[Value::Text(ALICE.to_string()), Value::UInt(60)],
        &bob_minter,
        "burn remaining 60",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][9],
        "balance_of",
        &[Value::Text(ALICE.to_string())],
        &deployer,
        "balance after full burn",
    );
    assert_eq!(evm["calls"][10]["ok"], true, "admin revoke must succeed");
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][11],
        "burn",
        &[Value::Text(ALICE.to_string()), Value::UInt(1)],
        &bob,
        "burn after Minter revoke",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][12],
        "balance_of",
        &[Value::Text(ALICE.to_string())],
        &deployer,
        "balance after revoked burn attempt",
    );
    assert_eq!(
        interpreter
            .balance("balances", &Value::Text(ALICE.to_string()))
            .unwrap(),
        0
    );
    assert_eq!(evm["storage"][0]["value"], "0");
}

#[test]
fn ccl_payment_deposit_matches_evm_msg_value_and_payable_handlers() {
    const VAULT_CCL: &str = r#"
contract Vault {
  asset Native: u128

  storage {
    held: Map<text, Native>
  }

  handler deposit()
    by anyone
    uses write(held), read(held), emit(Received)
  {
    held.put("escrow", payment)
    emit Received(sender, held.get("escrow"))
  }

  handler balance()
    by anyone
    uses read(held), emit(Held)
  {
    emit Held(held.get("escrow"))
  }
}
"#;
    let contract = parse_contract(VAULT_CCL).expect("vault CCL must parse");
    let core = contract.to_core().expect("vault CCL must lower");
    let compiled = compile_core_to_solidity(&core).unwrap();
    assert!(compiled
        .source
        .contains("function deposit() external payable {"));
    assert!(compiled
        .source
        .contains("function balance() external payable {"));
    assert!(compiled.source.contains("uint128 v0 = _toU128(msg.value);"));
    let calls = json!([
        {"name": "deposit", "args": [], "caller": ALICE, "value": "100"},
        {"name": "deposit", "args": [], "caller": BOB, "value": "0"},
        {"name": "deposit", "args": [], "caller": BOB, "value": "25"},
        {"name": "balance", "args": []},
        {"name": "balance", "args": [], "caller": CAROL, "value": "7"},
        {"name": "deposit", "args": [], "caller": ALICE, "value": "1"},
        {"name": "balance", "args": []},
    ]);
    let reads = json!([
        {"keyType": "string", "key": "escrow", "slotIndex": 0, "valueType": "uint128"},
    ]);
    let Some(evm) = run_evm(
        &compiled.source,
        calls.as_array().unwrap(),
        reads.as_array().unwrap(),
    ) else {
        return;
    };
    let mut interpreter = Interpreter::new(core);
    let alice = Caller::anyone().with_address(ALICE);
    let bob = Caller::anyone().with_address(BOB);
    let carol = Caller::anyone().with_address(CAROL);
    let deployer = Caller::anyone().with_address(DEPLOYER);
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][0],
        "deposit",
        &[],
        &alice.clone().with_payment(100),
        "deposit 100 from alice",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][1],
        "deposit",
        &[],
        &bob.clone().with_payment(0),
        "zero-value deposit matches CoreIR payment 0",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][2],
        "deposit",
        &[],
        &bob.clone().with_payment(25),
        "deposit 25 from bob",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][3],
        "balance",
        &[],
        &deployer.clone().with_payment(0),
        "balance after deposits",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][4],
        "balance",
        &[],
        &carol.clone().with_payment(7),
        "value sent to non-reading handler is accepted and ignored",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][5],
        "deposit",
        &[],
        &alice.clone().with_payment(1),
        "deposit 1 from alice",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][6],
        "balance",
        &[],
        &deployer.clone().with_payment(0),
        "final balance",
    );
    assert_eq!(
        interpreter
            .balance("held", &Value::Text("escrow".to_string()))
            .unwrap(),
        126
    );
    assert_eq!(evm["storage"][0]["value"], "126");
}

#[test]
fn ccl_escrow_actor_role_payment_and_native_release_execute_on_evm() {
    const ACTOR_ROLE: &str = "0xe780941ef12e6bdde6267f22407d0cc9eaa1fc602bc589fce373c9b5be0e39ef";
    const ARBITER_ROLE: &str = "0x66ae3b283a48f831e498ed19b34104a55fcc846c8f57a7483d05db3950b34f11";
    const ESCROW_CCL: &str = r#"
contract EvmEscrow {
  asset Native: u128
  role Arbiter
  states Open | Released

  storage {
    held: Map<text, Native>
  }

  handler deposit() in Open
    by actor buyer
    uses write(held), read(held), emit(Deposited)
  {
    held.put("escrow", payment)
    emit Deposited(sender, held.get("escrow"))
  }

  handler release(to: Address, amount: u128) in Open -> Released
    by role Arbiter
    uses write(held), send(native), emit(Released)
  {
    let c = held.take("escrow", amount)
    emit Released("escrow")
    send native to to <- c
  }

  handler held_amount()
    by anyone
    uses read(held), emit(HeldAmount)
  {
    emit HeldAmount(held.get("escrow"))
  }
}
"#;
    let contract = parse_contract(ESCROW_CCL).expect("escrow CCL must parse");
    let core = contract.to_core().expect("escrow CCL must lower");
    let compiled = compile_core_to_solidity(&core).unwrap();
    assert!(compiled.source.contains(
        "function deposit() external payable onlyRole(keccak256(bytes(\"canvas.actor:buyer\"))) _canvasNonReentrant {"
    ));
    assert!(compiled.source.contains(
        "function release(address p0, uint128 p1) external payable onlyRole(keccak256(bytes(\"Arbiter\"))) _canvasNonReentrant {"
    ));
    assert!(compiled
        .source
        .contains("function held_amount() external payable {"));
    assert!(compiled.source.contains("_canvasSendNative(p0, v0);"));
    assert!(compiled.source.contains("modifier _canvasNonReentrant()"));
    assert!(compiled
        .source
        .contains("function _canvasSendNative(address recipient, uint128 amount) internal"));
    let calls = json!([
        {"name": "deposit", "args": [], "caller": EVE, "value": "50"},
        {"name": "grantRole", "args": [ACTOR_ROLE, ALICE], "caller": DEPLOYER},
        {"name": "deposit", "args": [], "caller": ALICE, "value": "50"},
        {"name": "grantRole", "args": [ARBITER_ROLE, BOB], "caller": DEPLOYER},
        {"name": "release", "args": [DAVE, "60"], "caller": BOB},
        {"name": "release", "args": [DAVE, "50"], "caller": BOB},
        {"name": "held_amount", "args": []},
        {"name": "deposit", "args": [], "caller": ALICE, "value": "10"},
        {"name": "release", "args": [DAVE, "1"], "caller": BOB},
    ]);
    let reads = json!([
        {"keyType": "string", "key": "escrow", "slotIndex": 2, "valueType": "uint128"},
        {"kind": "direct", "slotIndex": 1, "valueType": "uint256"},
    ]);
    let request = json!({
        "source": compiled.source,
        "calls": calls,
        "storageReads": reads,
        "balanceReads": [DAVE],
    });
    let Some(evm) = run_evm_request(&request) else {
        return;
    };
    let mut interpreter = Interpreter::new(core);
    let eve_paying = Caller::anyone().with_address(EVE).with_payment(50);
    let mut alice_buyer = Caller::anyone().with_address(ALICE).with_payment(50);
    alice_buyer
        .actors
        .insert("buyer".to_string(), ALICE.to_string());
    let bob_arbiter = Caller::anyone().with_address(BOB).with_role("Arbiter");
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][0],
        "deposit",
        &[],
        &eve_paying,
        "deposit without actor role",
    );
    assert_eq!(evm["calls"][1]["ok"], true, "admin grant actor role");
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][2],
        "deposit",
        &[],
        &alice_buyer,
        "buyer deposits 50 through payment",
    );
    assert_eq!(evm["calls"][3]["ok"], true, "admin grant arbiter role");
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][4],
        "release",
        &[Value::Text(DAVE.to_string()), Value::UInt(60)],
        &bob_arbiter,
        "over-release fails atomically",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][5],
        "release",
        &[Value::Text(DAVE.to_string()), Value::UInt(50)],
        &bob_arbiter,
        "arbiter releases 50 to dave",
    );
    assert_eq!(interpreter.state(), Some("Released"));
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][6],
        "held_amount",
        &[],
        &Caller::anyone().with_address(DEPLOYER),
        "read-only query after release",
    );
    let mut alice_buyer_10 = Caller::anyone().with_address(ALICE).with_payment(10);
    alice_buyer_10
        .actors
        .insert("buyer".to_string(), ALICE.to_string());
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][7],
        "deposit",
        &[],
        &alice_buyer_10,
        "deposit after release is wrong state",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][8],
        "release",
        &[Value::Text(DAVE.to_string()), Value::UInt(1)],
        &bob_arbiter,
        "release after release is wrong state",
    );
    assert_eq!(interpreter.state(), Some("Released"));
    assert_eq!(
        interpreter
            .balance("held", &Value::Text("escrow".to_string()))
            .unwrap(),
        0
    );
    assert_eq!(evm["storage"][0]["value"], "0");
    assert_eq!(evm["storage"][1]["value"], "1");
    assert_eq!(evm["balances"][0]["balance"], "50");
    assert_eq!(evm["contractBalance"], "0");
}

#[test]
fn ccl_native_send_reentrancy_lock_blocks_writes_and_allows_reads() {
    const LOCK_TARGET_CCL: &str = r#"
contract LockTarget {
  asset Native: u128

  storage {
    held: Map<text, Native>
  }

  handler deposit()
    by anyone
    uses write(held), read(held), emit(Deposited)
  {
    held.put("escrow", payment)
    emit Deposited(sender, held.get("escrow"))
  }

  handler payout(to: Address, amount: u128)
    by anyone
    uses write(held), send(native), emit(Paid)
  {
    let c = held.take("escrow", amount)
    emit Paid(amount)
    send native to to <- c
  }

  handler held_amount()
    by anyone
    uses read(held), emit(HeldAmount)
  {
    emit HeldAmount(held.get("escrow"))
  }
}
"#;
    const RECEIVER_SOURCE: &str = r#"
// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

contract ReentrantReceiver {
    event CallbackResult(bool writeBlocked, bool readAllowed);

    receive() external payable {
        require(msg.value == 10, "wrong value");
        (bool writeOk, ) = msg.sender.call(abi.encodeWithSignature("deposit()"));
        require(!writeOk, "reentrancy not blocked");
        (bool readOk, ) = msg.sender.call(abi.encodeWithSignature("held_amount()"));
        require(readOk, "read-only query blocked");
        emit CallbackResult(true, true);
    }
}
"#;
    let contract = parse_contract(LOCK_TARGET_CCL).expect("lock target CCL must parse");
    let core = contract.to_core().expect("lock target CCL must lower");
    let compiled = compile_core_to_solidity(&core).unwrap();
    assert!(compiled
        .source
        .contains("function deposit() external payable _canvasNonReentrant {"));
    assert!(compiled.source.contains(
        "function payout(address p0, uint128 p1) external payable _canvasNonReentrant {"
    ));
    assert!(compiled
        .source
        .contains("function held_amount() external payable {"));
    let calls = json!([
        {"name": "deposit", "args": [], "caller": DEPLOYER, "value": "50"},
        {"name": "payout", "args": ["$aux", "10"], "caller": DEPLOYER},
        {"name": "deposit", "args": [], "caller": DEPLOYER, "value": "5"},
        {"name": "held_amount", "args": []},
    ]);
    let reads = json!([
        {"keyType": "string", "key": "escrow", "slotIndex": 0, "valueType": "uint128"},
    ]);
    let request = json!({
        "source": compiled.source,
        "deployCaller": DEPLOYER,
        "calls": calls,
        "storageReads": reads,
        "balanceReads": ["$aux"],
        "auxSource": RECEIVER_SOURCE,
    });
    let Some(evm) = run_evm_request(&request) else {
        return;
    };
    let aux = evm["auxDeployed"]
        .as_str()
        .expect("auxiliary receiver must be deployed")
        .to_string();
    assert_eq!(evm["calls"][0]["ok"], true, "initial deposit: {evm}");
    assert_eq!(evm["calls"][0]["logs"][0]["name"], "Deposited");
    assert_eq!(
        evm["calls"][0]["logs"][0]["values"],
        json!([DEPLOYER, "50"])
    );
    assert_eq!(
        evm["calls"][1]["ok"], true,
        "reentrant write must be blocked without reverting outer payout: {evm}"
    );
    let payout_logs = evm["calls"][1]["logs"].as_array().unwrap();
    let payout_names: Vec<&str> = payout_logs
        .iter()
        .map(|log| log["name"].as_str().unwrap_or("<unknown>"))
        .collect();
    assert_eq!(payout_names, vec!["Paid", "HeldAmount", "CallbackResult"]);
    assert_eq!(payout_logs[0]["values"], json!(["10"]));
    assert_eq!(payout_logs[1]["values"], json!(["40"]));
    assert_eq!(payout_logs[2]["values"], json!([true, true]));
    assert_eq!(
        evm["calls"][2]["ok"], true,
        "lock must clear after send: {evm}"
    );
    assert_eq!(
        evm["calls"][2]["logs"][0]["values"],
        json!([DEPLOYER, "45"])
    );
    assert_eq!(evm["calls"][3]["logs"][0]["name"], "HeldAmount");
    assert_eq!(evm["calls"][3]["logs"][0]["values"], json!(["45"]));
    assert_eq!(evm["storage"][0]["value"], "45");
    assert_eq!(evm["balances"][0]["balance"], "10");
    assert_eq!(evm["contractBalance"], "45");

    let mut interpreter = Interpreter::new(core);
    let deployer = Caller::anyone().with_address(DEPLOYER);
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][0],
        "deposit",
        &[],
        &deployer.clone().with_payment(50),
        "coreir deposit 50",
    );
    let payout = interpreter
        .call(
            "payout",
            &[Value::Text(aux.clone()), Value::UInt(10)],
            &deployer,
        )
        .expect("coreir payout must succeed");
    assert_eq!(payout.events.len(), 1);
    assert_eq!(payout.events[0].event, "Paid");
    assert_eq!(payout.events[0].data, vec![Value::UInt(10)]);
    assert_eq!(payout.sends.len(), 1);
    assert_eq!(payout.sends[0].route, "native");
    assert_eq!(payout.sends[0].recipient, Value::Text(aux));
    assert_eq!(payout.sends[0].asset.as_deref(), Some("Native"));
    assert_eq!(payout.sends[0].amount, Some(10));
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][2],
        "deposit",
        &[],
        &deployer.clone().with_payment(5),
        "coreir deposit 5 after payout",
    );
    compare_call_outcome(
        &mut interpreter,
        &evm["calls"][3],
        "held_amount",
        &[],
        &deployer,
        "coreir held amount",
    );
    assert_eq!(
        interpreter
            .balance("held", &Value::Text("escrow".to_string()))
            .unwrap(),
        45
    );
}

#[test]
fn ccl_value_less_call_contract_routes_dispatch_selector_and_match_coreir() {
    const CALLER_CCL: &str = r#"
contract NotifyCaller {
  handler ping(target: Address)
    by anyone
    uses send(notify)
  {
    send notify to target
  }

  handler repeat_ping(target: Address)
    by anyone
    uses send(notify), emit(Pinged)
  {
    emit Pinged(sender)
    send notify to target
  }
}
"#;
    const TARGET_SOURCE: &str = r#"
// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

contract NotifyTarget {
    event Notified(uint256 count);
    uint256 public notifications;

    function notify() external {
        notifications += 1;
        emit Notified(notifications);
    }
}
"#;
    let contract = parse_contract(CALLER_CCL).expect("caller CCL must parse");
    let core = contract.to_core().expect("caller CCL must lower");
    let compiled = compile_core_to_solidity(&core).unwrap();
    assert!(compiled
        .source
        .contains("function ping(address p0) external _canvasNonReentrant {"));
    assert!(compiled
        .source
        .contains("function repeat_ping(address p0) external _canvasNonReentrant {"));
    assert!(compiled
        .source
        .contains("_canvasCallRoute(p0, bytes4(keccak256(\"notify()\")));"));
    assert!(compiled
        .source
        .contains("function _canvasCallRoute(address recipient, bytes4 selector) internal"));
    assert!(!compiled.source.contains("_canvasSendNative"));
    let calls = json!([
        {"name": "ping", "args": ["$aux"], "caller": DEPLOYER},
        {"name": "repeat_ping", "args": ["$aux"], "caller": ALICE},
        {"name": "ping", "args": ["$aux"], "caller": BOB},
        {"name": "ping", "args": [ALICE], "caller": DEPLOYER},
    ]);
    let request = json!({
        "source": compiled.source,
        "deployCaller": DEPLOYER,
        "calls": calls,
        "storageReads": [],
        "auxSource": TARGET_SOURCE,
    });
    let Some(evm) = run_evm_request(&request) else {
        return;
    };
    let aux = evm["auxDeployed"]
        .as_str()
        .expect("notify target must be deployed")
        .to_string();
    assert_eq!(evm["calls"][0]["ok"], true, "first route call: {evm}");
    assert_eq!(evm["calls"][0]["logs"].as_array().unwrap().len(), 1);
    assert_eq!(evm["calls"][0]["logs"][0]["name"], "Notified");
    assert_eq!(evm["calls"][0]["logs"][0]["values"], json!(["1"]));
    assert_eq!(evm["calls"][1]["ok"], true, "second route call: {evm}");
    let second_logs = evm["calls"][1]["logs"].as_array().unwrap();
    let second_names: Vec<&str> = second_logs
        .iter()
        .map(|log| log["name"].as_str().unwrap_or("<unknown>"))
        .collect();
    assert_eq!(second_names, vec!["Pinged", "Notified"]);
    assert_eq!(second_logs[0]["values"], json!([ALICE]));
    assert_eq!(second_logs[1]["values"], json!(["2"]));
    assert_eq!(evm["calls"][2]["ok"], true, "third route call: {evm}");
    assert_eq!(evm["calls"][2]["logs"][0]["values"], json!(["3"]));
    assert_eq!(
        evm["calls"][3]["ok"], true,
        "call to an EOA recipient succeeds with empty return data"
    );
    assert!(evm["calls"][3]["logs"].as_array().unwrap().is_empty());

    let mut interpreter = Interpreter::new(core);
    let deployer = Caller::anyone().with_address(DEPLOYER);
    let alice = Caller::anyone().with_address(ALICE);
    let bob = Caller::anyone().with_address(BOB);
    let ping = interpreter
        .call("ping", &[Value::Text(aux.clone())], &deployer)
        .expect("coreir ping must succeed");
    assert!(ping.events.is_empty());
    assert_eq!(ping.sends.len(), 1);
    assert_eq!(ping.sends[0].route, "notify");
    assert_eq!(ping.sends[0].recipient, Value::Text(aux.clone()));
    assert!(ping.sends[0].asset.is_none());
    assert!(ping.sends[0].amount.is_none());
    let repeat = interpreter
        .call("repeat_ping", &[Value::Text(aux.clone())], &alice)
        .expect("coreir repeat_ping must succeed");
    assert_eq!(repeat.events.len(), 1);
    assert_eq!(repeat.events[0].event, "Pinged");
    assert_eq!(repeat.events[0].data, vec![Value::Text(ALICE.to_string())]);
    assert_eq!(repeat.sends.len(), 1);
    assert_eq!(repeat.sends[0].route, "notify");
    assert_eq!(repeat.sends[0].recipient, Value::Text(aux.clone()));
    let ping_again = interpreter
        .call("ping", &[Value::Text(aux.clone())], &bob)
        .expect("coreir ping again must succeed");
    assert_eq!(ping_again.sends[0].recipient, Value::Text(aux));
    let eoa_ping = interpreter
        .call("ping", &[Value::Text(ALICE.to_string())], &deployer)
        .expect("coreir ping to EOA-address recipient must succeed");
    assert_eq!(eoa_ping.sends.len(), 1);
    assert_eq!(eoa_ping.sends[0].route, "notify");
    assert_eq!(eoa_ping.sends[0].recipient, Value::Text(ALICE.to_string()));
}

fn hash_contract() -> CoreContract {
    CoreContract::new("Hashes")
        .with_handler(Handler {
            name: "hash_text".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Emit("Digest".to_string())],
            in_state: None,
            next_state: None,
            params: vec![Param {
                name: "value".to_string(),
                ty: CoreType::Text,
            }],
            body: vec![
                Stmt::Bind {
                    result: ValueId(0),
                    linear: false,
                    expr: ExprKind::HashSha256 {
                        input: Operand::Param(0),
                    },
                },
                Stmt::Emit {
                    event: "Digest".to_string(),
                    data: vec![Operand::Var(ValueId(0))],
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "hash_bytes".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Emit("Digest".to_string())],
            in_state: None,
            next_state: None,
            params: vec![Param {
                name: "value".to_string(),
                ty: CoreType::Bytes,
            }],
            body: vec![
                Stmt::Bind {
                    result: ValueId(0),
                    linear: false,
                    expr: ExprKind::HashSha256 {
                        input: Operand::Param(0),
                    },
                },
                Stmt::Emit {
                    event: "Digest".to_string(),
                    data: vec![Operand::Var(ValueId(0))],
                },
            ],
            sends: vec![],
        })
}

fn bind(id: u32, expr: ExprKind) -> Stmt {
    Stmt::Bind {
        result: ValueId(id),
        linear: false,
        expr,
    }
}

fn arithmetic_parity_contract() -> CoreContract {
    let uint128 = CoreType::UInt { bits: 128 };
    let int128 = CoreType::Int { bits: 128 };
    let pair = |ty: &CoreType, first: &str, second: &str| {
        vec![
            Param {
                name: first.to_string(),
                ty: ty.clone(),
            },
            Param {
                name: second.to_string(),
                ty: ty.clone(),
            },
        ]
    };
    let bin = |id: u32, op: canvas_contracts::core::BinaryOp| {
        bind(
            id,
            ExprKind::CheckedBinOp {
                op,
                left: Operand::Param(0),
                right: Operand::Param(1),
            },
        )
    };
    let compare = |id: u32, op: canvas_contracts::core::CompareOp| {
        bind(
            id,
            ExprKind::Compare {
                op,
                left: Operand::Param(0),
                right: Operand::Param(1),
            },
        )
    };
    use canvas_contracts::core::{BinaryOp, CompareOp};
    let math_body = |event: &str, ids: [u32; 5]| {
        vec![
            bin(ids[0], BinaryOp::Add),
            bin(ids[1], BinaryOp::Sub),
            bin(ids[2], BinaryOp::Mul),
            bin(ids[3], BinaryOp::Div),
            bin(ids[4], BinaryOp::Rem),
            Stmt::Emit {
                event: event.to_string(),
                data: ids.iter().map(|id| Operand::Var(ValueId(*id))).collect(),
            },
        ]
    };
    CoreContract::new("ParityVectors")
        .with_handler(Handler {
            name: "u_math".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![],
            in_state: None,
            next_state: None,
            params: pair(&uint128, "a", "b"),
            body: math_body("Math", [0, 1, 2, 3, 4]),
            sends: vec![],
        })
        .with_handler(Handler {
            name: "u_compare".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![],
            in_state: None,
            next_state: None,
            params: pair(&uint128, "a", "b"),
            body: vec![
                compare(0, CompareOp::Lt),
                compare(1, CompareOp::Le),
                compare(2, CompareOp::Gt),
                compare(3, CompareOp::Ge),
                compare(4, CompareOp::Eq),
                compare(5, CompareOp::Ne),
                Stmt::Emit {
                    event: "CompareFlags".to_string(),
                    data: (0..6).map(|id| Operand::Var(ValueId(id))).collect(),
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "i_math".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![],
            in_state: None,
            next_state: None,
            params: pair(&int128, "a", "b"),
            body: math_body("SignedMath", [0, 1, 2, 3, 4]),
            sends: vec![],
        })
        .with_handler(Handler {
            name: "branch".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![],
            in_state: None,
            next_state: None,
            params: vec![
                Param {
                    name: "a".to_string(),
                    ty: uint128.clone(),
                },
                Param {
                    name: "flag".to_string(),
                    ty: CoreType::Bool,
                },
            ],
            body: vec![
                bind(
                    0,
                    ExprKind::CheckedBinOp {
                        op: BinaryOp::Add,
                        left: Operand::Param(0),
                        right: Operand::Lit(canvas_contracts::core::Literal::UInt(1)),
                    },
                ),
                bind(
                    1,
                    ExprKind::Compare {
                        op: CompareOp::Le,
                        left: Operand::Param(0),
                        right: Operand::Lit(canvas_contracts::core::Literal::UInt(10)),
                    },
                ),
                bind(
                    2,
                    ExprKind::And {
                        left: Operand::Var(ValueId(1)),
                        right: Operand::Param(1),
                    },
                ),
                bind(
                    3,
                    ExprKind::Not {
                        operand: Operand::Param(1),
                    },
                ),
                bind(
                    4,
                    ExprKind::Or {
                        left: Operand::Var(ValueId(2)),
                        right: Operand::Var(ValueId(3)),
                    },
                ),
                Stmt::If {
                    condition: Operand::Var(ValueId(4)),
                    then_body: vec![Stmt::Emit {
                        event: "Branch".to_string(),
                        data: vec![
                            Operand::Var(ValueId(0)),
                            Operand::Lit(canvas_contracts::core::Literal::Bool(true)),
                        ],
                    }],
                    else_body: vec![Stmt::Emit {
                        event: "Branch".to_string(),
                        data: vec![
                            Operand::Var(ValueId(0)),
                            Operand::Lit(canvas_contracts::core::Literal::Bool(false)),
                        ],
                    }],
                },
            ],
            sends: vec![],
        })
}

#[test]
fn checked_arithmetic_comparisons_logic_and_branches_match_evm() {
    let contract = arithmetic_parity_contract();
    let compiled = compile_core_to_solidity(&contract).unwrap();
    let calls = json!([
        {"name": "u_math", "args": ["10", "3"]},
        {"name": "u_math", "args": ["3", "10"]},
        {"name": "u_math", "args": ["0", "0"]},
        {"name": "u_math", "args": ["18446744073709551616", "18446744073709551616"]},
        {"name": "u_math", "args": ["340282366920938463463374607431768211455", "1"]},
        {"name": "u_compare", "args": ["5", "7"]},
        {"name": "u_compare", "args": ["7", "7"]},
        {"name": "i_math", "args": ["-7", "3"]},
        {"name": "i_math", "args": ["-7", "-3"]},
        {"name": "i_math", "args": ["-170141183460469231731687303715884105728", "-1"]},
        {"name": "i_math", "args": ["-7", "0"]},
        {"name": "branch", "args": ["5", true]},
        {"name": "branch", "args": ["50", true]},
        {"name": "branch", "args": ["50", false]},
        {"name": "branch", "args": ["5", false]},
    ]);
    let Some(evm) = run_evm(&compiled.source, calls.as_array().unwrap(), &[]) else {
        return;
    };
    let mut interpreter = Interpreter::new(contract);
    let u = |value: &str| Value::UInt(value.parse().unwrap());
    let i = |value: &str| Value::Int(value.parse().unwrap());
    check_call(
        &mut interpreter,
        &evm,
        0,
        "u_math",
        &[u("10"), u("3")],
        DEPLOYER,
        "u_math 10 3",
    );
    assert_eq!(
        evm["calls"][0]["logs"][0]["values"],
        json!(["13", "7", "30", "3", "1"])
    );
    check_call(
        &mut interpreter,
        &evm,
        1,
        "u_math",
        &[u("3"), u("10")],
        DEPLOYER,
        "u_math underflow",
    );
    check_call(
        &mut interpreter,
        &evm,
        2,
        "u_math",
        &[u("0"), u("0")],
        DEPLOYER,
        "u_math divide by zero",
    );
    check_call(
        &mut interpreter,
        &evm,
        3,
        "u_math",
        &[u("18446744073709551616"), u("18446744073709551616")],
        DEPLOYER,
        "u_math multiply overflow",
    );
    check_call(
        &mut interpreter,
        &evm,
        4,
        "u_math",
        &[u("340282366920938463463374607431768211455"), u("1")],
        DEPLOYER,
        "u_math add overflow",
    );
    check_call(
        &mut interpreter,
        &evm,
        5,
        "u_compare",
        &[u("5"), u("7")],
        DEPLOYER,
        "u_compare 5 7",
    );
    assert_eq!(
        evm["calls"][5]["logs"][0]["values"],
        json!([true, true, false, false, false, true])
    );
    check_call(
        &mut interpreter,
        &evm,
        6,
        "u_compare",
        &[u("7"), u("7")],
        DEPLOYER,
        "u_compare 7 7",
    );
    assert_eq!(
        evm["calls"][6]["logs"][0]["values"],
        json!([false, true, false, true, true, false])
    );
    check_call(
        &mut interpreter,
        &evm,
        7,
        "i_math",
        &[i("-7"), i("3")],
        DEPLOYER,
        "i_math -7 3",
    );
    assert_eq!(
        evm["calls"][7]["logs"][0]["values"],
        json!(["-4", "-10", "-21", "-2", "-1"])
    );
    check_call(
        &mut interpreter,
        &evm,
        8,
        "i_math",
        &[i("-7"), i("-3")],
        DEPLOYER,
        "i_math -7 -3",
    );
    assert_eq!(
        evm["calls"][8]["logs"][0]["values"],
        json!(["-10", "-4", "21", "2", "-1"])
    );
    check_call(
        &mut interpreter,
        &evm,
        9,
        "i_math",
        &[i("-170141183460469231731687303715884105728"), i("-1")],
        DEPLOYER,
        "i_math signed underflow",
    );
    check_call(
        &mut interpreter,
        &evm,
        10,
        "i_math",
        &[i("-7"), i("0")],
        DEPLOYER,
        "i_math divide by zero",
    );
    check_call(
        &mut interpreter,
        &evm,
        11,
        "branch",
        &[u("5"), Value::Bool(true)],
        DEPLOYER,
        "branch 5 true",
    );
    assert_eq!(evm["calls"][11]["logs"][0]["values"], json!(["6", true]));
    check_call(
        &mut interpreter,
        &evm,
        12,
        "branch",
        &[u("50"), Value::Bool(true)],
        DEPLOYER,
        "branch 50 true",
    );
    assert_eq!(evm["calls"][12]["logs"][0]["values"], json!(["51", false]));
    check_call(
        &mut interpreter,
        &evm,
        13,
        "branch",
        &[u("50"), Value::Bool(false)],
        DEPLOYER,
        "branch 50 false",
    );
    assert_eq!(evm["calls"][13]["logs"][0]["values"], json!(["51", true]));
    check_call(
        &mut interpreter,
        &evm,
        14,
        "branch",
        &[u("5"), Value::Bool(false)],
        DEPLOYER,
        "branch 5 false",
    );
    assert_eq!(evm["calls"][14]["logs"][0]["values"], json!(["6", true]));
}

#[test]
fn hash_sha256_text_and_bytes_match_coreir_and_evm_precompile() {
    let contract = hash_contract();
    let compiled = compile_core_to_solidity(&contract).unwrap();
    assert!(compiled
        .source
        .contains("_canvasSha256(bytes memory data) internal pure returns (bytes memory)"));
    let calls = json!([
        {"name": "hash_text", "args": ["hello"]},
        {"name": "hash_text", "args": [""]},
        {"name": "hash_text", "args": ["héllo ✓"]},
        {"name": "hash_bytes", "args": ["0x68656c6c6f"]},
        {"name": "hash_bytes", "args": ["0x"]},
        {"name": "hash_bytes", "args": ["0x000102ff"]},
    ]);
    let Some(evm) = run_evm(&compiled.source, calls.as_array().unwrap(), &[]) else {
        return;
    };
    let mut interpreter = Interpreter::new(contract);
    let text = ["hello", "", "héllo ✓"];
    for (index, value) in text.iter().enumerate() {
        check_call(
            &mut interpreter,
            &evm,
            index,
            "hash_text",
            &[Value::Text(value.to_string())],
            DEPLOYER,
            "hash_text",
        );
    }
    let raw = ["68656c6c6f", "", "000102ff"];
    for (index, value) in raw.iter().enumerate() {
        let bytes = hex::decode(value).unwrap();
        check_call(
            &mut interpreter,
            &evm,
            index + 3,
            "hash_bytes",
            &[Value::Bytes(bytes)],
            DEPLOYER,
            "hash_bytes",
        );
    }
    assert_eq!(
        evm["calls"][0]["logs"][0]["values"][0],
        "0x2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824",
        "EVM sha256 precompile must hash UTF-8 text"
    );
    let empty = "0xe3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    assert_eq!(evm["calls"][1]["logs"][0]["values"][0], empty);
    assert_eq!(evm["calls"][4]["logs"][0]["values"][0], empty);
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

#[test]
fn ccl_route_call_arguments_are_abi_encoded_and_match_coreir() {
    const CALLER_CCL: &str = r#"
contract ArgCaller {
  handler relay(target: Address, amount: u128, who: Address, flag: bool, label: text, data: bytes)
    by anyone
    uses send(deliver)
  {
    send deliver(amount, who, flag, label, data) to target
  }
}
"#;
    const TARGET_SOURCE: &str = r#"
// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

contract ArgTarget {
    event Received(uint128 amount, address who, bool flag, string label, bytes data);

    function deliver(uint128 amount, address who, bool flag, string memory label, bytes memory data) external {
        emit Received(amount, who, flag, label, data);
    }
}
"#;
    let contract = parse_contract(CALLER_CCL).expect("caller CCL must parse");
    let core = contract.to_core().expect("caller CCL must lower");
    let compiled = compile_core_to_solidity(&core).unwrap();
    assert!(compiled.source.contains(
        "abi.encodeWithSelector(bytes4(keccak256(\"deliver(uint128,address,bool,string,bytes)\")), p1, p2, p3, p4, p5)"
    ));
    let calls = json!([
        {
            "name": "relay",
            "args": ["$aux", "42", ALICE, "true", "hello", "0x0a0b"],
            "caller": DEPLOYER
        },
    ]);
    let request = json!({
        "source": compiled.source,
        "deployCaller": DEPLOYER,
        "calls": calls,
        "storageReads": [],
        "auxSource": TARGET_SOURCE,
    });
    let Some(evm) = run_evm_request(&request) else {
        return;
    };
    assert_eq!(evm["calls"][0]["ok"], true, "relay call: {evm}");
    let logs = evm["calls"][0]["logs"].as_array().unwrap();
    assert_eq!(logs.len(), 1, "logs: {logs:?}");
    assert_eq!(logs[0]["name"], "Received");
    assert_eq!(logs[0]["values"][0], "42");
    assert_eq!(
        logs[0]["values"][1].as_str().unwrap().to_lowercase(),
        ALICE.to_lowercase()
    );
    assert_eq!(logs[0]["values"][2], true);
    assert_eq!(logs[0]["values"][3], "hello");
    assert_eq!(logs[0]["values"][4], "0x0a0b");

    let mut interpreter = Interpreter::new(core);
    let outcome = interpreter
        .call(
            "relay",
            &[
                Value::Text("0xtarget".to_string()),
                Value::UInt(42),
                Value::Text(ALICE.to_string()),
                Value::Bool(true),
                Value::Text("hello".to_string()),
                Value::Bytes(vec![0x0a, 0x0b]),
            ],
            &Caller::anyone().with_address(DEPLOYER),
        )
        .expect("coreir relay must succeed");
    assert_eq!(outcome.sends[0].args.len(), 5);
    assert_eq!(outcome.sends[0].args[0], Value::UInt(42));
}

const VIEW_ORACLE_CCL: &str = r#"
contract Oracle {
  storage {
    hits: Map<text, u128>
  }

  handler quote(amount: u128, premium: bool)
    by anyone
    uses emit(GraphResult)
  {
    return amount * 100
  }

  handler is_open()
    by anyone
    uses emit(GraphResult)
  {
    return true
  }

  handler skew(amount: u128)
    by anyone
    uses emit(GraphResult)
  {
    return -7
  }

  handler counted(amount: u128)
    by anyone
    uses write(hits)
  {
    hits.put("n", amount)
    return amount
  }
}
"#;

const VIEW_CONSUMER_CCL: &str = r#"
contract Consumer {
  storage {
    quotes: Map<text, u128>
  }

  handler price(oracle: Address, amount: u128)
    by anyone
    uses emit(GraphResult)
  {
    return view_uint(oracle, "quote", amount, true)
  }

  handler open(oracle: Address)
    by anyone
    uses emit(GraphResult)
  {
    return view_bool(oracle, "is_open")
  }

  handler skew(oracle: Address, amount: u128)
    by anyone
    uses emit(GraphResult)
  {
    return view_int(oracle, "skew", amount)
  }

  handler record(oracle: Address, amount: u128)
    by anyone
    uses write(quotes)
  {
    let quoted = view_uint(oracle, "quote", amount, true)
    quotes.put("last", quoted)
    return quoted
  }

  handler missing(oracle: Address)
    by anyone
    uses emit(GraphResult)
  {
    return view_uint(oracle, "absent")
  }

  handler writer(oracle: Address)
    by anyone
    uses emit(GraphResult)
  {
    return view_uint(oracle, "counted", 3)
  }
}
"#;

/// The 32-byte ABI word a `uint128`/`int128`/`bool` return encodes to.
fn abi_word(value: &Value) -> String {
    match value {
        Value::UInt(value) => format!("0x{value:064x}"),
        Value::Int(value) => {
            let extension = if *value < 0 { "f" } else { "0" };
            format!("0x{}{:032x}", extension.repeat(32), *value as u128)
        }
        Value::Bool(value) => format!("0x{:064x}", u8::from(*value)),
        other => panic!("no ABI word for {other:?}"),
    }
}

#[test]
fn ccl_contract_views_staticcall_another_contract_and_match_coreir() {
    let (_, oracle) = canvas_contracts::ccl::compile_text(VIEW_ORACLE_CCL).unwrap();
    let (_, consumer) = canvas_contracts::ccl::compile_text(VIEW_CONSUMER_CCL).unwrap();
    let oracle_sol = compile_core_to_solidity(&oracle).unwrap();
    let consumer_sol = compile_core_to_solidity(&consumer).unwrap();
    // Read-only handlers are views returning their result without a log;
    // the state-changing one also returns it but keeps the result event.
    assert!(
        oracle_sol
            .source
            .contains("function quote(uint128 p0, bool p1) external view returns (uint128)"),
        "{}",
        oracle_sol.source
    );
    assert!(oracle_sol
        .source
        .contains("function counted(uint128 p0) external returns (uint128)"));
    assert!(
        consumer_sol.source.contains("staticcall"),
        "{}",
        consumer_sol.source
    );

    let big = 1u128 << 100;
    let calls = json!([
        {"name": "price", "args": ["$aux", big.to_string()]},
        {"name": "open", "args": ["$aux"]},
        {"name": "skew", "args": ["$aux", "5"]},
        {"name": "record", "args": ["$aux", "4"]},
        {"name": "missing", "args": ["$aux"]},
        {"name": "writer", "args": ["$aux"]},
    ]);
    let request = json!({
        "source": consumer_sol.source,
        "deployCaller": DEPLOYER,
        "calls": calls,
        "storageReads": [],
        "auxSource": oracle_sol.source,
    });
    let Some(evm) = run_evm_request(&request) else {
        return;
    };
    let aux = evm["auxDeployed"].as_str().unwrap().to_string();
    let oracle_value = Value::Text(aux.clone());

    // The interpreter takes each view's answer from the host: the oracle's
    // own interpreter result for answered views, `None` for failures.
    let answer = |method: &str, args: Vec<Value>| {
        let mut oracle_run = Interpreter::new(oracle.clone());
        let result = oracle_run
            .call(method, &args, &Caller::anyone())
            .ok()
            .and_then(|outcome| {
                outcome
                    .events
                    .iter()
                    .rev()
                    .find(|event| event.event == "GraphResult")
                    .map(|event| event.data[0].clone())
            });
        canvas_contracts::core::ViewResult {
            contract: oracle_value.clone(),
            method: method.to_string(),
            args,
            result,
        }
    };
    let cases: Vec<(&str, Vec<Value>, Vec<canvas_contracts::core::ViewResult>)> = vec![
        (
            "price",
            vec![oracle_value.clone(), Value::UInt(big)],
            vec![answer("quote", vec![Value::UInt(big), Value::Bool(true)])],
        ),
        (
            "open",
            vec![oracle_value.clone()],
            vec![answer("is_open", vec![])],
        ),
        (
            "skew",
            vec![oracle_value.clone(), Value::UInt(5)],
            vec![answer("skew", vec![Value::UInt(5)])],
        ),
        (
            "record",
            vec![oracle_value.clone(), Value::UInt(4)],
            vec![answer("quote", vec![Value::UInt(4), Value::Bool(true)])],
        ),
        (
            "missing",
            vec![oracle_value.clone()],
            vec![canvas_contracts::core::ViewResult {
                contract: oracle_value.clone(),
                method: "absent".to_string(),
                args: vec![],
                result: None,
            }],
        ),
        (
            // A handler that writes state cannot answer a read-only call.
            "writer",
            vec![oracle_value.clone()],
            vec![canvas_contracts::core::ViewResult {
                contract: oracle_value.clone(),
                method: "counted".to_string(),
                args: vec![Value::UInt(3)],
                result: None,
            }],
        ),
    ];
    for (index, (name, args, views)) in cases.into_iter().enumerate() {
        let mut caller = Caller::anyone();
        caller.views = views;
        let mut interpreter = Interpreter::new(consumer.clone());
        let evm_call = &evm["calls"][index];
        match interpreter.call(name, &args, &caller) {
            Ok(outcome) => {
                assert_eq!(evm_call["ok"], true, "{name}: {evm_call}");
                let result = outcome
                    .events
                    .iter()
                    .rev()
                    .find(|event| event.event == "GraphResult")
                    .map(|event| event.data[0].clone())
                    .unwrap();
                assert_eq!(evm_call["returnValue"], abi_word(&result), "{name}");
            }
            Err(abort) => {
                assert_eq!(evm_call["ok"], false, "{name}: {evm_call}");
                assert_eq!(
                    evm_call["revertReason"].as_str(),
                    expected_revert_reason(&abort).as_deref(),
                    "{name}"
                );
                assert_eq!(
                    expected_revert_reason(&abort).as_deref(),
                    Some("VIEW_FAILED"),
                    "{name}"
                );
            }
        }
    }
    assert_eq!(
        evm["calls"][0]["returnValue"],
        format!("0x{:064x}", big * 100)
    );
}
