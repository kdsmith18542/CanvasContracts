//! Per-build Lean checker tests over canonical CoreIR CBOR.
//!
//! Rust encodes contracts with `CoreContract::canonical_bytes()` (deterministic
//! CBOR), then `core_cli check <core.cbor>` decodes them with the Lean CBOR
//! decoder and runs the static CoreIR checks. Valid contracts must pass; core
//! forms that break a rule (and non-canonical CBOR) must be refused.
//!
//! If no Lean executable can be found or built, the tests print a skip line and
//! return; set `CANVAS_REQUIRE_LEAN=1` to make a missing Lean runner a failure.

use canvas_contracts::core::{
    AssetDecl, AssetKind, AssetTransfer, BinaryOp, CallerSpec, CompareOp, CoreContract, CoreType,
    Effect, ExprKind, Handler, Literal, Operand, Param, SendMessage, Stmt, StorageField, ValueId,
};
use serde_json::Value;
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

fn require_cli(test_name: &str) -> Option<PathBuf> {
    match lean_cli() {
        Some(cli) => Some(cli),
        None => {
            if std::env::var("CANVAS_REQUIRE_LEAN").as_deref() == Ok("1") {
                panic!("CANVAS_REQUIRE_LEAN=1 but the Lean core_cli runner is not available");
            }
            eprintln!("skipping {test_name}: core_cli not built and lake unavailable");
            None
        }
    }
}

fn run_check(cli: &Path, bytes: &[u8]) -> (Option<i32>, Value) {
    let run = canvas_contracts::core::lean_checker::run_lean_checker(cli, bytes)
        .unwrap_or_else(|e| panic!("failed to run {}: {}", cli.display(), e));
    (run.exit_code, serde_json::to_value(&run.report).unwrap())
}

fn hex_decode(text: &str) -> Vec<u8> {
    hex::decode(text).unwrap()
}

// ---------------------------------------------------------------------------
// Contract builders (same Token/Escrow shapes as src/core/interp.rs tests)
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

