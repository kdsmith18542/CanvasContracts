//! Starts a real local BaaLS node through `BaalsNodeManager` and queries it.
//!
//! Opt-in: needs the absolute path of a built `baalsd` in CANVAS_BAALSD_PATH.
//!
//!   CANVAS_BAALSD_PATH=/abs/path/to/baalsd \
//!     cargo test --test baals_local_node -- --ignored --nocapture

use canvas_contracts::baals::{BaalsClient, BaalsNodeManager, HttpBaalsClient};
use canvas_contracts::config::Config;

/// Port for the throwaway node; away from the 18080 default so a developer's
/// own node keeps running.
const TEST_PORT: u16 = 18090;

#[test]
#[ignore = "requires CANVAS_BAALSD_PATH pointing at a built baalsd"]
fn local_node_manager_starts_baalsd_and_serves_blocks() {
    assert!(
        std::env::var("CANVAS_BAALSD_PATH").is_ok(),
        "set CANVAS_BAALSD_PATH to an absolute baalsd path"
    );
    let data = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.app.data_dir = data.path().to_path_buf();
    config.baals.enable_local_node = true;
    config.baals.local_node_port = TEST_PORT;
    config.baals.node_url = format!("http://127.0.0.1:{TEST_PORT}");

    let mut manager = BaalsNodeManager::new(&config).unwrap();
    manager.initialize().expect("baalsd should start");
    assert!(manager.is_local_node_running(), "baalsd exited after start");

    let client = HttpBaalsClient::new(&config).unwrap();
    let mut genesis = None;
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        if let Ok(block) = client.get_block_info(0) {
            genesis = Some(block);
            break;
        }
    }
    let _ = manager.shutdown();

    let genesis = genesis.expect("local node never answered on the API port");
    assert_eq!(genesis.number, 0);
    assert!(!genesis.hash.is_empty());
}

#[test]
#[ignore = "requires CANVAS_BAALSD_PATH pointing at a built baalsd"]
fn local_node_deploy_invoke_and_state_roundtrip() {
    use canvas_contracts::compiler::Compiler;
    use canvas_contracts::types::VisualGraph;

    assert!(
        std::env::var("CANVAS_BAALSD_PATH").is_ok(),
        "set CANVAS_BAALSD_PATH to an absolute baalsd path"
    );
    const DEPLOY_PORT: u16 = 18091;
    let data = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.app.data_dir = data.path().to_path_buf();
    config.baals.enable_local_node = true;
    config.baals.local_node_port = DEPLOY_PORT;
    config.baals.node_url = format!("http://127.0.0.1:{DEPLOY_PORT}");

    let mut manager = BaalsNodeManager::new(&config).unwrap();
    manager.initialize().expect("baalsd should start");
    assert!(manager.is_local_node_running(), "baalsd exited after start");

    let client = HttpBaalsClient::new(&config).unwrap();
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        if client.get_block_info(0).is_ok() {
            break;
        }
    }

    // The local node mints admin JWTs only for its own consensus key; a
    // throwaway node's key file is the deploy key for this test.
    let key_path = data.path().join("baals-node").join("consensus.key");
    let key_bytes = std::fs::read(&key_path).expect("consensus key readable");
    assert_eq!(key_bytes.len(), 32);
    let deploy_key = hex::encode(&key_bytes);

    // The node charges fees; give the throwaway key a balance
    // before it deploys (a deploy is a fee-paying transaction).
    let deployer = hex::encode(
        ed25519_dalek::SigningKey::from_bytes(&key_bytes.as_slice().try_into().unwrap())
            .verifying_key()
            .to_bytes(),
    );
    client
        .create_account(&deployer, 1_000_000_000, &deploy_key)
        .expect("local node should fund the test key");

    let graph_json = std::fs::read_to_string("tests/fixtures/storage_rw.json").unwrap();
    let graph: VisualGraph = serde_json::from_str(&graph_json).unwrap();
    let compiler = Compiler::new(&config).unwrap();
    let compiled = compiler.compile_with_coreir(&graph).unwrap();
    assert_eq!(
        compiled.metadata.get("backend").map(String::as_str),
        Some("coreir")
    );

    let deployed = client
        .deploy_contract(&compiled.wasm_bytes, serde_json::Value::Null, &deploy_key)
        .expect("deploy should succeed against local BaaLS");
    assert_eq!(deployed.contract_address.len(), 64);
    assert_eq!(
        deployed.transaction_hash.len(),
        64,
        "deploys are transactions"
    );
    assert!(deployed.block_number > 0);

    // The same call as a signed transaction is included in a block.
    let called = client
        .call_contract(&deployed.contract_address, "main", vec![], &deploy_key)
        .expect("contract-call transaction should be included");
    assert!(called.success, "{:?}", called.output);
    assert_eq!(called.transaction_hash.len(), 64);
    assert!(called.block_number > 0);

    let state = client
        .get_contract_state(&deployed.contract_address)
        .expect("state query should succeed");
    assert_eq!(state.address, deployed.contract_address);

    let _ = manager.shutdown();
}

