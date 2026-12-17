//! Tests for the CCL text front end: parser, canonical formatter, lowering to
//! CoreIR, source-level rule errors, interpreter behaviour and (when the Lean
//! runner is built) the per-build checker over canonical CBOR.

use canvas_contracts::ccl::{
    analyze_value_flow, compile_text, core_to_text, parse_contract, LimitStatus,
};
use canvas_contracts::core::{
    lean_checker::run_lean_checker, AbortReason, AssetDecl, AssetKind, AssetTransfer, BinaryOp,
    Caller, CallerSpec, ChronoOp, CompareOp, CoreContract, CoreType, Effect, ExprKind, Handler,
    Interpreter, Literal, Operand, OutgoingMessage, Param, SendMessage, Stmt, StorageField, Value,
    ValueId,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

const TOKEN_CCL: &str = r#"
// Resurgence-style token from docs/plan/LANGUAGE_CORE_DESIGN.md
contract Token {
  asset Coin: u128            // linear: can be split and merged, never copied or dropped
  role Minter

  storage {
    balances: Map<Address, Coin>
  }

  handler transfer(to: Address, amount: u128)
    by anyone
    uses write(balances)
  {
    let c = balances.take(sender, amount)   // aborts if the sender has less
    balances.put(to, c)                     // forget this line and it won't compile
  }

  handler mint(to: Address, amount: u128)
    by role Minter                          // brings `cap: Cap<Minter>` into scope
    uses write(balances)
  {
    balances.put(to, Coin.mint(cap, amount))
  }
}
"#;

const ESCROW_CCL: &str = r#"
contract Escrow {
  asset Native: u128
  role Arbiter
  states Open | Released | Refunded

  storage {
    held: Map<Address, Native>
  }

  handler deposit(amount: u128) in Open
    by actor buyer
    uses write(held)
  {
    held.put("escrow", amount)
  }

  handler release(to: Address, amount: u128) in Open -> Released
    by role Arbiter
    uses write(held), send(native), emit(Released)
  {
    let c = held.take("escrow", amount)
    emit Released("escrow")
    send native to to <- c
  }
}
"#;

const TOKEN_CANONICAL: &str = r#"contract Token {
  asset Coin: u128
  role Minter

  storage {
    balances: Map<Address, Coin>
  }

  handler transfer(to: Address, amount: u128)
    by anyone
    uses write(balances)
  {
    let c = balances.take(sender, amount)
    balances.put(to, c)
  }

  handler mint(to: Address, amount: u128)
    by role Minter
    uses write(balances)
  {
    balances.put(to, Coin.mint(cap, amount))
  }
}
"#;

const ESCROW_CANONICAL: &str = r#"contract Escrow {
  asset Native: u128
  role Arbiter
  states Open | Released | Refunded

  storage {
    held: Map<Address, Native>
  }

  handler deposit(amount: u128) in Open
    by actor buyer
    uses write(held)
  {
    held.put("escrow", amount)
  }

  handler release(to: Address, amount: u128) in Open -> Released
    by role Arbiter
    uses write(held), send(native), emit(Released)
  {
    let c = held.take("escrow", amount)
    emit Released("escrow")
    send native to to <- c
  }
}
"#;

const ALL_TYPES_CCL: &str = r#"
contract AllTypes {
  asset Coin: u128
  asset Native: u128
  role Minter
  states Open | Closed
  initial Open

  storage {
    data: Map<bytes, Coin>
    decimals: Map<i64, u128>
    misc: Option<Vault<Native>>
  }

  handler types(
    unit: unit,
    flag: bool,
    small: u8,
    delta: i64,
    price: Decimal<2>,
    raw: bytes,
    label: text,
    owner: Address,
    remote: Address@base,
    coin: Coin,
    v: Vault<Native>,
    minter: Cap<Minter>,
    table: Map<text, u128>,
    items: BoundedVec<u8, 32>,
    maybe: Option<text>,
    outcome: Result<bool, text>
  )
    by role Minter
    uses read(data), now
  {
    let _unused = 1
  }

  handler put_data(key: bytes, amount: u128)
    by anyone
    uses write(data)
  {
    data.put(key, amount)
  }

  handler mint(amount: u128)
    by role Minter
    uses write(data)
  {
    data.put(b"07", Coin.mint(cap, amount))
  }

  handler get_data(key: bytes)
    by anyone
    uses read(data), emit(Got)
  {
    let value = data.get(key)
    emit Got(key, value)
  }

  handler merge(a: u128, b: u128)
    by anyone
    uses write(data)
  {
    let sum = Coin.merge(a, b)
    data.put(b"09", sum)
  }

  handler calc(a: u128, b: u128) in Open -> Closed
    by anyone
    uses emit(Calc), now
  {
    let x = a - b
    let y = x < b
    let z = !y
    let both = y && true
    let either = y || false
    emit Calc(x, y, z, true, -3, "note", b"0a0b", sender, both, either)
  }

  handler send_out(to: Address, amount: u128)
    by role Minter
    uses send(native)
  {
    let c = Coin.mint(cap, amount)
    send native to to <- c
  }
}
"#;

const STORAGE_VALUES_CCL: &str = r#"
contract StorageValues {
  storage {
    labels: Map<text, text>
    flags: Map<text, bool>
  }

  handler set_label(key: text, value: text)
    by anyone
    uses write(labels)
  {
    labels.put(key, value)
  }

  handler get_label(key: text)
    by anyone
    uses read(labels), emit(LabelRead)
  {
    let value = labels.get(key)
    emit LabelRead(value)
  }

  handler put_wrong_label(key: text, amount: u128)
    by anyone
    uses write(labels)
  {
    labels.put(key, amount)
  }

  handler set_flag(key: text, value: bool)
    by anyone
    uses write(flags)
  {
    flags.put(key, value)
  }

  handler get_flag(key: text)
    by anyone
    uses read(flags), emit(FlagRead)
  {
    let value = flags.get(key)
    emit FlagRead(value)
  }
}
"#;

const BRANCH_CCL: &str = r#"
contract Branch {
  storage {
    state: Map<text, bool>
  }

  handler run(flag: bool, amount: u128)
    by anyone
    uses write(state), emit(Ran)
  {
    if flag {
      let x = amount + 1
      state.put("flag", true)
      emit Ran(x)
    } else {
      let y = amount - 1
      state.put("flag", false)
      emit Ran(y)
    }
  }
}
"#;

const MESSAGING_CCL: &str = r#"
contract Messaging {
  asset Native: u128

  handler notify(target: Address)
    by anyone
    uses send(notify)
  {
    send notify to target
  }

  handler ping()
    by anyone
    uses send(ping)
  {
    send ping to "0xcontract"
  }

  handler pay(target: text, amount: u128)
    by anyone
    uses send(native)
  {
    send native to target asset Native(amount)
  }

  handler pay_sender(amount: u128)
    by anyone
    uses send(native)
  {
    send native to sender asset Native(amount + 1)
  }

  handler donate()
    by anyone
    uses send(native)
  {
    send native to "0xcharity" asset Native(7)
  }
}
"#;

const HASH_CCL: &str = r#"
contract Hash {
  handler digest(label: text)
    by anyone
    uses emit(Digest)
  {
    let from_text = sha256(label)
    let from_bytes = sha256(b"616263")
    let chained = sha256(sha256("abc"))
    emit Digest(from_text, from_bytes, chained)
  }

  handler bad(amount: u128)
    by anyone
    uses emit(Bad)
  {
    let digest = sha256(amount)
    emit Bad(digest)
  }
}
"#;

const REVERT_CCL: &str = r#"
contract Halt {
  handler stop(reason: text)
    by anyone
    uses emit(AboutToStop)
  {
    emit AboutToStop(reason)
    revert "stopped by guard"
  }

  handler stop_if(flag: bool)
    by anyone
    uses emit(Mark)
  {
    if flag {
      revert "branch stop"
    } else {
      emit Mark("ok")
    }
  }
}
"#;

const SYSTEM_CCL: &str = r#"
contract System {
  handler read_env()
    by anyone
    uses now, emit(Env)
  {
    let id = contract_id
    let height = block_height
    let timestamp = now
    emit Env(id, height, timestamp)
  }

  handler after(deadline: u128)
    by anyone
    uses now, emit(After)
  {
    let flag = deadline < now
    emit After(flag)
  }
}
"#;

const LOGIC_CCL: &str = r#"
contract Logic {
  handler ops(a: bool, b: bool)
    by anyone
    uses emit(Ops)
  {
    let both = a && b
    let either = a || b
    let negated = !a
    let combined = !(a && b) || false
    emit Ops(both, either, negated, combined)
  }

  handler bad_input(a: bool, amount: u128)
    by anyone
    uses emit(Bad)
  {
    let flag = a && amount
    emit Bad(flag)
  }

  handler eager(amount: u128)
    by anyone
    uses emit(Eager)
  {
    let flag = true || amount
    emit Eager(flag)
  }
}
"#;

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

fn assert_lean_accepts(name: &str, contract: &CoreContract) {
    let Some(cli) = lean_cli() else {
        if std::env::var("CANVAS_REQUIRE_LEAN").as_deref() == Ok("1") {
            panic!("CANVAS_REQUIRE_LEAN=1 but the Lean core_cli runner is not available");
        }
        eprintln!("skipping Lean checker for CCL contract '{name}'");
        return;
    };
    let bytes = contract.canonical_bytes().unwrap();
    let run = run_lean_checker(&cli, &bytes).unwrap();
    assert!(
        run.report.accepted(),
        "Lean checker refused CCL contract '{name}': {:?}",
        run.report
    );
    assert_eq!(run.exit_code, Some(0));
    eprintln!(
        "ccl -> core -> Lean checker accepted '{name}' ({} canonical CBOR bytes)",
        bytes.len()
    );
}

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