/// A valid contract that uses every CoreType, Literal, Effect and expression
/// form so the CBOR decoder is exercised on all of them.
fn valid_types_contract() -> CoreContract {
    let mut contract = CoreContract::new("AllTypes")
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
        .with_roles(&["Minter"])
        .with_states(&["Open", "Closed"])
        .with_storage(vec![
            StorageField {
                name: "data".to_string(),
                ty: CoreType::Map {
                    key: Box::new(CoreType::Bytes),
                    value: Box::new(CoreType::Asset("Coin".to_string())),
                    max_entries: Some(8),
                },
            },
            StorageField {
                name: "misc".to_string(),
                ty: CoreType::Option(Box::new(CoreType::Vault(Box::new(CoreType::Asset(
                    "Native".to_string(),
                ))))),
            },
            StorageField {
                name: "decimals".to_string(),
                ty: CoreType::Map {
                    key: Box::new(CoreType::Int { bits: 64 }),
                    value: Box::new(CoreType::UInt { bits: 128 }),
                    max_entries: None,
                },
            },
        ]);
    contract.initial_state = Some("Open".to_string());

    contract
        .with_handler(Handler {
            name: "types".to_string(),
            by: CallerSpec::Role("Minter".to_string()),
            uses: vec![Effect::Read("data".to_string()), Effect::Now],
            in_state: None,
            next_state: None,
            params: vec![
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
                param("cap", CoreType::Cap("Minter".to_string())),
                param(
                    "map",
                    CoreType::Map {
                        key: Box::new(CoreType::Text),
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
            ],
            body: vec![],
            sends: vec![],
        })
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
            name: "mint".to_string(),
            by: CallerSpec::Role("Minter".to_string()),
            uses: vec![Effect::Write("data".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("amount", uint_ty())],
            body: vec![
                bind(
                    0,
                    true,
                    ExprKind::AssetMint {
                        asset: "Coin".to_string(),
                        cap: "Minter".to_string(),
                        amount: param_op(0),
                    },
                ),
                Stmt::PutStorage {
                    map: "data".to_string(),
                    key: lit(Literal::Bytes(vec![7])),
                    value: var(0),
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "get_data".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![
                Effect::Read("data".to_string()),
                Effect::Emit("Got".to_string()),
            ],
            in_state: None,
            next_state: None,
            params: vec![param("key", CoreType::Bytes)],
            body: vec![
                bind(
                    0,
                    false,
                    ExprKind::StorageGet {
                        map: "data".to_string(),
                        key: param_op(0),
                    },
                ),
                Stmt::Emit {
                    event: "Got".to_string(),
                    data: vec![var(0)],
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
            name: "pay".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Write("data".to_string())],
            in_state: None,
            next_state: None,
            params: vec![],
            body: vec![
                bind(0, true, ExprKind::Payment),
                Stmt::PutStorage {
                    map: "data".to_string(),
                    key: lit(Literal::Bytes(vec![10])),
                    value: var(0),
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "burn".to_string(),
            by: CallerSpec::Role("Minter".to_string()),
            uses: vec![Effect::Write("data".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("key", CoreType::Bytes), param("amount", uint_ty())],
            body: vec![
                bind(
                    0,
                    true,
                    ExprKind::StorageTake {
                        map: "data".to_string(),
                        key: param_op(0),
                        amount: param_op(1),
                    },
                ),
                bind(
                    1,
                    false,
                    ExprKind::AssetBurn {
                        asset: "Coin".to_string(),
                        cap: "Minter".to_string(),
                        value: var(0),
                    },
                ),
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "calc".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Emit("Calc".to_string())],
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
                bind(
                    3,
                    false,
                    ExprKind::Const {
                        value: Literal::Unit,
                    },
                ),
                bind(
                    4,
                    false,
                    ExprKind::Const {
                        value: Literal::Bool(true),
                    },
                ),
                bind(
                    5,
                    false,
                    ExprKind::Const {
                        value: Literal::Int(-3),
                    },
                ),
                bind(
                    6,
                    false,
                    ExprKind::Const {
                        value: Literal::Text("x".to_string()),
                    },
                ),
                bind(
                    7,
                    false,
                    ExprKind::Const {
                        value: Literal::Bytes(vec![1, 2]),
                    },
                ),
                bind(
                    8,
                    false,
                    ExprKind::Const {
                        value: Literal::UInt(5),
                    },
                ),
                Stmt::Emit {
                    event: "Calc".to_string(),
                    data: vec![var(0), var(1), var(2), var(0)],
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "send_out".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Send("native".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("to", addr_ty()), param("amount", uint_ty())],
            body: vec![bind(0, true, ExprKind::Param { index: 1 })],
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
        .with_handler(Handler {
            name: "finish".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![],
            in_state: Some("Open".to_string()),
            next_state: Some("Closed".to_string()),
            params: vec![],
            body: vec![Stmt::SetState {
                state: "Closed".to_string(),
            }],
            sends: vec![],
        })
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

fn expect_valid(cli: &Path, name: &str, contract: &CoreContract) {
    let bytes = contract.canonical_bytes().unwrap();
    let (code, report) = run_check(cli, &bytes);
    assert_eq!(report["ok"], true, "expected {name} to pass: {report}");
    assert_eq!(report["violations"].as_array().unwrap().len(), 0);
    assert!(report["error"].is_null());
    assert_eq!(code, Some(0), "exit code for valid contract {name}");
    eprintln!(
        "checker: valid contract '{name}' accepted ({} canonical CBOR bytes)",
        bytes.len()
    );
}

fn if_contract() -> CoreContract {
    CoreContract::new("IfContract")
        .with_storage(vec![StorageField {
            name: "flags".to_string(),
            ty: CoreType::Map {
                key: Box::new(CoreType::Text),
                value: Box::new(CoreType::Bool),
                max_entries: None,
            },
        }])
        .with_handler(Handler {
            name: "choose".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![
                Effect::Write("flags".to_string()),
                Effect::Emit("Chosen".to_string()),
            ],
            in_state: None,
            next_state: None,
            params: vec![param("flag", CoreType::Bool)],
            body: vec![Stmt::If {
                condition: param_op(0),
                then_body: vec![
                    Stmt::PutStorage {
                        map: "flags".to_string(),
                        key: lit(Literal::Text("pick".to_string())),
                        value: lit(Literal::Bool(true)),
                    },
                    Stmt::Emit {
                        event: "Chosen".to_string(),
                        data: vec![lit(Literal::Text("yes".to_string()))],
                    },
                ],
                else_body: vec![
                    Stmt::PutStorage {
                        map: "flags".to_string(),
                        key: lit(Literal::Text("pick".to_string())),
                        value: lit(Literal::Bool(false)),
                    },
                    Stmt::Emit {
                        event: "Chosen".to_string(),
                        data: vec![lit(Literal::Text("no".to_string()))],
                    },
                ],
            }],
            sends: vec![],
        })
}

fn logic_contract() -> CoreContract {
    CoreContract::new("Logic").with_handler(Handler {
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
            bind(2, false, ExprKind::Not { operand: var(0) }),
            Stmt::Emit {
                event: "Ops".to_string(),
                data: vec![var(0), var(1), var(2)],
            },
        ],
        sends: vec![],
    })
}

fn environment_contract() -> CoreContract {
    CoreContract::new("Environment").with_handler(Handler {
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
}

fn events_contract() -> CoreContract {
    CoreContract::new("Events")
        .with_handler(Handler {
            name: "emit_and_revert".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Emit("Ping".to_string())],
            in_state: None,
            next_state: None,
            params: vec![],
            body: vec![
                Stmt::Emit {
                    event: "Ping".to_string(),
                    data: vec![],
                },
                Stmt::Revert {
                    reason: "halted".to_string(),
                },
            ],
            sends: vec![],
        })
        .with_handler(Handler {
            name: "branch".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Emit("Ok".to_string())],
            in_state: None,
            next_state: None,
            params: vec![param("flag", CoreType::Bool)],
            body: vec![Stmt::If {
                condition: param_op(0),
                then_body: vec![Stmt::Revert {
                    reason: "no".to_string(),
                }],
                else_body: vec![Stmt::Emit {
                    event: "Ok".to_string(),
                    data: vec![],
                }],
            }],
            sends: vec![],
        })
}

fn hash_contract() -> CoreContract {
    CoreContract::new("Hashing").with_handler(Handler {
        name: "digest".to_string(),
        by: CallerSpec::Anyone,
        uses: vec![Effect::Emit("Hashed".to_string())],
        in_state: None,
        next_state: None,
        params: vec![param("raw", CoreType::Bytes)],
        body: vec![
            bind(0, false, ExprKind::HashSha256 { input: param_op(0) }),
            bind(
                1,
                false,
                ExprKind::HashSha256 {
                    input: lit(Literal::Text("abc".to_string())),
                },
            ),
            Stmt::Emit {
                event: "Hashed".to_string(),
                data: vec![var(0), var(1)],
            },
        ],
        sends: vec![],
    })
}

fn verify_contract() -> CoreContract {
    CoreContract::new("Signature").with_handler(Handler {
        name: "check".to_string(),
        by: CallerSpec::Anyone,
        uses: vec![Effect::Emit("Checked".to_string())],
        in_state: None,
        next_state: None,
        params: vec![
            param("message", CoreType::Bytes),
            param("signature", CoreType::Bytes),
            param("public_key", CoreType::Bytes),
        ],
        body: vec![
            bind(
                0,
                false,
                ExprKind::VerifySignature {
                    message: param_op(0),
                    signature: param_op(1),
                    public_key: param_op(2),
                },
            ),
            Stmt::Emit {
                event: "Checked".to_string(),
                data: vec![var(0)],
            },
        ],
        sends: vec![],
    })
}

fn send_args_contract() -> CoreContract {
    CoreContract::new("SendArgs").with_handler(Handler {
        name: "relay".to_string(),
        by: CallerSpec::Anyone,
        uses: vec![Effect::Send("deliver".to_string())],
        in_state: None,
        next_state: None,
        params: vec![param("target", addr_ty()), param("amount", uint_ty())],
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
            args: vec![param_op(1), var(0)],
            route: "deliver".to_string(),
            recipient: param_op(0),
            value: None,
        }],
    })
}

#[test]
fn valid_contracts_pass_the_lean_checker() {
    let Some(cli) = require_cli("valid_contracts_pass_the_lean_checker") else {
        return;
    };
    expect_valid(&cli, "Token", &token_contract());
    expect_valid(&cli, "Escrow", &escrow_contract());
    expect_valid(&cli, "AllTypes", &valid_types_contract());
    expect_valid(&cli, "IfContract", &if_contract());
    expect_valid(&cli, "Logic", &logic_contract());
    expect_valid(&cli, "Environment", &environment_contract());
    expect_valid(&cli, "Events", &events_contract());
    expect_valid(&cli, "Hashing", &hash_contract());
    expect_valid(&cli, "Signature", &verify_contract());
    expect_valid(&cli, "SendArgs", &send_args_contract());
}

#[test]
fn send_arguments_are_checked_for_bound_values() {
    let Some(cli) = require_cli("send_arguments_are_checked_for_bound_values") else {
        return;
    };
    let mut bad_send_args = send_args_contract();
    bad_send_args.handlers[0].sends[0].args = vec![param_op(1), var(9)];
    expect_violation(
        &cli,
        "send_args_missing_operand",
        &bad_send_args,
        ExpectedViolation {
            code: "missing_value",
            handler: Some("relay"),
            detail_contains: "9",
        },
    );
}

#[test]
fn verify_signature_operands_are_checked_for_bound_values() {
    let Some(cli) = require_cli("verify_signature_operands_are_checked_for_bound_values") else {
        return;
    };
    let mut bad_verify = verify_contract();
    bad_verify.handlers[0].body[0] = bind(
        0,
        false,
        ExprKind::VerifySignature {
            message: var(9),
            signature: param_op(1),
            public_key: param_op(2),
        },
    );
    expect_violation(
        &cli,
        "verify_signature_missing_operand",
        &bad_verify,
        ExpectedViolation {
            code: "missing_value",
            handler: Some("check"),
            detail_contains: "9",
        },
    );
}

#[test]
fn if_branch_forms_are_checked_for_effects_linear_state_and_duplicates() {
    let Some(cli) =
        require_cli("if_branch_forms_are_checked_for_effects_linear_state_and_duplicates")
    else {
        return;
    };

    let mut missing_branch_effect = if_contract();
    missing_branch_effect.handlers[0]
        .uses
        .retain(|effect| !matches!(effect, Effect::Write(_)));
    expect_violation(
        &cli,
        "if_missing_branch_effect",
        &missing_branch_effect,
        ExpectedViolation {
            code: "missing_effect",
            handler: Some("choose"),
            detail_contains: "write(flags)",
        },
    );

    let dropped_local = CoreContract::new("DroppedBranchLinear").with_handler(Handler {
        name: "choose".to_string(),
        by: CallerSpec::Anyone,
        uses: vec![],
        in_state: None,
        next_state: None,
        params: vec![param("flag", CoreType::Bool)],
        body: vec![Stmt::If {
            condition: param_op(0),
            then_body: vec![bind(
                0,
                true,
                ExprKind::Const {
                    value: Literal::UInt(1),
                },
            )],
            else_body: vec![],
        }],
        sends: vec![],
    });
    expect_violation(
        &cli,
        "if_branch_linear_dropped",
        &dropped_local,
        ExpectedViolation {
            code: "linear_dropped",
            handler: Some("choose"),
            detail_contains: "0",
        },
    );

    let unbalanced = CoreContract::new("UnbalancedBranchLinear").with_handler(Handler {
        name: "choose".to_string(),
        by: CallerSpec::Anyone,
        uses: vec![Effect::Emit("Used".to_string())],
        in_state: None,
        next_state: None,
        params: vec![param("flag", CoreType::Bool)],
        body: vec![
            bind(
                0,
                true,
                ExprKind::Const {
                    value: Literal::UInt(1),
                },
            ),
            Stmt::If {
                condition: param_op(0),
                then_body: vec![Stmt::Emit {
                    event: "Used".to_string(),
                    data: vec![var(0)],
                }],
                else_body: vec![],
            },
        ],
        sends: vec![],
    });
    expect_violation(
        &cli,
        "if_unbalanced_outer_linear",
        &unbalanced,
        ExpectedViolation {
            code: "unbalanced_branch_linear",
            handler: Some("choose"),
            detail_contains: "then branch changes outer linear state",
        },
    );

    let duplicate_across_branches =
        CoreContract::new("DuplicateAcrossBranches").with_handler(Handler {
            name: "choose".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![],
            in_state: None,
            next_state: None,
            params: vec![param("flag", CoreType::Bool)],
            body: vec![Stmt::If {
                condition: param_op(0),
                then_body: vec![bind(
                    0,
                    false,
                    ExprKind::Const {
                        value: Literal::UInt(1),
                    },
                )],
                else_body: vec![bind(
                    0,
                    false,
                    ExprKind::Const {
                        value: Literal::UInt(2),
                    },
                )],
            }],
            sends: vec![],
        });
    expect_violation(
        &cli,
        "if_duplicate_binding_across_branches",
        &duplicate_across_branches,
        ExpectedViolation {
            code: "duplicate_binding",
            handler: Some("choose"),
            detail_contains: "0",
        },
    );
}

#[derive(Debug, Clone, Copy)]
struct ExpectedViolation<'a> {
    code: &'a str,
    handler: Option<&'a str>,
    detail_contains: &'a str,
}

fn expect_violation(cli: &Path, name: &str, contract: &CoreContract, expected: ExpectedViolation) {
    let bytes = contract.canonical_bytes().unwrap();
    let (code, report) = run_check(cli, &bytes);
    assert_eq!(report["ok"], false, "{name} must be refused: {report}");
    assert!(
        report["error"].is_null(),
        "{name} should decode; got error {}",
        report["error"]
    );
    assert_eq!(code, Some(1), "{name} exit code");
    let violations = report["violations"].as_array().unwrap();
    let matched = violations.iter().any(|violation| {
        violation["code"] == expected.code
            && violation["handler"].as_str() == expected.handler
            && violation["detail"]
                .as_str()
                .is_some_and(|detail| detail.contains(expected.detail_contains))
    });
    assert!(
        matched,
        "{name}: expected {:?}, got {}",
        expected, report["violations"]
    );
    eprintln!("checker: refused '{name}' with {}", expected.code);
}

#[test]
fn corrupted_core_forms_are_refused_with_expected_codes() {
    let Some(cli) = require_cli("corrupted_core_forms_are_refused_with_expected_codes") else {
        return;
    };

    // Linear value dropped: remove the final PutStorage from transfer.
    let mut dropped = token_contract();
    dropped.handlers[0].body.pop();
    expect_violation(
        &cli,
        "linear_dropped",
        &dropped,
        ExpectedViolation {
            code: "linear_dropped",
            handler: Some("transfer"),
            detail_contains: "1",
        },
    );

    // Linear value used twice: put the same coin twice.
    let mut reused = token_contract();
    let duplicate_put = reused.handlers[0].body[2].clone();
    reused.handlers[0].body.push(duplicate_put);
    expect_violation(
        &cli,
        "linear_used_twice",
        &reused,
        ExpectedViolation {
            code: "linear_used_twice",
            handler: Some("transfer"),
            detail_contains: "1",
        },
    );

    // Declared effects: transfer with no `uses` clause.
    let mut no_effects = token_contract();
    no_effects.handlers[0].uses.clear();
    expect_violation(
        &cli,
        "missing_effect_read",
        &no_effects,
        ExpectedViolation {
            code: "missing_effect",
            handler: Some("transfer"),
            detail_contains: "read(balances)",
        },
    );
    expect_violation(
        &cli,
        "missing_effect_write",
        &no_effects,
        ExpectedViolation {
            code: "missing_effect",
            handler: Some("transfer"),
            detail_contains: "write(balances)",
        },
    );

    // Mint without its write effect.
    let mut mint_no_effect = token_contract();
    mint_no_effect.handlers[1].uses.clear();
    expect_violation(
        &cli,
        "mint_missing_effect",
        &mint_no_effect,
        ExpectedViolation {
            code: "missing_effect",
            handler: Some("mint"),
            detail_contains: "write(balances)",
        },
    );

    // Undeclared storage map.
    let mut ghost_map = token_contract();
    ghost_map.handlers[0].body[2] = Stmt::PutStorage {
        map: "ghost".to_string(),
        key: param_op(0),
        value: var(1),
    };
    expect_violation(
        &cli,
        "undeclared_storage_map",
        &ghost_map,
        ExpectedViolation {
            code: "undeclared_storage_map",
            handler: Some("transfer"),
            detail_contains: "ghost",
        },
    );

    // Capability not granted: mint is callable by anyone but uses Cap<Minter>.
    let mut no_cap = token_contract();
    no_cap.handlers[1].by = CallerSpec::Anyone;
    expect_violation(
        &cli,
        "capability_not_granted",
        &no_cap,
        ExpectedViolation {
            code: "capability_not_granted",
            handler: Some("mint"),
            detail_contains: "Minter",
        },
    );

    // Unknown role in `by role`.
    let mut unknown_role = token_contract();
    unknown_role.handlers[1].by = CallerSpec::Role("Owner".to_string());
    expect_violation(
        &cli,
        "unknown_role",
        &unknown_role,
        ExpectedViolation {
            code: "unknown_role",
            handler: Some("mint"),
            detail_contains: "Owner",
        },
    );

    // Undeclared asset minted.
    let mut bad_asset = token_contract();
    bad_asset.handlers[1].body[0] = bind(
        0,
        true,
        ExprKind::AssetMint {
            asset: "Gold".to_string(),
            cap: "Minter".to_string(),
            amount: param_op(1),
        },
    );
    expect_violation(
        &cli,
        "undeclared_asset",
        &bad_asset,
        ExpectedViolation {
            code: "undeclared_asset",
            handler: Some("mint"),
            detail_contains: "Gold",
        },
    );

    // Undeclared asset burned.
    let mut bad_burn_asset = valid_types_contract();
    let burn_handler = bad_burn_asset
        .handlers
        .iter_mut()
        .find(|handler| handler.name == "burn")
        .unwrap();
    burn_handler.body[1] = bind(
        1,
        false,
        ExprKind::AssetBurn {
            asset: "Gold".to_string(),
            cap: "Minter".to_string(),
            value: var(0),
        },
    );
    expect_violation(
        &cli,
        "undeclared_burn_asset",
        &bad_burn_asset,
        ExpectedViolation {
            code: "undeclared_asset",
            handler: Some("burn"),
            detail_contains: "Gold",
        },
    );

    // Burn without the named capability.
    let mut no_burn_cap = valid_types_contract();
    let burn_handler = no_burn_cap
        .handlers
        .iter_mut()
        .find(|handler| handler.name == "burn")
        .unwrap();
    burn_handler.by = CallerSpec::Anyone;
    expect_violation(
        &cli,
        "burn_capability_not_granted",
        &no_burn_cap,
        ExpectedViolation {
            code: "capability_not_granted",
            handler: Some("burn"),
            detail_contains: "Minter",
        },
    );

    // Undeclared asset in a storage type.
    let mut bad_storage_asset = token_contract();
    bad_storage_asset.storage[0].ty = CoreType::Map {
        key: Box::new(addr_ty()),
        value: Box::new(CoreType::Asset("Gold".to_string())),
        max_entries: None,
    };
    expect_violation(
        &cli,
        "undeclared_storage_asset",
        &bad_storage_asset,
        ExpectedViolation {
            code: "undeclared_storage_asset",
            handler: None,
            detail_contains: "Gold",
        },
    );

    // Parameter index out of range.
    let mut bad_param = token_contract();
    bad_param.handlers[0]
        .body
        .push(bind(2, false, ExprKind::Param { index: 7 }));
    expect_violation(
        &cli,
        "param_out_of_range",
        &bad_param,
        ExpectedViolation {
            code: "param_out_of_range",
            handler: Some("transfer"),
            detail_contains: "7",
        },
    );

    // Using an unbound value id.
    let mut missing_value = token_contract();
    missing_value.handlers[0].body.push(bind(
        2,
        false,
        ExprKind::CheckedBinOp {
            op: BinaryOp::Add,
            left: var(9),
            right: param_op(0),
        },
    ));
    expect_violation(
        &cli,
        "missing_value",
        &missing_value,
        ExpectedViolation {
            code: "missing_value",
            handler: Some("transfer"),
            detail_contains: "9",
        },
    );

    // Rebinding a value id.
    let mut duplicate_binding = token_contract();
    duplicate_binding.handlers[0].body.push(bind(
        0,
        false,
        ExprKind::Const {
            value: Literal::UInt(1),
        },
    ));
    expect_violation(
        &cli,
        "duplicate_binding",
        &duplicate_binding,
        ExpectedViolation {
            code: "duplicate_binding",
            handler: Some("transfer"),
            detail_contains: "0",
        },
    );

    // Duplicate handler name.
    let mut duplicate_handler = token_contract();
    let cloned = duplicate_handler.handlers[0].clone();
    duplicate_handler.handlers.push(cloned);
    expect_violation(
        &cli,
        "duplicate_handler",
        &duplicate_handler,
        ExpectedViolation {
            code: "duplicate_handler",
            handler: Some("transfer"),
            detail_contains: "transfer",
        },
    );

    // Duplicate storage field name.
    let mut duplicate_storage = token_contract();
    duplicate_storage.storage.push(balance_field());
    expect_violation(
        &cli,
        "duplicate_storage_field",
        &duplicate_storage,
        ExpectedViolation {
            code: "duplicate_storage_field",
            handler: None,
            detail_contains: "balances",
        },
    );

    // Undeclared typestate in next_state.
    let mut bad_state = escrow_contract();
    bad_state.handlers[1].next_state = Some("Bogus".to_string());
    expect_violation(
        &cli,
        "undeclared_state",
        &bad_state,
        ExpectedViolation {
            code: "undeclared_state",
            handler: Some("release"),
            detail_contains: "Bogus",
        },
    );

    // Undeclared initial state.
    let mut bad_initial = escrow_contract();
    bad_initial.initial_state = Some("Nowhere".to_string());
    expect_violation(
        &cli,
        "undeclared_initial_state",
        &bad_initial,
        ExpectedViolation {
            code: "undeclared_initial_state",
            handler: None,
            detail_contains: "Nowhere",
        },
    );

    // Send route not declared in uses.
    let mut no_send_effect = escrow_contract();
    no_send_effect.handlers[1]
        .uses
        .retain(|effect| !matches!(effect, Effect::Send(_)));
    expect_violation(
        &cli,
        "missing_send_effect",
        &no_send_effect,
        ExpectedViolation {
            code: "missing_effect",
            handler: Some("release"),
            detail_contains: "send(native)",
        },
    );

    // Emit not declared in uses.
    let mut no_emit_effect = escrow_contract();
    no_emit_effect.handlers[1]
        .uses
        .retain(|effect| !matches!(effect, Effect::Emit(_)));
    expect_violation(
        &cli,
        "missing_emit_effect",
        &no_emit_effect,
        ExpectedViolation {
            code: "missing_effect",
            handler: Some("release"),
            detail_contains: "emit(Released)",
        },
    );

    // `now` read without the `now` effect.
    let mut no_now_effect = environment_contract();
    no_now_effect.handlers[0]
        .uses
        .retain(|effect| !matches!(effect, Effect::Now));
    expect_violation(
        &cli,
        "missing_now_effect",
        &no_now_effect,
        ExpectedViolation {
            code: "missing_effect",
            handler: Some("read_env"),
            detail_contains: "now",
        },
    );

    // Undeclared asset sent in a message.
    let mut bad_send_asset = escrow_contract();
    bad_send_asset.handlers[1].sends[0]
        .value
        .as_mut()
        .unwrap()
        .asset = "Gold".to_string();
    expect_violation(
        &cli,
        "undeclared_send_asset",
        &bad_send_asset,
        ExpectedViolation {
            code: "undeclared_asset",
            handler: Some("release"),
            detail_contains: "Gold",
        },
    );

    // Unsupported schema.
    let mut bad_schema = token_contract();
    bad_schema.schema = "canvas.core.v2".to_string();
    expect_violation(
        &cli,
        "unsupported_schema",
        &bad_schema,
        ExpectedViolation {
            code: "unsupported_schema",
            handler: None,
            detail_contains: "canvas.core.v2",
        },
    );
}

#[test]
fn non_canonical_cbor_is_refused_before_checking() {
    let Some(cli) = require_cli("non_canonical_cbor_is_refused_before_checking") else {
        return;
    };

    let cases: Vec<(&str, Vec<u8>, &str)> = vec![
        (
            "unsorted map keys",
            hex_decode("a2616201616102"),
            "not sorted",
        ),
        (
            "duplicate map keys",
            hex_decode("a2616101616102"),
            "duplicate map key",
        ),
        (
            "non-minimal 1-byte uint",
            hex_decode("1817"),
            "not shortest form",
        ),
        (
            "non-minimal 2-byte uint",
            hex_decode("190017"),
            "not shortest form",
        ),
        (
            "indefinite-length array",
            hex_decode("9f01ff"),
            "indefinite-length",
        ),
        ("truncated map", hex_decode("a16161"), "unexpected end"),
        ("invalid UTF-8 text", hex_decode("61ff"), "invalid UTF-8"),
        ("tagged item", hex_decode("c000"), "tags are not allowed"),
        (
            "undefined simple value",
            hex_decode("f7"),
            "unsupported CBOR simple value",
        ),
        (
            "non-map root",
            hex_decode("6568656c6c6f"),
            "expected CBOR map",
        ),
    ];

    for (name, bytes, expected_error) in cases {
        let (code, report) = run_check(&cli, &bytes);
        assert_eq!(report["ok"], false, "{name}: {report}");
        assert_eq!(report["violations"].as_array().unwrap().len(), 0);
        let error = report["error"].as_str().unwrap_or("");
        assert!(
            error.contains(expected_error),
            "{name}: error '{error}' should contain '{expected_error}'"
        );
        assert_eq!(code, Some(1), "{name} exit code");
        eprintln!("checker: refused non-canonical CBOR '{name}' ({error})");
    }

    // A canonical contract with one trailing byte is refused.
    let mut trailing = token_contract().canonical_bytes().unwrap();
    trailing.push(0);
    let (code, report) = run_check(&cli, &trailing);
    assert_eq!(report["ok"], false);
    assert!(
        report["error"]
            .as_str()
            .unwrap_or("")
            .contains("trailing byte"),
        "{report}"
    );
    assert_eq!(code, Some(1));

    // Truncating canonical bytes before the end is refused.
    let canonical = token_contract().canonical_bytes().unwrap();
    for cut in [0usize, 1, canonical.len() / 2, canonical.len() - 1] {
        let (code, report) = run_check(&cli, &canonical[..cut]);
        assert_eq!(report["ok"], false, "cut at {cut}: {report}");
        let error = report["error"].as_str().unwrap_or("");
        assert!(
            error.contains("unexpected end"),
            "cut at {cut}: unexpected error '{error}'"
        );
        assert_eq!(code, Some(1));
    }
}
