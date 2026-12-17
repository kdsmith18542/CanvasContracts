//! Live ChronoNode integration tests.
//!
//! Gated behind `CANVAS_CHRONONODE_URL` and `#[ignore]` so normal CI stays
//! offline.
//!
//! Run with:
//!   CANVAS_CHRONONODE_URL=https://chrono.resurge.cc \
//!     cargo test --test chrononode_integration -- --ignored --nocapture

#[cfg(test)]
mod chrononode_live_integration {
    use canvas_contracts::{adapter::ChronoNodeClient, config::Config};

    fn require_live() -> Box<dyn ChronoNodeClient> {
        let url = std::env::var("CANVAS_CHRONONODE_URL").expect(
            "Set CANVAS_CHRONONODE_URL to run live ChronoNode integration tests. \
             e.g. CANVAS_CHRONONODE_URL=https://chrono.resurge.cc cargo test --test chrononode_integration -- --ignored",
        );
        let mut config = Config::default();
        config.chrononode.api_url = Some(url);
        canvas_contracts::adapter::create_chrononode_client(&config)
            .expect("Failed to create ChronoNode HTTP client")
    }

    fn first_chain(client: &dyn ChronoNodeClient) -> String {
        let chains = client
            .list_chains(Some(1), Some(10))
            .expect("list_chains failed");
        chains
            .as_array()
            .and_then(|chains| chains.first())
            .and_then(|chain| chain.get("chain_id"))
            .and_then(|chain| chain.as_str())
            .expect("ChronoNode returned no indexed chains")
            .to_string()
    }

    #[test]
    #[ignore = "requires CANVAS_CHRONONODE_URL"]
    fn test_live_list_chains() {
        let client = require_live();
        let chains = client
            .list_chains(Some(1), Some(10))
            .expect("list_chains failed");
        println!("Chains: {}", serde_json::to_string_pretty(&chains).unwrap());
        assert!(chains.is_array());
    }

    #[test]
    #[ignore = "requires CANVAS_CHRONONODE_URL"]
    fn test_live_get_genesis_block_and_by_hash() {
        let client = require_live();
        let chain = first_chain(client.as_ref());
        let block = client
            .get_block(&chain, 0)
            .expect("get_block(chain, 0) failed");
        assert_eq!(block["height"], 0);
        assert_eq!(block["chain_id"], chain.as_str());
        let block_hash = block["block_hash"]
            .as_str()
            .expect("block_hash missing from ChronoNode BlockResponse");
        assert!(!block_hash.is_empty());
        let by_hash = client
            .get_block_by_hash(&chain, block_hash)
            .expect("get_block_by_hash failed");
        assert_eq!(by_hash["height"], 0);
        assert_eq!(by_hash["block_hash"], block_hash);
    }

    #[test]
    #[ignore = "requires CANVAS_CHRONONODE_URL"]
    fn test_live_get_block_range() {
        let client = require_live();
        let chain = first_chain(client.as_ref());
        let range = client
            .get_block_range(&chain, 0, 1)
            .expect("get_block_range failed");
        assert!(range.is_array());
        println!(
            "Block range 0-1 on {}: {}",
            chain,
            serde_json::to_string_pretty(&range).unwrap()
        );
    }

    #[test]
    #[ignore = "requires CANVAS_CHRONONODE_URL"]
    fn test_live_merkle_proof_roundtrip() {
        let client = require_live();
        let chain = first_chain(client.as_ref());
        let proof = client.get_proof(&chain, 0).expect("get_proof failed");
        // `get_proof` unwraps ChronoNode's `{"proof": ...}` envelope.
        assert_eq!(proof["version"], "chrononode-proof-v1");
        assert_eq!(proof["height"], 0);
        let valid = client.verify_proof(proof).expect("verify_proof failed");
        assert!(valid, "genesis block proof should verify");
    }

    #[test]
    #[ignore = "requires CANVAS_CHRONONODE_URL"]
    fn test_live_tx_and_event_queries() {
        let client = require_live();
        let chain = first_chain(client.as_ref());
        let txs = client
            .get_tx_by_sender(
                &chain,
                "0000000000000000000000000000000000000000000000000000000000000000",
            )
            .expect("get_tx_by_sender failed");
        assert!(txs.is_array());
        let events = client
            .get_events(&chain, "transfer")
            .expect("get_events failed");
        assert!(events.is_array());
        let attestations = client
            .list_attestations(&chain)
            .expect("list_attestations failed");
        assert!(attestations.is_array());
    }

    #[test]
    #[ignore = "requires CANVAS_CHRONONODE_URL"]
    fn test_live_address_queries() {
        let client = require_live();
        let chain = first_chain(client.as_ref());
        let last_seen = client
            .get_address_last_seen(&chain, "zero-address")
            .expect("get_address_last_seen failed");
        assert_eq!(last_seen["chain_id"], chain.as_str());
        let dormancy = client
            .get_address_dormancy(&chain, "zero-address")
            .expect("get_address_dormancy failed");
        assert_eq!(dormancy["chain_id"], chain.as_str());
        let evidence = client
            .get_address_evidence(&chain, "zero-address")
            .expect("get_address_evidence failed");
        assert_eq!(evidence["chain_id"], chain.as_str());
    }
}