/// A bool flag map with `set` (writes `flag = true`) and `read` (returns the
/// flag as 0/1) handlers, and optionally a `poke` handler that sends `set` to
/// another contract.
fn flag_contract(map: &str, poke_target: Option<&str>) -> canvas_contracts::core::CoreContract {
    use canvas_contracts::core::graph_lowering::RESULT_EVENT;
    use canvas_contracts::core::{
        CallerSpec, CoreContract, CoreType, Effect, ExprKind, Handler, Literal, Operand,
        SendMessage, Stmt, StorageField, ValueId,
    };
    let handler = |name: &str, uses: Vec<Effect>, body: Vec<Stmt>| Handler {
        name: name.to_string(),
        by: CallerSpec::Anyone,
        uses,
        in_state: None,
        next_state: None,
        params: vec![],
        body,
        sends: vec![],
    };
    let key = || Operand::Lit(Literal::Text("flag".to_string()));
    let mut contract = CoreContract::new("Flag")
        .with_storage(vec![StorageField {
            name: map.to_string(),
            ty: CoreType::Map {
                key: Box::new(CoreType::Text),
                value: Box::new(CoreType::Bool),
                max_entries: None,
            },
        }])
        .with_handler(handler(
            "set",
            vec![Effect::Write(map.to_string())],
            vec![Stmt::PutStorage {
                map: map.to_string(),
                key: key(),
                value: Operand::Lit(Literal::Bool(true)),
            }],
        ))
        .with_handler(handler(
            "read",
            vec![Effect::Read(map.to_string())],
            vec![
                Stmt::Bind {
                    result: ValueId(0),
                    linear: false,
                    expr: ExprKind::StorageGet {
                        map: map.to_string(),
                        key: key(),
                    },
                },
                Stmt::Emit {
                    event: RESULT_EVENT.to_string(),
                    data: vec![Operand::Var(ValueId(0))],
                },
            ],
        ));
    if let Some(target) = poke_target {
        let mut poke = handler("poke", vec![Effect::Send("set".to_string())], vec![]);
        poke.sends.push(SendMessage {
            args: vec![],
            route: "set".to_string(),
            recipient: Operand::Lit(Literal::Text(target.to_string())),
            value: None,
        });
        contract = contract.with_handler(poke);
    }
    contract
}