fn expected_token_core() -> CoreContract {
    CoreContract::new("Token")
        .with_assets(vec![AssetDecl {
            name: "Coin".to_string(),
            kind: AssetKind::Coin,
        }])
        .with_roles(&["Minter"])
        .with_storage(vec![StorageField {
            name: "balances".to_string(),
            ty: CoreType::Map {
                key: Box::new(addr_ty()),
                value: Box::new(CoreType::Asset("Coin".to_string())),
                max_entries: None,
            },
        }])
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

fn expected_escrow_core() -> CoreContract {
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
            body: vec![Stmt::PutStorage {
                map: "held".to_string(),
                key: lit(Literal::Text("escrow".to_string())),
                value: param_op(0),
            }],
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

#[test]
fn token_text_parses_prints_canonically_and_lowers_to_coreir() {
    let contract = parse_contract(TOKEN_CCL).unwrap();
    assert_eq!(contract.canonical_text(), TOKEN_CANONICAL);

    // Canonical text is a fixed point: parse(print(ast)) == ast.
    let reparsed = parse_contract(&contract.canonical_text()).unwrap();
    assert_eq!(reparsed, contract);
    assert_eq!(reparsed.canonical_text(), TOKEN_CANONICAL);
    assert_eq!(reparsed.text_hash(), contract.text_hash());
    assert!(contract.text_hash().starts_with("sha256:"));

    // Comments and whitespace are not part of the tree or the text hash.
    let reformatted = TOKEN_CCL.replace(
        "// Resurgence-style token from docs/plan/LANGUAGE_CORE_DESIGN.md",
        "/* another comment */",
    );
    let reformatted = reformatted.replace('\n', "\n\n");
    assert_eq!(
        parse_contract(&reformatted).unwrap().text_hash(),
        contract.text_hash()
    );

    // Changing the contract changes the hash.
    let changed = TOKEN_CCL.replace("amount: u128", "amount: u64");
    assert_ne!(
        parse_contract(&changed).unwrap().text_hash(),
        contract.text_hash()
    );

    let core = contract.to_core().unwrap();
    assert_eq!(core, expected_token_core());
    assert_lean_accepts("Token", &core);
}

#[test]
fn escrow_text_lowers_to_coreir_and_runs_on_the_interpreter() {
    let contract = parse_contract(ESCROW_CCL).unwrap();
    assert_eq!(contract.canonical_text(), ESCROW_CANONICAL);
    assert_eq!(parse_contract(ESCROW_CANONICAL).unwrap(), contract);

    let core = contract.to_core().unwrap();
    assert_eq!(core, expected_escrow_core());
    assert_lean_accepts("Escrow", &core);

    let mut interpreter = Interpreter::new(core);
    let buyer = Caller {
        address: Some("0xbuyer".to_string()),
        actors: BTreeMap::from([("buyer".to_string(), "0xbuyer".to_string())]),
        ..Caller::default()
    };
    let intruder = Caller::anyone().with_address("0xstranger");
    let arbiter = Caller::anyone().with_role("Arbiter");
    let escrow = Value::Text("escrow".to_string());

    assert_eq!(
        interpreter
            .call("deposit", &[Value::UInt(50)], &intruder)
            .unwrap_err(),
        AbortReason::Unauthorized("deposit".to_string())
    );
    interpreter
        .call("deposit", &[Value::UInt(50)], &buyer)
        .unwrap();
    assert_eq!(interpreter.balance("held", &escrow).unwrap(), 50);

    let outcome = interpreter
        .call(
            "release",
            &[Value::Text("seller".to_string()), Value::UInt(20)],
            &arbiter,
        )
        .unwrap();
    assert_eq!(outcome.state.as_deref(), Some("Released"));
    assert_eq!(outcome.events.len(), 1);
    assert_eq!(outcome.events[0].event, "Released");
    assert_eq!(outcome.sends.len(), 1);
    assert_eq!(outcome.sends[0].route, "native");
    assert_eq!(outcome.sends[0].asset.as_deref(), Some("Native"));
    assert_eq!(outcome.sends[0].amount, Some(20));
    assert_eq!(
        outcome.sends[0].recipient,
        Value::Text("seller".to_string())
    );
    assert_eq!(interpreter.balance("held", &escrow).unwrap(), 30);

    assert_eq!(
        interpreter
            .call(
                "release",
                &[Value::Text("seller".to_string()), Value::UInt(30)],
                &arbiter,
            )
            .unwrap_err(),
        AbortReason::WrongState {
            handler: "release".to_string(),
            expected: "Open".to_string(),
            actual: "Released".to_string(),
        }
    );
}

#[test]
fn token_text_on_the_interpreter_conserves_balances() {
    let (_, core) = compile_text(TOKEN_CCL).unwrap();
    let mut interpreter = Interpreter::new(core);
    let minter = Caller::anyone().with_role("Minter");
    let alice = Caller::anyone().with_address("alice");
    let stranger = Caller::anyone().with_address("mallory");
    let alice_key = Value::Text("alice".to_string());
    let bob_key = Value::Text("bob".to_string());

    interpreter
        .call("mint", &[alice_key.clone(), Value::UInt(100)], &minter)
        .unwrap();
    interpreter
        .call("transfer", &[bob_key.clone(), Value::UInt(40)], &alice)
        .unwrap();
    assert_eq!(interpreter.balance("balances", &alice_key).unwrap(), 60);
    assert_eq!(interpreter.balance("balances", &bob_key).unwrap(), 40);

    assert_eq!(
        interpreter
            .call("transfer", &[bob_key.clone(), Value::UInt(1_000)], &alice,)
            .unwrap_err(),
        AbortReason::InsufficientBalance {
            map: "balances".to_string(),
            available: 60,
            requested: 1_000,
        }
    );
    assert_eq!(
        interpreter
            .call("mint", &[bob_key.clone(), Value::UInt(5)], &stranger)
            .unwrap_err(),
        AbortReason::Unauthorized("mint".to_string())
    );
    assert_eq!(interpreter.balance("balances", &alice_key).unwrap(), 60);
}

#[test]
fn all_types_text_roundtrips_and_lowers_to_checked_coreir() {
    let contract = parse_contract(ALL_TYPES_CCL).unwrap();
    let canonical = contract.canonical_text();
    assert_eq!(parse_contract(&canonical).unwrap(), contract);
    assert_eq!(
        parse_contract(&canonical).unwrap().canonical_text(),
        canonical
    );

    let core = contract.to_core().unwrap();
    assert_eq!(core.initial_state.as_deref(), Some("Open"));
    // Every CoreType variant from the text survives lowering.
    let types_handler = core.handler("types").unwrap();
    assert_eq!(types_handler.params.len(), 16);
    assert_eq!(
        types_handler.params[13].ty,
        CoreType::BoundedVec {
            element: Box::new(CoreType::UInt { bits: 8 }),
            max_len: 32,
        }
    );
    assert_eq!(
        types_handler.params[12].ty,
        CoreType::Map {
            key: Box::new(CoreType::Text),
            value: Box::new(CoreType::UInt { bits: 128 }),
            max_entries: None,
        }
    );
    let calc = core.handler("calc").unwrap();
    assert_eq!(calc.in_state.as_deref(), Some("Open"));
    assert_eq!(calc.next_state.as_deref(), Some("Closed"));
    let mut saw_sub = false;
    let mut saw_lt = false;
    let mut saw_not = false;
    let mut saw_and = false;
    let mut saw_or = false;
    for stmt in &calc.body {
        if let Stmt::Bind { expr, .. } = stmt {
            match expr {
                ExprKind::CheckedBinOp {
                    op: BinaryOp::Sub, ..
                } => saw_sub = true,
                ExprKind::Compare {
                    op: CompareOp::Lt, ..
                } => saw_lt = true,
                ExprKind::Not { .. } => saw_not = true,
                ExprKind::And { .. } => saw_and = true,
                ExprKind::Or { .. } => saw_or = true,
                _ => {}
            }
        }
    }
    assert!(saw_sub && saw_lt && saw_not && saw_and && saw_or);
    assert_eq!(core.handler("merge").unwrap().body.len(), 2);
    assert_eq!(core.handler("send_out").unwrap().sends.len(), 1);
    assert_lean_accepts("AllTypes", &core);

    // Run put/mint/merge/get on the interpreter too.
    let mut interpreter = Interpreter::new(core);
    let minter = Caller::anyone().with_role("Minter");
    interpreter
        .call(
            "put_data",
            &[Value::Bytes(vec![1, 2]), Value::UInt(5)],
            &Caller::anyone(),
        )
        .unwrap();
    interpreter
        .call("mint", &[Value::UInt(5)], &minter)
        .unwrap();
    interpreter
        .call(
            "merge",
            &[Value::UInt(2), Value::UInt(3)],
            &Caller::anyone(),
        )
        .unwrap();
    assert_eq!(
        interpreter
            .balance("data", &Value::Bytes(vec![0x07]))
            .unwrap(),
        5
    );
    assert_eq!(
        interpreter
            .balance("data", &Value::Bytes(vec![0x09]))
            .unwrap(),
        5
    );
    let outcome = interpreter
        .call(
            "calc",
            &[Value::UInt(7), Value::UInt(4)],
            &Caller::anyone().with_address("alice"),
        )
        .unwrap();
    assert_eq!(outcome.state.as_deref(), Some("Closed"));
    // emit Calc(x, y, z, true, -3, "note", b"0a0b", sender)
    assert_eq!(outcome.events.len(), 1);
    assert_eq!(outcome.events[0].data[0], Value::UInt(3));
    assert_eq!(outcome.events[0].data[1], Value::Bool(true));
    assert_eq!(outcome.events[0].data[2], Value::Bool(false));
    assert_eq!(outcome.events[0].data[4], Value::Int(-3));
    assert_eq!(outcome.events[0].data[6], Value::Bytes(vec![0x0a, 0x0b]));
}

fn lower_error(source: &str) -> String {
    compile_text(source).unwrap_err().to_string()
}

#[test]
fn source_level_rules_refuse_bad_programs_with_clear_messages() {
    // Dropped linear asset: forget balances.put(to, c).
    let dropped = TOKEN_CCL.replace(
        "    balances.put(to, c)                     // forget this line and it won't compile\n",
        "",
    );
    assert!(
        lower_error(&dropped).contains("linear value `c` is never used (dropped)"),
        "{}",
        lower_error(&dropped)
    );

    // Reused linear asset: put the same coin twice.
    let reused = TOKEN_CCL.replace(
        "    balances.put(to, c)                     // forget this line and it won't compile\n",
        "    balances.put(to, c)\n    balances.put(to, c)\n",
    );
    assert!(
        lower_error(&reused).contains("linear value `c` is used more than once"),
        "{}",
        lower_error(&reused)
    );

    // Copying a linear value with `let`.
    let copied = TOKEN_CCL.replace(
        "    balances.put(to, c)                     // forget this line and it won't compile\n",
        "    let d = c\n    balances.put(to, d)\n",
    );
    assert!(
        lower_error(&copied).contains("linear value `c` cannot be copied with `let`"),
        "{}",
        lower_error(&copied)
    );

    // Mint without a role capability in scope.
    let mint_anyone = TOKEN_CCL.replace(
        "by role Minter                          // brings `cap: Cap<Minter>` into scope",
        "by anyone",
    );
    assert!(
        lower_error(&mint_anyone).contains("`cap` is not in scope"),
        "{}",
        lower_error(&mint_anyone)
    );

    // Mint with something other than `cap`.
    let mint_bad_cap = TOKEN_CCL.replace("Coin.mint(cap, amount)", "Coin.mint(amount, amount)");
    assert!(
        lower_error(&mint_bad_cap).contains("must be `cap`"),
        "{}",
        lower_error(&mint_bad_cap)
    );

    // Undeclared asset.
    let unknown_asset = TOKEN_CCL.replace("Coin.mint(cap, amount)", "Gold.mint(cap, amount)");
    assert!(
        lower_error(&unknown_asset).contains("`Gold` is not a declared asset"),
        "{}",
        lower_error(&unknown_asset)
    );

    // Undeclared storage map.
    let unknown_map = TOKEN_CCL.replace("balances.put(to, c)", "ghost.put(to, c)");
    assert!(
        lower_error(&unknown_map).contains("storage map `ghost` is not declared"),
        "{}",
        lower_error(&unknown_map)
    );

    // `put` without the write effect.
    let no_write = TOKEN_CCL.replace("uses write(balances)", "uses read(balances)");
    let error = lower_error(&no_write);
    assert!(
        error.contains("must declare `write(balances)` in `uses`"),
        "{}",
        error
    );

    // `.take` without read or write effect.
    let take_no_effect = ESCROW_CCL.replace(
        "uses write(held), send(native), emit(Released)",
        "uses send(native), emit(Released)",
    );
    let error = lower_error(&take_no_effect);
    assert!(
        error.contains("must declare `read(held)` or `write(held)` in `uses`"),
        "{}",
        error
    );

    // Missing emit effect.
    let no_emit = ESCROW_CCL.replace(
        "uses write(held), send(native), emit(Released)",
        "uses write(held), send(native)",
    );
    let error = lower_error(&no_emit);
    assert!(
        error.contains("must declare `emit(Released)` in `uses`"),
        "{}",
        error
    );

    // Missing send effect.
    let no_send = ESCROW_CCL.replace(
        "uses write(held), send(native), emit(Released)",
        "uses write(held), emit(Released)",
    );
    let error = lower_error(&no_send);
    assert!(
        error.contains("must declare `send(native)` in `uses`"),
        "{}",
        error
    );

    // `uses` names an undeclared storage field.
    let ghost_effect = TOKEN_CCL.replace("uses write(balances)", "uses write(ghost)");
    let error = lower_error(&ghost_effect);
    assert!(
        error.contains("storage field `ghost` is not declared"),
        "{}",
        error
    );

    // Unknown role.
    let unknown_role = TOKEN_CCL.replace(
        "by role Minter                          // brings `cap: Cap<Minter>` into scope",
        "by role Owner",
    );
    assert!(
        lower_error(&unknown_role).contains("role `Owner` is not declared"),
        "{}",
        lower_error(&unknown_role)
    );

    // Undeclared state.
    let bad_state = ESCROW_CCL.replace("in Open -> Released", "in Open -> Bogus");
    assert!(
        lower_error(&bad_state).contains("state `Bogus` which is not declared"),
        "{}",
        lower_error(&bad_state)
    );

    // Initial state not declared.
    let bad_initial = ESCROW_CCL.replace(
        "states Open | Released | Refunded",
        "states Open | Released | Refunded\n  initial Missing",
    );
    assert!(
        lower_error(&bad_initial).contains("initial state `Missing` is not declared"),
        "{}",
        lower_error(&bad_initial)
    );

    // Statements after a send are refused (messages queue after the body).
    let after_send = ESCROW_CCL.replace(
        "    send native to to <- c\n",
        "    send native to to <- c\n    emit Released(\"escrow\")\n",
    );
    assert!(
        lower_error(&after_send).contains("statements cannot follow a `send`"),
        "{}",
        lower_error(&after_send)
    );

    // Sending a non-linear value.
    let send_param = ESCROW_CCL.replace("send native to to <- c", "send native to to <- amount");
    let error = lower_error(&send_param);
    assert!(
        error.contains("`send` value must be a linear asset value"),
        "{}",
        error
    );

    // Unknown names and reserved parameter names.
    let unknown_name = TOKEN_CCL.replace("balances.put(to, c)", "balances.put(bogus, c)");
    assert!(
        lower_error(&unknown_name).contains("unknown name `bogus`"),
        "{}",
        lower_error(&unknown_name)
    );
    let reserved = TOKEN_CCL.replace("amount: u128)", "sender: u128)");
    assert!(
        lower_error(&reserved).contains("`sender` is reserved"),
        "{}",
        lower_error(&reserved)
    );

    // Duplicate handler.
    let duplicate_handler = TOKEN_CCL.replacen(
        "  handler mint(to: Address, amount: u128)",
        "  handler transfer(to: Address, amount: u128)\n    by anyone\n    uses write(balances)\n  {\n    balances.put(to, amount)\n  }\n\n  handler mint(to: Address, amount: u128)",
        1,
    );
    assert!(
        lower_error(&duplicate_handler).contains("handler `transfer` is declared more than once"),
        "{}",
        lower_error(&duplicate_handler)
    );

    // Redeclaring a local name.
    let redefined = TOKEN_CCL.replace(
        "    balances.put(to, c)                     // forget this line and it won't compile\n",
        "    let c = amount\n    balances.put(to, c)\n",
    );
    assert!(
        lower_error(&redefined).contains("name `c` is already defined"),
        "{}",
        lower_error(&redefined)
    );

    // `cap` used outside mint.
    let cap_misuse = TOKEN_CCL.replace(
        "    balances.put(to, Coin.mint(cap, amount))",
        "    let x = cap\n    balances.put(to, Coin.mint(cap, amount))",
    );
    assert!(
        lower_error(&cap_misuse).contains("`cap` is only valid"),
        "{}",
        lower_error(&cap_misuse)
    );

    // Asset unit type must be u128 in CoreIR v1.
    let bad_unit = TOKEN_CCL.replace("asset Coin: u128", "asset Coin: u64");
    assert!(
        lower_error(&bad_unit).contains("must declare unit type `u128`"),
        "{}",
        lower_error(&bad_unit)
    );

    // Unknown type name.
    let bad_type = TOKEN_CCL.replace(
        "balances: Map<Address, Coin>",
        "balances: Map<Address, Gold>",
    );
    assert!(
        lower_error(&bad_type).contains("unknown type `Gold`"),
        "{}",
        lower_error(&bad_type)
    );
}

#[test]
fn parser_errors_have_positions_and_name_unsupported_clauses() {
    // Missing `by`.
    let error =
        parse_contract("contract X {\n  handler h()\n    uses now\n  {\n  }\n}\n").unwrap_err();
    assert!(
        error.to_string().contains("missing a `by` clause"),
        "{error}"
    );

    // Missing `uses`.
    let error =
        parse_contract("contract X {\n  handler h()\n    by anyone\n  {\n  }\n}\n").unwrap_err();
    assert!(
        error.to_string().contains("missing a `uses` clause"),
        "{error}"
    );

    // `invariant` is contract-level (not a handler clause).
    let error = parse_contract(
        "contract X {\n  handler h()\n    by anyone\n    uses now\n    invariant true\n  {\n  }\n}\n",
    )
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("`invariant` is a contract-level storage clause"),
        "{error}"
    );
    let error = parse_contract(
        "contract X {\n  handler h()\n    by anyone\n    uses now\n    limit amount <= 10 per month\n  {\n  }\n}\n",
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("unknown limit period `month`"),
        "{error}"
    );

    // Syntax error positions are line:col.
    let error =
        parse_contract("contract X {\n  storage {\n    x: Map<text, u128\n  }\n}\n").unwrap_err();
    assert!(error.line >= 3, "{error}");
    assert!(error.to_string().starts_with("line "), "{error}");

    // Unknown contract item.
    let error = parse_contract("contract X {\n  wallet Foo\n}\n").unwrap_err();
    assert!(
        error.to_string().contains("unknown contract item `wallet`"),
        "{error}"
    );

    // Logical operators require a right-hand operand.
    let error = parse_contract(
        "contract X {\n  handler h(a: bool, b: bool)\n    by anyone\n    uses now\n  {\n    let x = a &&\n  }\n}\n",
    )
    .unwrap_err();
    assert!(error.to_string().contains("expected expression"), "{error}");

    // Bare calls are rejected in favour of method calls.
    let error = parse_contract(
        "contract X {\n  handler h()\n    by anyone\n    uses now\n  {\n    let x = take(a)\n  }\n}\n",
    )
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("bare call `take(...)` is not supported"),
        "{error}"
    );
}

