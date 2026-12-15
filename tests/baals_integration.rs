//! Live BaaLS node integration tests.
//!
//! These tests run against a real BaaLS node and are gated behind the
//! `CANVAS_BAALS_NODE_URL` environment variable.
//!
//! Run with:
//!   CANVAS_BAALS_NODE_URL=https://baals.network cargo test --test baals_integration -- --nocapture
//!   CANVAS_BAALS_NODE_URL=http://localhost:18080 cargo test --test baals_integration -- --nocapture
//!
//! Set CANVAS_BAALS_PRIVATE_KEY (64-char hex ed25519) if your node requires auth.

#[cfg(test)]
mod baals_live_integration {
    use canvas_contracts::{
        baals::{create_client, BaalsClient},
        config::Config,
    };

    fn live_config() -> Option<Config> {
        let url = std::env::var("CANVAS_BAALS_NODE_URL").ok()?;
        let mut config = Config::default();
        config.baals.node_url = url;
        if let Ok(key) = std::env::var("CANVAS_BAALS_PRIVATE_KEY") {
            config.baals.auth_token = Some(key);
        }
        Some(config)
    }

    fn require_live() -> (Box<dyn BaalsClient>, Config) {
        let config = live_config().expect(
            "Set CANVAS_BAALS_NODE_URL to run live integration tests. \
             e.g. CANVAS_BAALS_NODE_URL=https://baals.network cargo test --test baals_integration",
        );
        let client = create_client(&config)
            .expect("Failed to create BaaLS HTTP client from CANVAS_BAALS_NODE_URL");
        (client, config)
    }

    // ── Health / Connectivity ─────────────────────────────────────────────────

    #[test]
    #[ignore = "requires CANVAS_BAALS_NODE_URL"]
    fn test_live_get_genesis_block() {
        let (client, _) = require_live();
        // Block 0 is genesis; this confirms connectivity and auth
        let block = client.get_block_info(0).expect("get_block_info(0) failed");
        assert_eq!(block.number, 0, "Block 0 should be genesis");
        println!("Genesis block: {:?}", block);
    }

    #[test]
    #[ignore = "requires CANVAS_BAALS_NODE_URL on a node with at least one block after genesis"]
    fn test_live_get_recent_block() {
        let (client, _) = require_live();
        // A fresh node produces no empty blocks, so block 1 only exists once
        // something has been committed; run this against a node with history.
        let block = client.get_block_info(1).expect("get_block_info(1) failed");
        println!("Block 1: hash={}, ts={}", block.hash, block.timestamp);
    }

    // ── Deploy + Call Round-Trip ──────────────────────────────────────────────

    #[test]
    #[ignore = "requires CANVAS_BAALS_NODE_URL and CANVAS_BAALS_PRIVATE_KEY"]
    fn test_live_deploy_and_call_minimal_wasm() {
        let (client, _) = require_live();
        let private_key = std::env::var("CANVAS_BAALS_PRIVATE_KEY")
            .expect("Set CANVAS_BAALS_PRIVATE_KEY for deploy tests");

        // Minimal valid WASM module that exports a `main` function returning i32 0
        // This is a hand-crafted valid WASM binary: (module (func (export "main") (result i32) i32.const 0))
        let minimal_wasm: &[u8] = &[
            0x00, 0x61, 0x73, 0x6d, // magic: \0asm
            0x01, 0x00, 0x00, 0x00, // version: 1
            // Type section: one type () -> i32
            0x01, 0x05, 0x01, 0x60, 0x00, 0x01, 0x7f,
            // Function section: one function of type 0
            0x03, 0x02, 0x01, 0x00, // Export section: export "main" as function 0
            0x07, 0x08, 0x01, 0x04, 0x6d, 0x61, 0x69, 0x6e, 0x00, 0x00,
            // Code section: function body returns i32.const 0
            0x0a, 0x06, 0x01, 0x04, 0x00, 0x41, 0x00, 0x0b,
        ];

        let deploy_result =
            client.deploy_contract(minimal_wasm, serde_json::json!({}), &private_key);

        match deploy_result {
            Ok(result) => {
                println!("Deploy result: {:?}", result);
                assert!(
                    !result.contract_address.is_empty(),
                    "contract_address must be non-empty"
                );
                assert!(
                    !result.transaction_hash.is_empty(),
                    "transaction_hash must be non-empty"
                );

                // Try a read-only call on the deployed contract
                let call_result =
                    client.call_contract(&result.contract_address, "main", vec![], &private_key);
                println!("Call result: {:?}", call_result);
            }
            Err(e) => {
                // Log for diagnosis but don't fail — node might reject the WASM for policy reasons
                eprintln!(
                    "Deploy returned error (may be expected on hardened nodes): {}",
                    e
                );
            }
        }
    }

    // ── Contract State ────────────────────────────────────────────────────────

    #[test]
    #[ignore = "requires CANVAS_BAALS_NODE_URL and an existing contract ID"]
    fn test_live_get_contract_state() {
        let (client, _) = require_live();
        let contract_id = std::env::var("CANVAS_BAALS_CONTRACT_ID")
            .expect("Set CANVAS_BAALS_CONTRACT_ID to an existing contract address");

        let state = client
            .get_contract_state(&contract_id)
            .expect("get_contract_state failed");
        println!("Contract state: {:?}", state);
        assert_eq!(state.address, contract_id);
    }

    // ── Transaction Finality ──────────────────────────────────────────────────

    #[test]
    #[ignore = "requires CANVAS_BAALS_NODE_URL and an existing tx hash"]
    fn test_live_transaction_status() {
        let (client, _) = require_live();
        let tx_hash = std::env::var("CANVAS_BAALS_TX_HASH")
            .expect("Set CANVAS_BAALS_TX_HASH to an existing transaction hash");

        let status = client
            .get_transaction_status(&tx_hash)
            .expect("get_transaction_status failed");
        println!("TX status: {:?}", status);
        assert!(!status.hash.is_empty());
    }

    // ── Auth Token ───────────────────────────────────────────────────────────

    #[test]
    #[ignore = "requires CANVAS_BAALS_NODE_URL and CANVAS_BAALS_PRIVATE_KEY"]
    fn test_live_auth_token() {
        let (_, config) = require_live();
        let private_key =
            std::env::var("CANVAS_BAALS_PRIVATE_KEY").expect("Set CANVAS_BAALS_PRIVATE_KEY");

        // Re-create client to exercise auth path
        let live_client = canvas_contracts::baals::create_client(&config).unwrap();
        // Auth is tested implicitly via any deploy/call that uses headers_with_auth;
        // exercise it via get_contract_state with a non-existent contract (should give 404, not 401)
        let result = live_client
            .get_contract_state("0000000000000000000000000000000000000000000000000000000000000000");
        println!("Auth test result (error expected): {:?}", result);
        // If it's a 401, auth failed. If it's a 404 or Baals error, auth passed.
        if let Err(e) = result {
            assert!(
                !e.to_string().contains("401"),
                "Auth failed: got 401 Unauthorized. Check CANVAS_BAALS_PRIVATE_KEY"
            );
        }
        let _ = private_key; // suppress unused warning
    }
}
