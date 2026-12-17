use canvas_contracts::{
    artifact::hash::canonical_graph_hash,
    config::Config,
    core::{
        graph_lowering::lower_graph, AssetDecl, AssetKind, AssetTransfer, BinaryOp, CallerSpec,
        CoreContract, CoreType, Effect, ExprKind, Handler, Literal, Operand, Param, SendMessage,
        Stmt, StorageField, ValueId,
    },
    evm::{compile_core_to_solidity, compile_graph_to_solidity, EVM_BACKEND_SCHEMA},
    types::VisualGraph,
};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn load_fixture(name: &str) -> VisualGraph {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name);
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn empty_handler(name: &str) -> Handler {
    Handler {
        name: name.to_string(),
        by: CallerSpec::Anyone,
        uses: vec![],
        in_state: None,
        next_state: None,
        params: vec![],
        body: vec![],
        sends: vec![],
    }
}

fn assert_solc_compiles(label: &str, source: &str) {
    let solc_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("frontend/node_modules/solc");
    if !solc_path.exists() {
        eprintln!(
            "skipping solc semantic check for {label}: frontend/node_modules/solc is not installed"
        );
        return;
    }
    let script = r#"
const fs = require('fs');
const solc = require(process.argv[1]);
const source = fs.readFileSync(0, 'utf8');
const input = {
  language: 'Solidity',
  sources: { 'Contract.sol': { content: source } },
  settings: { outputSelection: { '*': { '*': ['abi', 'evm.bytecode.object'] } } }
};
let output;
try {
  output = JSON.parse(solc.compile(JSON.stringify(input)));
} catch (error) {
  console.error(String(error));
  process.exit(1);
}
const errors = (output.errors || []).filter(error => error.severity === 'error');
if (errors.length > 0) {
  for (const error of errors) console.error(error.formattedMessage || error.message);
  process.exit(1);
}
const compiled = output.contracts['Contract.sol'];
const name = Object.keys(compiled)[0];
if (!name || !compiled[name].evm.bytecode.object) {
  console.error('solc produced no bytecode');
  process.exit(1);
}
"#;
    let mut child = Command::new("node")
        .current_dir(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("frontend"))
        .args(["-e", script])
        .arg(&solc_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|error| panic!("failed to launch node for {label}: {error}"));
    child
        .stdin
        .take()
        .unwrap()
        .write_all(source.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "solc rejected {label}:\n{}\nsource:\n{source}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn lowered_arithmetic_and_storage_fixtures_compile_to_solidity() {
    for fixture in ["simple_arithmetic", "storage_rw"] {
        let graph = load_fixture(&format!("{fixture}.json"));
        let lowered = lower_graph(&graph).unwrap_or_else(|error| panic!("{fixture}: {error}"));
        let compiled = compile_core_to_solidity(&lowered.contract)
            .unwrap_or_else(|error| panic!("{fixture}: {error}"));
        assert_eq!(compiled.schema_version, EVM_BACKEND_SCHEMA);
        assert!(compiled
            .source
            .contains(&format!("contract {}", compiled.contract_name)));
        // The handler's result is its return value. The read-only
        // arithmetic handler is a `view` and does not log it; the storage
        // handler writes state, so it also emits the result event.
        if fixture == "simple_arithmetic" {
            assert!(
                compiled
                    .source
                    .contains("function main() external view returns (uint128)"),
                "{}",
                compiled.source
            );
            assert!(
                !compiled.source.contains("GraphResult"),
                "{}",
                compiled.source
            );
        } else {
            assert!(
                compiled
                    .source
                    .contains("function main() external returns (uint128)"),
                "{}",
                compiled.source
            );
            assert!(compiled.source.contains("event GraphResult(uint128 arg0);"));
        }
        assert_solc_compiles(fixture, &compiled.source);
    }
}

#[test]
fn typed_parameters_amount_storage_take_and_events_compile_with_solc() {
    let contract = CoreContract::new("Token Prototype")
        .with_assets(vec![AssetDecl {
            name: "Coin".to_string(),
            kind: AssetKind::Coin,
        }])
        .with_storage(vec![
            StorageField {
                name: "balances".to_string(),
                ty: CoreType::Map {
                    key: Box::new(CoreType::Address { chain: None }),
                    value: Box::new(CoreType::Asset("Coin".to_string())),
                    max_entries: None,
                },
            },
            StorageField {
                name: "paused".to_string(),
                ty: CoreType::Map {
                    key: Box::new(CoreType::Bool),
                    value: Box::new(CoreType::Bool),
                    max_entries: None,
                },
            },
        ])
        .with_handler(Handler {
            name: "transfer".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![],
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
                Stmt::Bind {
                    result: ValueId(2),
                    linear: false,
                    expr: ExprKind::CheckedBinOp {
                        op: BinaryOp::Add,
                        left: Operand::Param(1),
                        right: Operand::Lit(Literal::UInt(1)),
                    },
                },
                Stmt::PutStorage {
                    map: "paused".to_string(),
                    key: Operand::Lit(Literal::Bool(false)),
                    value: Operand::Lit(Literal::Bool(true)),
                },
                Stmt::Emit {
                    event: "Moved".to_string(),
                    data: vec![
                        Operand::Var(ValueId(0)),
                        Operand::Param(0),
                        Operand::Param(1),
                        Operand::Var(ValueId(2)),
                    ],
                },
            ],
            sends: vec![],
        });
    let compiled = compile_core_to_solidity(&contract).unwrap();
    assert_eq!(compiled.contract_name, "CanvasToken_Prototype");
    assert!(compiled
        .source
        .contains("mapping(address => uint128) s_balances;"));
    assert!(compiled.source.contains("mapping(bool => bool) s_paused;"));
    assert!(compiled
        .source
        .contains("function transfer(address p0, uint128 p1) external"));
    assert!(compiled
        .source
        .contains("event Moved(address arg0, address arg1, uint128 arg2, uint128 arg3);"));
    assert!(compiled
        .source
        .contains("if (s_balances[v0] < p1) {\n            revert(\"insufficient balance\");"));
    assert!(compiled
        .source
        .contains("s_balances[v0] -= p1;\n        uint128 v1 = p1;"));
    assert!(compiled.source.contains("s_balances[p0] += v1;"));
    assert_solc_compiles("token prototype", &compiled.source);
}