#[test]
#[ignore = "requires CANVAS_BAALSD_PATH pointing at a built baalsd"]
fn local_node_persists_transactions_view_calls_sends_and_events() {
    use canvas_contracts::adapter::{BaaLSAdapter, LedgerAdapter};
    use canvas_contracts::core::wasm_backend::compile_core_contract;

    assert!(
        std::env::var("CANVAS_BAALSD_PATH").is_ok(),
        "set CANVAS_BAALSD_PATH to an absolute baalsd path"
    );
    const PORT: u16 = 18092;
    let data = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.app.data_dir = data.path().to_path_buf();
    config.baals.enable_local_node = true;
    config.baals.local_node_port = PORT;
    config.baals.node_url = format!("http://127.0.0.1:{PORT}");

    let mut manager = BaalsNodeManager::new(&config).unwrap();
    manager.initialize().expect("baalsd should start");
    let client = HttpBaalsClient::new(&config).unwrap();
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        if client.get_block_info(0).is_ok() {
            break;
        }
    }
    let key_bytes = std::fs::read(data.path().join("baals-node").join("consensus.key")).unwrap();
    let key = hex::encode(&key_bytes);
    let deployer = hex::encode(
        ed25519_dalek::SigningKey::from_bytes(&key_bytes.as_slice().try_into().unwrap())
            .verifying_key()
            .to_bytes(),
    );
    client
        .create_account(&deployer, 1_000_000_000, &key)
        .expect("local node should fund the test key");
    let adapter = BaaLSAdapter::new(&config).unwrap();

    let result = (|| {
        let read_flag = |address: &str| -> u64 {
            let value = adapter.query_contract(address, "read", vec![]).unwrap();
            value["result_u64"].as_u64().unwrap()
        };

        // A transaction's storage write persists and is visible to later reads.
        let target = compile_core_contract(&flag_contract("flags", None)).unwrap();
        let target = client
            .deploy_contract(&target.wasm_bytes, serde_json::Value::Null, &key)
            .unwrap()
            .contract_address;
        assert_eq!(read_flag(&target), 0);

        let mut events = adapter
            .subscribe_events(vec!["blocks".to_string()])
            .expect("event stream should open");
        events
            .set_read_timeout(Some(std::time::Duration::from_secs(30)))
            .unwrap();

        let set = adapter.call_contract(&target, "set", vec![], &key).unwrap();
        assert!(set.success, "{:?}", set.output);
        assert_eq!(
            read_flag(&target),
            1,
            "set must persist through a transaction"
        );

        let block = events.next_event().unwrap().expect("a block event");
        assert_eq!(block.channel, "blocks");
        assert!(block.event.get("NewBlock").is_some(), "{:?}", block.event);
        events.close().unwrap();

        // A send from one contract runs the route on another.
        let other = compile_core_contract(&flag_contract("other_flags", None)).unwrap();
        let other = client
            .deploy_contract(&other.wasm_bytes, serde_json::Value::Null, &key)
            .unwrap()
            .contract_address;
        let caller = compile_core_contract(&flag_contract("caller_flags", Some(&other))).unwrap();
        assert!(caller
            .imports
            .contains(&"env.baals_call_contract".to_string()));
        let caller = client
            .deploy_contract(&caller.wasm_bytes, serde_json::Value::Null, &key)
            .unwrap()
            .contract_address;
        assert_eq!(read_flag(&other), 0);
        let poke = adapter
            .call_contract(&caller, "poke", vec![], &key)
            .unwrap();
        assert!(poke.success, "{:?}", poke.output);
        assert_eq!(
            read_flag(&other),
            1,
            "the send must run `set` on the recipient"
        );
    })
    .pipe_unwind();

    let _ = manager.shutdown();
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