#[test]
fn expression_precedence_and_parentheses_roundtrip_through_canonical_text() {
    let source = r#"
contract Calc {
  handler run(a: u128, b: u128, c: u128)
    by anyone
    uses emit(Calc)
  {
    let x = (a + b) * c
    let y = a + b * c
    let z = !(x < y) && false
    let w = x < y || !true && false
    emit Calc(x, y, z, w, -42, "a\"b\\c\n", b"00ff")
  }
}
"#;
    let contract = parse_contract(source).unwrap();
    let canonical = contract.canonical_text();
    assert!(canonical.contains("let x = (a + b) * c"), "{canonical}");
    assert!(canonical.contains("let y = a + b * c"), "{canonical}");
    assert!(
        canonical.contains("let z = !(x < y) && false"),
        "{canonical}"
    );
    assert!(
        canonical.contains("let w = x < y || !true && false"),
        "{canonical}"
    );
    assert!(canonical.contains(r#""a\"b\\c\n""#), "{canonical}");
    assert!(canonical.contains("b\"00ff\""), "{canonical}");
    assert!(canonical.contains("-42"), "{canonical}");
    assert_eq!(parse_contract(&canonical).unwrap(), contract);

    let core = contract.to_core().unwrap();
    let run = core.handler("run").unwrap();
    // x = (a + b) * c: bind 0 = a + b, bind 1 = bind0 * c
    // y = a + b * c: bind 2 = b * c, bind 3 = a + bind2
    assert!(matches!(
        &run.body[0],
        Stmt::Bind {
            result: ValueId(0),
            expr: ExprKind::CheckedBinOp {
                op: BinaryOp::Add,
                ..
            },
            ..
        }
    ));
    assert!(matches!(
        &run.body[1],
        Stmt::Bind {
            result: ValueId(1),
            expr: ExprKind::CheckedBinOp {
                op: BinaryOp::Mul,
                left: Operand::Var(ValueId(0)),
                ..
            },
            ..
        }
    ));
    assert!(matches!(
        &run.body[2],
        Stmt::Bind {
            result: ValueId(2),
            expr: ExprKind::CheckedBinOp {
                op: BinaryOp::Mul,
                ..
            },
            ..
        }
    ));
    assert!(matches!(
        &run.body[3],
        Stmt::Bind {
            result: ValueId(3),
            expr: ExprKind::CheckedBinOp {
                op: BinaryOp::Add,
                right: Operand::Var(ValueId(2)),
                ..
            },
            ..
        }
    ));
    // z = !(x < y) && false: compare (4), not (5), and (6).
    assert!(matches!(
        &run.body[4],
        Stmt::Bind {
            result: ValueId(4),
            expr: ExprKind::Compare { .. },
            ..
        }
    ));
    assert!(matches!(
        &run.body[5],
        Stmt::Bind {
            result: ValueId(5),
            expr: ExprKind::Not { .. },
            ..
        }
    ));
    assert!(matches!(
        &run.body[6],
        Stmt::Bind {
            result: ValueId(6),
            expr: ExprKind::And {
                right: Operand::Lit(Literal::Bool(false)),
                ..
            },
            ..
        }
    ));
    // w = x < y || !true && false: compare (7), not (8), and (9), or (10).
    assert!(matches!(
        &run.body[7],
        Stmt::Bind {
            result: ValueId(7),
            expr: ExprKind::Compare { .. },
            ..
        }
    ));
    assert!(matches!(
        &run.body[8],
        Stmt::Bind {
            result: ValueId(8),
            expr: ExprKind::Not { .. },
            ..
        }
    ));
    assert!(matches!(
        &run.body[9],
        Stmt::Bind {
            result: ValueId(9),
            expr: ExprKind::And { .. },
            ..
        }
    ));
    assert!(matches!(
        &run.body[10],
        Stmt::Bind {
            result: ValueId(10),
            expr: ExprKind::Or { .. },
            ..
        }
    ));
}

#[test]
fn coreir_prints_back_to_canonical_ccl_for_all_contracts() {
    for (name, source) in [
        ("Token", TOKEN_CCL),
        ("Escrow", ESCROW_CCL),
        ("AllTypes", ALL_TYPES_CCL),
        ("Precedence", PRECEDENCE_CCL),
        ("StorageValues", STORAGE_VALUES_CCL),
        ("Branch", BRANCH_CCL),
        ("Messaging", MESSAGING_CCL),
        ("System", SYSTEM_CCL),
        ("Halt", REVERT_CCL),
        ("Hash", HASH_CCL),
    ] {
        let (_, core) = compile_text(source).unwrap();
        let text = core_to_text(&core).unwrap_or_else(|error| panic!("{name}: {error}"));
        let (tree, lowered) = compile_text(&text)
            .unwrap_or_else(|error| panic!("{name}: printed text failed: {error}\n{text}"));
        assert_eq!(lowered, core, "{name}: CoreIR round-trip");
        assert_eq!(
            lowered.core_ir_hash().unwrap(),
            core.core_ir_hash().unwrap(),
            "{name}: core hash"
        );
        assert_eq!(tree.canonical_text(), text, "{name}: canonical fixed point");
        assert_eq!(
            parse_contract(&text).unwrap(),
            tree,
            "{name}: AST round-trip"
        );
        assert_eq!(
            parse_contract(&tree.canonical_text()).unwrap().text_hash(),
            tree.text_hash(),
            "{name}: text hash fixed point"
        );
        assert_lean_accepts(name, &lowered);
        eprintln!(
            "core -> CCL text -> core round-trip ok for '{name}' ({} lines, {})",
            text.lines().count(),
            tree.text_hash()
        );
    }
}

const PRECEDENCE_CCL: &str = r#"
contract Calc {
  handler run(a: u128, b: u128, c: u128)
    by anyone
    uses emit(Calc)
  {
    let x = (a + b) * c
    let y = a + b * c
    let z = !(x < y) && false
    let w = (x < y) || !true && false
    emit Calc(x, y, z, w, -42, "a\"b\\c\n", b"00ff", sender)
  }
}
"#;

#[test]
fn text_and_bool_storage_records_roundtrip_and_overwrite() {
    let (_, core) = compile_text(STORAGE_VALUES_CCL).unwrap();
    assert_lean_accepts("StorageValues", &core);
    let text = core_to_text(&core).unwrap();
    let (tree, lowered) = compile_text(&text).unwrap();
    assert_eq!(lowered, core);
    assert_eq!(tree.canonical_text(), text);
    assert!(text.contains("labels: Map<text, text>"), "{text}");
    assert!(text.contains("flags: Map<text, bool>"), "{text}");

    let mut interpreter = Interpreter::new(core);
    let anyone = Caller::anyone();

    // Missing scalar entries return typed defaults.
    let missing_label = interpreter
        .call("get_label", &[Value::Text("none".into())], &anyone)
        .unwrap();
    assert_eq!(
        missing_label.events[0].data,
        vec![Value::Text(String::new())]
    );
    let missing_flag = interpreter
        .call("get_flag", &[Value::Text("none".into())], &anyone)
        .unwrap();
    assert_eq!(missing_flag.events[0].data, vec![Value::Bool(false)]);

    // put overwrites scalar entries instead of accumulating.
    interpreter
        .call(
            "set_label",
            &[Value::Text("greeting".into()), Value::Text("hello".into())],
            &anyone,
        )
        .unwrap();
    interpreter
        .call(
            "set_label",
            &[Value::Text("greeting".into()), Value::Text("world".into())],
            &anyone,
        )
        .unwrap();
    let label = interpreter
        .call("get_label", &[Value::Text("greeting".into())], &anyone)
        .unwrap();
    assert_eq!(label.events[0].data, vec![Value::Text("world".into())]);
    assert_eq!(
        interpreter
            .storage_value("labels", &Value::Text("greeting".into()))
            .unwrap(),
        Value::Text("world".into())
    );

    interpreter
        .call(
            "set_flag",
            &[Value::Text("ready".into()), Value::Bool(true)],
            &anyone,
        )
        .unwrap();
    interpreter
        .call(
            "set_flag",
            &[Value::Text("ready".into()), Value::Bool(false)],
            &anyone,
        )
        .unwrap();
    let flag = interpreter
        .call("get_flag", &[Value::Text("ready".into())], &anyone)
        .unwrap();
    assert_eq!(flag.events[0].data, vec![Value::Bool(false)]);
    assert_eq!(
        interpreter
            .storage_value("flags", &Value::Text("ready".into()))
            .unwrap(),
        Value::Bool(false)
    );

    // Runtime type mismatches abort atomically and leave the text entry intact.
    let mismatch = interpreter
        .call(
            "put_wrong_label",
            &[Value::Text("greeting".into()), Value::UInt(7)],
            &anyone,
        )
        .unwrap_err();
    assert_eq!(
        mismatch,
        AbortReason::TypeMismatch {
            expected: "text",
            found: "uint"
        }
    );
    assert_eq!(
        interpreter
            .storage_value("labels", &Value::Text("greeting".into()))
            .unwrap(),
        Value::Text("world".into())
    );
}

#[test]
fn if_statements_parse_print_lower_and_branch_at_runtime() {
    let contract = parse_contract(BRANCH_CCL).unwrap();
    let canonical = contract.canonical_text();
    assert!(
        canonical.contains("    if flag {\n      let x = amount + 1"),
        "{canonical}"
    );
    assert!(
        canonical.contains("    } else {\n      let y = amount - 1"),
        "{canonical}"
    );
    assert_eq!(parse_contract(&canonical).unwrap(), contract);
    assert_eq!(
        parse_contract(&canonical).unwrap().canonical_text(),
        canonical
    );

    let core = contract.to_core().unwrap();
    let run = core.handler("run").unwrap();
    assert_eq!(run.body.len(), 1);
    match &run.body[0] {
        Stmt::If {
            condition,
            then_body,
            else_body,
        } => {
            assert_eq!(condition, &Operand::Param(0));
            assert_eq!(then_body.len(), 3);
            assert_eq!(else_body.len(), 3);
            assert!(matches!(
                &then_body[0],
                Stmt::Bind {
                    result: ValueId(0),
                    expr: ExprKind::CheckedBinOp {
                        op: BinaryOp::Add,
                        ..
                    },
                    ..
                }
            ));
            assert!(matches!(
                &else_body[0],
                Stmt::Bind {
                    result: ValueId(1),
                    expr: ExprKind::CheckedBinOp {
                        op: BinaryOp::Sub,
                        ..
                    },
                    ..
                }
            ));
        }
        other => panic!("expected if statement, got {other:?}"),
    }
    assert_lean_accepts("Branch", &core);
    let text = core_to_text(&core).unwrap();
    let (reparsed, lowered) = compile_text(&text).unwrap();
    assert_eq!(lowered, core);
    assert_eq!(reparsed.canonical_text(), text);

    let mut interpreter = Interpreter::new(core);
    let anyone = Caller::anyone();
    let taken = interpreter
        .call("run", &[Value::Bool(true), Value::UInt(5)], &anyone)
        .unwrap();
    assert_eq!(taken.events[0].event, "Ran");
    assert_eq!(taken.events[0].data, vec![Value::UInt(6)]);
    assert_eq!(
        interpreter
            .storage_value("state", &Value::Text("flag".into()))
            .unwrap(),
        Value::Bool(true)
    );
    let not_taken = interpreter
        .call("run", &[Value::Bool(false), Value::UInt(5)], &anyone)
        .unwrap();
    assert_eq!(not_taken.events[0].data, vec![Value::UInt(4)]);
    assert_eq!(
        interpreter
            .storage_value("state", &Value::Text("flag".into()))
            .unwrap(),
        Value::Bool(false)
    );
    let bad_condition = interpreter
        .call("run", &[Value::UInt(1), Value::UInt(5)], &anyone)
        .unwrap_err();
    assert_eq!(
        bad_condition,
        AbortReason::TypeMismatch {
            expected: "bool",
            found: "uint"
        }
    );
}

#[test]
fn if_source_rules_refuse_sends_after_send_and_linear_branch_abuse() {
    let without_else = BRANCH_CCL.replace("} else {\n      let y = amount - 1\n      state.put(\"flag\", false)\n      emit Ran(y)\n    }", "}");
    let error = parse_contract(&without_else).unwrap_err().to_string();
    assert!(error.contains("expected `else"), "{error}");

    let send_inside = r#"
contract BadSend {
  handler go(flag: bool, amount: u128)
    by anyone
    uses send(native)
  {
    if flag {
      send native to sender <- amount
    } else {
    }
  }
}
"#;
    let error = parse_contract(send_inside)
        .unwrap()
        .to_core()
        .unwrap_err()
        .to_string();
    assert!(error.contains("`send` inside an `if` branch"), "{error}");

    let outer_linear = r#"
contract OuterLinear {
  asset Coin: u128
  storage {
    balances: Map<Address, Coin>
  }
  handler spend(flag: bool, to: Address, amount: u128)
    by anyone
    uses write(balances)
  {
    let c = balances.take(sender, amount)
    if flag {
      balances.put(to, c)
    } else {
      balances.put(to, c)
    }
  }
}
"#;
    let error = parse_contract(outer_linear)
        .unwrap()
        .to_core()
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("outer linear value `c` cannot be consumed inside an `if` branch"),
        "{error}"
    );

    let dropped_local = r#"
contract DroppedLocal {
  asset Coin: u128
  storage {
    balances: Map<Address, Coin>
  }
  handler take(flag: bool, amount: u128)
    by anyone
    uses write(balances)
  {
    if flag {
      let c = balances.take(sender, amount)
    } else {
    }
  }
}
"#;
    let error = parse_contract(dropped_local)
        .unwrap()
        .to_core()
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("never used (dropped) inside an `if` branch"),
        "{error}"
    );
}

#[test]
fn ccl_const_and_param_binds_lower_roundtrip_and_run() {
    let source = r#"
contract Binds {
  storage {
    values: Map<text, u128>
  }

  handler store(a: u128, flag: bool)
    by anyone
    uses write(values), read(values), emit(GraphResult)
  {
    let base = 40
    let alias = a
    let flag_copy = flag
    let total = base + alias
    if flag_copy {
      values.put("out", total)
    } else {
      values.put("out", alias)
    }
    let current = values.get("out")
    emit GraphResult(current)
  }
}
"#;
    let tree = parse_contract(source).unwrap();
    let core = tree.to_core().unwrap();
    let body = &core.handler("store").unwrap().body;
    assert_eq!(
        body[0],
        bind(
            0,
            false,
            ExprKind::Const {
                value: Literal::UInt(40)
            }
        )
    );
    assert_eq!(body[1], bind(1, false, ExprKind::Param { index: 0 }));
    assert_eq!(body[2], bind(2, false, ExprKind::Param { index: 1 }));

    let text = core_to_text(&core).unwrap();
    assert!(text.contains("let v0 = 40"), "{text}");
    assert!(text.contains("let v1 = a"), "{text}");
    assert!(text.contains("let v2 = flag"), "{text}");
    assert_eq!(parse_contract(&text).unwrap().to_core().unwrap(), core);
    assert_eq!(
        parse_contract(&tree.canonical_text())
            .unwrap()
            .to_core()
            .unwrap(),
        core
    );
    assert_lean_accepts("const_param_binds", &core);

    let mut interpreter = Interpreter::new(core);
    let outcome = interpreter
        .call(
            "store",
            &[Value::UInt(2), Value::Bool(true)],
            &Caller::anyone(),
        )
        .unwrap();
    assert_eq!(
        outcome
            .events
            .iter()
            .find(|event| event.event == "GraphResult")
            .map(|event| event.data.clone()),
        Some(vec![Value::UInt(42)])
    );
    let outcome = interpreter
        .call(
            "store",
            &[Value::UInt(7), Value::Bool(false)],
            &Caller::anyone(),
        )
        .unwrap();
    assert_eq!(
        outcome
            .events
            .iter()
            .find(|event| event.event == "GraphResult")
            .map(|event| event.data.clone()),
        Some(vec![Value::UInt(49)])
    );
}

#[test]
fn explicit_set_state_parses_prints_lowers_and_roundtrips() {
    let source = r#"
contract Switch {
  states Open | Closed
  initial Open

  storage {
    state: Map<text, bool>
  }

  handler close() in Open
    by anyone
    uses write(state)
  {
    state.put("closed", true)
    state <- Closed
  }
}
"#;
    let tree = parse_contract(source).unwrap();
    let canonical = tree.canonical_text();
    assert!(
        canonical.contains("state.put(\"closed\", true)"),
        "{canonical}"
    );
    assert!(canonical.contains("state <- Closed"), "{canonical}");
    let core = tree.to_core().unwrap();
    let body = &core.handler("close").unwrap().body;
    assert_eq!(body.len(), 2);
    assert!(matches!(body[1], Stmt::SetState { ref state } if state == "Closed"));
    let text = core_to_text(&core).unwrap();
    assert_eq!(text, canonical);
    assert_eq!(parse_contract(&text).unwrap().to_core().unwrap(), core);
    assert_lean_accepts("explicit_set_state", &core);

    let mut interpreter = Interpreter::new(core);
    let outcome = interpreter.call("close", &[], &Caller::anyone()).unwrap();
    assert_eq!(outcome.state.as_deref(), Some("Closed"));
    let error = interpreter
        .call("close", &[], &Caller::anyone())
        .unwrap_err();
    assert_eq!(
        error,
        AbortReason::WrongState {
            handler: "close".to_string(),
            expected: "Open".to_string(),
            actual: "Closed".to_string(),
        }
    );

    let bad = parse_contract(&source.replace("state <- Closed", "state <- Missing")).unwrap();
    let error = bad.to_core().unwrap_err().to_string();
    assert!(
        error.contains("state `Missing` is not declared in `states`"),
        "{error}"
    );
    let malformed = parse_contract(&source.replace("state <- Closed", "state Closed")).unwrap_err();
    assert!(
        malformed.to_string().contains("expected `<-`"),
        "{malformed}"
    );
}

#[test]
fn unit_and_signed_literals_parse_print_lower_and_roundtrip() {
    let source = r#"
contract Literals {
  storage {
    marks: Map<text, unit>
    values: Map<text, i128>
  }

  handler set()
    by anyone
    uses write(marks), write(values), read(values), emit(Out)
  {
    marks.put("done", ())
    values.put("zero", int(0))
    values.put("positive", int(5))
    values.put("negative", -7)
    let mark = marks.get("done")
    let value = values.get("positive")
    emit Out(mark, value)
  }
}
"#;
    let tree = parse_contract(source).unwrap();
    let canonical = tree.canonical_text();
    assert!(canonical.contains("marks.put(\"done\", ())"), "{canonical}");
    assert!(
        canonical.contains("values.put(\"zero\", int(0))"),
        "{canonical}"
    );
    assert!(
        canonical.contains("values.put(\"positive\", int(5))"),
        "{canonical}"
    );
    assert!(
        canonical.contains("values.put(\"negative\", -7)"),
        "{canonical}"
    );
    let core = tree.to_core().unwrap();
    let body = &core.handler("set").unwrap().body;
    assert!(body.iter().any(|stmt| matches!(
        stmt,
        Stmt::PutStorage {
            map,
            value: Operand::Lit(Literal::Unit),
            ..
        } if map == "marks"
    )));
    for (key, expected) in [("zero", 0), ("positive", 5), ("negative", -7)] {
        assert!(body.iter().any(|stmt| matches!(
            stmt,
            Stmt::PutStorage {
                map,
                key: Operand::Lit(Literal::Text(k)),
                value: Operand::Lit(Literal::Int(v)),
            } if map == "values" && k == key && *v == expected
        )));
    }

    let text = core_to_text(&core).unwrap();
    assert!(text.contains("marks.put(\"done\", ())"), "{text}");
    assert!(text.contains("values.put(\"zero\", int(0))"), "{text}");
    assert!(text.contains("values.put(\"positive\", int(5))"), "{text}");
    assert!(text.contains("values.put(\"negative\", -7)"), "{text}");
    assert_eq!(parse_contract(&text).unwrap().to_core().unwrap(), core);
    assert_lean_accepts("unit_and_signed_literals", &core);

    let mut interpreter = Interpreter::new(core);
    let outcome = interpreter.call("set", &[], &Caller::anyone()).unwrap();
    assert_eq!(outcome.events.len(), 1);
    assert_eq!(outcome.events[0].event, "Out");
    assert_eq!(outcome.events[0].data, vec![Value::Unit, Value::Int(5)]);
    assert_eq!(
        interpreter
            .storage_value("marks", &Value::Text("done".to_string()))
            .unwrap(),
        Value::Unit
    );
    for (key, expected) in [("zero", 0), ("positive", 5), ("negative", -7)] {
        assert_eq!(
            interpreter
                .storage_value("values", &Value::Text(key.to_string()))
                .unwrap(),
            Value::Int(expected)
        );
    }

    for (literal, expected) in [
        (
            "int(170141183460469231731687303715884105728)",
            "does not fit in i128",
        ),
        (
            "int(-170141183460469231731687303715884105729)",
            "does not fit in i128",
        ),
        ("int(-0)", "negative zero"),
        ("int(true)", "expects an integer literal"),
    ] {
        let source =
            format!("contract Bad {{ handler h() by anyone uses {{ let x = {literal} }} }}");
        let error = parse_contract(&source).unwrap_err().to_string();
        assert!(error.contains(expected), "{literal}: {error}");
    }
}