#[test]
fn typestate_guards_transitions_and_set_state_compile_with_solc() {
    let contract = CoreContract::new("Gate")
        .with_states(&["Open", "Closed"])
        .with_handler(Handler {
            name: "close".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![],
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
            uses: vec![],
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
        });
    let compiled = compile_core_to_solidity(&contract).unwrap();
    assert!(compiled.source.contains("uint256 private _canvasState;"));
    assert!(compiled
        .source
        .contains("constructor() {\n        _canvasState = 0;"));
    assert!(compiled.source.contains(
        "function close() external {\n        require(_canvasState == 0, \"wrong state\");"
    ));
    assert!(compiled
        .source
        .contains("emit Closed();\n        _canvasState = 1;"));
    assert!(compiled.source.contains(
        "function reopen() external {\n        require(_canvasState == 1, \"wrong state\");"
    ));
    assert!(compiled
        .source
        .contains("_canvasState = 0;\n        emit Reopened();"));
    assert_solc_compiles("typestate gate", &compiled.source);
}

#[test]
fn bounded_maps_generate_presence_count_and_capacity_checks() {
    let contract = CoreContract::new("Bounded")
        .with_assets(vec![AssetDecl {
            name: "Coin".to_string(),
            kind: AssetKind::Coin,
        }])
        .with_storage(vec![
            StorageField {
                name: "balances".to_string(),
                ty: CoreType::Map {
                    key: Box::new(CoreType::Address { chain: None }),
                    value: Box::new(CoreType::Asset("Coin".to_string())),
                    max_entries: Some(2),
                },
            },
            StorageField {
                name: "flags".to_string(),
                ty: CoreType::Map {
                    key: Box::new(CoreType::Address { chain: None }),
                    value: Box::new(CoreType::Bool),
                    max_entries: Some(1),
                },
            },
        ])
        .with_handler(Handler {
            name: "set".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![],
            in_state: None,
            next_state: None,
            params: vec![
                Param {
                    name: "to".to_string(),
                    ty: CoreType::Address { chain: None },
                },
                Param {
                    name: "flag".to_string(),
                    ty: CoreType::Bool,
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
                    value: Operand::Param(2),
                },
                Stmt::PutStorage {
                    map: "flags".to_string(),
                    key: Operand::Param(0),
                    value: Operand::Param(1),
                },
            ],
            sends: vec![],
        });
    let compiled = compile_core_to_solidity(&contract).unwrap();
    assert!(compiled
        .source
        .contains("mapping(address => bool) _canvasPresent_s_balances;"));
    assert!(compiled
        .source
        .contains("uint256 private _canvasCount_s_balances;"));
    assert!(compiled.source.contains(
        "if (!_canvasPresent_s_balances[p0]) {\n            require(_canvasCount_s_balances < 2, \"map full\");"
    ));
    assert!(compiled
        .source
        .contains("require(_canvasCount_s_flags < 1, \"map full\");"));
    assert_solc_compiles("bounded maps", &compiled.source);
}