/// `deposit` accepts value and emits a result event; `pay` (when `payee` is
/// set) pays that wallet 300; `forward` (when `forward_to` is set) sends 50
/// to that contract's `deposit`.
fn vault_contract(
    payee: Option<&str>,
    forward_to: Option<&str>,
) -> canvas_contracts::core::CoreContract {
    use canvas_contracts::core::graph_lowering::RESULT_EVENT;
    use canvas_contracts::core::{
        AssetDecl, AssetKind, AssetTransfer, CallerSpec, CoreContract, Effect, Handler, Literal,
        Operand, SendMessage, Stmt,
    };
    let handler = |name: &str, uses: Vec<Effect>, body: Vec<Stmt>| Handler {
        name: name.to_string(),
        by: CallerSpec::Anyone,
        uses,
        in_state: None,
        next_state: None,
        params: vec![],
        body,
        sends: vec![],
    };
    let value_send = |route: &str, to: &str, amount: u128| SendMessage {
        args: vec![],
        route: route.to_string(),
        recipient: Operand::Lit(Literal::Text(to.to_string())),
        value: Some(AssetTransfer {
            asset: "Native".to_string(),
            amount: Operand::Lit(Literal::UInt(amount)),
        }),
    };
    let mut contract = CoreContract::new("Vault")
        .with_assets(vec![AssetDecl {
            name: "Native".to_string(),
            kind: AssetKind::Coin,
        }])
        .with_handler(handler(
            "deposit",
            vec![],
            vec![Stmt::Emit {
                event: RESULT_EVENT.to_string(),
                data: vec![Operand::Lit(Literal::UInt(1))],
            }],
        ));
    if let Some(payee) = payee {
        let mut pay = handler("pay", vec![Effect::Send("native".to_string())], vec![]);
        pay.sends.push(value_send("native", payee, 300));
        contract = contract.with_handler(pay);
    }
    if let Some(target) = forward_to {
        let mut forward = handler("forward", vec![Effect::Send("deposit".to_string())], vec![]);
        forward.sends.push(value_send("deposit", target, 50));
        contract = contract.with_handler(forward);
    }
    contract
}

#[test]
#[ignore = "requires CANVAS_BAALSD_PATH pointing at a built baalsd"]
fn local_node_moves_value_through_contract_sends_and_broadcasts_contract_events() {
    use canvas_contracts::adapter::{BaaLSAdapter, LedgerAdapter};
    use canvas_contracts::baals::tx::{contract_account_key, parse_contract_id};
    use canvas_contracts::core::wasm_backend::compile_core_contract;

    assert!(
        std::env::var("CANVAS_BAALSD_PATH").is_ok(),
        "set CANVAS_BAALSD_PATH to an absolute baalsd path"
    );
    const PORT: u16 = 18093;
    let data = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.app.data_dir = data.path().to_path_buf();
    config.baals.enable_local_node = true;
    config.baals.local_node_port = PORT;
    config.baals.node_url = format!("http://127.0.0.1:{PORT}");

    let mut manager = BaalsNodeManager::new(&config).unwrap();
    manager.initialize().expect("baalsd should start");
    let client = HttpBaalsClient::new(&config).unwrap();
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        if client.get_block_info(0).is_ok() {
            break;
        }
    }
    let key_bytes = std::fs::read(data.path().join("baals-node").join("consensus.key")).unwrap();
    let key = hex::encode(&key_bytes);
    let deployer = hex::encode(
        ed25519_dalek::SigningKey::from_bytes(&key_bytes.as_slice().try_into().unwrap())
            .verifying_key()
            .to_bytes(),
    );
    // A user key that is not the node's: signed transactions need no admin
    // token, so the operator only funds it.
    let _ = deployer;
    let operator_key = key;
    let user = ed25519_dalek::SigningKey::from_bytes(&[77u8; 32]);
    let key = hex::encode(user.to_bytes());
    client
        .create_account(
            &hex::encode(user.verifying_key().to_bytes()),
            1_000_000_000,
            &operator_key,
        )
        .expect("local node should fund the user key");
    let adapter = BaaLSAdapter::new(&config).unwrap();
    let payee = hex::encode(
        ed25519_dalek::SigningKey::from_bytes(&[42u8; 32])
            .verifying_key()
            .to_bytes(),
    );

    let result = (|| {
        let deploy = |contract: canvas_contracts::core::CoreContract| -> String {
            let module = compile_core_contract(&contract).unwrap();
            client
                .deploy_contract(&module.wasm_bytes, serde_json::Value::Null, &key)
                .unwrap()
                .contract_address
        };
        let contract_balance = |address: &str| -> u64 {
            let account = contract_account_key(&parse_contract_id(address).unwrap());
            client.account_balance(&hex::encode(account)).unwrap()
        };

        let other = deploy(vault_contract(None, None));
        let vault = deploy(vault_contract(Some(&payee), Some(&other)));

        let mut events = adapter
            .subscribe_events(vec!["contracts".to_string()])
            .expect("event stream should open");
        events
            .set_read_timeout(Some(std::time::Duration::from_secs(30)))
            .unwrap();

        // The call's value reaches the contract, and its event is broadcast.
        let deposit = client
            .call_contract_with_value(&vault, "deposit", vec![], 1_000, &key)
            .unwrap();
        assert!(deposit.success, "{:?}", deposit.output);
        assert_eq!(contract_balance(&vault), 1_000);
        let event = events.next_event().unwrap().expect("a contract event");
        assert_eq!(event.channel, "contracts");
        let body = &event.event["ContractEvent"];
        assert_eq!(body["contract_id"], vault.as_str(), "{:?}", event.event);
        assert_eq!(body["tx_hash"], deposit.transaction_hash.as_str());
        events.close().unwrap();

        // A `native` send pays the wallet from the contract's balance.
        let pay = adapter.call_contract(&vault, "pay", vec![], &key).unwrap();
        assert!(pay.success, "{:?}", pay.output);
        assert_eq!(contract_balance(&vault), 700);
        assert_eq!(client.account_balance(&payee).unwrap(), 300);

        // A value-carrying send calls the other contract and moves value.
        let forward = adapter
            .call_contract(&vault, "forward", vec![], &key)
            .unwrap();
        assert!(forward.success, "{:?}", forward.output);
        assert_eq!(contract_balance(&vault), 650);
        assert_eq!(contract_balance(&other), 50);

        // Paying more than the contract holds fails without moving value.
        let mut drained = 650;
        while drained >= 300 {
            let pay = adapter.call_contract(&vault, "pay", vec![], &key).unwrap();
            assert!(pay.success, "{:?}", pay.output);
            drained -= 300;
        }
        let refused = adapter.call_contract(&vault, "pay", vec![], &key).unwrap();
        assert!(!refused.success, "only {drained} left to pay 300 from");
        assert_eq!(contract_balance(&vault), drained);
        assert_eq!(client.account_balance(&payee).unwrap(), 900);
    })
    .pipe_unwind();

    let _ = manager.shutdown();
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

