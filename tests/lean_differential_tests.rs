//! Rust ↔ Lean differential tests for the CoreIR reference interpreters.
//!
//! Each scenario is serialized to JSON from Rust, executed on the Rust
//! interpreter (`reference` outcome) and on the Lean interpreter via
//! `lean/.lake/build/bin/core_cli` (or `lake build core_cli` when a Lean
//! toolchain is available). Both normalized JSON outcomes must be equal.
//!
//! If no Lean executable can be found or built, the tests print a skip line and
//! return; set `CANVAS_REQUIRE_LEAN=1` to make a missing Lean runner a failure.

use canvas_contracts::core::differential::{
    run_scenario, CallRequest, CallerJson, Scenario, ScenarioOutcome, SeedBalance, ViewJson,
};
use canvas_contracts::core::{
    AssetDecl, AssetKind, AssetTransfer, BinaryOp, CallerSpec, CompareOp, CoreContract, CoreType,
    Effect, ExprKind, Handler, Literal, Operand, Param, SendMessage, Stmt, StorageField, Value,
    ValueId,
};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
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

fn run_lean(cli: &Path, scenario_path: &Path) -> serde_json::Value {
    let output = Command::new(cli)
        .arg(scenario_path)
        .output()
        .unwrap_or_else(|e| panic!("failed to run {}: {}", cli.display(), e));
    assert!(
        output.status.success(),
        "core_cli failed on {}: {}",
        scenario_path.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("core_cli stdout must be valid JSON")
}

fn assert_matches_lean(name: &str, scenario: &Scenario) {
    let Some(cli) = lean_cli() else {
        if std::env::var("CANVAS_REQUIRE_LEAN").as_deref() == Ok("1") {
            panic!("CANVAS_REQUIRE_LEAN=1 but the Lean core_cli runner is not available");
        }
        eprintln!(
            "skipping Lean differential scenario '{name}': core_cli not built and lake unavailable"
        );
        return;
    };

    let rust_outcome = run_scenario(scenario).expect("Rust reference interpreter run");
    let dir = tempfile::tempdir().unwrap();
    let scenario_path = dir.path().join(format!("{name}.json"));
    std::fs::write(&scenario_path, serde_json::to_string(scenario).unwrap()).unwrap();

    let lean_json = run_lean(&cli, &scenario_path);
    let rust_json = serde_json::to_value(&rust_outcome).unwrap();
    assert_eq!(
        lean_json, rust_json,
        "Rust and Lean outcomes differ for scenario '{name}'"
    );
    eprintln!(
        "scenario '{name}': Rust and Lean agree on {} call(s), final state {:?}, {} storage map(s)",
        rust_outcome.results.len(),
        rust_outcome.state,
        rust_outcome.storage.len()
    );
}

// ---------------------------------------------------------------------------
// Scenario builders shared with src/core/interp.rs tests
// ---------------------------------------------------------------------------

fn addr_ty() -> CoreType {
    CoreType::Address { chain: None }
}

fn uint_ty() -> CoreType {
    CoreType::UInt { bits: 128 }
}

fn param(name: &str, ty: CoreType) -> Param {
    Param {
        name: name.to_string(),
        ty,
    }
}

fn caller(address: Option<&str>, roles: &[&str], actors: &[(&str, &str)]) -> CallerJson {
    CallerJson {
        address: address.map(str::to_string),
        roles: roles.iter().map(|role| role.to_string()).collect(),
        actors: actors
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect(),
        contract_id: None,
        block_height: None,
        block_timestamp: None,
        payment: None,
        verified_signatures: Vec::new(),
        views: Vec::new(),
    }
}

fn call(handler: &str, args: Vec<Value>, caller: CallerJson) -> CallRequest {
    CallRequest {
        handler: handler.to_string(),
        args,
        caller,
    }
}

fn bind(result: u32, linear: bool, expr: ExprKind) -> Stmt {
    Stmt::Bind {
        result: ValueId(result),
        linear,
        expr,
    }
}

fn var(id: u32) -> Operand {
    Operand::Var(ValueId(id))
}

fn param_op(index: u32) -> Operand {
    Operand::Param(index)
}

fn lit(value: Literal) -> Operand {
    Operand::Lit(value)
}

fn text(value: &str) -> Value {
    Value::Text(value.to_string())
}

fn balance_field() -> StorageField {
    StorageField {
        name: "balances".to_string(),
        ty: CoreType::Map {
            key: Box::new(addr_ty()),
            value: Box::new(CoreType::Asset("Coin".to_string())),
            max_entries: None,
        },
    }
}

fn token_contract() -> CoreContract {
    CoreContract::new("Token")
        .with_assets(vec![AssetDecl {
            name: "Coin".to_string(),
            kind: AssetKind::Coin,
        }])
        .with_roles(&["Minter"])
        .with_storage(vec![balance_field()])
        .with_handler(Handler {
            name: "transfer".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Write("balances".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("to", addr_ty()), param("amount", uint_ty())],
            body: vec![
                bind(0, false, ExprKind::CallerAddress),
                bind(
                    1,
                    true,
                    ExprKind::StorageTake {
                        map: "balances".to_string(),
                        key: var(0),
                        amount: param_op(1),
                    },
                ),
                Stmt::PutStorage {
                    map: "balances".to_string(),
                    key: param_op(0),
                    value: var(1),
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "mint".to_string(),
            by: CallerSpec::Role("Minter".to_string()),
            uses: vec![Effect::Write("balances".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("to", addr_ty()), param("amount", uint_ty())],
            body: vec![
                bind(
                    0,
                    true,
                    ExprKind::AssetMint {
                        asset: "Coin".to_string(),
                        cap: "Minter".to_string(),
                        amount: param_op(1),
                    },
                ),
                Stmt::PutStorage {
                    map: "balances".to_string(),
                    key: param_op(0),
                    value: var(0),
                },
            ],
            sends: vec![],
        })
}

fn token_scenario() -> Scenario {
    Scenario {
        contract: token_contract(),
        initial_balances: vec![],
        calls: vec![
            call(
                "mint",
                vec![text("alice"), Value::UInt(100)],
                caller(None, &["Minter"], &[]),
            ),
            call(
                "transfer",
                vec![text("bob"), Value::UInt(40)],
                caller(Some("alice"), &[], &[]),
            ),
            call(
                "transfer",
                vec![text("bob"), Value::UInt(1_000)],
                caller(Some("alice"), &[], &[]),
            ),
            call(
                "transfer",
                vec![text("bob"), Value::UInt(10)],
                caller(Some("alice"), &[], &[]),
            ),
            call(
                "mint",
                vec![text("mallory"), Value::UInt(5)],
                caller(Some("mallory"), &[], &[]),
            ),
            call("burn", vec![], caller(Some("alice"), &[], &[])),
        ],
    }
}

fn escrow_contract() -> CoreContract {
    CoreContract::new("Escrow")
        .with_assets(vec![AssetDecl {
            name: "Native".to_string(),
            kind: AssetKind::Coin,
        }])
        .with_roles(&["Arbiter"])
        .with_states(&["Open", "Released", "Refunded"])
        .with_storage(vec![StorageField {
            name: "held".to_string(),
            ty: CoreType::Map {
                key: Box::new(addr_ty()),
                value: Box::new(CoreType::Asset("Native".to_string())),
                max_entries: None,
            },
        }])
        .with_handler(Handler {
            name: "deposit".to_string(),
            by: CallerSpec::Actor("buyer".to_string()),
            uses: vec![Effect::Write("held".to_string())],
            in_state: Some("Open".to_string()),
            next_state: None,
            params: vec![param("amount", uint_ty())],
            body: vec![
                bind(0, true, ExprKind::Param { index: 0 }),
                Stmt::PutStorage {
                    map: "held".to_string(),
                    key: lit(Literal::Text("escrow".to_string())),
                    value: var(0),
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "release".to_string(),
            by: CallerSpec::Role("Arbiter".to_string()),
            uses: vec![
                Effect::Write("held".to_string()),
                Effect::Send("native".to_string()),
                Effect::Emit("Released".to_string()),
            ],
            in_state: Some("Open".to_string()),
            next_state: Some("Released".to_string()),
            params: vec![param("to", addr_ty()), param("amount", uint_ty())],
            body: vec![
                bind(
                    0,
                    true,
                    ExprKind::StorageTake {
                        map: "held".to_string(),
                        key: lit(Literal::Text("escrow".to_string())),
                        amount: param_op(1),
                    },
                ),
                Stmt::Emit {
                    event: "Released".to_string(),
                    data: vec![lit(Literal::Text("escrow".to_string()))],
                },
            ],
            sends: vec![SendMessage {
                args: vec![],
                route: "native".to_string(),
                recipient: param_op(0),
                value: Some(AssetTransfer {
                    asset: "Native".to_string(),
                    amount: var(0),
                }),
            }],
        })
}

fn escrow_scenario() -> Scenario {
    Scenario {
        contract: escrow_contract(),
        initial_balances: vec![],
        calls: vec![
            call(
                "deposit",
                vec![Value::UInt(50)],
                caller(Some("0xstranger"), &[], &[]),
            ),
            call(
                "deposit",
                vec![Value::UInt(50)],
                caller(Some("0xbuyer"), &[], &[("buyer", "0xbuyer")]),
            ),
            call(
                "release",
                vec![text("seller"), Value::UInt(20)],
                caller(Some("0xstranger"), &[], &[]),
            ),
            call(
                "release",
                vec![text("seller"), Value::UInt(20)],
                caller(None, &["Arbiter"], &[]),
            ),
            call(
                "release",
                vec![text("seller"), Value::UInt(30)],
                caller(None, &["Arbiter"], &[]),
            ),
            call(
                "release",
                vec![text("seller"), Value::UInt(50)],
                caller(None, &["Arbiter"], &[]),
            ),
        ],
    }
}

/// Token contract with two broken handlers exercising the linear-use rules:
/// `drop_coin` never consumes the taken coin; `reuse_coin` consumes it twice.
fn linear_rules_scenario() -> Scenario {
    let contract = CoreContract::new("LinearToken")
        .with_assets(vec![AssetDecl {
            name: "Coin".to_string(),
            kind: AssetKind::Coin,
        }])
        .with_storage(vec![balance_field()])
        .with_handler(Handler {
            name: "drop_coin".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Write("balances".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("to", addr_ty()), param("amount", uint_ty())],
            body: vec![
                bind(0, false, ExprKind::CallerAddress),
                bind(
                    1,
                    true,
                    ExprKind::StorageTake {
                        map: "balances".to_string(),
                        key: var(0),
                        amount: param_op(1),
                    },
                ),
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "reuse_coin".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Write("balances".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("to", addr_ty()), param("amount", uint_ty())],
            body: vec![
                bind(0, false, ExprKind::CallerAddress),
                bind(
                    1,
                    true,
                    ExprKind::StorageTake {
                        map: "balances".to_string(),
                        key: var(0),
                        amount: param_op(1),
                    },
                ),
                Stmt::PutStorage {
                    map: "balances".to_string(),
                    key: param_op(0),
                    value: var(1),
                },
                Stmt::PutStorage {
                    map: "balances".to_string(),
                    key: param_op(0),
                    value: var(1),
                },
            ],
            sends: vec![],
        });

    Scenario {
        contract,
        initial_balances: vec![SeedBalance {
            map: "balances".to_string(),
            key: text("alice"),
            amount: 10,
        }],
        calls: vec![
            call(
                "drop_coin",
                vec![text("bob"), Value::UInt(4)],
                caller(Some("alice"), &[], &[]),
            ),
            call(
                "reuse_coin",
                vec![text("bob"), Value::UInt(4)],
                caller(Some("alice"), &[], &[]),
            ),
            call(
                "drop_coin",
                vec![text("bob"), Value::UInt(0)],
                caller(Some("alice"), &[], &[]),
            ),
        ],
    }
}

/// Contract exercising run-time `Stmt::If` branches: branch-local binds and
/// effects, both outcomes, and a non-boolean condition abort.
fn conditional_scenario() -> Scenario {
    let contract = CoreContract::new("Conditional")
        .with_storage(vec![StorageField {
            name: "out".to_string(),
            ty: CoreType::Map {
                key: Box::new(CoreType::Text),
                value: Box::new(CoreType::Text),
                max_entries: None,
            },
        }])
        .with_handler(Handler {
            name: "choose".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![
                Effect::Write("out".to_string()),
                Effect::Emit("Chosen".to_string()),
            ],
            in_state: None,
            next_state: None,
            params: vec![param("flag", CoreType::Bool)],
            body: vec![Stmt::If {
                condition: param_op(0),
                then_body: vec![
                    bind(
                        0,
                        false,
                        ExprKind::Const {
                            value: Literal::Text("yes".to_string()),
                        },
                    ),
                    Stmt::Emit {
                        event: "Chosen".to_string(),
                        data: vec![var(0)],
                    },
                    Stmt::PutStorage {
                        map: "out".to_string(),
                        key: lit(Literal::Text("branch".to_string())),
                        value: var(0),
                    },
                ],
                else_body: vec![
                    bind(
                        1,
                        false,
                        ExprKind::Const {
                            value: Literal::Text("no".to_string()),
                        },
                    ),
                    Stmt::Emit {
                        event: "Chosen".to_string(),
                        data: vec![var(1)],
                    },
                    Stmt::PutStorage {
                        map: "out".to_string(),
                        key: lit(Literal::Text("branch".to_string())),
                        value: var(1),
                    },
                ],
            }],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "wrong_condition".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![],
            in_state: None,
            next_state: None,
            params: vec![param("amount", uint_ty())],
            body: vec![Stmt::If {
                condition: param_op(0),
                then_body: vec![],
                else_body: vec![],
            }],
            sends: vec![],
        });
    let anyone = || caller(None, &[], &[]);
    Scenario {
        contract,
        initial_balances: vec![],
        calls: vec![
            call("choose", vec![Value::Bool(true)], anyone()),
            call("choose", vec![Value::Bool(false)], anyone()),
            call("choose", vec![Value::Bool(true)], anyone()),
            call("wrong_condition", vec![Value::UInt(7)], anyone()),
        ],
    }
}

/// Contract exercising outgoing messages: value-less calls, native asset
/// transfers with literal/parameter/linear/arithmetic operands, `CallerAddress`
/// recipients and a send whose amount type mismatches (atomic abort).
fn messages_scenario() -> Scenario {
    let contract = CoreContract::new("Messages")
        .with_assets(vec![AssetDecl {
            name: "Native".to_string(),
            kind: AssetKind::Coin,
        }])
        .with_handler(Handler {
            name: "ping".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Send("ping".to_string())],
            in_state: None,
            next_state: None,
            params: vec![],
            body: vec![],
            sends: vec![SendMessage {
                args: vec![],
                route: "ping".to_string(),
                recipient: lit(Literal::Text("0xcontract".to_string())),
                value: None,
            }],
        })
        .with_handler(Handler {
            name: "pay".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Send("native".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("to", CoreType::Text), param("amount", uint_ty())],
            body: vec![],
            sends: vec![SendMessage {
                args: vec![],
                route: "native".to_string(),
                recipient: param_op(0),
                value: Some(AssetTransfer {
                    asset: "Native".to_string(),
                    amount: param_op(1),
                }),
            }],
        })
        .with_handler(Handler {
            name: "pay_sender".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Send("native".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("amount", uint_ty())],
            body: vec![
                bind(0, false, ExprKind::CallerAddress),
                bind(
                    1,
                    false,
                    ExprKind::CheckedBinOp {
                        op: BinaryOp::Add,
                        left: param_op(0),
                        right: lit(Literal::UInt(1)),
                    },
                ),
            ],
            sends: vec![SendMessage {
                args: vec![],
                route: "native".to_string(),
                recipient: var(0),
                value: Some(AssetTransfer {
                    asset: "Native".to_string(),
                    amount: var(1),
                }),
            }],
        })
        .with_handler(Handler {
            name: "bad_pay".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Send("native".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("amount", CoreType::Text)],
            body: vec![],
            sends: vec![SendMessage {
                args: vec![],
                route: "native".to_string(),
                recipient: lit(Literal::Text("0xrecipient".to_string())),
                value: Some(AssetTransfer {
                    asset: "Native".to_string(),
                    amount: param_op(0),
                }),
            }],
        });
    Scenario {
        contract,
        initial_balances: vec![],
        calls: vec![
            call("ping", vec![], caller(None, &[], &[])),
            call(
                "pay",
                vec![text("bob"), Value::UInt(25)],
                caller(None, &[], &[]),
            ),
            call(
                "pay_sender",
                vec![Value::UInt(4)],
                caller(Some("0xalice"), &[], &[]),
            ),
            call("bad_pay", vec![text("oops")], caller(None, &[], &[])),
        ],
    }
}

/// Contract exercising typed send arguments: values are evaluated after the
/// recipient/value and queued as the callee handler parameters.
fn send_args_scenario() -> Scenario {
    let contract = CoreContract::new("SendArgs").with_handler(Handler {
        name: "relay".to_string(),
        by: CallerSpec::Anyone,
        uses: vec![Effect::Send("deliver".to_string())],
        in_state: None,
        next_state: None,
        params: vec![
            param("target", CoreType::Text),
            param("amount", uint_ty()),
            param("flag", CoreType::Bool),
            param("label", CoreType::Text),
        ],
        body: vec![bind(
            0,
            false,
            ExprKind::CheckedBinOp {
                op: BinaryOp::Add,
                left: param_op(1),
                right: lit(Literal::UInt(1)),
            },
        )],
        sends: vec![SendMessage {
            route: "deliver".to_string(),
            recipient: param_op(0),
            value: None,
            args: vec![param_op(1), param_op(2), param_op(3), var(0)],
        }],
    });
    Scenario {
        contract,
        initial_balances: vec![],
        calls: vec![call(
            "relay",
            vec![
                text("0xtarget"),
                Value::UInt(41),
                Value::Bool(true),
                text("note"),
            ],
            caller(Some("0xcaller"), &[], &[]),
        )],
    }
}

/// Read-only `ContractView` calls answered by the host: a typed uint and
/// bool result, a result of the wrong type and a failed callee (both revert
/// `VIEW_FAILED`), and a view the host has no answer for (`missing_env`).
fn views_scenario() -> Scenario {
    let view = |returns: CoreType| ExprKind::ContractView {
        contract: param_op(0),
        method: "quote".to_string(),
        args: vec![param_op(1)],
        returns,
    };
    let contract = CoreContract::new("Views")
        .with_handler(Handler {
            name: "price".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![],
            in_state: None,
            next_state: None,
            params: vec![param("oracle", CoreType::Text), param("amount", uint_ty())],
            body: vec![
                bind(0, false, view(uint_ty())),
                bind(
                    1,
                    false,
                    ExprKind::CheckedBinOp {
                        op: BinaryOp::Add,
                        left: var(0),
                        right: lit(Literal::UInt(1)),
                    },
                ),
                Stmt::Emit {
                    event: "Price".to_string(),
                    data: vec![var(1)],
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "check".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![],
            in_state: None,
            next_state: None,
            params: vec![param("oracle", CoreType::Text), param("amount", uint_ty())],
            body: vec![
                bind(0, false, view(CoreType::Bool)),
                Stmt::Emit {
                    event: "Checked".to_string(),
                    data: vec![var(0)],
                },
            ],
            sends: vec![],
        });
    let answers = |caller: CallerJson| CallerJson {
        views: vec![
            ViewJson {
                contract: text("0xoracle"),
                method: "quote".to_string(),
                args: vec![Value::UInt(10)],
                result: Some(Value::UInt(99)),
            },
            ViewJson {
                contract: text("0xoracle"),
                method: "quote".to_string(),
                args: vec![Value::UInt(11)],
                result: Some(Value::Bool(true)),
            },
            ViewJson {
                contract: text("0xbroken"),
                method: "quote".to_string(),
                args: vec![Value::UInt(10)],
                result: None,
            },
        ],
        ..caller
    };
    let anyone = || answers(caller(Some("0xcaller"), &[], &[]));
    let args = |oracle: &str, amount: u128| vec![text(oracle), Value::UInt(amount)];
    Scenario {
        contract,
        initial_balances: vec![],
        calls: vec![
            call("price", args("0xoracle", 10), anyone()),
            call("check", args("0xoracle", 11), anyone()),
            call("check", args("0xoracle", 10), anyone()),
            call("price", args("0xbroken", 10), anyone()),
            call("price", args("0xoracle", 12), anyone()),
        ],
    }
}

#[test]
fn views_scenario_agrees_between_rust_and_lean() {
    let scenario = views_scenario();
    let outcome = run_scenario(&scenario).unwrap();
    let results = serde_json::to_value(&outcome.results).unwrap().to_string();
    assert!(results.contains("VIEW_FAILED"), "{results}");
    assert!(results.contains("contract_view"), "{results}");
    assert_matches_lean("views", &scenario);
}

/// Contract exercising runtime environment reads: `ContractId`, `BlockHeight`
/// and `Now` (with its `Effect::Now`), environment-dependent branching and
/// `missing_env` aborts.
fn environment_scenario() -> Scenario {
    let contract = CoreContract::new("Environment")
        .with_handler(Handler {
            name: "read_env".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Now, Effect::Emit("Env".to_string())],
            in_state: None,
            next_state: None,
            params: vec![],
            body: vec![
                bind(0, false, ExprKind::ContractId),
                bind(1, false, ExprKind::BlockHeight),
                bind(2, false, ExprKind::Now),
                Stmt::Emit {
                    event: "Env".to_string(),
                    data: vec![var(0), var(1), var(2)],
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "need_contract".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![],
            in_state: None,
            next_state: None,
            params: vec![],
            body: vec![bind(0, false, ExprKind::ContractId)],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "need_height".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![],
            in_state: None,
            next_state: None,
            params: vec![],
            body: vec![bind(0, false, ExprKind::BlockHeight)],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "need_now".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Now],
            in_state: None,
            next_state: None,
            params: vec![],
            body: vec![bind(0, false, ExprKind::Now)],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "after".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Now, Effect::Emit("After".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("deadline", uint_ty())],
            body: vec![
                bind(0, false, ExprKind::Now),
                bind(
                    1,
                    false,
                    ExprKind::Compare {
                        op: CompareOp::Lt,
                        left: param_op(0),
                        right: var(0),
                    },
                ),
                Stmt::Emit {
                    event: "After".to_string(),
                    data: vec![var(1)],
                },
            ],
            sends: vec![],
        });
    let env_caller = || {
        caller(None, &[], &[])
            .with_contract_id("0xcontract")
            .with_block_height(123)
            .with_block_timestamp(1_700_000_000)
    };
    Scenario {
        contract,
        initial_balances: vec![],
        calls: vec![
            call("read_env", vec![], env_caller()),
            call("need_contract", vec![], caller(None, &[], &[])),
            call("need_height", vec![], caller(None, &[], &[])),
            call("need_now", vec![], caller(None, &[], &[])),
            call(
                "after",
                vec![Value::UInt(100)],
                caller(None, &[], &[]).with_block_timestamp(1_700_000_000),
            ),
            call(
                "after",
                vec![Value::UInt(2_000_000_000)],
                caller(None, &[], &[]).with_block_timestamp(1_700_000_000),
            ),
        ],
    }
}

/// Contract exercising events and `Stmt::Revert`: emitting events with empty
/// and operand payloads, reverting after a storage write (atomic abort),
/// reverting inside an `If` branch and the non-reverting branch.
fn events_scenario() -> Scenario {
    let contract = CoreContract::new("Events")
        .with_storage(vec![StorageField {
            name: "items".to_string(),
            ty: CoreType::Map {
                key: Box::new(CoreType::Text),
                value: Box::new(uint_ty()),
                max_entries: None,
            },
        }])
        .with_handler(Handler {
            name: "emit_one".to_string(),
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
        })
        .with_handler(Handler {
            name: "emit_data".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Emit("Val".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("amount", uint_ty())],
            body: vec![
                bind(
                    0,
                    false,
                    ExprKind::CheckedBinOp {
                        op: BinaryOp::Add,
                        left: param_op(0),
                        right: lit(Literal::UInt(1)),
                    },
                ),
                Stmt::Emit {
                    event: "Val".to_string(),
                    data: vec![var(0)],
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "abort_after_write".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Write("items".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("amount", uint_ty())],
            body: vec![
                Stmt::PutStorage {
                    map: "items".to_string(),
                    key: lit(Literal::Text("x".to_string())),
                    value: param_op(0),
                },
                Stmt::Revert {
                    reason: "halted".to_string(),
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "abort_in_branch".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Emit("Mark".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("flag", CoreType::Bool)],
            body: vec![Stmt::If {
                condition: param_op(0),
                then_body: vec![Stmt::Revert {
                    reason: "branch stop".to_string(),
                }],
                else_body: vec![Stmt::Emit {
                    event: "Mark".to_string(),
                    data: vec![],
                }],
            }],
            sends: vec![],
        });
    let anyone = || caller(None, &[], &[]);
    Scenario {
        contract,
        initial_balances: vec![],
        calls: vec![
            call("emit_one", vec![], anyone()),
            call("emit_data", vec![Value::UInt(5)], anyone()),
            call("abort_after_write", vec![Value::UInt(9)], anyone()),
            call("abort_in_branch", vec![Value::Bool(true)], anyone()),
            call("abort_in_branch", vec![Value::Bool(false)], anyone()),
        ],
    }
}

/// Contract exercising `ExprKind::HashSha256`: text and bytes inputs, empty
/// and multi-block messages, and the non-hashable operand abort.
fn hash_scenario() -> Scenario {
    let hashed_handler = |name: &str, params: Vec<Param>, input: Operand| Handler {
        name: name.to_string(),
        by: CallerSpec::Anyone,
        uses: vec![Effect::Emit("Hashed".to_string())],
        in_state: None,
        next_state: None,
        params,
        body: vec![
            bind(0, false, ExprKind::HashSha256 { input }),
            Stmt::Emit {
                event: "Hashed".to_string(),
                data: vec![var(0)],
            },
        ],
        sends: vec![],
    };
    let contract = CoreContract::new("Hashing")
        .with_handler(hashed_handler(
            "hash_text",
            vec![],
            lit(Literal::Text("abc".to_string())),
        ))
        .with_handler(hashed_handler(
            "hash_empty",
            vec![],
            lit(Literal::Bytes(vec![])),
        ))
        .with_handler(hashed_handler(
            "hash_param",
            vec![param("raw", CoreType::Bytes)],
            param_op(0),
        ))
        .with_handler(hashed_handler(
            "hash_uint",
            vec![param("amount", uint_ty())],
            param_op(0),
        ));
    let anyone = || caller(None, &[], &[]);
    Scenario {
        contract,
        initial_balances: vec![],
        calls: vec![
            call("hash_text", vec![], anyone()),
            call("hash_empty", vec![], anyone()),
            call(
                "hash_param",
                vec![Value::Bytes(b"hello world".to_vec())],
                anyone(),
            ),
            call("hash_param", vec![Value::Bytes(vec![b'a'; 64])], anyone()),
            call("hash_uint", vec![Value::UInt(7)], anyone()),
        ],
    }
}

const SIGNATURE_MESSAGE: &str = "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa";
const SIGNATURE_HEX: &str = "f984d6ce0945988ef50ebe934dd27c2d51598383b74328cca0403c508ef5411a7f4d1ebb2830321ab2af159a6091bc956fbdb69d490194cb508ba243dd864503";
const PUBLIC_KEY_HEX: &str = "9a7d96547c998e805816a8843d88cb9d8ad7da58f1e56eeefd974306a5dab8b1";

/// Contract exercising `ExprKind::VerifySignature`: valid/tampered/malformed
/// Ed25519 inputs, text and bytes messages, and type mismatches. Rust verifies
/// Ed25519 directly; the callers carry the verified triples as the Lean host
/// oracle.
fn signature_scenario() -> Scenario {
    let flags_map = StorageField {
        name: "flags".to_string(),
        ty: CoreType::Map {
            key: Box::new(CoreType::Text),
            value: Box::new(CoreType::Bool),
            max_entries: None,
        },
    };
    let check = |name: &str,
                 params: Vec<Param>,
                 message: Operand,
                 signature: Operand,
                 public_key: Operand| {
        Handler {
            name: name.to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Write("flags".to_string())],
            in_state: None,
            next_state: None,
            params,
            body: vec![
                bind(
                    0,
                    false,
                    ExprKind::VerifySignature {
                        message,
                        signature,
                        public_key,
                    },
                ),
                Stmt::PutStorage {
                    map: "flags".to_string(),
                    key: lit(Literal::Text("ok".to_string())),
                    value: var(0),
                },
            ],
            sends: vec![],
        }
    };
    let contract = CoreContract::new("Signature")
        .with_storage(vec![flags_map])
        .with_handler(check(
            "check",
            vec![
                param("message", CoreType::Bytes),
                param("signature", CoreType::Bytes),
                param("public_key", CoreType::Bytes),
            ],
            param_op(0),
            param_op(1),
            param_op(2),
        ))
        .with_handler(check(
            "check_text",
            vec![],
            lit(Literal::Text(SIGNATURE_MESSAGE.to_string())),
            lit(Literal::Bytes(hex::decode(SIGNATURE_HEX).unwrap())),
            lit(Literal::Bytes(hex::decode(PUBLIC_KEY_HEX).unwrap())),
        ))
        .with_handler(check(
            "bad_message",
            vec![param("message", uint_ty())],
            param_op(0),
            lit(Literal::Bytes(hex::decode(SIGNATURE_HEX).unwrap())),
            lit(Literal::Bytes(hex::decode(PUBLIC_KEY_HEX).unwrap())),
        ))
        .with_handler(check(
            "bad_signature",
            vec![
                param("message", CoreType::Bytes),
                param("signature", CoreType::Text),
                param("public_key", CoreType::Bytes),
            ],
            param_op(0),
            param_op(1),
            param_op(2),
        ));
    let signature = hex::decode(SIGNATURE_HEX).unwrap();
    let public_key = hex::decode(PUBLIC_KEY_HEX).unwrap();
    let oracle = caller(None, &[], &[]).with_verified_signature(
        SIGNATURE_MESSAGE.as_bytes(),
        &signature,
        &public_key,
    );
    let mut tampered = signature.clone();
    tampered[0] ^= 0xff;
    Scenario {
        contract,
        initial_balances: vec![],
        calls: vec![
            call(
                "check",
                vec![
                    Value::Bytes(SIGNATURE_MESSAGE.as_bytes().to_vec()),
                    Value::Bytes(signature.clone()),
                    Value::Bytes(public_key.clone()),
                ],
                oracle.clone(),
            ),
            call(
                "check",
                vec![
                    Value::Bytes(SIGNATURE_MESSAGE.as_bytes().to_vec()),
                    Value::Bytes(tampered),
                    Value::Bytes(public_key.clone()),
                ],
                oracle.clone(),
            ),
            call("check_text", vec![], oracle.clone()),
            call(
                "check",
                vec![
                    Value::Bytes(SIGNATURE_MESSAGE.as_bytes().to_vec()),
                    Value::Bytes(vec![1, 2, 3]),
                    Value::Bytes(public_key.clone()),
                ],
                oracle.clone(),
            ),
            call("bad_message", vec![Value::UInt(5)], oracle.clone()),
            call(
                "bad_signature",
                vec![
                    Value::Bytes(SIGNATURE_MESSAGE.as_bytes().to_vec()),
                    Value::Text("not-bytes".to_string()),
                    Value::Bytes(public_key),
                ],
                oracle,
            ),
        ],
    }
}

/// Contract exercising eager boolean connectives `And`/`Or`/`Not`: full truth
/// tables, left/right non-boolean aborts and eager evaluation of the right
/// operand even when the left side already decides the result.
fn logic_scenario() -> Scenario {
    let contract = CoreContract::new("Logic")
        .with_handler(Handler {
            name: "ops".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Emit("Ops".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("a", CoreType::Bool), param("b", CoreType::Bool)],
            body: vec![
                bind(
                    0,
                    false,
                    ExprKind::And {
                        left: param_op(0),
                        right: param_op(1),
                    },
                ),
                bind(
                    1,
                    false,
                    ExprKind::Or {
                        left: param_op(0),
                        right: param_op(1),
                    },
                ),
                bind(
                    2,
                    false,
                    ExprKind::Not {
                        operand: param_op(0),
                    },
                ),
                bind(3, false, ExprKind::Not { operand: var(0) }),
                Stmt::Emit {
                    event: "Ops".to_string(),
                    data: vec![var(0), var(1), var(2), var(3)],
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "bad_and".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Emit("Bad".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("flag", CoreType::Bool), param("amount", uint_ty())],
            body: vec![
                bind(
                    0,
                    false,
                    ExprKind::And {
                        left: param_op(0),
                        right: param_op(1),
                    },
                ),
                Stmt::Emit {
                    event: "Bad".to_string(),
                    data: vec![var(0)],
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "bad_or".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Emit("Bad".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("amount", uint_ty()), param("flag", CoreType::Bool)],
            body: vec![
                bind(
                    0,
                    false,
                    ExprKind::Or {
                        left: param_op(0),
                        right: param_op(1),
                    },
                ),
                Stmt::Emit {
                    event: "Bad".to_string(),
                    data: vec![var(0)],
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "bad_not".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Emit("Bad".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("amount", uint_ty())],
            body: vec![
                bind(
                    0,
                    false,
                    ExprKind::Not {
                        operand: param_op(0),
                    },
                ),
                Stmt::Emit {
                    event: "Bad".to_string(),
                    data: vec![var(0)],
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "eager_or".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Emit("Eager".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("amount", uint_ty())],
            body: vec![
                bind(
                    0,
                    false,
                    ExprKind::Or {
                        left: lit(Literal::Bool(true)),
                        right: param_op(0),
                    },
                ),
                Stmt::Emit {
                    event: "Eager".to_string(),
                    data: vec![var(0)],
                },
            ],
            sends: vec![],
        });
    let anyone = || caller(None, &[], &[]);
    Scenario {
        contract,
        initial_balances: vec![],
        calls: vec![
            call("ops", vec![Value::Bool(true), Value::Bool(true)], anyone()),
            call("ops", vec![Value::Bool(true), Value::Bool(false)], anyone()),
            call("ops", vec![Value::Bool(false), Value::Bool(true)], anyone()),
            call(
                "ops",
                vec![Value::Bool(false), Value::Bool(false)],
                anyone(),
            ),
            call("bad_and", vec![Value::Bool(true), Value::UInt(5)], anyone()),
            call("bad_or", vec![Value::UInt(5), Value::Bool(true)], anyone()),
            call("bad_not", vec![Value::UInt(5)], anyone()),
            call("eager_or", vec![Value::UInt(5)], anyone()),
        ],
    }
}

/// Contract with typed scalar storage maps (`Map<text, text>` and
/// `Map<text, bool>`): overwrite/read/default semantics and type-mismatch
/// aborts must agree between Rust and Lean.
fn typed_storage_scenario() -> Scenario {
    let map_field = |name: &str, value: CoreType| StorageField {
        name: name.to_string(),
        ty: CoreType::Map {
            key: Box::new(CoreType::Text),
            value: Box::new(value),
            max_entries: None,
        },
    };
    let contract = CoreContract::new("TypedStorage")
        .with_storage(vec![
            map_field("labels", CoreType::Text),
            map_field("flags", CoreType::Bool),
        ])
        .with_handler(Handler {
            name: "set_label".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Write("labels".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("key", CoreType::Text), param("value", CoreType::Text)],
            body: vec![Stmt::PutStorage {
                map: "labels".to_string(),
                key: param_op(0),
                value: param_op(1),
            }],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "get_label".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![
                Effect::Read("labels".to_string()),
                Effect::Emit("LabelRead".to_string()),
            ],
            in_state: None,
            next_state: None,
            params: vec![param("key", CoreType::Text)],
            body: vec![
                bind(
                    0,
                    false,
                    ExprKind::StorageGet {
                        map: "labels".to_string(),
                        key: param_op(0),
                    },
                ),
                Stmt::Emit {
                    event: "LabelRead".to_string(),
                    data: vec![var(0)],
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "set_flag".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Write("flags".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("key", CoreType::Text), param("value", CoreType::Bool)],
            body: vec![Stmt::PutStorage {
                map: "flags".to_string(),
                key: param_op(0),
                value: param_op(1),
            }],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "get_flag".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![
                Effect::Read("flags".to_string()),
                Effect::Emit("FlagRead".to_string()),
            ],
            in_state: None,
            next_state: None,
            params: vec![param("key", CoreType::Text)],
            body: vec![
                bind(
                    0,
                    false,
                    ExprKind::StorageGet {
                        map: "flags".to_string(),
                        key: param_op(0),
                    },
                ),
                Stmt::Emit {
                    event: "FlagRead".to_string(),
                    data: vec![var(0)],
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "put_wrong_label".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Write("labels".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("key", CoreType::Text), param("amount", uint_ty())],
            body: vec![Stmt::PutStorage {
                map: "labels".to_string(),
                key: param_op(0),
                value: param_op(1),
            }],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "take_label".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Read("labels".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("key", CoreType::Text), param("amount", uint_ty())],
            body: vec![bind(
                0,
                true,
                ExprKind::StorageTake {
                    map: "labels".to_string(),
                    key: param_op(0),
                    amount: param_op(1),
                },
            )],
            sends: vec![],
        });

    let anyone = || caller(None, &[], &[]);
    Scenario {
        contract,
        initial_balances: vec![],
        calls: vec![
            call("get_label", vec![text("missing")], anyone()),
            call("get_flag", vec![text("missing")], anyone()),
            call("set_label", vec![text("a"), text("hello")], anyone()),
            call("set_label", vec![text("a"), text("world")], anyone()),
            call("get_label", vec![text("a")], anyone()),
            call("set_flag", vec![text("ready"), Value::Bool(true)], anyone()),
            call(
                "set_flag",
                vec![text("ready"), Value::Bool(false)],
                anyone(),
            ),
            call("get_flag", vec![text("ready")], anyone()),
            call("put_wrong_label", vec![text("a"), Value::UInt(7)], anyone()),
            call("get_label", vec![text("a")], anyone()),
            call("take_label", vec![text("a"), Value::UInt(1)], anyone()),
            call("get_flag", vec![text("ready")], anyone()),
        ],
    }
}

/// Contract exercising every CoreType variant, every expression form and all
/// abort reasons in one scenario.
fn toolbox_contract() -> CoreContract {
    let coin_asset = || CoreType::Asset("Coin".to_string());
    let map_field =
        |name: &str, key: CoreType, value: CoreType, max_entries: Option<u32>| StorageField {
            name: name.to_string(),
            ty: CoreType::Map {
                key: Box::new(key),
                value: Box::new(value),
                max_entries,
            },
        };
    let storage = vec![
        map_field("data", CoreType::Bytes, coin_asset(), None),
        map_field(
            "counters",
            CoreType::Text,
            CoreType::UInt { bits: 128 },
            Some(16),
        ),
        map_field("flags", CoreType::Bool, CoreType::UInt { bits: 8 }, None),
        map_field(
            "int_keys",
            CoreType::Int { bits: 128 },
            CoreType::UInt { bits: 128 },
            None,
        ),
        StorageField {
            name: "misc".to_string(),
            ty: CoreType::Option(Box::new(CoreType::Vault(Box::new(CoreType::Asset(
                "Native".to_string(),
            ))))),
        },
    ];

    let simple_write_handler =
        |name: &str, by: CallerSpec, cap: &str, asset: &str, key_byte: u8| Handler {
            name: name.to_string(),
            by,
            uses: vec![Effect::Write("data".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("amount", uint_ty())],
            body: vec![
                bind(
                    0,
                    true,
                    ExprKind::AssetMint {
                        asset: asset.to_string(),
                        cap: cap.to_string(),
                        amount: param_op(0),
                    },
                ),
                Stmt::PutStorage {
                    map: "data".to_string(),
                    key: lit(Literal::Bytes(vec![key_byte])),
                    value: var(0),
                },
            ],
            sends: vec![],
        };

    let types_params = vec![
        param("unit", CoreType::Unit),
        param("bool", CoreType::Bool),
        param("uint", CoreType::UInt { bits: 8 }),
        param("int", CoreType::Int { bits: 64 }),
        param("decimal", CoreType::Decimal { digits: 2 }),
        param("bytes", CoreType::Bytes),
        param("text", CoreType::Text),
        param("addr_none", CoreType::Address { chain: None }),
        param(
            "addr_base",
            CoreType::Address {
                chain: Some("base".to_string()),
            },
        ),
        param("asset", CoreType::Asset("Coin".to_string())),
        param(
            "vault",
            CoreType::Vault(Box::new(CoreType::Asset("Native".to_string()))),
        ),
        param("cap", CoreType::Cap("Admin".to_string())),
        param(
            "map",
            CoreType::Map {
                key: Box::new(CoreType::Bytes),
                value: Box::new(CoreType::UInt { bits: 128 }),
                max_entries: Some(4),
            },
        ),
        param(
            "vec",
            CoreType::BoundedVec {
                element: Box::new(CoreType::UInt { bits: 8 }),
                max_len: 32,
            },
        ),
        param("option", CoreType::Option(Box::new(CoreType::Text))),
        param(
            "result",
            CoreType::Result(Box::new(CoreType::Bool), Box::new(CoreType::Text)),
        ),
    ];

    let mut contract = CoreContract::new("Toolbox")
        .with_assets(vec![
            AssetDecl {
                name: "Coin".to_string(),
                kind: AssetKind::Coin,
            },
            AssetDecl {
                name: "Native".to_string(),
                kind: AssetKind::Vault,
            },
        ])
        .with_roles(&["Admin"])
        .with_states(&["Ready", "Done"])
        .with_storage(storage);
    contract.initial_state = Some("Ready".to_string());

    contract
        .with_handler(Handler {
            name: "put_data".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Write("data".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("key", CoreType::Bytes), param("amount", uint_ty())],
            body: vec![Stmt::PutStorage {
                map: "data".to_string(),
                key: param_op(0),
                value: param_op(1),
            }],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "put_flag".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Write("flags".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("flag", CoreType::Bool)],
            body: vec![
                bind(
                    0,
                    false,
                    ExprKind::Const {
                        value: Literal::UInt(1),
                    },
                ),
                Stmt::PutStorage {
                    map: "flags".to_string(),
                    key: param_op(0),
                    value: var(0),
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "put_int".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Write("int_keys".to_string())],
            in_state: None,
            next_state: None,
            params: vec![
                param("key", CoreType::Int { bits: 128 }),
                param("amount", uint_ty()),
            ],
            body: vec![Stmt::PutStorage {
                map: "int_keys".to_string(),
                key: param_op(0),
                value: param_op(1),
            }],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "sum".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![
                Effect::Read("counters".to_string()),
                Effect::Write("counters".to_string()),
                Effect::Emit("Sum".to_string()),
                Effect::Now,
            ],
            in_state: None,
            next_state: None,
            params: vec![param("a", uint_ty()), param("b", uint_ty())],
            body: vec![
                bind(
                    0,
                    false,
                    ExprKind::CheckedBinOp {
                        op: BinaryOp::Add,
                        left: param_op(0),
                        right: param_op(1),
                    },
                ),
                bind(
                    1,
                    false,
                    ExprKind::Compare {
                        op: CompareOp::Lt,
                        left: var(0),
                        right: param_op(1),
                    },
                ),
                bind(2, false, ExprKind::Not { operand: var(1) }),
                Stmt::Emit {
                    event: "Sum".to_string(),
                    data: vec![var(0), var(1), var(2)],
                },
                Stmt::PutStorage {
                    map: "counters".to_string(),
                    key: lit(Literal::Text("calls".to_string())),
                    value: var(0),
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "sub".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Emit("Sub".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("a", uint_ty()), param("b", uint_ty())],
            body: vec![
                bind(
                    0,
                    false,
                    ExprKind::CheckedBinOp {
                        op: BinaryOp::Sub,
                        left: param_op(0),
                        right: param_op(1),
                    },
                ),
                Stmt::Emit {
                    event: "Sub".to_string(),
                    data: vec![var(0)],
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "div".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Emit("Div".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("a", uint_ty()), param("b", uint_ty())],
            body: vec![
                bind(
                    0,
                    false,
                    ExprKind::CheckedBinOp {
                        op: BinaryOp::Div,
                        left: param_op(0),
                        right: param_op(1),
                    },
                ),
                bind(
                    1,
                    false,
                    ExprKind::CheckedBinOp {
                        op: BinaryOp::Rem,
                        left: param_op(0),
                        right: param_op(1),
                    },
                ),
                Stmt::Emit {
                    event: "Div".to_string(),
                    data: vec![var(0), var(1)],
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "int_div".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Emit("IntDiv".to_string())],
            in_state: None,
            next_state: None,
            params: vec![
                param("a", CoreType::Int { bits: 128 }),
                param("b", CoreType::Int { bits: 128 }),
            ],
            body: vec![
                bind(
                    0,
                    false,
                    ExprKind::CheckedBinOp {
                        op: BinaryOp::Div,
                        left: param_op(0),
                        right: param_op(1),
                    },
                ),
                Stmt::Emit {
                    event: "IntDiv".to_string(),
                    data: vec![var(0)],
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "int_rem".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Emit("IntRem".to_string())],
            in_state: None,
            next_state: None,
            params: vec![
                param("a", CoreType::Int { bits: 128 }),
                param("b", CoreType::Int { bits: 128 }),
            ],
            body: vec![
                bind(
                    0,
                    false,
                    ExprKind::CheckedBinOp {
                        op: BinaryOp::Rem,
                        left: param_op(0),
                        right: param_op(1),
                    },
                ),
                Stmt::Emit {
                    event: "IntRem".to_string(),
                    data: vec![var(0)],
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "pay".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Write("counters".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("key", CoreType::Text)],
            body: vec![
                bind(0, true, ExprKind::Payment),
                Stmt::PutStorage {
                    map: "counters".to_string(),
                    key: param_op(0),
                    value: var(0),
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "merge".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Write("data".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("a", uint_ty()), param("b", uint_ty())],
            body: vec![
                bind(
                    0,
                    true,
                    ExprKind::AssetMerge {
                        asset: "Coin".to_string(),
                        left: param_op(0),
                        right: param_op(1),
                    },
                ),
                Stmt::PutStorage {
                    map: "data".to_string(),
                    key: lit(Literal::Bytes(vec![9])),
                    value: var(0),
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "burn".to_string(),
            by: CallerSpec::Role("Admin".to_string()),
            uses: vec![],
            in_state: None,
            next_state: None,
            params: vec![],
            body: vec![
                bind(
                    0,
                    true,
                    ExprKind::Const {
                        value: Literal::UInt(3),
                    },
                ),
                bind(
                    1,
                    false,
                    ExprKind::AssetBurn {
                        asset: "Coin".to_string(),
                        cap: "Admin".to_string(),
                        value: var(0),
                    },
                ),
            ],
            sends: vec![],
        })
        .with_handler(simple_write_handler(
            "mint",
            CallerSpec::Role("Admin".to_string()),
            "Admin",
            "Coin",
            7,
        ))
        .with_handler(simple_write_handler(
            "mint_bad",
            CallerSpec::Role("Admin".to_string()),
            "Admin",
            "Gold",
            7,
        ))
        .with_handler(simple_write_handler(
            "bad_cap",
            CallerSpec::Anyone,
            "Admin",
            "Coin",
            7,
        ))
        .with_handler(Handler {
            name: "read_counters".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![
                Effect::Read("counters".to_string()),
                Effect::Emit("Counters".to_string()),
            ],
            in_state: None,
            next_state: None,
            params: vec![param("key", CoreType::Text)],
            body: vec![
                bind(
                    0,
                    false,
                    ExprKind::StorageGet {
                        map: "counters".to_string(),
                        key: param_op(0),
                    },
                ),
                Stmt::Emit {
                    event: "Counters".to_string(),
                    data: vec![var(0)],
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "bad_map".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![],
            in_state: None,
            next_state: None,
            params: vec![],
            body: vec![bind(
                0,
                false,
                ExprKind::StorageGet {
                    map: "missing".to_string(),
                    key: lit(Literal::Text("x".to_string())),
                },
            )],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "unit_key".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![],
            in_state: None,
            next_state: None,
            params: vec![],
            body: vec![bind(
                0,
                false,
                ExprKind::StorageGet {
                    map: "counters".to_string(),
                    key: lit(Literal::Unit),
                },
            )],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "missing".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![],
            in_state: None,
            next_state: None,
            params: vec![param("a", uint_ty())],
            body: vec![bind(
                0,
                false,
                ExprKind::CheckedBinOp {
                    op: BinaryOp::Add,
                    left: var(9),
                    right: param_op(0),
                },
            )],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "dup".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![],
            in_state: None,
            next_state: None,
            params: vec![],
            body: vec![
                bind(
                    0,
                    false,
                    ExprKind::Const {
                        value: Literal::UInt(1),
                    },
                ),
                bind(
                    0,
                    false,
                    ExprKind::Const {
                        value: Literal::UInt(2),
                    },
                ),
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "arity".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![],
            in_state: None,
            next_state: None,
            params: vec![param("a", uint_ty()), param("b", uint_ty())],
            body: vec![],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "finish".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Write("counters".to_string())],
            in_state: Some("Ready".to_string()),
            next_state: Some("Done".to_string()),
            params: vec![],
            body: vec![Stmt::SetState {
                state: "Done".to_string(),
            }],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "types".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![],
            in_state: None,
            next_state: None,
            params: types_params,
            body: vec![],
            sends: vec![],
        })
}

fn toolbox_scenario() -> Scenario {
    let nobody = caller(None, &[], &[]);
    let admin = caller(Some("0xadmin"), &["Admin"], &[]);
    let no_args = || vec![];
    let two = |a: Value, b: Value| vec![a, b];
    let int = Value::Int;

    Scenario {
        contract: toolbox_contract(),
        initial_balances: vec![SeedBalance {
            map: "data".to_string(),
            key: Value::Bytes(vec![0xee]),
            amount: 1,
        }],
        calls: vec![
            call(
                "put_data",
                two(Value::Bytes(vec![1, 2]), Value::UInt(5)),
                nobody.clone(),
            ),
            call(
                "put_data",
                two(Value::Bytes(vec![1, 2]), Value::UInt(7)),
                nobody.clone(),
            ),
            call("put_flag", vec![Value::Bool(true)], nobody.clone()),
            call("put_int", two(int(-2), Value::UInt(9)), nobody.clone()),
            call("sum", two(Value::UInt(3), Value::UInt(4)), nobody.clone()),
            call("sum", two(Value::UInt(5), Value::UInt(6)), nobody.clone()),
            call(
                "sum",
                two(Value::UInt(u128::MAX), Value::UInt(1)),
                nobody.clone(),
            ),
            call("sub", two(Value::UInt(3), Value::UInt(4)), nobody.clone()),
            call("sub", two(Value::UInt(9), Value::UInt(4)), nobody.clone()),
            call("div", two(Value::UInt(10), Value::UInt(3)), nobody.clone()),
            call("div", two(Value::UInt(1), Value::UInt(0)), nobody.clone()),
            call("int_div", two(int(-7), int(2)), nobody.clone()),
            call("int_div", two(int(i128::MIN), int(-1)), nobody.clone()),
            call("int_div", two(int(5), int(0)), nobody.clone()),
            call("merge", two(Value::UInt(2), Value::UInt(3)), nobody.clone()),
            call(
                "merge",
                two(Value::UInt(u128::MAX), Value::UInt(1)),
                nobody.clone(),
            ),
            call("mint", vec![Value::UInt(5)], admin.clone()),
            call("mint", vec![Value::UInt(5)], nobody.clone()),
            call("mint_bad", vec![Value::UInt(5)], admin.clone()),
            call("bad_cap", vec![Value::UInt(5)], nobody.clone()),
            call("read_counters", vec![text("calls")], nobody.clone()),
            call("bad_map", no_args(), nobody.clone()),
            call("unit_key", no_args(), nobody.clone()),
            call("missing", vec![Value::UInt(1)], nobody.clone()),
            call("dup", no_args(), nobody.clone()),
            call("arity", vec![Value::UInt(1)], nobody.clone()),
            call(
                "arity",
                vec![Value::UInt(1), Value::UInt(2), Value::UInt(3)],
                nobody.clone(),
            ),
            call("finish", no_args(), nobody.clone()),
            call("finish", no_args(), nobody.clone()),
            call(
                "types",
                vec![
                    Value::Unit,
                    Value::Bool(true),
                    Value::UInt(1),
                    int(-2),
                    Value::UInt(2),
                    Value::Bytes(vec![1]),
                    text("text"),
                    text("addr"),
                    text("base"),
                    Value::UInt(1),
                    Value::UInt(2),
                    Value::UInt(3),
                    Value::UInt(4),
                    Value::UInt(5),
                    text("opt"),
                    Value::Bool(true),
                ],
                nobody.clone(),
            ),
            call("nope", no_args(), nobody.clone()),
            call("int_rem", two(int(-7), int(2)), nobody.clone()),
            call("int_rem", two(int(i128::MIN), int(-1)), nobody.clone()),
            call("int_rem", two(int(5), int(0)), nobody.clone()),
            call(
                "pay",
                vec![text("paid")],
                CallerJson::default().with_payment(25),
            ),
            call("pay", vec![text("missing")], CallerJson::default()),
            call("burn", no_args(), admin.clone()),
            call("burn", no_args(), nobody.clone()),
        ],
    }
}

/// Bounded storage maps (`Map<text, u128, 2>` and `Map<text, text, 1>`):
/// inserts up to capacity, `map_full` aborts on new keys, existing-key updates
/// still work, and `take` removing a key frees capacity.
fn bounded_maps_scenario() -> Scenario {
    let map_field = |name: &str, value: CoreType, max_entries: Option<u32>| StorageField {
        name: name.to_string(),
        ty: CoreType::Map {
            key: Box::new(CoreType::Text),
            value: Box::new(value),
            max_entries,
        },
    };
    let contract = CoreContract::new("BoundedMaps")
        .with_storage(vec![
            map_field("amounts", uint_ty(), Some(2)),
            map_field("labels", CoreType::Text, Some(1)),
        ])
        .with_handler(Handler {
            name: "put_amount".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Write("amounts".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("key", CoreType::Text), param("amount", uint_ty())],
            body: vec![Stmt::PutStorage {
                map: "amounts".to_string(),
                key: param_op(0),
                value: param_op(1),
            }],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "take_amount".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![
                Effect::Read("amounts".to_string()),
                Effect::Emit("Taken".to_string()),
            ],
            in_state: None,
            next_state: None,
            params: vec![param("key", CoreType::Text), param("amount", uint_ty())],
            body: vec![
                bind(
                    0,
                    true,
                    ExprKind::StorageTake {
                        map: "amounts".to_string(),
                        key: param_op(0),
                        amount: param_op(1),
                    },
                ),
                Stmt::Emit {
                    event: "Taken".to_string(),
                    data: vec![var(0)],
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "put_label".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Write("labels".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("key", CoreType::Text), param("value", CoreType::Text)],
            body: vec![Stmt::PutStorage {
                map: "labels".to_string(),
                key: param_op(0),
                value: param_op(1),
            }],
            sends: vec![],
        });
    let anyone = || caller(None, &[], &[]);
    Scenario {
        contract,
        initial_balances: vec![],
        calls: vec![
            call("put_amount", vec![text("a"), Value::UInt(1)], anyone()),
            call("put_amount", vec![text("b"), Value::UInt(2)], anyone()),
            call("put_amount", vec![text("c"), Value::UInt(3)], anyone()),
            call("put_amount", vec![text("a"), Value::UInt(4)], anyone()),
            call("take_amount", vec![text("a"), Value::UInt(5)], anyone()),
            call("put_amount", vec![text("c"), Value::UInt(6)], anyone()),
            call("put_label", vec![text("x"), text("one")], anyone()),
            call("put_label", vec![text("y"), text("two")], anyone()),
            call("put_label", vec![text("x"), text("updated")], anyone()),
        ],
    }
}

#[test]
fn bounded_maps_scenario_agrees_between_rust_and_lean() {
    let scenario = bounded_maps_scenario();
    let outcome = run_scenario(&scenario).unwrap();
    assert!(outcome.results[0].ok);
    assert_eq!(abort_kind(&outcome, 2).as_deref(), Some("map_full"));
    assert!(outcome.results[3].ok);
    assert!(outcome.results[4].ok);
    assert!(outcome.results[5].ok);
    assert!(outcome.results[6].ok);
    assert_eq!(abort_kind(&outcome, 7).as_deref(), Some("map_full"));
    assert!(outcome.results[8].ok);
    assert_matches_lean("bounded_maps", &scenario);
}

#[test]
fn token_scenario_agrees_between_rust_and_lean() {
    assert_matches_lean("token", &token_scenario());
}

#[test]
fn escrow_scenario_agrees_between_rust_and_lean() {
    assert_matches_lean("escrow", &escrow_scenario());
}

#[test]
fn linear_use_rules_agree_between_rust_and_lean() {
    assert_matches_lean("linear_rules", &linear_rules_scenario());
}

#[test]
fn conditional_scenario_agrees_between_rust_and_lean() {
    assert_matches_lean("conditional", &conditional_scenario());
}

#[test]
fn messages_scenario_agrees_between_rust_and_lean() {
    assert_matches_lean("messages", &messages_scenario());
}

#[test]
fn send_args_scenario_agrees_between_rust_and_lean() {
    let scenario = send_args_scenario();
    let outcome = run_scenario(&scenario).unwrap();
    assert!(outcome.results[0].ok);
    assert_eq!(
        outcome.results[0].sends[0].args,
        vec![
            Value::UInt(41),
            Value::Bool(true),
            text("note"),
            Value::UInt(42),
        ]
    );
    assert_matches_lean("send_args", &scenario);
}

#[test]
fn environment_scenario_agrees_between_rust_and_lean() {
    assert_matches_lean("environment", &environment_scenario());
}

#[test]
fn environment_semantics_reads_env_and_aborts_missing() {
    let outcome = run_scenario(&environment_scenario()).unwrap();
    assert!(outcome.results[0].ok);
    assert_eq!(
        outcome.results[0].events[0].data,
        vec![
            text("0xcontract"),
            Value::UInt(123),
            Value::UInt(1_700_000_000),
        ]
    );
    for (index, field) in [(1, "contract_id"), (2, "block_height"), (3, "now")] {
        assert!(!outcome.results[index].ok, "call {index} should abort");
        let error = serde_json::to_value(outcome.results[index].error.as_ref().unwrap()).unwrap();
        assert_eq!(error["kind"], "missing_env", "call {index}: {error}");
        assert_eq!(error["name"], field, "call {index}: {error}");
        assert!(outcome.results[index].events.is_empty());
    }
    assert!(outcome.results[4].ok);
    assert_eq!(outcome.results[4].events[0].event, "After");
    assert_eq!(outcome.results[4].events[0].data, vec![Value::Bool(true)]);
    assert!(outcome.results[5].ok);
    assert_eq!(outcome.results[5].events[0].data, vec![Value::Bool(false)]);
    assert!(outcome.storage.is_empty());
}

#[test]
fn events_scenario_agrees_between_rust_and_lean() {
    assert_matches_lean("events", &events_scenario());
}

#[test]
fn events_semantics_emits_and_reverts_atomically() {
    let outcome = run_scenario(&events_scenario()).unwrap();
    assert!(outcome.results[0].ok);
    assert_eq!(outcome.results[0].events.len(), 1);
    assert_eq!(outcome.results[0].events[0].event, "Ping");
    assert!(outcome.results[0].events[0].data.is_empty());

    assert!(outcome.results[1].ok);
    assert_eq!(outcome.results[1].events.len(), 1);
    assert_eq!(outcome.results[1].events[0].event, "Val");
    assert_eq!(outcome.results[1].events[0].data, vec![Value::UInt(6)]);

    for (index, reason) in [(2, "halted"), (3, "branch stop")] {
        assert!(!outcome.results[index].ok, "call {index} should abort");
        let error = serde_json::to_value(outcome.results[index].error.as_ref().unwrap()).unwrap();
        assert_eq!(error["kind"], "reverted", "call {index}: {error}");
        assert_eq!(error["reason"], reason, "call {index}: {error}");
        assert!(outcome.results[index].events.is_empty());
        assert!(outcome.results[index].sends.is_empty());
    }

    assert!(outcome.results[4].ok);
    assert_eq!(outcome.results[4].events.len(), 1);
    assert_eq!(outcome.results[4].events[0].event, "Mark");
    assert!(outcome.results[4].events[0].data.is_empty());
    assert!(outcome.storage.is_empty());
}

#[test]
fn hash_scenario_agrees_between_rust_and_lean() {
    assert_matches_lean("hash", &hash_scenario());
}

#[test]
fn hash_semantics_hashes_text_bytes_and_rejects_non_hashable() {
    let outcome = run_scenario(&hash_scenario()).unwrap();
    let expected = [
        Sha256::digest(b"abc").to_vec(),
        Sha256::digest(b"").to_vec(),
        Sha256::digest(b"hello world").to_vec(),
        Sha256::digest(vec![b'a'; 64]).to_vec(),
    ];
    for (index, digest) in expected.iter().enumerate() {
        assert!(outcome.results[index].ok, "call {index} should succeed");
        assert_eq!(outcome.results[index].events.len(), 1);
        assert_eq!(outcome.results[index].events[0].event, "Hashed");
        assert_eq!(
            outcome.results[index].events[0].data,
            vec![Value::Bytes(digest.clone())]
        );
    }
    assert!(!outcome.results[4].ok);
    let error = serde_json::to_value(outcome.results[4].error.as_ref().unwrap()).unwrap();
    assert_eq!(error["kind"], "type_mismatch");
    assert_eq!(error["expected"], "bytes or text");
    assert_eq!(error["found"], "uint");
    assert!(outcome.results[4].events.is_empty());
    assert!(outcome.storage.is_empty());
}

#[test]
fn signature_scenario_agrees_between_rust_and_lean() {
    assert_matches_lean("signature", &signature_scenario());
}

#[test]
fn signature_scenario_verifies_ed25519_and_rejects_bad_types() {
    let outcome = run_scenario(&signature_scenario()).unwrap();
    let results: Vec<serde_json::Value> = outcome
        .results
        .iter()
        .map(|result| serde_json::to_value(result).unwrap())
        .collect();
    assert!(outcome.results.iter().take(4).all(|result| result.ok));
    assert_eq!(
        outcome.storage[0].entries[0].value,
        Value::Bool(false),
        "the last stored result comes from the malformed signature call"
    );
    assert_eq!(outcome.results[0].events.len(), 0);
    assert_eq!(results[4]["error"]["kind"], "type_mismatch");
    assert_eq!(results[4]["error"]["expected"], "bytes or text");
    assert_eq!(results[4]["error"]["found"], "uint");
    assert_eq!(results[5]["error"]["kind"], "type_mismatch");
    assert_eq!(results[5]["error"]["expected"], "bytes");
    assert_eq!(results[5]["error"]["found"], "text");
}

#[test]
fn logic_scenario_agrees_between_rust_and_lean() {
    assert_matches_lean("logic", &logic_scenario());
}

#[test]
fn logic_semantics_evaluates_eager_connectives_and_rejects_non_bools() {
    let outcome = run_scenario(&logic_scenario()).unwrap();
    let expected_events = [
        vec![
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(false),
        ],
        vec![
            Value::Bool(false),
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(true),
        ],
        vec![
            Value::Bool(false),
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(true),
        ],
        vec![
            Value::Bool(false),
            Value::Bool(false),
            Value::Bool(true),
            Value::Bool(true),
        ],
    ];
    for (index, expected) in expected_events.iter().enumerate() {
        assert!(outcome.results[index].ok, "call {index} should succeed");
        assert_eq!(outcome.results[index].events.len(), 1);
        assert_eq!(outcome.results[index].events[0].event, "Ops");
        assert_eq!(&outcome.results[index].events[0].data, expected);
    }
    for (index, handler) in [
        (4, "bad_and"),
        (5, "bad_or"),
        (6, "bad_not"),
        (7, "eager_or"),
    ] {
        assert!(!outcome.results[index].ok, "{handler} should abort");
        let error = serde_json::to_value(outcome.results[index].error.as_ref().unwrap()).unwrap();
        assert_eq!(error["kind"], "type_mismatch", "{handler}: {error}");
        assert_eq!(error["expected"], "bool", "{handler}: {error}");
        assert_eq!(error["found"], "uint", "{handler}: {error}");
        assert!(outcome.results[index].events.is_empty());
        assert!(outcome.results[index].sends.is_empty());
    }
    assert!(outcome.storage.is_empty());
}

#[test]
fn messages_semantics_queues_sends_and_aborts_atomically() {
    let outcome = run_scenario(&messages_scenario()).unwrap();
    assert!(outcome.results[0].ok);
    assert_eq!(outcome.results[0].sends.len(), 1);
    assert_eq!(outcome.results[0].sends[0].route, "ping");
    assert_eq!(outcome.results[0].sends[0].recipient, text("0xcontract"));
    assert_eq!(outcome.results[0].sends[0].asset, None);
    assert_eq!(outcome.results[0].sends[0].amount, None);

    assert!(outcome.results[1].ok);
    assert_eq!(outcome.results[1].sends.len(), 1);
    assert_eq!(outcome.results[1].sends[0].route, "native");
    assert_eq!(outcome.results[1].sends[0].recipient, text("bob"));
    assert_eq!(outcome.results[1].sends[0].asset.as_deref(), Some("Native"));
    assert_eq!(outcome.results[1].sends[0].amount, Some(25));

    assert!(outcome.results[2].ok);
    assert_eq!(outcome.results[2].sends.len(), 1);
    assert_eq!(outcome.results[2].sends[0].route, "native");
    assert_eq!(outcome.results[2].sends[0].recipient, text("0xalice"));
    assert_eq!(outcome.results[2].sends[0].asset.as_deref(), Some("Native"));
    assert_eq!(outcome.results[2].sends[0].amount, Some(5));

    assert!(!outcome.results[3].ok);
    assert!(outcome.results[3].sends.is_empty());
    assert!(outcome.results[3].events.is_empty());
    let error = serde_json::to_value(outcome.results[3].error.as_ref().unwrap()).unwrap();
    assert_eq!(error["kind"], "type_mismatch");
    assert_eq!(error["expected"], "uint");
    assert_eq!(error["found"], "text");
    assert!(outcome.storage.is_empty());
}

#[test]
fn conditional_semantics_branches_on_bool_and_rejects_non_bool() {
    let outcome = run_scenario(&conditional_scenario()).unwrap();
    assert!(outcome.results[0].ok);
    assert_eq!(outcome.results[0].events[0].data, vec![text("yes")]);
    assert!(outcome.results[1].ok);
    assert_eq!(outcome.results[1].events[0].data, vec![text("no")]);
    assert!(outcome.results[2].ok);
    assert_eq!(outcome.results[2].events[0].data, vec![text("yes")]);
    assert!(!outcome.results[3].ok);
    let error = serde_json::to_value(outcome.results[3].error.as_ref().unwrap()).unwrap();
    assert_eq!(error["kind"], "type_mismatch");
    assert_eq!(outcome.storage.len(), 1);
    assert_eq!(outcome.storage[0].map, "out");
    assert_eq!(outcome.storage[0].entries.len(), 1);
    assert_eq!(outcome.storage[0].entries[0].key_hex, "026272616e6368");
    assert_eq!(outcome.storage[0].entries[0].value, text("yes"));
}

#[test]
fn typed_storage_scenario_agrees_between_rust_and_lean() {
    assert_matches_lean("typed_storage", &typed_storage_scenario());
}

#[test]
fn typed_storage_semantics_defaults_overwrites_and_type_aborts() {
    let outcome = run_scenario(&typed_storage_scenario()).unwrap();
    assert!(outcome.results[0].ok);
    assert_eq!(
        outcome.results[0].events[0].data,
        vec![Value::Text(String::new())]
    );
    assert!(outcome.results[1].ok);
    assert_eq!(outcome.results[1].events[0].data, vec![Value::Bool(false)]);
    assert!(outcome.results[2].ok && outcome.results[3].ok);
    assert!(outcome.results[4].ok);
    assert_eq!(outcome.results[4].events[0].data, vec![text("world")]);
    assert!(outcome.results[5].ok && outcome.results[6].ok);
    assert!(outcome.results[7].ok);
    assert_eq!(outcome.results[7].events[0].data, vec![Value::Bool(false)]);
    assert_eq!(abort_kind(&outcome, 8).as_deref(), Some("type_mismatch"));
    assert!(outcome.results[9].ok);
    assert_eq!(outcome.results[9].events[0].data, vec![text("world")]);
    assert_eq!(abort_kind(&outcome, 10).as_deref(), Some("type_mismatch"));
    assert!(outcome.results[11].ok);
    assert_eq!(outcome.results[11].events[0].data, vec![Value::Bool(false)]);

    assert_eq!(outcome.storage.len(), 2);
    assert_eq!(outcome.storage[0].map, "flags");
    assert_eq!(outcome.storage[0].entries.len(), 1);
    assert_eq!(outcome.storage[0].entries[0].key_hex, "027265616479");
    assert_eq!(outcome.storage[0].entries[0].value, Value::Bool(false));
    assert_eq!(outcome.storage[1].map, "labels");
    assert_eq!(outcome.storage[1].entries.len(), 1);
    assert_eq!(outcome.storage[1].entries[0].key_hex, "0261");
    assert_eq!(outcome.storage[1].entries[0].value, text("world"));
}

#[test]
fn toolbox_scenario_agrees_between_rust_and_lean() {
    assert_matches_lean("toolbox", &toolbox_scenario());
}

fn abort_kind(outcome: &ScenarioOutcome, index: usize) -> Option<String> {
    let value = serde_json::to_value(&outcome.results[index]).unwrap();
    value
        .get("error")
        .and_then(|error| error.get("kind"))
        .and_then(|kind| kind.as_str())
        .map(str::to_string)
}

#[test]
fn toolbox_scenario_hits_every_expected_abort_and_storage_encoding() {
    let outcome = run_scenario(&toolbox_scenario()).unwrap();
    let expected_aborts = [
        (6, "overflow"),
        (7, "underflow"),
        (10, "divide_by_zero"),
        (12, "overflow"),
        (13, "divide_by_zero"),
        (15, "overflow"),
        (17, "unauthorized"),
        (18, "type_mismatch"),
        (19, "missing_capability"),
        (21, "unknown_storage_map"),
        (22, "invalid_storage_key"),
        (23, "missing_value"),
        (24, "duplicate_value"),
        (25, "arity_mismatch"),
        (26, "arity_mismatch"),
        (28, "wrong_state"),
        (30, "unknown_handler"),
        (32, "overflow"),
        (33, "divide_by_zero"),
        (35, "missing_env"),
        (37, "unauthorized"),
    ];
    for (index, kind) in expected_aborts {
        assert_eq!(
            abort_kind(&outcome, index).as_deref(),
            Some(kind),
            "call {index}"
        );
    }
    assert!(outcome.results[16].ok);
    assert!(!outcome.results[17].ok);
    assert!(outcome.results[27].ok);
    assert_eq!(outcome.results[27].state.as_deref(), Some("Done"));
    assert!(outcome.results[29].ok);
    assert_eq!(outcome.state.as_deref(), Some("Done"));

    // Storage snapshot: tagged keys, truncated signed division, overflow checks
    // and u128 arithmetic all land in the expected bytes.
    let snapshot: Vec<(String, Vec<(String, String)>)> = serde_json::to_value(&outcome.storage)
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|map| {
            let name = map["map"].as_str().unwrap().to_string();
            let entries = map["entries"]
                .as_array()
                .unwrap()
                .iter()
                .map(|entry| {
                    assert_eq!(entry["value"]["kind"], "uint");
                    (
                        entry["key_hex"].as_str().unwrap().to_string(),
                        entry["value"]["value"].as_str().unwrap().to_string(),
                    )
                })
                .collect();
            (name, entries)
        })
        .collect();
    let expected = vec![
        (
            "counters".to_string(),
            vec![
                ("0263616c6c73".to_string(), "18".to_string()),
                ("0270616964".to_string(), "25".to_string()),
            ],
        ),
        (
            "data".to_string(),
            vec![
                ("030102".to_string(), "12".to_string()),
                ("0307".to_string(), "5".to_string()),
                ("0309".to_string(), "5".to_string()),
                ("03ee".to_string(), "1".to_string()),
            ],
        ),
        (
            "flags".to_string(),
            vec![("0401".to_string(), "1".to_string())],
        ),
        (
            "int_keys".to_string(),
            vec![(
                "01fffffffffffffffffffffffffffffffe".to_string(),
                "9".to_string(),
            )],
        ),
    ];
    assert_eq!(snapshot, expected);

    // Signed division truncates toward zero: -7 / 2 == -3.
    let int_div = serde_json::to_value(&outcome.results[11]).unwrap();
    assert_eq!(int_div["events"][0]["data"][0]["value"], "-3");
    // Signed remainder follows the same truncation rule: -7 % 2 == -1;
    // i128::MIN % -1 traps with overflow like Rust's checked_rem.
    assert!(outcome.results[31].ok);
    let int_rem = serde_json::to_value(&outcome.results[31]).unwrap();
    assert_eq!(int_rem["events"][0]["data"][0]["value"], "-1");
    assert!(outcome.results[34].ok);
    assert_eq!(abort_kind(&outcome, 35).as_deref(), Some("missing_env"));
    assert!(outcome.results[36].ok);
    assert_eq!(abort_kind(&outcome, 37).as_deref(), Some("unauthorized"));
}

#[test]
fn linear_rules_scenario_hits_dropped_and_reused_linear_values() {
    let outcome = run_scenario(&linear_rules_scenario()).unwrap();
    assert_eq!(abort_kind(&outcome, 0).as_deref(), Some("linear_dropped"));
    assert_eq!(
        abort_kind(&outcome, 1).as_deref(),
        Some("linear_used_twice")
    );
    assert_eq!(abort_kind(&outcome, 2).as_deref(), Some("linear_dropped"));
    assert_eq!(outcome.storage.len(), 1);
    assert_eq!(outcome.storage[0].map, "balances");
    assert_eq!(outcome.storage[0].entries.len(), 1);
    assert_eq!(outcome.storage[0].entries[0].key_hex, "02616c696365");
    assert_eq!(outcome.storage[0].entries[0].value, Value::UInt(10));
}