#[test]
fn when_guard_lowers_to_early_revert_and_checks_before_body() {
    let source = r#"
contract Guarded {
  states Open | Closed

  storage {
    marks: Map<text, bool>
  }

  handler act(allowed: bool) in Open -> Closed
    by anyone
    uses write(marks)
    when allowed
  {
    marks.put("ran", true)
  }
}
"#;
    let tree = parse_contract(source).unwrap();
    let canonical = tree.canonical_text();
    assert!(canonical.contains("    when allowed\n"), "{canonical}");
    let core = tree.to_core().unwrap();
    let body = &core.handler("act").unwrap().body;
    assert_eq!(body.len(), 3);
    assert!(matches!(
        &body[0],
        Stmt::Bind {
            result: ValueId(0),
            linear: false,
            expr: ExprKind::Not {
                operand: Operand::Param(0)
            }
        }
    ));
    assert!(matches!(
        &body[1],
        Stmt::If {
            condition: Operand::Var(ValueId(0)),
            then_body,
            else_body,
        } if then_body
            == &vec![Stmt::Revert {
                reason: "when guard failed".to_string()
            }]
            && else_body.is_empty()
    ));
    assert!(matches!(&body[2], Stmt::PutStorage { map, .. } if map == "marks"));
    assert_eq!(parse_contract(&canonical).unwrap().to_core().unwrap(), core);
    let printed = core_to_text(&core).unwrap();
    assert!(printed.contains("if v0 {"), "{printed}");
    assert!(
        printed.contains("revert \"when guard failed\""),
        "{printed}"
    );
    assert_eq!(parse_contract(&printed).unwrap().to_core().unwrap(), core);
    assert_lean_accepts("when_guard", &core);

    let mut interpreter = Interpreter::new(core);
    let error = interpreter
        .call("act", &[Value::Bool(false)], &Caller::anyone())
        .unwrap_err();
    assert_eq!(
        error,
        AbortReason::Reverted("when guard failed".to_string())
    );
    assert!(interpreter.storage().is_empty());
    assert_eq!(interpreter.state(), Some("Open"));

    let outcome = interpreter
        .call("act", &[Value::Bool(true)], &Caller::anyone())
        .unwrap();
    assert_eq!(outcome.state.as_deref(), Some("Closed"));
    assert_eq!(
        interpreter
            .storage_value("marks", &Value::Text("ran".to_string()))
            .unwrap(),
        Value::Bool(true)
    );

    // A non-boolean guard aborts with type_mismatch before the body runs.
    let non_bool = parse_contract(
        "contract BadGuard {\n  handler h(amount: u128)\n    by anyone\n    uses\n    when amount\n  {\n  }\n}\n",
    )
    .unwrap()
    .to_core()
    .unwrap();
    let mut interpreter = Interpreter::new(non_bool);
    assert_eq!(
        interpreter
            .call("h", &[Value::UInt(1)], &Caller::anyone())
            .unwrap_err(),
        AbortReason::TypeMismatch {
            expected: "bool",
            found: "uint",
        }
    );

    // Reading `now` in a guard still requires `uses now`.
    let missing_now = parse_contract(
        "contract BadGuard {\n  handler h()\n    by anyone\n    uses\n    when now > 0\n  {\n  }\n}\n",
    )
    .unwrap();
    let error = missing_now.to_core().unwrap_err().to_string();
    assert!(
        error.contains("use `now`") || error.contains("`now`"),
        "{error}"
    );

    // Linear assets cannot be consumed by a guard.
    let linear_guard = parse_contract(
        "contract LinearGuard {\n  asset Coin: u128\n  role Minter\n  storage {\n    balances: Map<text, Coin>\n  }\n  handler h()\n    by role Minter\n    uses write(balances)\n    when Coin.mint(cap, 1)\n  {\n  }\n}\n",
    )
    .unwrap();
    let error = linear_guard.to_core().unwrap_err().to_string();
    assert!(error.contains("`when` cannot use linear value"), "{error}");

    let duplicate = parse_contract(
        "contract DupGuard {\n  handler h(a: bool, b: bool)\n    by anyone\n    uses\n    when a\n    when b\n  {\n  }\n}\n",
    )
    .unwrap_err()
    .to_string();
    assert!(
        duplicate.contains("more than one `when` clause"),
        "{duplicate}"
    );
}

#[test]
fn requires_and_ensures_lower_to_runtime_checks_and_abort_atomically() {
    let source = r#"
contract Specs {
  states Open | Closed

  storage {
    marks: Map<text, bool>
    values: Map<text, u128>
  }

  handler set(amount: u128) in Open -> Closed
    by anyone
    uses write(marks), write(values), read(values)
    requires amount <= 10
    requires amount > 0
    ensures values.get("total") >= amount
    ensures marks.get("ran")
  {
    values.put("total", amount)
    marks.put("ran", true)
  }
}
"#;
    let tree = parse_contract(source).unwrap();
    let canonical = tree.canonical_text();
    let expected_clauses = [
        "    requires amount <= 10\n",
        "    requires amount > 0\n",
        "    ensures values.get(\"total\") >= amount\n",
        "    ensures marks.get(\"ran\")\n",
    ];
    let mut previous = 0;
    for clause in expected_clauses {
        let position = canonical[previous..]
            .find(clause)
            .unwrap_or_else(|| panic!("missing canonical clause {clause:?}:\n{canonical}"));
        previous += position + clause.len();
    }
    let core = tree.to_core().unwrap();
    assert_eq!(parse_contract(&canonical).unwrap().to_core().unwrap(), core);
    let body = &core.handler("set").unwrap().body;
    let first_put = body
        .iter()
        .position(|stmt| matches!(stmt, Stmt::PutStorage { .. }))
        .unwrap();
    let last_put = body
        .iter()
        .rposition(|stmt| matches!(stmt, Stmt::PutStorage { .. }))
        .unwrap();
    let is_revert_check = |stmt: &Stmt, expected: &str| match stmt {
        Stmt::If {
            then_body,
            else_body,
            ..
        } if else_body.is_empty() && then_body.len() == 1 => matches!(
            &then_body[0],
            Stmt::Revert { reason } if reason == expected
        ),
        _ => false,
    };
    let requires_checks: Vec<usize> = body
        .iter()
        .enumerate()
        .filter(|(_, stmt)| is_revert_check(stmt, "requires failed"))
        .map(|(index, _)| index)
        .collect();
    let ensures_checks: Vec<usize> = body
        .iter()
        .enumerate()
        .filter(|(_, stmt)| is_revert_check(stmt, "ensures failed"))
        .map(|(index, _)| index)
        .collect();
    assert_eq!(requires_checks.len(), 2, "{body:?}");
    assert_eq!(ensures_checks.len(), 2, "{body:?}");
    assert!(
        requires_checks.iter().all(|index| *index < first_put),
        "requires checks must precede the body: {body:?}"
    );
    assert!(
        ensures_checks.iter().all(|index| *index > last_put),
        "ensures checks must follow the body: {body:?}"
    );

    let printed = core_to_text(&core).unwrap();
    assert!(printed.contains("revert \"requires failed\""), "{printed}");
    assert!(printed.contains("revert \"ensures failed\""), "{printed}");
    assert_eq!(parse_contract(&printed).unwrap().to_core().unwrap(), core);
    assert_lean_accepts("requires_ensures", &core);

    let mut interpreter = Interpreter::new(core.clone());
    for amount in [0, 11] {
        let error = interpreter
            .call("set", &[Value::UInt(amount)], &Caller::anyone())
            .unwrap_err();
        assert_eq!(error, AbortReason::Reverted("requires failed".to_string()));
        assert!(interpreter.storage().is_empty());
        assert_eq!(interpreter.state(), Some("Open"));
    }
    let outcome = interpreter
        .call("set", &[Value::UInt(5)], &Caller::anyone())
        .unwrap();
    assert_eq!(outcome.state.as_deref(), Some("Closed"));
    assert_eq!(
        interpreter
            .storage_value("values", &Value::Text("total".to_string()))
            .unwrap(),
        Value::UInt(5)
    );
    assert_eq!(
        interpreter
            .storage_value("marks", &Value::Text("ran".to_string()))
            .unwrap(),
        Value::Bool(true)
    );

    // A failing ensures check aborts the whole handler, rolling back the
    // body's storage write and typestate transition.
    let bad_ensures = parse_contract(
        r#"
contract BadEnsures {
  states Open | Closed
  storage {
    marks: Map<text, bool>
  }
  handler close() in Open -> Closed
    by anyone
    uses write(marks)
    ensures marks.get("missing")
  {
    marks.put("ran", true)
  }
}
"#,
    )
    .unwrap()
    .to_core()
    .unwrap();
    assert_lean_accepts("bad_ensures_runtime", &bad_ensures);
    let mut interpreter = Interpreter::new(bad_ensures);
    let error = interpreter
        .call("close", &[], &Caller::anyone())
        .unwrap_err();
    assert_eq!(error, AbortReason::Reverted("ensures failed".to_string()));
    assert!(interpreter.storage().is_empty());
    assert_eq!(interpreter.state(), Some("Open"));

    // Specs are non-linear, must declare effects they use, and cannot refer to
    // consumed linear values.
    let linear_requires = parse_contract(
        "contract LinearRequires {\n  asset Coin: u128\n  role Minter\n  storage {\n    balances: Map<text, Coin>\n  }\n  handler h()\n    by role Minter\n    uses write(balances)\n    requires Coin.mint(cap, 1)\n  {\n  }\n}\n",
    )
    .unwrap();
    let error = linear_requires.to_core().unwrap_err().to_string();
    assert!(
        error.contains("`requires` cannot use linear value"),
        "{error}"
    );
    let consumed = parse_contract(
        "contract ConsumedLinear {\n  asset Coin: u128\n  storage {\n    balances: Map<text, Coin>\n  }\n  handler h()\n    by anyone\n    uses write(balances)\n    ensures c\n  {\n    let c = balances.take(\"x\", 1)\n    balances.put(\"y\", c)\n  }\n}\n",
    )
    .unwrap();
    let error = consumed.to_core().unwrap_err().to_string();
    assert!(
        error.contains("`ensures` cannot use linear value"),
        "{error}"
    );
    let missing_now = parse_contract(
        "contract MissingNow {\n  handler h()\n    by anyone\n    uses\n    requires now > 0\n  {\n  }\n}\n",
    )
    .unwrap();
    let error = missing_now.to_core().unwrap_err().to_string();
    assert!(
        error.contains("use `now`") || error.contains("`now`"),
        "{error}"
    );
}

#[test]
fn contract_invariants_lower_to_post_handler_checks_and_abort_atomically() {
    let source = r#"
contract Invariant {
  states Open | Closed

  storage {
    values: Map<text, u128>
  }

  invariant values.get("value") <= 10
  invariant values.get("guard") == 0

  handler set(amount: u128)
    by anyone
    uses write(values)
  {
    values.put("value", amount)
  }

  handler noop()
    by anyone
    uses read(values)
  {
  }

  handler close(amount: u128) in Open -> Closed
    by anyone
    uses write(values)
  {
    values.put("value", amount)
  }
}
"#;
    let tree = parse_contract(source).unwrap();
    let canonical = tree.canonical_text();
    assert!(
        canonical.contains(
            "  }\n\n  invariant values.get(\"value\") <= 10\n  invariant values.get(\"guard\") == 0\n\n  handler set(amount: u128)"
        ),
        "{canonical}"
    );
    let core = tree.to_core().unwrap();
    assert_eq!(parse_contract(&canonical).unwrap().to_core().unwrap(), core);

    let is_revert_check = |stmt: &Stmt, expected: &str| match stmt {
        Stmt::If {
            then_body,
            else_body,
            ..
        } if else_body.is_empty() && then_body.len() == 1 => matches!(
            &then_body[0],
            Stmt::Revert { reason } if reason == expected
        ),
        _ => false,
    };
    for handler_name in ["set", "noop", "close"] {
        let body = &core.handler(handler_name).unwrap().body;
        let invariant_checks: Vec<usize> = body
            .iter()
            .enumerate()
            .filter(|(_, stmt)| is_revert_check(stmt, "invariant failed"))
            .map(|(index, _)| index)
            .collect();
        assert_eq!(
            invariant_checks.len(),
            2,
            "{handler_name}: expected two invariant checks in {body:?}"
        );
        if let Some(last_put) = body
            .iter()
            .rposition(|stmt| matches!(stmt, Stmt::PutStorage { .. }))
        {
            assert!(
                invariant_checks.iter().all(|index| *index > last_put),
                "{handler_name}: invariant checks must follow the body: {body:?}"
            );
        }
    }

    let printed = core_to_text(&core).unwrap();
    assert!(printed.contains("revert \"invariant failed\""), "{printed}");
    assert_eq!(parse_contract(&printed).unwrap().to_core().unwrap(), core);
    assert_lean_accepts("contract_invariant", &core);

    let mut interpreter = Interpreter::new(core);
    // `close` would transition Open -> Closed after writing 11, but the
    // invariant check fails first; both storage and typestate roll back.
    let error = interpreter
        .call("close", &[Value::UInt(11)], &Caller::anyone())
        .unwrap_err();
    assert_eq!(error, AbortReason::Reverted("invariant failed".to_string()));
    assert!(interpreter.storage().is_empty());
    assert_eq!(interpreter.state(), Some("Open"));

    interpreter
        .call("set", &[Value::UInt(5)], &Caller::anyone())
        .unwrap();
    let error = interpreter
        .call("set", &[Value::UInt(6)], &Caller::anyone())
        .unwrap_err();
    assert_eq!(error, AbortReason::Reverted("invariant failed".to_string()));
    assert_eq!(
        interpreter
            .storage_value("values", &Value::Text("value".to_string()))
            .unwrap(),
        Value::UInt(5)
    );
    interpreter.call("noop", &[], &Caller::anyone()).unwrap();
    // Reaching exactly the bound still passes.
    interpreter
        .call("set", &[Value::UInt(5)], &Caller::anyone())
        .unwrap();
    assert_eq!(
        interpreter
            .storage_value("values", &Value::Text("value".to_string()))
            .unwrap(),
        Value::UInt(10)
    );

    // Every handler checks the invariant, so every handler must declare the
    // read/write effects its invariant expression uses.
    let missing_effect = parse_contract(
        "contract MissingEffect {\n  storage {\n    values: Map<text, u128>\n  }\n  invariant values.get(\"value\") <= 10\n  handler leak()\n    by anyone\n    uses\n  {\n  }\n}\n",
    )
    .unwrap();
    let error = missing_effect.to_core().unwrap_err().to_string();
    assert!(
        error.contains("handler `leak` must declare `read(values)` or `write(values)` in `uses`"),
        "{error}"
    );

    // Contract invariants cannot reference handler parameters or locals.
    let parameter_ref = parse_contract(
        "contract ParamInvariant {\n  invariant amount <= 10\n  handler h(amount: u128)\n    by anyone\n    uses\n  {\n  }\n}\n",
    )
    .unwrap();
    let error = parameter_ref.to_core().unwrap_err().to_string();
    assert!(
        error.contains("contract invariant cannot reference handler parameter or local `amount`"),
        "{error}"
    );
    let local_ref = parse_contract(
        "contract LocalInvariant {\n  invariant local_value == 1\n  handler h()\n    by anyone\n    uses\n  {\n    let local_value = 1\n  }\n}\n",
    )
    .unwrap();
    let error = local_ref.to_core().unwrap_err().to_string();
    assert!(
        error.contains(
            "contract invariant cannot reference handler parameter or local `local_value`"
        ),
        "{error}"
    );

    // Linearity is enforced even when a linear value is nested inside a
    // comparison rather than returned as the final operand.
    let linear_invariant = parse_contract(
        "contract LinearInvariant {\n  asset Coin: u128\n  storage {\n    balances: Map<text, Coin>\n  }\n  invariant balances.take(\"x\", 1) == 0\n  handler h()\n    by anyone\n    uses write(balances)\n  {\n  }\n}\n",
    )
    .unwrap();
    let error = linear_invariant.to_core().unwrap_err().to_string();
    assert!(
        error.contains("`invariant` cannot use linear value"),
        "{error}"
    );
}