#[test]
fn asset_mint_requires_matching_role_and_declared_asset() {
    let mint_contract = |by: CallerSpec, asset: &str, cap: &str| {
        CoreContract::new("MintGate")
            .with_assets(vec![AssetDecl {
                name: "Coin".to_string(),
                kind: AssetKind::Coin,
            }])
            .with_roles(&["Minter"])
            .with_handler(Handler {
                name: "mint".to_string(),
                by,
                uses: vec![],
                in_state: None,
                next_state: None,
                params: vec![Param {
                    name: "amount".to_string(),
                    ty: CoreType::UInt { bits: 128 },
                }],
                body: vec![Stmt::Bind {
                    result: ValueId(0),
                    linear: false,
                    expr: ExprKind::AssetMint {
                        asset: asset.to_string(),
                        cap: cap.to_string(),
                        amount: Operand::Param(0),
                    },
                }],
                sends: vec![],
            })
    };
    let anyone = mint_contract(CallerSpec::Anyone, "Coin", "Minter");
    assert!(compile_core_to_solidity(&anyone)
        .unwrap_err()
        .to_string()
        .contains("only allowed in a handler guarded by `by role Minter`"));
    let wrong_cap = mint_contract(CallerSpec::Role("Minter".to_string()), "Coin", "Other");
    assert!(compile_core_to_solidity(&wrong_cap)
        .unwrap_err()
        .to_string()
        .contains("only allowed in a handler guarded by `by role Other`"));
    let missing_asset = mint_contract(CallerSpec::Role("Minter".to_string()), "Missing", "Minter");
    assert!(compile_core_to_solidity(&missing_asset)
        .unwrap_err()
        .to_string()
        .contains("undeclared asset `Missing`"));
    let valid = mint_contract(CallerSpec::Role("Minter".to_string()), "Coin", "Minter");
    let compiled = compile_core_to_solidity(&valid).unwrap();
    assert!(compiled
        .source
        .contains("onlyRole(keccak256(bytes(\"Minter\")))"));
    assert!(compiled.source.contains("uint128 v0 = p0;"));
}

#[test]
fn asset_burn_requires_matching_role_declared_asset_and_unit_bind() {
    let burn_contract = |by: CallerSpec, asset: &str, cap: &str| {
        CoreContract::new("BurnGate")
            .with_assets(vec![AssetDecl {
                name: "Coin".to_string(),
                kind: AssetKind::Coin,
            }])
            .with_roles(&["Burner"])
            .with_handler(Handler {
                name: "burn".to_string(),
                by,
                uses: vec![],
                in_state: None,
                next_state: None,
                params: vec![Param {
                    name: "amount".to_string(),
                    ty: CoreType::UInt { bits: 128 },
                }],
                body: vec![Stmt::Bind {
                    result: ValueId(0),
                    linear: false,
                    expr: ExprKind::AssetBurn {
                        asset: asset.to_string(),
                        cap: cap.to_string(),
                        value: Operand::Param(0),
                    },
                }],
                sends: vec![],
            })
    };
    let anyone = burn_contract(CallerSpec::Anyone, "Coin", "Burner");
    assert!(compile_core_to_solidity(&anyone)
        .unwrap_err()
        .to_string()
        .contains("only allowed in a handler guarded by `by role Burner`"));
    let wrong_cap = burn_contract(CallerSpec::Role("Burner".to_string()), "Coin", "Other");
    assert!(compile_core_to_solidity(&wrong_cap)
        .unwrap_err()
        .to_string()
        .contains("only allowed in a handler guarded by `by role Other`"));
    let missing_asset = burn_contract(CallerSpec::Role("Burner".to_string()), "Missing", "Burner");
    assert!(compile_core_to_solidity(&missing_asset)
        .unwrap_err()
        .to_string()
        .contains("undeclared asset `Missing`"));
    let valid = burn_contract(CallerSpec::Role("Burner".to_string()), "Coin", "Burner");
    let compiled = compile_core_to_solidity(&valid).unwrap();
    assert!(compiled
        .source
        .contains("onlyRole(keccak256(bytes(\"Burner\")))"));
    assert!(compiled.source.contains("uint8 v0 = uint8(0);"));
}

