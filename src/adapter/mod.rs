//! Traits and adapters for decoupling the Canvas Contracts engine from specific ledger and history implementations.

use crate::baals::{create_client, BaalsClient, DeploymentResult, TransactionResult};
use crate::config::Config;
use crate::error::{CanvasError, CanvasResult};

/// Information about the connected ledger runtime
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RuntimeInfo {
    pub name: String,
    pub version: String,
    pub status: String,
}

/// Generic interface to interact with a smart contract ledger target
pub trait LedgerAdapter: Send + Sync {
    /// Verify health and get information about the connected runtime
    fn validate_runtime(&self) -> CanvasResult<RuntimeInfo>;
    /// Simulate running a contract without recording it on the ledger
    fn simulate_contract(
        &self,
        wasm: &[u8],
        input: serde_json::Value,
    ) -> CanvasResult<serde_json::Value>;
    /// Deploy a contract WASM to the ledger
    fn deploy_contract(
        &self,
        wasm: &[u8],
        args: serde_json::Value,
        signer_key: &str,
    ) -> CanvasResult<DeploymentResult>;
    /// Invoke a method on a deployed contract
    fn call_contract(
        &self,
        contract_address: &str,
        function_name: &str,
        arguments: Vec<serde_json::Value>,
        signer_key: &str,
    ) -> CanvasResult<TransactionResult>;
    /// Query a read-only view of a deployed contract state
    fn query_contract(
        &self,
        contract_address: &str,
        function_name: &str,
        arguments: Vec<serde_json::Value>,
    ) -> CanvasResult<serde_json::Value>;
    /// Subscribe to real-time execution events
    fn subscribe_events(&self, channels: Vec<String>) -> CanvasResult<()>;
}

/// BaaLS blockchain adapter
pub struct BaaLSAdapter {
    client: Box<dyn BaalsClient>,
}

impl BaaLSAdapter {
    /// Create a new BaaLS blockchain adapter
    pub fn new(config: &Config) -> CanvasResult<Self> {
        let client = create_client(config)?;
        Ok(Self { client })
    }
}

impl LedgerAdapter for BaaLSAdapter {
    fn validate_runtime(&self) -> CanvasResult<RuntimeInfo> {
        match self.client.get_block_info(0) {
            Ok(_) => Ok(RuntimeInfo {
                name: "BaaLS".to_string(),
                version: "0.1.0".to_string(),
                status: "healthy".to_string(),
            }),
            Err(_) => Ok(RuntimeInfo {
                name: "BaaLS".to_string(),
                version: "0.1.0".to_string(),
                status: "unreachable".to_string(),
            }),
        }
    }

    fn simulate_contract(
        &self,
        _wasm: &[u8],
        _input: serde_json::Value,
    ) -> CanvasResult<serde_json::Value> {
        Ok(serde_json::json!({
            "success": true,
            "gas_used": 1000,
            "output": {}
        }))
    }

    fn deploy_contract(
        &self,
        wasm: &[u8],
        args: serde_json::Value,
        signer_key: &str,
    ) -> CanvasResult<DeploymentResult> {
        self.client.deploy_contract(wasm, args, signer_key)
    }

    fn call_contract(
        &self,
        contract_address: &str,
        function_name: &str,
        arguments: Vec<serde_json::Value>,
        signer_key: &str,
    ) -> CanvasResult<TransactionResult> {
        self.client
            .call_contract(contract_address, function_name, arguments, signer_key)
    }

    fn query_contract(
        &self,
        contract_address: &str,
        _function_name: &str,
        _arguments: Vec<serde_json::Value>,
    ) -> CanvasResult<serde_json::Value> {
        let state = self.client.get_contract_state(contract_address)?;
        Ok(serde_json::to_value(state.storage).unwrap_or(serde_json::json!({})))
    }

    fn subscribe_events(&self, _channels: Vec<String>) -> CanvasResult<()> {
        Ok(())
    }
}