#[test]
fn limit_clauses_enforce_per_call_and_per_day_with_generated_counters() {
    let call_source = r#"
contract CallLimit {
  storage {
    marks: Map<text, bool>
  }

  handler spend(amount: u128)
    by anyone
    uses write(marks)
    limit amount <= 10 per call
  {
    marks.put("ran", true)
  }
}
"#;
    let call_tree = parse_contract(call_source).unwrap();
    let call_canonical = call_tree.canonical_text();
    assert!(
        call_canonical.contains("    limit amount <= 10 per call\n"),
        "{call_canonical}"
    );
    let call_core = call_tree.to_core().unwrap();
    assert_eq!(
        parse_contract(&call_canonical).unwrap().to_core().unwrap(),
        call_core
    );
    assert_eq!(
        call_core.storage.len(),
        1,
        "per-call limits need no counter map"
    );
    let call_body = &call_core.handler("spend").unwrap().body;
    let call_put = call_body
        .iter()
        .position(|stmt| matches!(stmt, Stmt::PutStorage { map, .. } if map == "marks"))
        .unwrap();
    let call_check = call_body
        .iter()
        .position(|stmt| match stmt {
            Stmt::If {
                then_body,
                else_body,
                ..
            } => {
                else_body.is_empty()
                    && then_body
                        == &vec![Stmt::Revert {
                            reason: "limit exceeded".to_string(),
                        }]
            }
            _ => false,
        })
        .unwrap();
    assert!(
        call_check < call_put,
        "limit check must precede body: {call_body:?}"
    );
    let call_printed = core_to_text(&call_core).unwrap();
    assert!(
        call_printed.contains("revert \"limit exceeded\""),
        "{call_printed}"
    );
    assert_eq!(
        parse_contract(&call_printed).unwrap().to_core().unwrap(),
        call_core
    );
    assert_lean_accepts("per_call_limit", &call_core);

    let mut interpreter = Interpreter::new(call_core);
    interpreter
        .call("spend", &[Value::UInt(10)], &Caller::anyone())
        .unwrap();
    assert_eq!(
        interpreter
            .storage_value("marks", &Value::Text("ran".to_string()))
            .unwrap(),
        Value::Bool(true)
    );
    let mut interpreter = Interpreter::new(parse_contract(call_source).unwrap().to_core().unwrap());
    let error = interpreter
        .call("spend", &[Value::UInt(11)], &Caller::anyone())
        .unwrap_err();
    assert_eq!(error, AbortReason::Reverted("limit exceeded".to_string()));
    assert!(interpreter.storage().is_empty());

    // Static checks: impossible constant limits and signed literals are
    // refused at lowering time; malformed clauses fail parsing with positions.
    let static_exceeded = parse_contract(
        "contract StaticLimit {\n  handler h()\n    by anyone\n    uses\n    limit 11 <= 10 per call\n  {\n  }\n}\n",
    )
    .unwrap();
    let error = static_exceeded.to_core().unwrap_err().to_string();
    assert!(
        error.contains("`limit` is statically exceeded: 11 > 10"),
        "{error}"
    );
    let signed_limit = parse_contract(
        "contract SignedLimit {\n  handler h()\n    by anyone\n    uses\n    limit -1 <= 10 per call\n  {\n  }\n}\n",
    )
    .unwrap();
    let error = signed_limit.to_core().unwrap_err().to_string();
    assert!(
        error.contains("`limit` value and bound must be u128"),
        "{error}"
    );
    for (clause, expected) in [
        ("limit amount < 10 per call", "must have the form"),
        (
            "limit amount <= 10",
            "must end with `per call` or `per day`",
        ),
    ] {
        let error = parse_contract(&format!(
            "contract BadLimit {{\n  handler h(amount: u128)\n    by anyone\n    uses\n    {clause}\n  {{\n  }}\n}}\n"
        ))
        .unwrap_err()
        .to_string();
        assert!(error.contains(expected), "{clause}: {error}");
    }
    let linear_limit = parse_contract(
        "contract LinearLimit {\n  asset Coin: u128\n  storage {\n    balances: Map<text, Coin>\n  }\n  handler h()\n    by anyone\n    uses write(balances)\n    limit balances.take(\"x\", 1) <= 10 per call\n  {\n  }\n}\n",
    )
    .unwrap();
    let error = linear_limit.to_core().unwrap_err().to_string();
    assert!(error.contains("`limit` cannot use linear value"), "{error}");

    let day_source = r#"
contract DayLimit {
  storage {
    marks: Map<text, bool>
  }

  handler spend(amount: u128)
    by anyone
    uses write(marks), now
    limit amount <= 10 per day
  {
    marks.put("ran", true)
  }
}
"#;
    let day_tree = parse_contract(day_source).unwrap();
    let day_canonical = day_tree.canonical_text();
    assert!(
        day_canonical.contains("    limit amount <= 10 per day\n"),
        "{day_canonical}"
    );
    let day_core = day_tree.to_core().unwrap();
    assert_eq!(
        day_core.storage.len(),
        2,
        "per-day limits add a counter map"
    );
    let hidden = day_core
        .storage
        .iter()
        .find(|field| field.name.starts_with("__limit_"))
        .expect("generated per-day counter map");
    assert_eq!(
        hidden.ty,
        CoreType::Map {
            key: Box::new(uint_ty()),
            value: Box::new(uint_ty()),
            max_entries: None,
        }
    );
    let hidden_name = hidden.name.clone();
    let day_handler = day_core.handler("spend").unwrap();
    assert!(day_handler.uses.contains(&Effect::Now));
    assert!(day_handler
        .uses
        .contains(&Effect::Read(hidden_name.clone())));
    assert!(day_handler
        .uses
        .contains(&Effect::Write(hidden_name.clone())));
    assert!(day_handler.body.iter().any(|stmt| matches!(
        stmt,
        Stmt::PutStorage { map, .. } if *map == hidden_name
    )));
    let day_printed = core_to_text(&day_core).unwrap();
    assert!(
        day_printed.contains("revert \"limit exceeded\""),
        "{day_printed}"
    );
    assert!(day_printed.contains(&hidden_name), "{day_printed}");
    assert_eq!(
        parse_contract(&day_printed).unwrap().to_core().unwrap(),
        day_core
    );
    assert_lean_accepts("per_day_limit", &day_core);

    let mut interpreter = Interpreter::new(day_core.clone());
    let day_zero_ts = 86_400 * 100 + 12;
    let day_zero = || Caller::anyone().with_block_timestamp(day_zero_ts);
    let day_one = || Caller::anyone().with_block_timestamp(day_zero_ts + 86_400);
    interpreter
        .call("spend", &[Value::UInt(6)], &day_zero())
        .unwrap();
    assert_eq!(
        interpreter
            .storage_value(&hidden_name, &Value::UInt(100))
            .unwrap(),
        Value::UInt(6)
    );
    let error = interpreter
        .call("spend", &[Value::UInt(5)], &day_zero())
        .unwrap_err();
    assert_eq!(error, AbortReason::Reverted("limit exceeded".to_string()));
    assert_eq!(
        interpreter
            .storage_value(&hidden_name, &Value::UInt(100))
            .unwrap(),
        Value::UInt(6),
        "failed daily call rolls back the counter"
    );
    interpreter
        .call("spend", &[Value::UInt(4)], &day_zero())
        .unwrap();
    assert_eq!(
        interpreter
            .storage_value(&hidden_name, &Value::UInt(100))
            .unwrap(),
        Value::UInt(10)
    );
    interpreter
        .call("spend", &[Value::UInt(7)], &day_one())
        .unwrap();
    assert_eq!(
        interpreter
            .storage_value(&hidden_name, &Value::UInt(101))
            .unwrap(),
        Value::UInt(7)
    );
    assert_eq!(
        interpreter
            .storage_value(&hidden_name, &Value::UInt(100))
            .unwrap(),
        Value::UInt(10)
    );
    let error = interpreter
        .call("spend", &[Value::UInt(4)], &day_one())
        .unwrap_err();
    assert_eq!(error, AbortReason::Reverted("limit exceeded".to_string()));
    assert_eq!(
        interpreter
            .storage_value(&hidden_name, &Value::UInt(101))
            .unwrap(),
        Value::UInt(7)
    );

    let missing_now = parse_contract(
        "contract MissingNowLimit {\n  storage {\n    marks: Map<text, bool>\n  }\n  handler spend(amount: u128)\n    by anyone\n    uses write(marks)\n    limit amount <= 10 per day\n  {\n    marks.put(\"ran\", true)\n  }\n}\n",
    )
    .unwrap();
    let error = missing_now.to_core().unwrap_err().to_string();
    assert!(
        error.contains("handler `spend` must declare `now` in `uses`"),
        "{error}"
    );

    // Generated counter names avoid collisions with user storage fields.
    let collision = parse_contract(
        "contract CollisionLimit {\n  storage {\n    __limit_0_0: Map<text, u128>\n  }\n  handler spend(amount: u128)\n    by anyone\n    uses write(__limit_0_0), now\n    limit amount <= 10 per day\n  {\n    __limit_0_0.put(\"x\", amount)\n  }\n}\n",
    )
    .unwrap()
    .to_core()
    .unwrap();
    assert!(collision
        .storage
        .iter()
        .any(|field| field.name == "__limit_0_0"));
    assert!(collision
        .storage
        .iter()
        .any(|field| field.name == "__limit_0_0_"));
}

#[test]
fn old_postconditions_snapshot_pre_body_state_and_roundtrip() {
    let source = r#"
contract OldSpec {
  storage {
    balances: Map<text, u128>
  }

  handler add(amount: u128)
    by anyone
    uses write(balances), read(balances)
    ensures balances.get("total") == old(balances.get("total")) + amount
  {
    balances.put("total", amount)
  }

  handler burn(amount: u128)
    by anyone
    uses write(balances)
    ensures balances.get("total") == old(balances.get("total"))
  {
    balances.put("total", amount)
  }
}
"#;
    let tree = parse_contract(source).unwrap();
    let canonical = tree.canonical_text();
    assert!(
        canonical.contains(
            "    ensures balances.get(\"total\") == old(balances.get(\"total\")) + amount\n"
        ),
        "{canonical}"
    );
    let core = tree.to_core().unwrap();
    assert_eq!(parse_contract(&canonical).unwrap().to_core().unwrap(), core);
    let add_body = &core.handler("add").unwrap().body;
    assert!(
        matches!(
            &add_body[0],
            Stmt::Bind {
                result: ValueId(0),
                linear: false,
                expr: ExprKind::StorageGet { map, key }
            } if map == "balances"
                && *key == Operand::Lit(Literal::Text("total".to_string()))
        ),
        "old snapshot must be bound before the body: {add_body:?}"
    );
    assert!(
        matches!(
            &add_body[1],
            Stmt::PutStorage { map, key, .. } if map == "balances"
                && *key == Operand::Lit(Literal::Text("total".to_string()))
        ),
        "body follows the old snapshot: {add_body:?}"
    );

    let printed = core_to_text(&core).unwrap();
    assert!(printed.contains("revert \"ensures failed\""), "{printed}");
    assert_eq!(parse_contract(&printed).unwrap().to_core().unwrap(), core);
    assert_lean_accepts("old_postconditions", &core);

    let mut interpreter = Interpreter::new(core.clone());
    interpreter
        .call("add", &[Value::UInt(5)], &Caller::anyone())
        .unwrap();
    assert_eq!(
        interpreter
            .storage_value("balances", &Value::Text("total".to_string()))
            .unwrap(),
        Value::UInt(5)
    );
    interpreter
        .call("add", &[Value::UInt(7)], &Caller::anyone())
        .unwrap();
    assert_eq!(
        interpreter
            .storage_value("balances", &Value::Text("total".to_string()))
            .unwrap(),
        Value::UInt(12)
    );
    let error = interpreter
        .call("burn", &[Value::UInt(1)], &Caller::anyone())
        .unwrap_err();
    assert_eq!(error, AbortReason::Reverted("ensures failed".to_string()));
    assert_eq!(
        interpreter
            .storage_value("balances", &Value::Text("total".to_string()))
            .unwrap(),
        Value::UInt(12),
        "failed old-state postcondition rolls back the body"
    );

    // `old(...)` is only allowed in ensures, nested old is rejected, and old
    // snapshots are still non-linear and require their declared effects.
    let outside = parse_contract(
        "contract OldOutside {\n  handler h(amount: u128)\n    by anyone\n    uses\n    requires old(amount) > 0\n  {\n  }\n}\n",
    )
    .unwrap();
    let error = outside.to_core().unwrap_err().to_string();
    assert!(
        error.contains("`old(...)` is only allowed inside `ensures` postconditions"),
        "{error}"
    );
    let nested = parse_contract(
        "contract NestedOld {\n  handler h(amount: u128)\n    by anyone\n    uses\n    ensures old(old(amount)) == 0\n  {\n  }\n}\n",
    )
    .unwrap();
    let error = nested.to_core().unwrap_err().to_string();
    assert!(
        error.contains("nested `old(...)` is not supported"),
        "{error}"
    );
    let linear_old = parse_contract(
        "contract LinearOld {\n  asset Coin: u128\n  storage {\n    balances: Map<text, Coin>\n  }\n  handler h()\n    by anyone\n    uses write(balances)\n    ensures balances.get(\"total\") == old(balances.take(\"total\", 1)) + 1\n  {\n    balances.put(\"total\", balances.take(\"total\", 1))\n  }\n}\n",
    )
    .unwrap();
    let error = linear_old.to_core().unwrap_err().to_string();
    assert!(error.contains("`old` cannot use linear value"), "{error}");
    let missing_effect = parse_contract(
        "contract OldMissingEffect {\n  storage {\n    balances: Map<text, u128>\n  }\n  handler h(amount: u128)\n    by anyone\n    uses\n    ensures balances.get(\"total\") == old(balances.get(\"total\")) + amount\n  {\n    let local = amount\n  }\n}\n",
    )
    .unwrap();
    let error = missing_effect.to_core().unwrap_err().to_string();
    assert!(
        error.contains("handler `h` must declare `read(balances)` or `write(balances)` in `uses`"),
        "{error}"
    );
}

#[test]
fn payment_is_a_linear_call_value_and_roundtrips() {
    let source = r#"
contract PaymentContract {
  asset Native: u128
  states Open | Closed

  storage {
    held: Map<text, Native>
  }

  handler deposit() in Open -> Closed
    by anyone
    uses write(held)
  {
    held.put("escrow", payment)
  }

  handler refund(to: Address)
    by anyone
    uses send(native)
  {
    send native to to <- payment
  }
}
"#;
    let tree = parse_contract(source).unwrap();
    let canonical = tree.canonical_text();
    assert!(
        canonical.contains("    held.put(\"escrow\", payment)\n"),
        "{canonical}"
    );
    assert!(
        canonical.contains("    send native to to <- payment\n"),
        "{canonical}"
    );
    let core = tree.to_core().unwrap();
    assert_eq!(parse_contract(&canonical).unwrap().to_core().unwrap(), core);

    let deposit = core.handler("deposit").unwrap();
    assert_eq!(
        deposit.body,
        vec![
            bind(0, true, ExprKind::Payment),
            Stmt::PutStorage {
                map: "held".to_string(),
                key: lit(Literal::Text("escrow".to_string())),
                value: var(0),
            },
        ]
    );
    let refund = core.handler("refund").unwrap();
    assert_eq!(refund.body, vec![bind(0, true, ExprKind::Payment)]);
    assert_eq!(
        refund.sends,
        vec![SendMessage {
            args: vec![],
            route: "native".to_string(),
            recipient: param_op(0),
            value: Some(AssetTransfer {
                asset: "Native".to_string(),
                amount: var(0),
            }),
        }]
    );

    let printed = core_to_text(&core).unwrap();
    assert!(printed.contains("let v0 = payment"), "{printed}");
    assert!(printed.contains("held.put(\"escrow\", v0)"), "{printed}");
    assert!(printed.contains("send native to to <- v0"), "{printed}");
    assert_eq!(parse_contract(&printed).unwrap().to_core().unwrap(), core);
    assert_lean_accepts("payment_call_value", &core);

    let mut interpreter = Interpreter::new(core.clone());
    let error = interpreter
        .call("deposit", &[], &Caller::anyone())
        .unwrap_err();
    assert_eq!(error, AbortReason::MissingEnv("payment".to_string()));
    assert!(interpreter.storage().is_empty());
    assert_eq!(interpreter.state(), Some("Open"));

    let outcome = interpreter
        .call("deposit", &[], &Caller::anyone().with_payment(50))
        .unwrap();
    assert_eq!(outcome.state.as_deref(), Some("Closed"));
    assert_eq!(
        interpreter
            .storage_value("held", &Value::Text("escrow".to_string()))
            .unwrap(),
        Value::UInt(50)
    );

    let outcome = interpreter
        .call(
            "refund",
            &[Value::Text("0xbuyer".to_string())],
            &Caller::anyone().with_payment(30),
        )
        .unwrap();
    assert_eq!(
        outcome.sends,
        vec![OutgoingMessage {
            args: vec![],
            route: "native".to_string(),
            recipient: Value::Text("0xbuyer".to_string()),
            asset: Some("Native".to_string()),
            amount: Some(30),
        }]
    );
    let error = interpreter
        .call(
            "refund",
            &[Value::Text("0xbuyer".to_string())],
            &Caller::anyone(),
        )
        .unwrap_err();
    assert_eq!(error, AbortReason::MissingEnv("payment".to_string()));

    // Payment is linear: dropping, copying/reusing, using it in specs, and
    // naming parameters/locals `payment` are all refused.
    let dropped = parse_contract(
        "contract DroppedPayment {\n  handler h()\n    by anyone\n    uses\n  {\n    let p = payment\n  }\n}\n",
    )
    .unwrap();
    let error = dropped.to_core().unwrap_err().to_string();
    assert!(
        error.contains("linear value `p` is never used (dropped)"),
        "{error}"
    );
    let doubled = parse_contract(
        "contract DoublePayment {\n  asset Native: u128\n  storage {\n    held: Map<text, Native>\n  }\n  handler h()\n    by anyone\n    uses write(held)\n  {\n    held.put(\"a\", payment)\n    held.put(\"b\", payment)\n  }\n}\n",
    )
    .unwrap();
    let error = doubled.to_core().unwrap_err().to_string();
    assert!(
        error.contains("linear value `payment` is used more than once"),
        "{error}"
    );
    let in_spec = parse_contract(
        "contract SpecPayment {\n  handler h()\n    by anyone\n    uses\n    requires payment == 0\n  {\n  }\n}\n",
    )
    .unwrap();
    let error = in_spec.to_core().unwrap_err().to_string();
    assert!(
        error.contains("`requires` cannot use linear value `payment`"),
        "{error}"
    );
    let reserved_param = parse_contract(
        "contract ReservedPayment {\n  handler h(payment: u128)\n    by anyone\n    uses\n  {\n  }\n}\n",
    )
    .unwrap();
    let error = reserved_param.to_core().unwrap_err().to_string();
    assert!(
        error.contains("`payment` is reserved and cannot be a parameter name"),
        "{error}"
    );
    let reserved_local = parse_contract(
        "contract ReservedPaymentLocal {\n  handler h()\n    by anyone\n    uses\n  {\n    let payment = 1\n  }\n}\n",
    )
    .unwrap();
    let error = reserved_local.to_core().unwrap_err().to_string();
    assert!(
        error.contains("`payment` is reserved and cannot be a local name"),
        "{error}"
    );
}