#[test]
fn payment_generates_payable_handlers_and_msg_value_conversion() {
    let paying = CoreContract::new("Vault").with_handler(Handler {
        name: "deposit".to_string(),
        by: CallerSpec::Anyone,
        uses: vec![],
        in_state: None,
        next_state: None,
        params: vec![],
        body: vec![Stmt::Bind {
            result: ValueId(0),
            linear: true,
            expr: ExprKind::Payment,
        }],
        sends: vec![],
    });
    let compiled = compile_core_to_solidity(&paying).unwrap();
    assert!(compiled
        .source
        .contains("function deposit() external payable {"));
    assert!(compiled.source.contains("uint128 v0 = _toU128(msg.value);"));

    let plain = CoreContract::new("Plain").with_handler(Handler {
        name: "ping".to_string(),
        by: CallerSpec::Anyone,
        uses: vec![],
        in_state: None,
        next_state: None,
        params: vec![],
        body: vec![],
        sends: vec![],
    });
    let compiled_plain = compile_core_to_solidity(&plain).unwrap();
    assert!(!compiled_plain.source.contains("payable"));
    assert!(!compiled_plain.source.contains("msg.value"));
}

#[test]
fn actor_guards_use_dedicated_access_control_roles() {
    let mut actor_handler = empty_handler("deposit");
    actor_handler.by = CallerSpec::Actor("buyer".to_string());
    let compiled =
        compile_core_to_solidity(&CoreContract::new("ActorGate").with_handler(actor_handler))
            .unwrap();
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

    let mut actor_handler = empty_handler("deposit");
    actor_handler.by = CallerSpec::Actor("buyer".to_string());
    let mut role_handler = empty_handler("mint");
    role_handler.by = CallerSpec::Role("canvas.actor:buyer".to_string());
    let colliding = CoreContract::new("Collision")
        .with_roles(&["canvas.actor:buyer"])
        .with_handler(actor_handler)
        .with_handler(role_handler);
    assert!(compile_core_to_solidity(&colliding)
        .unwrap_err()
        .to_string()
        .contains("rename the actor or the colliding role"));
}