/// Trait defining verify historical queries and Merkle proof exploration
pub trait ChronoNodeClient: Send + Sync {
    fn get_block(&self, chain_id: &str, height: u64) -> CanvasResult<serde_json::Value>;
    fn get_block_range(
        &self,
        chain_id: &str,
        from: u64,
        to: u64,
    ) -> CanvasResult<serde_json::Value>;
    fn get_proof(&self, chain_id: &str, height: u64) -> CanvasResult<serde_json::Value>;
    fn verify_proof(&self, proof: serde_json::Value) -> CanvasResult<bool>;
    fn get_tx_by_sender(&self, chain_id: &str, sender: &str) -> CanvasResult<serde_json::Value>;
    fn get_tx_by_recipient(
        &self,
        chain_id: &str,
        recipient: &str,
    ) -> CanvasResult<serde_json::Value>;
    fn get_events(&self, chain_id: &str, event_type: &str) -> CanvasResult<serde_json::Value>;
    fn get_checkpoint(&self, checkpoint_id: &str) -> CanvasResult<serde_json::Value>;
    fn get_address_last_seen(
        &self,
        chain_id: &str,
        address: &str,
    ) -> CanvasResult<serde_json::Value>;
    fn get_address_dormancy(
        &self,
        chain_id: &str,
        address: &str,
    ) -> CanvasResult<serde_json::Value>;
    fn get_address_evidence(
        &self,
        chain_id: &str,
        address: &str,
    ) -> CanvasResult<serde_json::Value>;
    fn list_attestations(&self, chain_id: Option<&str>) -> CanvasResult<serde_json::Value>;
    fn get_dormancy_proof(
        &self,
        chain_id: &str,
        address: &str,
        evm_wallet: Option<&str>,
        api_key: Option<&str>,
    ) -> CanvasResult<serde_json::Value>;
}

/// HTTP implementation of the ChronoNode indexer client
pub struct HttpChronoNodeClient {
    client: reqwest::blocking::Client,
    base_url: String,
}

impl HttpChronoNodeClient {
    /// Create a new HTTP ChronoNode client
    pub fn new(base_url: String) -> Self {
        let client = crate::tls::blocking_client();
        Self {
            client,
            base_url: base_url.trim_end_matches('/').to_string(),
        }
    }

    fn decode_response(
        &self,
        result: Result<reqwest::blocking::Response, reqwest::Error>,
        context: &str,
    ) -> CanvasResult<serde_json::Value> {
        let response = result.map_err(|error| {
            CanvasError::Internal(format!("ChronoNode {context} failed: {error}"))
        })?;
        let status = response.status();
        let body = response.text().map_err(|error| {
            CanvasError::Internal(format!(
                "Failed to read ChronoNode {context} response: {error}"
            ))
        })?;
        if !status.is_success() {
            return Err(CanvasError::Internal(format!(
                "ChronoNode {context} returned HTTP {status}: {}",
                body.trim()
            )));
        }
        serde_json::from_str(&body).map_err(|error| {
            CanvasError::Internal(format!(
                "Failed to parse ChronoNode {context} response: {error}"
            ))
        })
    }

    fn get(&self, url: &str, context: &str) -> CanvasResult<serde_json::Value> {
        self.decode_response(self.client.get(url).send(), context)
    }
}

impl ChronoNodeClient for HttpChronoNodeClient {
    fn get_block(&self, chain_id: &str, height: u64) -> CanvasResult<serde_json::Value> {
        let url = format!("{}/v1/chains/{}/blocks/{}", self.base_url, chain_id, height);
        self.get(&url, "block query")
    }

    fn get_block_range(
        &self,
        chain_id: &str,
        from: u64,
        to: u64,
    ) -> CanvasResult<serde_json::Value> {
        let url = format!(
            "{}/v1/chains/{}/blocks?from={}&to={}",
            self.base_url, chain_id, from, to
        );
        self.get(&url, "range query")
    }

    fn get_proof(&self, chain_id: &str, height: u64) -> CanvasResult<serde_json::Value> {
        let url = format!(
            "{}/v1/chains/{}/proofs/block/{}",
            self.base_url, chain_id, height
        );
        self.get(&url, "proof query")
    }

    fn verify_proof(&self, proof: serde_json::Value) -> CanvasResult<bool> {
        let url = format!("{}/v1/proofs/verify", self.base_url);
        // ChronoNode's `/v1/proofs/verify` expects `{ "proof_json": <value> }`.
        let body = serde_json::json!({ "proof_json": proof });
        let result = self.decode_response(
            self.client.post(&url).json(&body).send(),
            "proof verification",
        )?;
        Ok(result
            .get("valid")
            .and_then(|value| value.as_bool())
            .unwrap_or(false))
    }