/// `mint` by role `Minter`: adds 5 to the caller's balance and emits it.
fn minter_contract() -> canvas_contracts::core::CoreContract {
    use canvas_contracts::core::{
        AssetDecl, AssetKind, CallerSpec, CoreContract, CoreType, ExprKind, Handler, Literal,
        Operand, Stmt, StorageField, ValueId,
    };
    let var = |id| Operand::Var(ValueId(id));
    CoreContract::new("Token")
        .with_assets(vec![AssetDecl {
            name: "Coin".to_string(),
            kind: AssetKind::Coin,
        }])
        .with_roles(&["Minter"])
        .with_storage(vec![StorageField {
            name: "balances".to_string(),
            ty: CoreType::Map {
                key: Box::new(CoreType::Text),
                value: Box::new(CoreType::Asset("Coin".to_string())),
                max_entries: None,
            },
        }])
        .with_handler(Handler {
            name: "mint".to_string(),
            by: CallerSpec::Role("Minter".to_string()),
            uses: vec![],
            in_state: None,
            next_state: None,
            params: vec![],
            body: vec![
                Stmt::Bind {
                    result: ValueId(0),
                    linear: false,
                    expr: ExprKind::CallerAddress,
                },
                Stmt::Bind {
                    result: ValueId(1),
                    linear: true,
                    expr: ExprKind::AssetMint {
                        asset: "Coin".to_string(),
                        cap: "Minter".to_string(),
                        amount: Operand::Lit(Literal::UInt(5)),
                    },
                },
                Stmt::PutStorage {
                    map: "balances".to_string(),
                    key: var(0),
                    value: var(1),
                },
                Stmt::Bind {
                    result: ValueId(2),
                    linear: false,
                    expr: ExprKind::StorageGet {
                        map: "balances".to_string(),
                        key: var(0),
                    },
                },
                Stmt::Emit {
                    event: "Minted".to_string(),
                    data: vec![var(2)],
                },
            ],
            sends: vec![],
        })
}