#[test]
fn value_flow_analysis_bounds_sends_and_compares_limits() {
    let source = r#"
contract FlowAnalysis {
  asset Native: u128

  handler within(to: Address)
    by anyone
    uses send(native)
    limit 5 <= 10 per call
  {
    send native to to asset Native(5)
  }

  handler within_arith(to: Address)
    by anyone
    uses send(native)
    limit 5 <= 12 per call
  {
    send native to to asset Native(2 + 3)
  }

  handler exceeds(to: Address)
    by anyone
    uses send(native)
    limit 5 <= 10 per call
  {
    send native to to asset Native(15)
  }

  handler unproven(to: Address, amount: u128)
    by anyone
    uses send(native)
    limit amount <= 100 per call
  {
    send native to to asset Native(amount)
  }

  handler daily(to: Address)
    by anyone
    uses send(native), now
    limit 5 <= 10 per day
  {
    send native to to asset Native(5)
  }

  handler dynamic_bound(to: Address, amount: u128, max_amount: u128)
    by anyone
    uses send(native)
    limit amount <= max_amount per call
  {
    send native to to asset Native(2)
  }

  handler multiple(to: Address)
    by anyone
    uses send(native)
    limit 7 <= 10 per call
  {
    send native to to asset Native(3)
    send native to to asset Native(4)
  }

  handler multiple_exceeds(to: Address)
    by anyone
    uses send(native)
    limit 5 <= 6 per call
  {
    send native to to asset Native(3)
    send native to to asset Native(4)
  }

  handler none(to: Address)
    by anyone
    uses
  {
  }
}
"#;
    let contract = parse_contract(source).unwrap();
    let core = contract.to_core().unwrap();
    let report = analyze_value_flow(&contract).unwrap();
    assert_eq!(report.schema, "canvas.ccl-value-flow.v1");
    assert_eq!(report.contract, "FlowAnalysis");
    assert_eq!(report.text_hash, contract.text_hash());
    assert_eq!(report.core_ir_hash, core.core_ir_hash().unwrap());
    assert_eq!(report.handlers.len(), 9);
    let by_name: BTreeMap<&str, &canvas_contracts::ccl::value_flow::CclHandlerFlow> = report
        .handlers
        .iter()
        .map(|handler| (handler.handler.as_str(), handler))
        .collect();

    let within = by_name["within"];
    assert_eq!(within.sends.len(), 1);
    assert_eq!(within.sends[0].route, "native");
    assert_eq!(within.sends[0].asset.as_deref(), Some("Native"));
    assert_eq!((within.sends[0].min, within.sends[0].max), (5, 5));
    assert_eq!(within.totals.len(), 1);
    assert_eq!(within.totals[0].asset, "Native");
    assert_eq!((within.totals[0].min, within.totals[0].max), (5, Some(5)));
    assert_eq!(within.limits.len(), 1);
    assert_eq!(within.limits[0].period, "call");
    assert_eq!(within.limits[0].bound, Some(10));
    assert_eq!(within.limits[0].min_outgoing, 5);
    assert_eq!(within.limits[0].max_outgoing, Some(5));
    assert_eq!(within.limits[0].status, LimitStatus::WithinLimit);

    let within_arith = by_name["within_arith"];
    assert_eq!(
        (within_arith.sends[0].min, within_arith.sends[0].max),
        (5, 5)
    );
    assert_eq!(within_arith.limits[0].status, LimitStatus::WithinLimit);

    let exceeds = by_name["exceeds"];
    assert_eq!((exceeds.sends[0].min, exceeds.sends[0].max), (15, 15));
    assert_eq!(exceeds.limits[0].bound, Some(10));
    assert_eq!(exceeds.limits[0].status, LimitStatus::ExceedsLimit);

    let unproven = by_name["unproven"];
    assert_eq!(
        (unproven.sends[0].min, unproven.sends[0].max),
        (0, u128::MAX)
    );
    assert_eq!(
        (unproven.totals[0].min, unproven.totals[0].max),
        (0, Some(u128::MAX))
    );
    assert_eq!(unproven.limits[0].status, LimitStatus::Unproven);

    let daily = by_name["daily"];
    assert_eq!(daily.limits[0].period, "day");
    assert_eq!(daily.limits[0].bound, Some(10));
    assert_eq!(daily.limits[0].status, LimitStatus::WithinLimit);

    let dynamic_bound = by_name["dynamic_bound"];
    assert_eq!(dynamic_bound.sends[0].max, 2);
    assert_eq!(dynamic_bound.limits[0].bound, None);
    assert_eq!(dynamic_bound.limits[0].status, LimitStatus::Unproven);

    let multiple = by_name["multiple"];
    assert_eq!(multiple.sends.len(), 2);
    assert_eq!(
        (multiple.totals[0].min, multiple.totals[0].max),
        (7, Some(7))
    );
    assert_eq!(multiple.limits[0].status, LimitStatus::WithinLimit);

    let multiple_exceeds = by_name["multiple_exceeds"];
    assert_eq!(
        (
            multiple_exceeds.totals[0].min,
            multiple_exceeds.totals[0].max
        ),
        (7, Some(7))
    );
    assert_eq!(multiple_exceeds.limits[0].status, LimitStatus::ExceedsLimit);

    let none = by_name["none"];
    assert!(none.sends.is_empty());
    assert!(none.totals.is_empty());
    assert!(none.limits.is_empty());

    // JSON uses decimal strings for all u128 bounds.
    let json = serde_json::to_value(&report).unwrap();
    assert_eq!(json["schema"], "canvas.ccl-value-flow.v1");
    assert_eq!(json["handlers"][0]["limits"][0]["bound"], "10");
    assert_eq!(json["handlers"][0]["sends"][0]["max"], "5");
    assert_eq!(
        json["handlers"][3]["sends"][0]["max"],
        u128::MAX.to_string()
    );
    assert_eq!(json["handlers"][3]["limits"][0]["status"], "unproven");
    assert_eq!(json["handlers"][2]["limits"][0]["status"], "exceeds_limit");
}

#[test]
fn burn_consumes_linear_asset_with_role_capability_and_roundtrips() {
    let source = r#"
contract Burner {
  asset Coin: u128
  role Minter

  storage {
    balances: Map<Address, Coin>
  }

  handler burn_from(from: Address, amount: u128)
    by role Minter
    uses write(balances)
  {
    let c = balances.take(from, amount)
    let burned = Coin.burn(cap, c)
  }
}
"#;
    let tree = parse_contract(source).unwrap();
    let canonical = tree.canonical_text();
    assert!(
        canonical.contains(
            "    let c = balances.take(from, amount)\n    let burned = Coin.burn(cap, c)\n"
        ),
        "{canonical}"
    );
    let core = tree.to_core().unwrap();
    assert_eq!(parse_contract(&canonical).unwrap().to_core().unwrap(), core);
    let burn_from = core.handler("burn_from").unwrap();
    assert_eq!(
        burn_from.body,
        vec![
            bind(
                0,
                true,
                ExprKind::StorageTake {
                    map: "balances".to_string(),
                    key: param_op(0),
                    amount: param_op(1),
                }
            ),
            bind(
                1,
                false,
                ExprKind::AssetBurn {
                    asset: "Coin".to_string(),
                    cap: "Minter".to_string(),
                    value: var(0),
                }
            ),
        ]
    );

    let printed = core_to_text(&core).unwrap();
    assert!(
        printed.contains("let v0 = balances.take(from, amount)"),
        "{printed}"
    );
    assert!(printed.contains("let v1 = Coin.burn(cap, v0)"), "{printed}");
    assert_eq!(parse_contract(&printed).unwrap().to_core().unwrap(), core);
    assert_lean_accepts("asset_burn", &core);

    let mut interpreter = Interpreter::new(core.clone());
    let alice = Value::Text("alice".to_string());
    interpreter.set_balance("balances", &alice, 10).unwrap();
    let error = interpreter
        .call(
            "burn_from",
            &[alice.clone(), Value::UInt(4)],
            &Caller::anyone(),
        )
        .unwrap_err();
    assert_eq!(error, AbortReason::Unauthorized("burn_from".to_string()));
    assert_eq!(interpreter.balance("balances", &alice).unwrap(), 10);

    let outcome = interpreter
        .call(
            "burn_from",
            &[alice.clone(), Value::UInt(4)],
            &Caller::anyone().with_role("Minter"),
        )
        .unwrap();
    assert!(outcome.sends.is_empty());
    assert_eq!(interpreter.balance("balances", &alice).unwrap(), 6);

    let missing_cap = parse_contract(
        "contract MissingBurnCap {\n  asset Coin: u128\n  storage {\n    balances: Map<Address, Coin>\n  }\n  handler h(from: Address, amount: u128)\n    by anyone\n    uses write(balances)\n  {\n    let c = balances.take(from, amount)\n    let burned = Coin.burn(cap, c)\n  }\n}\n",
    )
    .unwrap();
    let error = missing_cap.to_core().unwrap_err().to_string();
    assert!(
        error.contains("`cap` is not in scope for `Coin.burn(cap, value)`"),
        "{error}"
    );

    let non_linear = parse_contract(
        "contract NonLinearBurn {\n  asset Coin: u128\n  role Minter\n  handler h(amount: u128)\n    by role Minter\n    uses\n  {\n    let burned = Coin.burn(cap, amount)\n  }\n}\n",
    )
    .unwrap();
    let error = non_linear.to_core().unwrap_err().to_string();
    assert!(
        error.contains("`Coin.burn` value must be a linear asset value"),
        "{error}"
    );

    let wrong_asset = parse_contract(
        "contract WrongAssetBurn {\n  asset Coin: u128\n  asset Native: u128\n  role Minter\n  storage {\n    native_balances: Map<Address, Native>\n  }\n  handler h(from: Address, amount: u128)\n    by role Minter\n    uses write(native_balances)\n  {\n    let n = native_balances.take(from, amount)\n    let burned = Coin.burn(cap, n)\n  }\n}\n",
    )
    .unwrap();
    let error = wrong_asset.to_core().unwrap_err().to_string();
    assert!(error.contains("cannot burn `Native` as `Coin`"), "{error}");

    let double_burn = parse_contract(
        "contract DoubleBurn {\n  asset Coin: u128\n  role Minter\n  storage {\n    balances: Map<Address, Coin>\n  }\n  handler h(from: Address, amount: u128)\n    by role Minter\n    uses write(balances)\n  {\n    let c = balances.take(from, amount)\n    let first = Coin.burn(cap, c)\n    let second = Coin.burn(cap, c)\n  }\n}\n",
    )
    .unwrap();
    let error = double_burn.to_core().unwrap_err().to_string();
    assert!(
        error.contains("linear value `c` is used more than once"),
        "{error}"
    );

    // CoreIR `AssetBurn` values must be linear bindings of the named asset.
    let mut non_linear_core = core.clone();
    non_linear_core.handlers[0].body[1] = bind(
        1,
        false,
        ExprKind::AssetBurn {
            asset: "Coin".to_string(),
            cap: "Minter".to_string(),
            value: param_op(1),
        },
    );
    let error = core_to_text(&non_linear_core).unwrap_err().to_string();
    assert!(
        error.contains("`Coin.burn` value must be a linear asset binding"),
        "{error}"
    );
}

#[test]
fn take_all_desugars_to_get_and_take_and_conserves_linear_assets() {
    let source = r#"
contract Vault {
  asset Native: u128
  storage {
    held: Map<text, Native>
  }

  handler deposit(amount: u128)
    by anyone
    uses write(held)
  {
    held.put("vault", amount)
  }

  handler sweep()
    by anyone
    uses read(held), write(held), emit(Result)
  {
    let all = held.take_all("vault")
    held.put("moved", all)
    let moved = held.get("moved")
    emit Result(moved)
  }
}
"#;
    let tree = parse_contract(source).unwrap();
    assert!(tree.canonical_text().contains("held.take_all(\"vault\")"));
    let core = tree.to_core().unwrap();
    let sweep = core.handler("sweep").unwrap();
    assert!(matches!(
        &sweep.body[0],
        Stmt::Bind {
            linear: false,
            expr: ExprKind::StorageGet { map, .. },
            ..
        } if map == "held"
    ));
    assert!(matches!(
        &sweep.body[1],
        Stmt::Bind {
            linear: true,
            expr: ExprKind::StorageTake { map, amount, .. },
            ..
        } if map == "held" && *amount == Operand::Var(ValueId(0))
    ));
    assert_lean_accepts("take_all", &core);
    let text = core_to_text(&core).unwrap();
    assert!(text.contains("held.get(\"vault\")"), "{text}");
    assert!(text.contains("held.take(\"vault\""), "{text}");
    assert_eq!(parse_contract(&text).unwrap().to_core().unwrap(), core);

    let mut interpreter = Interpreter::new(core);
    let anyone = Caller::anyone();
    interpreter
        .call("deposit", &[Value::UInt(25)], &anyone)
        .unwrap();
    let outcome = interpreter.call("sweep", &[], &anyone).unwrap();
    assert_eq!(outcome.events[0].event, "Result");
    assert_eq!(outcome.events[0].data, vec![Value::UInt(25)]);
    assert_eq!(
        interpreter
            .storage_value("held", &Value::Text("vault".into()))
            .unwrap(),
        Value::UInt(0)
    );
    assert_eq!(
        interpreter
            .storage_value("held", &Value::Text("moved".into()))
            .unwrap(),
        Value::UInt(25)
    );
    // Empty vault: take_all yields 0, which is consumed like any linear asset.
    let outcome = interpreter.call("sweep", &[], &anyone).unwrap();
    assert_eq!(outcome.events[0].data, vec![Value::UInt(25)]);

    let dropped = r#"
contract Dropped {
  asset Native: u128
  storage {
    held: Map<text, Native>
  }
  handler drop()
    by anyone
    uses read(held)
  {
    let all = held.take_all("vault")
  }
}
"#;
    let error = compile_text(dropped).unwrap_err().to_string();
    assert!(
        error.contains("never used") || error.contains("dropped"),
        "{error}"
    );
    let wrong_args = source.replace("held.take_all(\"vault\")", "held.take_all()");
    let error = compile_text(&wrong_args).unwrap_err().to_string();
    assert!(error.contains("expects 1 argument"), "{error}");
}

#[test]
fn core_to_text_refuses_forms_ccl_cannot_represent() {
    let set_state = CoreContract::new("WithSetState")
        .with_states(&["Open", "Closed"])
        .with_handler(Handler {
            name: "close".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![],
            in_state: None,
            next_state: None,
            params: vec![],
            body: vec![Stmt::SetState {
                state: "Closed".to_string(),
            }],
            sends: vec![],
        });
    let set_state_text = core_to_text(&set_state).unwrap();
    assert!(
        set_state_text.contains("state <- Closed"),
        "{set_state_text}"
    );
    assert_eq!(
        parse_contract(&set_state_text).unwrap().to_core().unwrap(),
        set_state
    );

    let const_bind = CoreContract::new("ConstBind").with_handler(Handler {
        name: "run".to_string(),
        by: CallerSpec::Anyone,
        uses: vec![],
        in_state: None,
        next_state: None,
        params: vec![],
        body: vec![bind(
            0,
            false,
            ExprKind::Const {
                value: Literal::UInt(1),
            },
        )],
        sends: vec![],
    });
    let const_text = core_to_text(&const_bind).unwrap();
    assert!(const_text.contains("let v0 = 1"), "{const_text}");
    assert_eq!(
        parse_contract(&const_text).unwrap().to_core().unwrap(),
        const_bind
    );

    let param_bind = CoreContract::new("ParamBind").with_handler(Handler {
        name: "run".to_string(),
        by: CallerSpec::Anyone,
        uses: vec![],
        in_state: None,
        next_state: None,
        params: vec![param("a", uint_ty())],
        body: vec![bind(0, false, ExprKind::Param { index: 0 })],
        sends: vec![],
    });
    let param_text = core_to_text(&param_bind).unwrap();
    assert!(param_text.contains("let v0 = a"), "{param_text}");
    assert_eq!(
        parse_contract(&param_text).unwrap().to_core().unwrap(),
        param_bind
    );

    let vault_asset = CoreContract::new("VaultAsset").with_assets(vec![AssetDecl {
        name: "V".to_string(),
        kind: AssetKind::Vault,
    }]);
    let error = core_to_text(&vault_asset).unwrap_err().to_string();
    assert!(error.contains("vault"), "{error}");

    let capped_map = CoreContract::new("CappedMap").with_storage(vec![StorageField {
        name: "m".to_string(),
        ty: CoreType::Map {
            key: Box::new(CoreType::Text),
            value: Box::new(uint_ty()),
            max_entries: Some(4),
        },
    }]);
    let capped_text = core_to_text(&capped_map).unwrap();
    assert!(
        capped_text.contains("m: Map<text, u128, 4>"),
        "{capped_text}"
    );
    assert_eq!(
        parse_contract(&capped_text).unwrap().to_core().unwrap(),
        capped_map
    );

    let bad_name = CoreContract::new("Bad Name");
    let error = core_to_text(&bad_name).unwrap_err().to_string();
    assert!(error.contains("not a CCL identifier"), "{error}");

    let valueless_send = CoreContract::new("BareSend").with_handler(Handler {
        name: "send_out".to_string(),
        by: CallerSpec::Anyone,
        uses: vec![Effect::Send("native".to_string())],
        in_state: None,
        next_state: None,
        params: vec![param("to", addr_ty())],
        body: vec![],
        sends: vec![SendMessage {
            args: vec![],
            route: "native".to_string(),
            recipient: param_op(0),
            value: None,
        }],
    });
    let text = core_to_text(&valueless_send).unwrap();
    assert!(text.contains("send native to to"), "{text}");

    let non_text_recipient = CoreContract::new("UintRecipient").with_handler(Handler {
        name: "send_out".to_string(),
        by: CallerSpec::Anyone,
        uses: vec![Effect::Send("native".to_string())],
        in_state: None,
        next_state: None,
        params: vec![],
        body: vec![],
        sends: vec![SendMessage {
            args: vec![],
            route: "native".to_string(),
            recipient: Operand::Lit(Literal::UInt(5)),
            value: None,
        }],
    });
    let error = core_to_text(&non_text_recipient).unwrap_err().to_string();
    assert!(error.contains("other literal recipients"), "{error}");

    let undeclared_asset_send = CoreContract::new("UndeclaredAssetSend").with_handler(Handler {
        name: "send_out".to_string(),
        by: CallerSpec::Anyone,
        uses: vec![Effect::Send("native".to_string())],
        in_state: None,
        next_state: None,
        params: vec![param("amount", uint_ty())],
        body: vec![],
        sends: vec![SendMessage {
            args: vec![],
            route: "native".to_string(),
            recipient: param_op(0),
            value: Some(AssetTransfer {
                asset: "Missing".to_string(),
                amount: param_op(0),
            }),
        }],
    });
    let error = core_to_text(&undeclared_asset_send)
        .unwrap_err()
        .to_string();
    assert!(error.contains("not declared by the contract"), "{error}");
}