    fn get_tx_by_sender(&self, chain_id: &str, sender: &str) -> CanvasResult<serde_json::Value> {
        let url = format!(
            "{}/v1/chains/{}/txs/sender/{}",
            self.base_url, chain_id, sender
        );
        self.get(&url, "tx by sender query")
    }

    fn get_tx_by_recipient(
        &self,
        chain_id: &str,
        recipient: &str,
    ) -> CanvasResult<serde_json::Value> {
        let url = format!(
            "{}/v1/chains/{}/txs/recipient/{}",
            self.base_url, chain_id, recipient
        );
        self.get(&url, "tx by recipient query")
    }

    fn get_events(&self, chain_id: &str, event_type: &str) -> CanvasResult<serde_json::Value> {
        let url = format!(
            "{}/v1/chains/{}/events/{}",
            self.base_url, chain_id, event_type
        );
        self.get(&url, "events query")
    }

    fn get_checkpoint(&self, checkpoint_id: &str) -> CanvasResult<serde_json::Value> {
        let url = format!("{}/v1/checkpoints/{}", self.base_url, checkpoint_id);
        self.get(&url, "checkpoint query")
    }

    fn get_address_last_seen(
        &self,
        chain_id: &str,
        address: &str,
    ) -> CanvasResult<serde_json::Value> {
        let url = format!(
            "{}/v1/chains/{}/addresses/{}/last-seen",
            self.base_url, chain_id, address
        );
        self.get(&url, "address last-seen query")
    }

    fn get_address_dormancy(
        &self,
        chain_id: &str,
        address: &str,
    ) -> CanvasResult<serde_json::Value> {
        let url = format!(
            "{}/v1/chains/{}/addresses/{}/dormancy",
            self.base_url, chain_id, address
        );
        self.get(&url, "address dormancy query")
    }

    fn get_address_evidence(
        &self,
        chain_id: &str,
        address: &str,
    ) -> CanvasResult<serde_json::Value> {
        let url = format!(
            "{}/v1/chains/{}/addresses/{}/evidence",
            self.base_url, chain_id, address
        );
        self.get(&url, "address evidence query")
    }

    fn list_attestations(&self, chain_id: Option<&str>) -> CanvasResult<serde_json::Value> {
        let url = match chain_id {
            Some(chain_id) => format!("{}/v1/attestations?chain_id={chain_id}", self.base_url),
            None => format!("{}/v1/attestations", self.base_url),
        };
        self.get(&url, "attestations query")
    }

    fn get_dormancy_proof(
        &self,
        chain_id: &str,
        address: &str,
        evm_wallet: Option<&str>,
        api_key: Option<&str>,
    ) -> CanvasResult<serde_json::Value> {
        let mut url = format!(
            "{}/v1/chains/{}/addresses/{}/dormancy/proof",
            self.base_url, chain_id, address
        );
        if let Some(wallet) = evm_wallet {
            url.push_str("?evm_wallet=");
            url.push_str(wallet);
        }
        let mut request = self.client.get(&url);
        if let Some(key) = api_key.filter(|key| !key.trim().is_empty()) {
            request = request.header("X-API-Key", key);
        }
        self.decode_response(request.send(), "dormancy proof query")
    }
}

/// Mock implementation of the ChronoNode client for test and local use cases
pub struct MockChronoNodeClient;

impl ChronoNodeClient for MockChronoNodeClient {
    fn get_block(&self, chain_id: &str, height: u64) -> CanvasResult<serde_json::Value> {
        Ok(serde_json::json!({
            "chain_id": chain_id,
            "height": height,
            "hash": format!("0x{:064x}", height),
            "timestamp": 1716500000,
            "transactions": ["0xabc123"]
        }))
    }

    fn get_block_range(
        &self,
        chain_id: &str,
        from: u64,
        _to: u64,
    ) -> CanvasResult<serde_json::Value> {
        Ok(serde_json::json!([
            {
                "chain_id": chain_id,
                "height": from,
                "hash": format!("0x{:064x}", from),
                "timestamp": 1716500000
            }
        ]))
    }