#[test]
#[ignore = "requires CANVAS_BAALSD_PATH pointing at a built baalsd"]
fn local_node_deployer_is_admin_and_role_guards_hold() {
    use canvas_contracts::adapter::{BaaLSAdapter, LedgerAdapter};
    use canvas_contracts::core::wasm_backend::compile_core_contract;

    assert!(
        std::env::var("CANVAS_BAALSD_PATH").is_ok(),
        "set CANVAS_BAALSD_PATH to an absolute baalsd path"
    );
    const PORT: u16 = 18094;
    let data = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.app.data_dir = data.path().to_path_buf();
    config.baals.enable_local_node = true;
    config.baals.local_node_port = PORT;
    config.baals.node_url = format!("http://127.0.0.1:{PORT}");

    let mut manager = BaalsNodeManager::new(&config).unwrap();
    manager.initialize().expect("baalsd should start");
    let client = HttpBaalsClient::new(&config).unwrap();
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        if client.get_block_info(0).is_ok() {
            break;
        }
    }
    let operator_key =
        hex::encode(std::fs::read(data.path().join("baals-node").join("consensus.key")).unwrap());
    let fund = |seed: u8| -> (String, String) {
        let signing = ed25519_dalek::SigningKey::from_bytes(&[seed; 32]);
        let account = hex::encode(signing.verifying_key().to_bytes());
        client
            .create_account(&account, 1_000_000_000, &operator_key)
            .expect("local node should fund the key");
        (hex::encode(signing.to_bytes()), account)
    };
    let (admin_key, admin) = fund(77);
    let (outsider_key, outsider) = fund(78);
    let adapter = BaaLSAdapter::new(&config).unwrap();

    let result = (|| {
        let module = compile_core_contract(&minter_contract()).unwrap();
        assert!(module.exports.contains(&"init".to_string()));
        // The deploy carries an init payload, so `init` makes the deployer
        // admin inside the deploy transaction.
        let token = client
            .deploy_contract(&module.wasm_bytes, serde_json::Value::Null, &admin_key)
            .unwrap()
            .contract_address;
        let call = |key: &str, method: &str, args: Vec<serde_json::Value>| {
            adapter.call_contract(&token, method, args, key).unwrap()
        };
        // BaaLS reports reverts without the contract's reason; the reasons
        // (ALREADY_INITIALIZED, UNAUTHORIZED, NOT_ADMIN) are checked in the
        // back end's simulator tests.
        let refused = |key: &str, method: &str, args: Vec<serde_json::Value>, _reason: &str| {
            let outcome = call(key, method, args);
            assert!(!outcome.success, "{method} should be refused");
        };
        let grant = |account: &str| {
            vec![
                serde_json::json!("Minter"),
                serde_json::json!(account.to_string()),
            ]
        };

        refused(&outsider_key, "init", vec![], "ALREADY_INITIALIZED");
        refused(&admin_key, "mint", vec![], "UNAUTHORIZED");
        refused(&outsider_key, "grant_role", grant(&outsider), "NOT_ADMIN");

        let granted = call(&admin_key, "grant_role", grant(&admin));
        assert!(granted.success, "{:?}", granted.output);
        let minted = call(&admin_key, "mint", vec![]);
        assert!(minted.success, "{:?}", minted.output);
        refused(&outsider_key, "mint", vec![], "UNAUTHORIZED");

        let granted = call(&admin_key, "grant_role", grant(&outsider));
        assert!(granted.success, "{:?}", granted.output);
        let minted = call(&outsider_key, "mint", vec![]);
        assert!(minted.success, "{:?}", minted.output);

        let revoked = call(&admin_key, "revoke_role", grant(&outsider));
        assert!(revoked.success, "{:?}", revoked.output);
        refused(&outsider_key, "mint", vec![], "UNAUTHORIZED");
    })
    .pipe_unwind();

    let _ = manager.shutdown();
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