#[test]
fn messaging_sends_parse_print_lower_and_execute() {
    let contract = parse_contract(MESSAGING_CCL).unwrap();
    let canonical = contract.canonical_text();
    for expected in [
        "    send notify to target\n",
        "    send ping to \"0xcontract\"\n",
        "    send native to target asset Native(amount)\n",
        "    send native to sender asset Native(amount + 1)\n",
        "    send native to \"0xcharity\" asset Native(7)\n",
    ] {
        assert!(
            canonical.contains(expected),
            "missing {expected:?}:\n{canonical}"
        );
    }
    assert_eq!(parse_contract(&canonical).unwrap(), contract);
    assert_eq!(
        parse_contract(&canonical).unwrap().canonical_text(),
        canonical
    );

    let core = contract.to_core().unwrap();
    assert_lean_accepts("Messaging", &core);
    let text = core_to_text(&core).unwrap();
    let (reparsed, lowered) = compile_text(&text).unwrap();
    assert_eq!(lowered, core);
    assert_eq!(reparsed.canonical_text(), text);
    for expected in [
        "    let v0 = sender\n",
        "    let v1 = amount + 1\n",
        "    send native to v0 asset Native(v1)\n",
    ] {
        assert!(text.contains(expected), "missing {expected:?}:\n{text}");
    }

    let notify = core.handler("notify").unwrap();
    assert_eq!(notify.sends.len(), 1);
    assert_eq!(
        notify.sends[0],
        SendMessage {
            args: vec![],
            route: "notify".to_string(),
            recipient: param_op(0),
            value: None,
        }
    );
    let ping = core.handler("ping").unwrap();
    assert_eq!(
        ping.sends[0],
        SendMessage {
            args: vec![],
            route: "ping".to_string(),
            recipient: Operand::Lit(Literal::Text("0xcontract".to_string())),
            value: None,
        }
    );
    let pay = core.handler("pay").unwrap();
    assert_eq!(
        pay.sends[0],
        SendMessage {
            args: vec![],
            route: "native".to_string(),
            recipient: param_op(0),
            value: Some(AssetTransfer {
                asset: "Native".to_string(),
                amount: param_op(1),
            }),
        }
    );
    let pay_sender = core.handler("pay_sender").unwrap();
    assert_eq!(
        pay_sender.body,
        vec![
            bind(0, false, ExprKind::CallerAddress),
            bind(
                1,
                false,
                ExprKind::CheckedBinOp {
                    op: BinaryOp::Add,
                    left: param_op(0),
                    right: lit(Literal::UInt(1)),
                }
            ),
        ]
    );
    assert_eq!(
        pay_sender.sends[0],
        SendMessage {
            args: vec![],
            route: "native".to_string(),
            recipient: var(0),
            value: Some(AssetTransfer {
                asset: "Native".to_string(),
                amount: var(1),
            }),
        }
    );
    let donate = core.handler("donate").unwrap();
    assert_eq!(
        donate.sends[0],
        SendMessage {
            args: vec![],
            route: "native".to_string(),
            recipient: Operand::Lit(Literal::Text("0xcharity".to_string())),
            value: Some(AssetTransfer {
                asset: "Native".to_string(),
                amount: lit(Literal::UInt(7)),
            }),
        }
    );

    let mut interpreter = Interpreter::new(core);
    let anyone = Caller::anyone();
    let notified = interpreter
        .call("notify", &[Value::Text("0xabc".to_string())], &anyone)
        .unwrap();
    assert_eq!(
        notified.sends,
        vec![OutgoingMessage {
            args: vec![],
            route: "notify".to_string(),
            recipient: Value::Text("0xabc".to_string()),
            asset: None,
            amount: None,
        }]
    );
    let pinged = interpreter.call("ping", &[], &anyone).unwrap();
    assert_eq!(
        pinged.sends,
        vec![OutgoingMessage {
            args: vec![],
            route: "ping".to_string(),
            recipient: Value::Text("0xcontract".to_string()),
            asset: None,
            amount: None,
        }]
    );
    let paid = interpreter
        .call(
            "pay",
            &[Value::Text("0xbob".to_string()), Value::UInt(25)],
            &anyone,
        )
        .unwrap();
    assert_eq!(
        paid.sends,
        vec![OutgoingMessage {
            args: vec![],
            route: "native".to_string(),
            recipient: Value::Text("0xbob".to_string()),
            asset: Some("Native".to_string()),
            amount: Some(25),
        }]
    );
    let sender_pay = interpreter
        .call(
            "pay_sender",
            &[Value::UInt(4)],
            &Caller::anyone().with_address("0xalice"),
        )
        .unwrap();
    assert_eq!(
        sender_pay.sends,
        vec![OutgoingMessage {
            args: vec![],
            route: "native".to_string(),
            recipient: Value::Text("0xalice".to_string()),
            asset: Some("Native".to_string()),
            amount: Some(5),
        }]
    );
    let no_caller = interpreter
        .call("pay_sender", &[Value::UInt(4)], &anyone)
        .unwrap_err();
    assert_eq!(no_caller, AbortReason::Unauthorized("pay_sender".into()));
    let donated = interpreter.call("donate", &[], &anyone).unwrap();
    assert_eq!(
        donated.sends,
        vec![OutgoingMessage {
            args: vec![],
            route: "native".to_string(),
            recipient: Value::Text("0xcharity".to_string()),
            asset: Some("Native".to_string()),
            amount: Some(7),
        }]
    );
}

#[test]
fn logical_expressions_parse_print_lower_and_evaluate() {
    let contract = parse_contract(LOGIC_CCL).unwrap();
    let canonical = contract.canonical_text();
    for expected in [
        "    let both = a && b\n",
        "    let either = a || b\n",
        "    let negated = !a\n",
        "    let combined = !(a && b) || false\n",
        "    let flag = a && amount\n",
        "    let flag = true || amount\n",
    ] {
        assert!(
            canonical.contains(expected),
            "missing {expected:?}:\n{canonical}"
        );
    }
    assert_eq!(parse_contract(&canonical).unwrap(), contract);
    assert_eq!(
        parse_contract(&canonical).unwrap().canonical_text(),
        canonical
    );

    let core = contract.to_core().unwrap();
    assert_lean_accepts("Logic", &core);
    let text = core_to_text(&core).unwrap();
    let (reparsed, lowered) = compile_text(&text).unwrap();
    assert_eq!(lowered, core);
    assert_eq!(reparsed.canonical_text(), text);
    assert!(text.contains(" && "), "{text}");
    assert!(text.contains(" || "), "{text}");
    assert!(text.contains("!"), "{text}");

    let mut interpreter = Interpreter::new(core);
    let anyone = Caller::anyone();
    let tt = interpreter
        .call("ops", &[Value::Bool(true), Value::Bool(true)], &anyone)
        .unwrap();
    assert_eq!(
        tt.events[0].data,
        vec![
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(false),
        ]
    );
    let tf = interpreter
        .call("ops", &[Value::Bool(true), Value::Bool(false)], &anyone)
        .unwrap();
    assert_eq!(
        tf.events[0].data,
        vec![
            Value::Bool(false),
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(true),
        ]
    );
    let ff = interpreter
        .call("ops", &[Value::Bool(false), Value::Bool(false)], &anyone)
        .unwrap();
    assert_eq!(
        ff.events[0].data,
        vec![
            Value::Bool(false),
            Value::Bool(false),
            Value::Bool(true),
            Value::Bool(true),
        ]
    );
    let bad = interpreter
        .call("bad_input", &[Value::Bool(true), Value::UInt(5)], &anyone)
        .unwrap_err();
    assert_eq!(
        bad,
        AbortReason::TypeMismatch {
            expected: "bool",
            found: "uint",
        }
    );
    let eager = interpreter
        .call("eager", &[Value::UInt(5)], &anyone)
        .unwrap_err();
    assert_eq!(
        eager,
        AbortReason::TypeMismatch {
            expected: "bool",
            found: "uint",
        }
    );
}

#[test]
fn system_environment_expressions_parse_print_lower_and_execute() {
    let contract = parse_contract(SYSTEM_CCL).unwrap();
    let canonical = contract.canonical_text();
    for expected in [
        "    uses now, emit(Env)\n",
        "    let id = contract_id\n",
        "    let height = block_height\n",
        "    let timestamp = now\n",
        "    let flag = deadline < now\n",
    ] {
        assert!(
            canonical.contains(expected),
            "missing {expected:?}:\n{canonical}"
        );
    }
    assert_eq!(parse_contract(&canonical).unwrap(), contract);
    assert_eq!(
        parse_contract(&canonical).unwrap().canonical_text(),
        canonical
    );

    let core = contract.to_core().unwrap();
    let read_env = core.handler("read_env").unwrap();
    assert!(read_env.uses.contains(&Effect::Now));
    assert_eq!(read_env.body.len(), 4);
    assert!(matches!(
        &read_env.body[0],
        Stmt::Bind {
            expr: ExprKind::ContractId,
            ..
        }
    ));
    assert!(matches!(
        &read_env.body[1],
        Stmt::Bind {
            expr: ExprKind::BlockHeight,
            ..
        }
    ));
    assert!(matches!(
        &read_env.body[2],
        Stmt::Bind {
            expr: ExprKind::Now,
            ..
        }
    ));
    assert_lean_accepts("System", &core);
    let text = core_to_text(&core).unwrap();
    let (reparsed, lowered) = compile_text(&text).unwrap();
    assert_eq!(lowered, core);
    assert_eq!(reparsed.canonical_text(), text);
    for expected in [
        "    uses now, emit(Env)\n",
        "    let v0 = contract_id\n",
        "    let v1 = block_height\n",
        "    let v2 = now\n",
    ] {
        assert!(text.contains(expected), "missing {expected:?}:\n{text}");
    }

    let missing_now = SYSTEM_CCL.replace("uses now, emit(Env)", "uses emit(Env)");
    let error = compile_text(&missing_now).unwrap_err().to_string();
    assert!(error.contains("must declare `now` in `uses`"), "{error}");

    let reserved_param =
        SYSTEM_CCL.replace("handler after(deadline: u128)", "handler after(now: u128)");
    let error = compile_text(&reserved_param).unwrap_err().to_string();
    assert!(
        error.contains("`now` is reserved and cannot be a parameter name"),
        "{error}"
    );

    let reserved_local = SYSTEM_CCL.replace("let id = contract_id", "let now = contract_id");
    let error = compile_text(&reserved_local).unwrap_err().to_string();
    assert!(
        error.contains("`now` is reserved and cannot be a local name"),
        "{error}"
    );

    let mut interpreter = Interpreter::new(core.clone());
    let env = Caller::anyone()
        .with_contract_id("0xcontract")
        .with_block_height(123)
        .with_block_timestamp(1_700_000_000);
    let outcome = interpreter.call("read_env", &[], &env).unwrap();
    assert_eq!(
        outcome.events[0].data,
        vec![
            Value::Text("0xcontract".to_string()),
            Value::UInt(123),
            Value::UInt(1_700_000_000),
        ]
    );
    let missing = Interpreter::new(core.clone())
        .call("read_env", &[], &Caller::anyone())
        .unwrap_err();
    assert_eq!(missing, AbortReason::MissingEnv("contract_id".to_string()));
    let true_outcome = interpreter
        .call("after", &[Value::UInt(100)], &env)
        .unwrap();
    assert_eq!(true_outcome.events[0].data, vec![Value::Bool(true)]);
    let false_outcome = interpreter
        .call("after", &[Value::UInt(2_000_000_000)], &env)
        .unwrap();
    assert_eq!(false_outcome.events[0].data, vec![Value::Bool(false)]);
}

#[test]
fn revert_statements_parse_print_lower_and_abort_atomically() {
    let contract = parse_contract(REVERT_CCL).unwrap();
    let canonical = contract.canonical_text();
    for expected in [
        "    emit AboutToStop(reason)\n",
        "    revert \"stopped by guard\"\n",
        "      revert \"branch stop\"\n",
    ] {
        assert!(
            canonical.contains(expected),
            "missing {expected:?}:\n{canonical}"
        );
    }
    assert_eq!(parse_contract(&canonical).unwrap(), contract);
    assert_eq!(
        parse_contract(&canonical).unwrap().canonical_text(),
        canonical
    );

    let core = contract.to_core().unwrap();
    let stop = core.handler("stop").unwrap();
    assert_eq!(
        stop.body,
        vec![
            Stmt::Emit {
                event: "AboutToStop".to_string(),
                data: vec![param_op(0)],
            },
            Stmt::Revert {
                reason: "stopped by guard".to_string(),
            },
        ]
    );
    match &core.handler("stop_if").unwrap().body[0] {
        Stmt::If {
            then_body,
            else_body,
            ..
        } => {
            assert_eq!(
                then_body,
                &vec![Stmt::Revert {
                    reason: "branch stop".to_string(),
                }]
            );
            assert_eq!(
                else_body,
                &vec![Stmt::Emit {
                    event: "Mark".to_string(),
                    data: vec![Operand::Lit(Literal::Text("ok".to_string()))],
                }]
            );
        }
        other => panic!("expected if, got {other:?}"),
    }
    assert_lean_accepts("Halt", &core);
    let text = core_to_text(&core).unwrap();
    let (reparsed, lowered) = compile_text(&text).unwrap();
    assert_eq!(lowered, core);
    assert_eq!(reparsed.canonical_text(), text);
    assert!(text.contains("revert \"stopped by guard\""), "{text}");

    let statement_after = REVERT_CCL.replace(
        "    revert \"stopped by guard\"\n",
        "    revert \"stopped by guard\"\n    emit AboutToStop(\"late\")\n",
    );
    let error = compile_text(&statement_after).unwrap_err().to_string();
    assert!(
        error.contains("statements cannot follow a `revert`"),
        "{error}"
    );
    let non_literal = REVERT_CCL.replace("revert \"stopped by guard\"", "revert reason");
    let error = compile_text(&non_literal).unwrap_err().to_string();
    assert!(
        error.contains("revert reason must be a string literal"),
        "{error}"
    );

    let mut interpreter = Interpreter::new(core);
    let anyone = Caller::anyone();
    let aborted = interpreter
        .call("stop", &[Value::Text("why".to_string())], &anyone)
        .unwrap_err();
    assert_eq!(
        aborted,
        AbortReason::Reverted("stopped by guard".to_string())
    );
    let branch_abort = interpreter
        .call("stop_if", &[Value::Bool(true)], &anyone)
        .unwrap_err();
    assert_eq!(
        branch_abort,
        AbortReason::Reverted("branch stop".to_string())
    );
    let branch_ok = interpreter
        .call("stop_if", &[Value::Bool(false)], &anyone)
        .unwrap();
    assert_eq!(branch_ok.events.len(), 1);
    assert_eq!(branch_ok.events[0].event, "Mark");
    assert_eq!(
        branch_ok.events[0].data,
        vec![Value::Text("ok".to_string())]
    );
}

#[test]
fn sha256_builtin_parses_prints_lowers_and_hashes_text_and_bytes() {
    let contract = parse_contract(HASH_CCL).unwrap();
    let canonical = contract.canonical_text();
    for expected in [
        "    let from_text = sha256(label)\n",
        "    let from_bytes = sha256(b\"616263\")\n",
        "    let chained = sha256(sha256(\"abc\"))\n",
    ] {
        assert!(
            canonical.contains(expected),
            "missing {expected:?}:\n{canonical}"
        );
    }
    assert_eq!(parse_contract(&canonical).unwrap(), contract);
    assert_eq!(
        parse_contract(&canonical).unwrap().canonical_text(),
        canonical
    );

    let core = contract.to_core().unwrap();
    let digest = core.handler("digest").unwrap();
    let hash_binds = digest
        .body
        .iter()
        .filter(|stmt| {
            matches!(
                stmt,
                Stmt::Bind {
                    expr: ExprKind::HashSha256 { .. },
                    ..
                }
            )
        })
        .count();
    assert_eq!(hash_binds, 4);
    assert_lean_accepts("Hash", &core);
    let text = core_to_text(&core).unwrap();
    let (reparsed, lowered) = compile_text(&text).unwrap();
    assert_eq!(lowered, core);
    assert_eq!(reparsed.canonical_text(), text);
    assert!(text.contains("sha256("), "{text}");

    let bad_arity = HASH_CCL.replace("sha256(label)", "sha256()");
    let error = compile_text(&bad_arity).unwrap_err().to_string();
    assert!(error.contains("`sha256` expects 1 argument"), "{error}");

    let mut interpreter = Interpreter::new(core);
    let anyone = Caller::anyone();
    let outcome = interpreter
        .call("digest", &[Value::Text("abc".to_string())], &anyone)
        .unwrap();
    let abc = Sha256::digest(b"abc").to_vec();
    let nested = Sha256::digest(&abc).to_vec();
    assert_eq!(
        outcome.events[0].data,
        vec![
            Value::Bytes(abc.clone()),
            Value::Bytes(abc),
            Value::Bytes(nested),
        ]
    );
    let mismatch = interpreter
        .call("bad", &[Value::UInt(5)], &anyone)
        .unwrap_err();
    assert_eq!(
        mismatch,
        AbortReason::TypeMismatch {
            expected: "bytes or text",
            found: "uint",
        }
    );
}