#[test]
fn native_send_generates_helper_lock_and_write_modifiers() {
    let mut payout = empty_handler("payout");
    payout.params = vec![
        Param {
            name: "to".to_string(),
            ty: CoreType::Address { chain: None },
        },
        Param {
            name: "amount".to_string(),
            ty: CoreType::UInt { bits: 128 },
        },
    ];
    payout.uses = vec![
        Effect::Write("held".to_string()),
        Effect::Send("native".to_string()),
    ];
    payout.sends = vec![SendMessage {
        args: vec![],
        route: "native".to_string(),
        recipient: Operand::Param(0),
        value: Some(AssetTransfer {
            asset: "Native".to_string(),
            amount: Operand::Param(1),
        }),
    }];
    let mut query = empty_handler("query");
    query.uses = vec![Effect::Read("held".to_string())];
    let contract = CoreContract::new("SendEscrow")
        .with_assets(vec![AssetDecl {
            name: "Native".to_string(),
            kind: AssetKind::Coin,
        }])
        .with_storage(vec![StorageField {
            name: "held".to_string(),
            ty: CoreType::Map {
                key: Box::new(CoreType::Text),
                value: Box::new(CoreType::Asset("Native".to_string())),
                max_entries: None,
            },
        }])
        .with_handler(payout.clone())
        .with_handler(query);
    let compiled = compile_core_to_solidity(&contract).unwrap();
    assert!(compiled
        .source
        .contains("function payout(address p0, uint128 p1) external _canvasNonReentrant {"));
    assert!(compiled.source.contains("_canvasSendNative(p0, p1);"));
    assert!(compiled.source.contains("modifier _canvasNonReentrant()"));
    assert!(compiled
        .source
        .contains("function _canvasSendNative(address recipient, uint128 amount) internal"));
    assert!(compiled.source.contains("canvas.reentrancy.lock"));
    assert!(compiled.source.contains("function query() external {"));
    assert!(!compiled
        .source
        .contains("function query() external _canvasNonReentrant"));

    let plain = CoreContract::new("Plain").with_handler(empty_handler("ping"));
    let compiled_plain = compile_core_to_solidity(&plain).unwrap();
    assert!(!compiled_plain.source.contains("_canvasSendNative"));
    assert!(!compiled_plain.source.contains("_canvasNonReentrant"));

    let with_send = |send: SendMessage| {
        let mut bad = payout.clone();
        bad.sends = vec![send];
        CoreContract::new("BadSend")
            .with_assets(vec![AssetDecl {
                name: "Native".to_string(),
                kind: AssetKind::Coin,
            }])
            .with_handler(bad)
    };
    let route_call = with_send(SendMessage {
        args: vec![],
        route: "notify".to_string(),
        recipient: Operand::Param(0),
        value: None,
    });
    let compiled_route = compile_core_to_solidity(&route_call).unwrap();
    assert!(compiled_route
        .source
        .contains("function payout(address p0, uint128 p1) external _canvasNonReentrant {"));
    assert!(compiled_route
        .source
        .contains("_canvasCallRoute(p0, bytes4(keccak256(\"notify()\")));"));
    assert!(compiled_route
        .source
        .contains("function _canvasCallRoute(address recipient, bytes4 selector) internal"));
    assert!(!compiled_route.source.contains("_canvasSendNative"));
    let route_with_value = with_send(SendMessage {
        args: vec![],
        route: "notify".to_string(),
        recipient: Operand::Param(0),
        value: Some(AssetTransfer {
            asset: "Native".to_string(),
            amount: Operand::Param(1),
        }),
    });
    assert!(compile_core_to_solidity(&route_with_value)
        .unwrap_err()
        .to_string()
        .contains("only the `native` route supports value transfers"));
    let invalid_route = with_send(SendMessage {
        args: vec![],
        route: "not a selector".to_string(),
        recipient: Operand::Param(0),
        value: None,
    });
    assert!(compile_core_to_solidity(&invalid_route)
        .unwrap_err()
        .to_string()
        .contains("send route"));
    let text_route_recipient = with_send(SendMessage {
        args: vec![],
        route: "notify".to_string(),
        recipient: Operand::Lit(Literal::Text("0xrecipient".to_string())),
        value: None,
    });
    assert!(compile_core_to_solidity(&text_route_recipient)
        .unwrap_err()
        .to_string()
        .contains("route call recipient must be address-typed"));
    let valueless_native = with_send(SendMessage {
        args: vec![],
        route: "native".to_string(),
        recipient: Operand::Param(0),
        value: None,
    });
    assert!(compile_core_to_solidity(&valueless_native)
        .unwrap_err()
        .to_string()
        .contains("value-less native message"));
    let wrong_asset = with_send(SendMessage {
        args: vec![],
        route: "native".to_string(),
        recipient: Operand::Param(0),
        value: Some(AssetTransfer {
            asset: "Coin".to_string(),
            amount: Operand::Param(1),
        }),
    });
    assert!(compile_core_to_solidity(&wrong_asset)
        .unwrap_err()
        .to_string()
        .contains("only the `Native` asset"));
    let text_recipient = with_send(SendMessage {
        args: vec![],
        route: "native".to_string(),
        recipient: Operand::Lit(Literal::Text("0xrecipient".to_string())),
        value: Some(AssetTransfer {
            asset: "Native".to_string(),
            amount: Operand::Param(1),
        }),
    });
    assert!(compile_core_to_solidity(&text_recipient)
        .unwrap_err()
        .to_string()
        .contains("must be address-typed"));
    let undeclared_native = CoreContract::new("NoNative").with_handler(payout);
    assert!(compile_core_to_solidity(&undeclared_native)
        .unwrap_err()
        .to_string()
        .contains("must declare a `Native` asset"));
}

