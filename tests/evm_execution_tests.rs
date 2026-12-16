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
        AbortReason::MapFull { .. } => Some("map full".to_string()),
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