    fn get_proof(&self, _chain_id: &str, height: u64) -> CanvasResult<serde_json::Value> {
        Ok(serde_json::json!({
            "height": height,
            "proof_data": "mock_proof_data",
            "root": "0xroot"
        }))
    }

    fn verify_proof(&self, _proof: serde_json::Value) -> CanvasResult<bool> {
        Ok(true)
    }

    fn get_tx_by_sender(&self, chain_id: &str, sender: &str) -> CanvasResult<serde_json::Value> {
        Ok(serde_json::json!([
            {
                "chain_id": chain_id,
                "hash": "0xabc123",
                "sender": sender,
                "recipient": "0xdef456",
                "value": 1000
            }
        ]))
    }

    fn get_tx_by_recipient(
        &self,
        chain_id: &str,
        recipient: &str,
    ) -> CanvasResult<serde_json::Value> {
        Ok(serde_json::json!([
            {
                "chain_id": chain_id,
                "hash": "0xabc123",
                "sender": "0xdef456",
                "recipient": recipient,
                "value": 1000
            }
        ]))
    }

    fn get_events(&self, chain_id: &str, event_type: &str) -> CanvasResult<serde_json::Value> {
        Ok(serde_json::json!([
            {
                "chain_id": chain_id,
                "type": event_type,
                "data": { "param1": "val1" }
            }
        ]))
    }

    fn get_checkpoint(&self, checkpoint_id: &str) -> CanvasResult<serde_json::Value> {
        Ok(serde_json::json!({
            "checkpoint_id": checkpoint_id,
            "chain_id": "mock",
            "start_height": 0,
            "end_height": 999,
            "root_hash": "00",
            "signer_pubkey": "11",
            "signature": "22"
        }))
    }

    fn get_address_last_seen(
        &self,
        chain_id: &str,
        address: &str,
    ) -> CanvasResult<serde_json::Value> {
        Ok(serde_json::json!({
            "chain_id": chain_id,
            "address": address,
            "last_seen_height": 1,
            "last_seen_timestamp": 1716500000
        }))
    }

    fn get_address_dormancy(
        &self,
        chain_id: &str,
        address: &str,
    ) -> CanvasResult<serde_json::Value> {
        Ok(serde_json::json!({
            "chain_id": chain_id,
            "address": address,
            "status": "active"
        }))
    }

    fn get_address_evidence(
        &self,
        chain_id: &str,
        address: &str,
    ) -> CanvasResult<serde_json::Value> {
        Ok(serde_json::json!({
            "chain_id": chain_id,
            "address": address,
            "evidence": []
        }))
    }

    fn list_attestations(&self, chain_id: Option<&str>) -> CanvasResult<serde_json::Value> {
        Ok(serde_json::json!([
            {
                "chain_id": chain_id.unwrap_or("mock"),
                "status": "mock"
            }
        ]))
    }

    fn get_dormancy_proof(
        &self,
        chain_id: &str,
        address: &str,
        evm_wallet: Option<&str>,
        _api_key: Option<&str>,
    ) -> CanvasResult<serde_json::Value> {
        Ok(serde_json::json!({
            "version": "chrononode:dormancy:v1",
            "chain_id": chain_id,
            "address": address,
            "evm_wallet": evm_wallet,
            "dormant_since_block": 1,
            "current_block": 2,
            "threshold_blocks": 1
        }))
    }
}

/// Create a ChronoNode client based on Configuration settings.
///
/// An explicit `chrononode.api_url` (or `CANVAS_CHRONONODE_URL`) takes
/// precedence; when unset the legacy behavior of using `baals.node_url` is
/// kept so existing configurations continue to work. `"mock"` is only used
/// when explicitly configured or when the resolved URL is empty.
pub fn create_chrononode_client(config: &Config) -> CanvasResult<Box<dyn ChronoNodeClient>> {
    let configured = config
        .chrononode
        .api_url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty());
    let url = configured.unwrap_or_else(|| config.baals.node_url.trim());
    if url.eq_ignore_ascii_case("mock") || url.is_empty() {
        Ok(Box::new(MockChronoNodeClient))
    } else {
        Ok(Box::new(HttpChronoNodeClient::new(url.to_string())))
    }
}