#[test]
#[ignore = "requires CANVAS_BAALSD_PATH pointing at a built baalsd"]
fn local_node_contract_views_return_typed_results() {
    use canvas_contracts::adapter::{BaaLSAdapter, LedgerAdapter};
    use canvas_contracts::core::wasm_backend::compile_core_contract;

    assert!(
        std::env::var("CANVAS_BAALSD_PATH").is_ok(),
        "set CANVAS_BAALSD_PATH to an absolute baalsd path"
    );
    const PORT: u16 = 18095;
    let data = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.app.data_dir = data.path().to_path_buf();
    config.baals.enable_local_node = true;
    config.baals.local_node_port = PORT;
    config.baals.node_url = format!("http://127.0.0.1:{PORT}");

    let mut manager = BaalsNodeManager::new(&config).unwrap();
    manager.initialize().expect("baalsd should start");
    let client = HttpBaalsClient::new(&config).unwrap();
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        if client.get_block_info(0).is_ok() {
            break;
        }
    }
    let operator_key =
        hex::encode(std::fs::read(data.path().join("baals-node").join("consensus.key")).unwrap());
    let signing = ed25519_dalek::SigningKey::from_bytes(&[79; 32]);
    let account = hex::encode(signing.verifying_key().to_bytes());
    client
        .create_account(&account, 1_000_000_000, &operator_key)
        .expect("local node should fund the key");
    let key = hex::encode(signing.to_bytes());
    let adapter = BaaLSAdapter::new(&config).unwrap();

    let compile = |source: &str| {
        let (_, core) = canvas_contracts::ccl::compile_text(source).unwrap();
        compile_core_contract(&core).unwrap().wasm_bytes
    };
    let oracle_wasm = compile(
        r#"
contract Oracle {
  handler quote(amount: u128)
    by anyone
    uses emit(GraphResult)
  {
    return amount + 1
  }
}
"#,
    );
    let consumer_wasm = compile(
        r#"
contract Consumer {
  handler price(oracle: Address)
    by anyone
    uses emit(GraphResult)
  {
    let quoted = view_uint(oracle, "quote", 41)
    return quoted + 100
  }
}
"#,
    );

    let result = (|| {
        let deploy = |wasm: &[u8]| {
            client
                .deploy_contract(wasm, serde_json::Value::Null, &key)
                .unwrap()
                .contract_address
        };
        let oracle = deploy(&oracle_wasm);
        let consumer = deploy(&consumer_wasm);

        // Consumer.price views Oracle.quote(41) = 42 and returns 142, inside
        // a read-only query (views are allowed there).
        let price = adapter
            .query_contract(&consumer, "price", vec![serde_json::json!(oracle)])
            .unwrap();
        assert_eq!(price["result_u64"], 142, "{price}");

        // The same through a transaction.
        let call = adapter
            .call_contract(&consumer, "price", vec![serde_json::json!(oracle)], &key)
            .unwrap();
        assert!(call.success, "{:?}", call.output);

        // A view of an address with no contract fails, reverting the caller.
        let missing = "11".repeat(32);
        let failed = adapter.query_contract(&consumer, "price", vec![serde_json::json!(missing)]);
        assert!(failed.is_err(), "{failed:?}");
    })
    .pipe_unwind();

    let _ = manager.shutdown();
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

/// Runs a closure, catching a panic so the node can be shut down first.
trait PipeUnwind {
    fn pipe_unwind(self) -> std::thread::Result<()>;
}

impl<F: FnOnce()> PipeUnwind for F {
    fn pipe_unwind(self) -> std::thread::Result<()> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(self))
    }
}