#[test]
fn empty_uses_clause_roundtrips_for_pure_handlers() {
    let source = "contract Pure {\n  handler noop()\n    by anyone\n    uses\n  {\n  }\n}\n";
    let contract = parse_contract(source).unwrap();
    assert!(contract.handlers[0].uses.is_empty());
    assert!(contract.handlers[0].body.is_empty());
    assert_eq!(contract.canonical_text(), source);
    let core = contract.to_core().unwrap();
    assert!(core.handlers[0].uses.is_empty());
    assert!(core.handlers[0].body.is_empty());
    assert_lean_accepts("Pure", &core);
    assert_eq!(core_to_text(&core).unwrap(), source);
}

#[test]
fn send_source_rules_refuse_undeclared_assets_missing_effects_and_malformed_syntax() {
    let undeclared = MESSAGING_CCL.replace("asset Native(amount)", "asset Gold(amount)");
    let error = compile_text(&undeclared).unwrap_err().to_string();
    assert!(error.contains("`Gold` is not a declared asset"), "{error}");

    let missing_effect = MESSAGING_CCL.replace("uses send(ping)", "uses now");
    let error = compile_text(&missing_effect).unwrap_err().to_string();
    assert!(
        error.contains("must declare `send(ping)` in `uses`"),
        "{error}"
    );

    let malformed_asset = MESSAGING_CCL.replace("asset Native(amount)", "asset 123(amount)");
    let error = compile_text(&malformed_asset).unwrap_err().to_string();
    assert!(
        error.contains("expected identifier") && error.contains("123"),
        "{error}"
    );

    let missing_amount_paren = MESSAGING_CCL.replace("asset Native(amount)", "asset Native amount");
    let error = compile_text(&missing_amount_paren).unwrap_err().to_string();
    assert!(error.contains("expected `(`"), "{error}");
}

#[test]
fn chrono_builtins_lower_roundtrip_check_and_compile() {
    let source = r#"
contract Archive {
  storage {
    heights: Map<text, u128>
    seen: Map<text, bool>
  }

  handler record(proof: bytes, block: bytes, proofs: bytes, chain: text, from: u128, to: u128)
    by anyone
    uses write(heights), write(seen)
  {
    let ok = chrono_verify_proof("SIGNER", proof, block)
    let range_ok = chrono_verify_range("SIGNER", proofs, chain, from, to)
    let height = json_u64(block, "height")
    let hash = json_text(block, "hash")
    let event = chrono_find_event(block, "Transfer")
    let sent = chrono_tx_by_sender(block, "addr")
    let received = chrono_tx_by_recipient(block, "addr")
    heights.put(hash, height)
    seen.put("ok", ok)
  }

  handler height_of(doc: text)
    by anyone
    uses write(heights)
  {
    heights.put("last", json_u64(doc, "height"))
  }
}
"#
    .replace("SIGNER", &"ab".repeat(32));
    let signer = "ab".repeat(32);
    let tree = parse_contract(&source).unwrap();
    let canonical = tree.canonical_text();
    assert!(
        canonical.contains(&format!(
            "    let ok = chrono_verify_proof(\"{signer}\", proof, block)\n"
        )),
        "{canonical}"
    );
    assert!(
        canonical.contains("json_u64(block, \"height\")"),
        "{canonical}"
    );
    let core = tree.to_core().unwrap();
    assert_eq!(parse_contract(&canonical).unwrap().to_core().unwrap(), core);
    let handler = core.handler("record").unwrap();
    assert_eq!(
        handler.body[0],
        bind(
            0,
            false,
            ExprKind::ChronoQuery {
                op: ChronoOp::VerifyProof {
                    signer: signer.clone()
                },
                inputs: vec![param_op(0), param_op(1)],
            }
        )
    );
    let printed = core_to_text(&core).unwrap();
    assert!(
        printed.contains("chrono_tx_by_recipient(block, \"addr\")"),
        "{printed}"
    );
    assert!(printed.contains("json_text(block, \"hash\")"), "{printed}");
    assert_eq!(parse_contract(&printed).unwrap().to_core().unwrap(), core);
    assert_lean_accepts("chrono_query", &core);
    let module = canvas_contracts::core::wasm_backend::compile_core_contract(&core).unwrap();
    for import in ["env.baals_chrono_verify_proof", "env.baals_json_query"] {
        assert!(
            module.imports.contains(&import.to_string()),
            "{import}: {:?}",
            module.imports
        );
    }

    // The interpreter reads caller-supplied JSON deterministically.
    let mut interpreter = Interpreter::new(core.clone());
    interpreter
        .call(
            "height_of",
            &[Value::Text(r#"{"height":42}"#.to_string())],
            &Caller::anyone(),
        )
        .unwrap();
    assert_eq!(
        interpreter.storage_value("heights", &Value::Text("last".to_string())),
        Ok(Value::UInt(42))
    );
    // A missing field reverts instead of inventing a value.
    let mut interpreter = Interpreter::new(core);
    assert!(interpreter
        .call(
            "height_of",
            &[Value::Text(r#"{"other":1}"#.to_string())],
            &Caller::anyone(),
        )
        .is_err());
}

#[test]
fn chrono_builtins_refuse_non_literal_or_bad_signers() {
    let wrap = |expr: &str| {
        format!(
            "contract C {{\n  storage {{\n    seen: Map<text, bool>\n  }}\n\n  handler h(p: bytes, d: bytes, s: text)\n    by anyone\n    uses write(seen)\n  {{\n    seen.put(\"x\", {expr})\n  }}\n}}\n"
        )
    };
    for (expr, needle) in [
        ("chrono_verify_proof(s, p, d)", "signer"),
        ("chrono_verify_proof(\"abcd\", p, d)", "32-byte"),
        ("json_u64(d, s) == 1", "field name"),
        (
            "chrono_verify_proof(\"__SIGNER__\", p)",
            "expects 2 operand",
        ),
    ] {
        let source = wrap(expr).replace("__SIGNER__", &"ab".repeat(32));
        let err = parse_contract(&source).unwrap_err().to_string();
        assert!(err.contains(needle), "{expr}: {err}");
    }
}

#[test]
fn view_builtins_lower_roundtrip_check_and_compile() {
    let source = r#"
contract Pricing {
  storage {
    quotes: Map<text, u128>
  }

  handler refresh(oracle: Address, amount: u128)
    by anyone
    uses write(quotes)
  {
    let price = view_uint(oracle, "quote", amount, true)
    let open = view_bool(oracle, "is_open")
    let skew = view_int(oracle, "skew", amount)
    quotes.put("last", price)
  }
}
"#;
    let tree = parse_contract(source).unwrap();
    let canonical = tree.canonical_text();
    assert!(
        canonical.contains("    let price = view_uint(oracle, \"quote\", amount, true)\n"),
        "{canonical}"
    );
    assert!(
        canonical.contains("view_bool(oracle, \"is_open\")"),
        "{canonical}"
    );
    let core = tree.to_core().unwrap();
    assert_eq!(parse_contract(&canonical).unwrap().to_core().unwrap(), core);
    let handler = core.handler("refresh").unwrap();
    assert_eq!(
        handler.body[0],
        bind(
            0,
            false,
            ExprKind::ContractView {
                contract: param_op(0),
                method: "quote".to_string(),
                args: vec![param_op(1), lit(Literal::Bool(true))],
                returns: CoreType::UInt { bits: 128 },
            }
        )
    );
    let printed = core_to_text(&core).unwrap();
    assert!(
        printed.contains("view_int(oracle, \"skew\", amount)"),
        "{printed}"
    );
    assert_eq!(parse_contract(&printed).unwrap().to_core().unwrap(), core);
    assert_lean_accepts("contract_view", &core);
    let module = canvas_contracts::core::wasm_backend::compile_core_contract(&core).unwrap();
    assert!(module
        .imports
        .contains(&"env.baals_view_contract".to_string()));

    // The interpreter takes view answers from the host.
    let view = |method: &str, args: Vec<Value>, result: Option<Value>| {
        canvas_contracts::core::ViewResult {
            contract: Value::Text("0xoracle".to_string()),
            method: method.to_string(),
            args,
            result,
        }
    };
    let mut caller = Caller::anyone();
    caller.views = vec![
        view(
            "quote",
            vec![Value::UInt(5), Value::Bool(true)],
            Some(Value::UInt(500)),
        ),
        view("is_open", vec![], Some(Value::Bool(true))),
        view("skew", vec![Value::UInt(5)], Some(Value::Int(-3))),
    ];
    let args = [Value::Text("0xoracle".to_string()), Value::UInt(5)];
    let mut interpreter = Interpreter::new(core.clone());
    interpreter.call("refresh", &args, &caller).unwrap();
    assert_eq!(
        interpreter
            .storage_value("quotes", &Value::Text("last".to_string()))
            .unwrap(),
        Value::UInt(500)
    );
    caller.views[2].result = Some(Value::UInt(3));
    let error = Interpreter::new(core)
        .call("refresh", &args, &caller)
        .unwrap_err();
    assert_eq!(error, AbortReason::Reverted("VIEW_FAILED".to_string()));

    for (bad, message) in [
        ("view_uint(oracle)", "expects a contract, a method name"),
        (
            "view_uint(oracle, amount)",
            "expects a contract, a method name",
        ),
    ] {
        let source = source.replace("view_uint(oracle, \"quote\", amount, true)", bad);
        let error = parse_contract(&source).unwrap_err().to_string();
        assert!(error.contains(message), "{error}");
    }
}

#[test]
fn verify_signature_builtin_lowers_roundtrips_and_checks_ed25519() {
    const MESSAGE: &str = "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa";
    const SIGNATURE_HEX: &str = "f984d6ce0945988ef50ebe934dd27c2d51598383b74328cca0403c508ef5411a7f4d1ebb2830321ab2af159a6091bc956fbdb69d490194cb508ba243dd864503";
    const PUBLIC_KEY_HEX: &str = "9a7d96547c998e805816a8843d88cb9d8ad7da58f1e56eeefd974306a5dab8b1";
    let source = r#"
contract Verifier {
  storage {
    results: Map<text, bool>
  }

  handler check(message: text, signature: bytes, public_key: bytes)
    by anyone
    uses write(results)
  {
    let ok = verify_signature(message, signature, public_key)
    results.put("ok", ok)
  }
}
"#;
    let tree = parse_contract(source).unwrap();
    let canonical = tree.canonical_text();
    assert!(
        canonical.contains("    let ok = verify_signature(message, signature, public_key)\n"),
        "{canonical}"
    );
    let core = tree.to_core().unwrap();
    assert_eq!(parse_contract(&canonical).unwrap().to_core().unwrap(), core);
    let handler = core.handler("check").unwrap();
    assert_eq!(
        handler.body,
        vec![
            bind(
                0,
                false,
                ExprKind::VerifySignature {
                    message: param_op(0),
                    signature: param_op(1),
                    public_key: param_op(2),
                }
            ),
            Stmt::PutStorage {
                map: "results".to_string(),
                key: lit(Literal::Text("ok".to_string())),
                value: var(0),
            },
        ]
    );
    let printed = core_to_text(&core).unwrap();
    assert!(
        printed.contains("let v0 = verify_signature(message, signature, public_key)"),
        "{printed}"
    );
    assert_eq!(parse_contract(&printed).unwrap().to_core().unwrap(), core);
    assert_lean_accepts("verify_signature", &core);

    let signature = hex::decode(SIGNATURE_HEX).unwrap();
    let public_key = hex::decode(PUBLIC_KEY_HEX).unwrap();
    let mut interpreter = Interpreter::new(core);
    let ok_key = Value::Text("ok".to_string());
    let valid = [
        Value::Text(MESSAGE.to_string()),
        Value::Bytes(signature.clone()),
        Value::Bytes(public_key.clone()),
    ];
    interpreter
        .call("check", &valid, &Caller::anyone())
        .unwrap();
    assert_eq!(
        interpreter.storage_value("results", &ok_key).unwrap(),
        Value::Bool(true)
    );

    let mut tampered = signature.clone();
    tampered[0] ^= 0x01;
    interpreter
        .call(
            "check",
            &[
                Value::Text(MESSAGE.to_string()),
                Value::Bytes(tampered),
                Value::Bytes(public_key),
            ],
            &Caller::anyone(),
        )
        .unwrap();
    assert_eq!(
        interpreter.storage_value("results", &ok_key).unwrap(),
        Value::Bool(false)
    );

    assert_eq!(
        interpreter
            .call(
                "check",
                &[
                    Value::UInt(1),
                    Value::Bytes(signature),
                    Value::Bytes(vec![0u8; 32]),
                ],
                &Caller::anyone(),
            )
            .unwrap_err(),
        AbortReason::TypeMismatch {
            expected: "bytes or text",
            found: "uint",
        }
    );

    let bad_arity = parse_contract(
        "contract Bad {\n  handler h()\n    by anyone\n    uses\n  {\n    let x = verify_signature(b\"00\", b\"00\")\n  }\n}\n",
    )
    .unwrap_err()
    .to_string();
    assert!(
        bad_arity.contains("`verify_signature` expects 3 arguments"),
        "{bad_arity}"
    );
}

#[test]
fn send_arguments_parse_print_lower_roundtrip_and_execute() {
    const SEND_ARGS_CCL: &str = r#"
contract SendArgs {
  handler relay(target: Address, amount: u128, flag: bool, label: text)
    by anyone
    uses send(deliver)
  {
    let next = amount + 1
    send deliver(amount, flag, label, sender, next, b"0a0b") to target
  }

  handler alternate(target: Address, amount: u128)
    by anyone
    uses send(deliver)
  {
    send deliver to target(amount)
  }
}
"#;
    let contract = parse_contract(SEND_ARGS_CCL).expect("send args CCL must parse");
    let canonical = contract.canonical_text();
    assert!(
        canonical
            .contains("    send deliver(amount, flag, label, sender, next, b\"0a0b\") to target\n"),
        "{canonical}"
    );
    assert!(
        canonical.contains("    send deliver(amount) to target\n"),
        "{canonical}"
    );
    assert_eq!(parse_contract(&canonical).unwrap(), contract);

    let mut core = contract.to_core().expect("send args CCL must lower");
    let relay = core.handler("relay").unwrap();
    let send = &relay.sends[0];
    assert_eq!(send.route, "deliver");
    assert_eq!(send.recipient, param_op(0));
    assert_eq!(send.args.len(), 6);
    assert_eq!(send.args[0], param_op(1));
    assert_eq!(send.args[1], param_op(2));
    assert_eq!(send.args[2], param_op(3));
    assert!(matches!(send.args[3], Operand::Var(_)));
    assert!(matches!(send.args[4], Operand::Var(_)));
    assert_eq!(send.args[5], Operand::Lit(Literal::Bytes(vec![0x0a, 0x0b])));
    let alternate = core.handler("alternate").unwrap();
    assert_eq!(alternate.sends[0].args, vec![param_op(1)]);

    let printed = core_to_text(&core).expect("send args core must print");
    assert!(
        printed.contains("    let v0 = amount + 1\n")
            && printed.contains("    let v1 = sender\n")
            && printed
                .contains("    send deliver(amount, flag, label, v1, v0, b\"0a0b\") to target\n"),
        "{printed}"
    );
    assert_eq!(parse_contract(&printed).unwrap().to_core().unwrap(), core);
    assert_lean_accepts("SendArgs", &core);

    let address = Value::Text("0xtarget".to_string());
    let caller = Caller::anyone().with_address("0xcaller");
    let outcome = Interpreter::new(core.clone())
        .call(
            "relay",
            &[
                address.clone(),
                Value::UInt(5),
                Value::Bool(true),
                Value::Text("note".to_string()),
            ],
            &caller,
        )
        .expect("relay must succeed");
    assert_eq!(outcome.sends.len(), 1);
    assert_eq!(outcome.sends[0].route, "deliver");
    assert_eq!(outcome.sends[0].recipient, address);
    assert_eq!(
        outcome.sends[0].args,
        vec![
            Value::UInt(5),
            Value::Bool(true),
            Value::Text("note".to_string()),
            Value::Text("0xcaller".to_string()),
            Value::UInt(6),
            Value::Bytes(vec![0x0a, 0x0b]),
        ]
    );

    let duplicate = SEND_ARGS_CCL.replace(
        "send deliver(amount, flag, label, sender, next, b\"0a0b\") to target",
        "send deliver(amount) to target(amount)",
    );
    let error = parse_contract(&duplicate).unwrap_err().to_string();
    assert!(error.contains("not both"), "{error}");

    // The CoreIR -> CCL path also preserves arguments on existing sends.
    core.handlers
        .iter_mut()
        .find(|handler| handler.name == "relay")
        .unwrap()
        .sends[0]
        .args = vec![
        Operand::Lit(Literal::UInt(7)),
        Operand::Lit(Literal::Text("ok".to_string())),
    ];
    let printed = core_to_text(&core).expect("argument send must print");
    assert!(
        printed.contains("    send deliver(7, \"ok\") to target\n"),
        "{printed}"
    );
    assert_eq!(parse_contract(&printed).unwrap().to_core().unwrap(), core);
}
