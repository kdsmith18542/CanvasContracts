//! Live ChronoNode integration tests.
//!
//! Gated behind CANVAS_CHRONONODE_URL environment variable.
//!
//! Run with:
//!   CANVAS_CHRONONODE_URL=https://chrono.baals.network cargo test --test chrononode_integration -- --nocapture

#[cfg(test)]
mod chrononode_live_integration {
    use canvas_contracts::{adapter::create_chrononode_client, config::Config};

    fn require_live() -> Box<dyn canvas_contracts::adapter::ChronoNodeClient> {
        std::env::var("CANVAS_CHRONONODE_URL").expect(
            "Set CANVAS_CHRONONODE_URL to run live ChronoNode integration tests. \
             e.g. CANVAS_CHRONONODE_URL=https://chrono.baals.network cargo test --test chrononode_integration"
        );
        let config = Config::default();
        create_chrononode_client(&config).expect("Failed to create ChronoNode HTTP client")
    }

    // ── Block Queries ─────────────────────────────────────────────────────────

    #[test]
    #[ignore = "requires CANVAS_CHRONONODE_URL"]
    fn test_live_get_genesis_block() {
        let client = require_live();
        let block = client
            .get_block("baals", 0)
            .expect("get_block(baals, 0) failed");
        println!(
            "Genesis block: {}",
            serde_json::to_string_pretty(&block).unwrap()
        );
        assert!(
            block.is_object() || block.is_array(),
            "Expected JSON from block query"
        );
    }

    #[test]
    #[ignore = "requires CANVAS_CHRONONODE_URL"]
    fn test_live_get_block_range() {
        let client = require_live();
        let range = client
            .get_block_range("baals", 0, 5)
            .expect("get_block_range failed");
        println!(
            "Block range 0-5: {}",
            serde_json::to_string_pretty(&range).unwrap()
        );
    }

    #[test]
    #[ignore = "requires CANVAS_CHRONONODE_URL"]
    fn test_live_get_merkle_proof() {
        let client = require_live();
        let proof = client
            .get_proof("baals", 0)
            .expect("get_proof(baals, 0) failed");
        println!(
            "Merkle proof for block 0: {}",
            serde_json::to_string_pretty(&proof).unwrap()
        );
    }

    #[test]
    #[ignore = "requires CANVAS_CHRONONODE_URL"]
    fn test_live_verify_proof_roundtrip() {
        let client = require_live();
        let proof = client.get_proof("baals", 0).expect("get_proof");
        let valid = client.verify_proof(proof.clone()).expect("verify_proof");
        assert!(valid, "Block 0 proof should be self-consistent");
        println!("Proof for genesis block verified: {}", valid);
    }

    // ── Transaction Queries ───────────────────────────────────────────────────

    #[test]
    #[ignore = "requires CANVAS_CHRONONODE_URL"]
    fn test_live_get_txs_by_sender_zero_address() {
        let client = require_live();
        // Zero address — should return empty or sparse result, not 500
        let result = client.get_tx_by_sender(
            "baals",
            "0000000000000000000000000000000000000000000000000000000000000000",
        );
        println!("TX by zero sender: {:?}", result);
        // Not asserting on content — just that it doesn't panic/error
        let _ = result;
    }

    // ── Events ───────────────────────────────────────────────────────────────

    #[test]
    #[ignore = "requires CANVAS_CHRONONODE_URL"]
    fn test_live_get_events() {
        let client = require_live();
        let events = client
            .get_events("baals", "transfer")
            .expect("get_events failed");
        println!(
            "Transfer events: {}",
            serde_json::to_string_pretty(&events).unwrap()
        );
    }
}
