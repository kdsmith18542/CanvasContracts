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

    // The node charges fees; give the throwaway key a balance.
    let deployer = hex::encode(
        ed25519_dalek::SigningKey::from_bytes(&key_bytes.as_slice().try_into().unwrap())
            .verifying_key()
            .to_bytes(),
    );
    client
        .create_account(&deployer, 1_000_000_000, &deploy_key)
        .expect("local node should fund the test key");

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

/// Runs a closure, catching a panic so the node can be shut down first.
trait PipeUnwind {
    fn pipe_unwind(self) -> std::thread::Result<()>;
}

impl<F: FnOnce()> PipeUnwind for F {
    fn pipe_unwind(self) -> std::thread::Result<()> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(self))
    }
}