#[test]
fn evm_prototype_refuses_unsupported_coreir_with_reasons() {
    let scalar = CoreContract::new("ScalarStorage")
        .with_storage(vec![StorageField {
            name: "counter".to_string(),
            ty: CoreType::UInt { bits: 128 },
        }])
        .with_handler(empty_handler("main"));
    assert!(compile_core_to_solidity(&scalar)
        .unwrap_err()
        .to_string()
        .contains("not a Map"));

    let mut decimal_handler = empty_handler("main");
    decimal_handler.params = vec![Param {
        name: "amount".to_string(),
        ty: CoreType::Decimal { digits: 18 },
    }];
    let unsupported = CoreContract::new("Unsupported").with_handler(decimal_handler);
    assert!(compile_core_to_solidity(&unsupported)
        .unwrap_err()
        .to_string()
        .contains("Decimal<18>"));

    let mut state_handler = empty_handler("open");
    state_handler.in_state = Some("Open".to_string());
    let stateful = CoreContract::new("Stateful")
        .with_states(&["Closed"])
        .with_handler(state_handler);
    assert!(compile_core_to_solidity(&stateful)
        .unwrap_err()
        .to_string()
        .contains("undeclared state `Open`"));

    let signature = CoreContract::new("Signature").with_handler(Handler {
        name: "main".to_string(),
        by: CallerSpec::Anyone,
        uses: vec![],
        in_state: None,
        next_state: None,
        params: vec![],
        body: vec![Stmt::Bind {
            result: ValueId(0),
            linear: false,
            expr: ExprKind::VerifySignature {
                message: Operand::Lit(Literal::Text("message".to_string())),
                signature: Operand::Lit(Literal::Bytes(vec![0u8; 64])),
                public_key: Operand::Lit(Literal::Bytes(vec![0u8; 32])),
            },
        }],
        sends: vec![],
    });
    assert!(compile_core_to_solidity(&signature)
        .unwrap_err()
        .to_string()
        .contains("VerifySignature"));
}

#[test]
fn graph_compile_helper_validates_lowers_hashes_and_exposes_desktop_source() {
    let graph = load_fixture("simple_arithmetic.json");
    let lowered = lower_graph(&graph).unwrap();
    let result = compile_graph_to_solidity(&graph, &Config::default())
        .expect("simple_arithmetic must compile through the shared helper");
    assert_eq!(result.compiled.schema_version, EVM_BACKEND_SCHEMA);
    assert_eq!(result.compiled.contract_name, "CanvasSimple_Arithmetic");
    assert_eq!(
        result.graph_hash,
        canonical_graph_hash(&graph).expect("graph hash")
    );
    assert_eq!(
        result.core_ir_hash,
        result.core.core_ir_hash().expect("core hash")
    );
    assert_eq!(result.lowering_notes, lowered.notes);
    assert!(result.compiled.source.contains("function main()"));
    assert!(result.compiled.source.contains("pragma solidity ^0.8.30;"));

    let unsupported = load_fixture("dormancy_oracle.json");
    let error = compile_graph_to_solidity(&unsupported, &Config::default())
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("EVM Solidity back end"),
        "EVM backend refusal must pass through the helper: {error}"
    );

    let mut invalid = graph;
    invalid.nodes.retain(|node| node.node_type != "Start");
    let error = compile_graph_to_solidity(&invalid, &Config::default())
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("Graph validation failed"),
        "graph validation errors must be reported by the helper: {error}"
    );
}

#[test]
fn route_calls_with_typed_arguments_use_abi_encoded_selector() {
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
    let contract = canvas_contracts::ccl::parse_contract(CALLER_CCL).unwrap();
    let core = contract.to_core().unwrap();
    let compiled = compile_core_to_solidity(&core).unwrap();
    assert!(
        compiled.source.contains(
            "_canvasCallRouteWithArgs(p0, abi.encodeWithSelector(bytes4(keccak256(\"deliver(uint128,address,bool,string,bytes)\")), p1, p2, p3, p4, p5));"
        ),
        "{}",
        compiled.source
    );
    assert!(compiled.source.contains(
        "function _canvasCallRouteWithArgs(address recipient, bytes memory callData) internal"
    ));
    assert_solc_compiles("route call args", &compiled.source);

    // Native payments pay wallets and cannot carry handler arguments.
    let mut bad = core.clone();
    let handler = bad.handlers.iter_mut().find(|h| h.name == "relay").unwrap();
    handler.uses = vec![Effect::Send("native".to_string())];
    handler.sends[0].route = "native".to_string();
    handler.sends[0].value = Some(AssetTransfer {
        asset: "Native".to_string(),
        amount: Operand::Param(1),
    });
    let error = compile_core_to_solidity(&bad.with_assets(vec![AssetDecl {
        name: "Native".to_string(),
        kind: AssetKind::Coin,
    }]))
    .unwrap_err()
    .to_string();
    assert!(error.contains("native payment"), "{error}");
}
