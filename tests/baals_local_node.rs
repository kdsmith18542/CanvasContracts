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
