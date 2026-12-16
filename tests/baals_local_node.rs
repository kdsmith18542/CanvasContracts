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
    let deploy_key = hex::encode(key_bytes);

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

    let called = client
        .call_contract(&deployed.contract_address, "main", vec![], &deploy_key)
        .expect("invoke should succeed against local BaaLS");
    assert!(called.success);
    assert_eq!(
        called.output["result"],
        serde_json::json!("2a00000000000000"),
        "StorageRW main should return 42 as 8-byte LE"
    );

    // State querying works against the node. Note: BaaLS's direct
    // `/api/v1/contracts/invoke` runtime path returns the call output without
    // applying `side_effects` to ledger storage yet, so this smoke test checks
    // the read endpoint rather than persisted writes.
    let state = client
        .get_contract_state(&deployed.contract_address)
        .expect("state query should succeed");
    assert_eq!(state.address, deployed.contract_address);

    let _ = manager.shutdown();
}
