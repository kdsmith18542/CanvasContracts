//! Traits and adapters for decoupling the Canvas Contracts engine from specific ledger and history implementations.

use crate::baals::args::encode_call_arg;
use crate::baals::events::EventSubscription;
use crate::baals::{create_client, BaalsClient, DeploymentResult, TransactionResult};
use crate::config::Config;
use crate::error::{CanvasError, CanvasResult};
use crate::wasm::WasmRuntime;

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
    /// Query a deployed contract without changing it. An empty
    /// `function_name` with no arguments returns the full contract storage;
    /// otherwise the named handler runs as a read-only view call.
    fn query_contract(
        &self,
        contract_address: &str,
        function_name: &str,
        arguments: Vec<serde_json::Value>,
    ) -> CanvasResult<serde_json::Value>;
    /// Subscribe to real-time chain events on the given channels.
    fn subscribe_events(&self, channels: Vec<String>) -> CanvasResult<EventSubscription>;
}

/// BaaLS blockchain adapter
///
/// Deploys, signed contract-call transactions, view calls, state queries and
/// the WebSocket event stream go to the BaaLS node; `simulate_contract` runs
/// locally in the sandboxed `baals-wasm-v1` runtime.
pub struct BaaLSAdapter {
    client: Box<dyn BaalsClient>,
    runtime: WasmRuntime,
    gas_limit: u64,
}

impl BaaLSAdapter {
    /// Create a new BaaLS blockchain adapter
    pub fn new(config: &Config) -> CanvasResult<Self> {
        let client = create_client(config)?;
        let runtime = WasmRuntime::new(config)?;
        Ok(Self {
            client,
            runtime,
            gas_limit: config.compiler.max_gas_limit,
        })
    }
}

impl LedgerAdapter for BaaLSAdapter {
    fn validate_runtime(&self) -> CanvasResult<RuntimeInfo> {
        if self.client.is_mock() {
            // The in-memory mock talks to no node; never report it as healthy.
            return Ok(RuntimeInfo {
                name: "BaaLS".to_string(),
                version: "0.1.0".to_string(),
                status: "mock".to_string(),
            });
        }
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
        wasm: &[u8],
        input: serde_json::Value,
    ) -> CanvasResult<serde_json::Value> {
        // Validates the module against the BaaLS profile and runs `main` under
        // fuel metering; invalid modules, traps and reverts are errors.
        let result = self.runtime.simulate(wasm, input, self.gas_limit)?;
        Ok(serde_json::json!({
            "success": true,
            "gas_used": result.gas_used,
            "output": result.output,
            "events": result.events,
            "local_simulation": true,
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
        function_name: &str,
        arguments: Vec<serde_json::Value>,
    ) -> CanvasResult<serde_json::Value> {
        if function_name.is_empty() {
            if !arguments.is_empty() {
                return Err(CanvasError::Baals(
                    "a full-storage query takes no arguments; name a handler to pass arguments"
                        .to_string(),
                ));
            }
            let state = self.client.get_contract_state(contract_address)?;
            return Ok(serde_json::to_value(state.storage)?);
        }
        // BaaLS view calls hand the handler exactly one argument payload.
        let payload = match arguments.as_slice() {
            [] => Vec::new(),
            [argument] => encode_call_arg(argument)?,
            _ => {
                return Err(CanvasError::Baals(format!(
                    "BaaLS view calls take at most one argument; `{}` was given {}",
                    function_name,
                    arguments.len()
                )))
            }
        };
        let result = self
            .client
            .query_contract(contract_address, function_name, &payload)?;
        let mut response = serde_json::json!({ "result_hex": hex::encode(&result) });
        // CoreIR handlers return their result as an 8-byte little-endian
        // word, or 16 bytes for a uint/int beyond 64 bits.
        if let Ok(word) = <[u8; 8]>::try_from(result.as_slice()) {
            response["result_u64"] = serde_json::json!(u64::from_le_bytes(word));
        } else if let Ok(wide) = <[u8; 16]>::try_from(result.as_slice()) {
            response["result_u128"] = serde_json::json!(u128::from_le_bytes(wide).to_string());
            response["result_i128"] = serde_json::json!(i128::from_le_bytes(wide).to_string());
        }
        Ok(response)
    }

    fn subscribe_events(&self, channels: Vec<String>) -> CanvasResult<EventSubscription> {
        let url = self.client.event_stream_url()?;
        EventSubscription::connect(&url, &channels)
    }
}

/// Trait for historical ChronoNode queries, proofs and attestations.
///
/// Endpoint coverage mirrors the current ChronoNode HTTP API: chain listing,
/// block/range/hash queries, block Merkle proofs and verification, tx/event
/// lookups, checkpoints and anchors, address last-seen/dormancy/evidence,
/// attestations, and protected dormancy/SP1 proof endpoints.
pub trait ChronoNodeClient: Send + Sync {
    fn list_chains(
        &self,
        page: Option<u64>,
        per_page: Option<u64>,
    ) -> CanvasResult<serde_json::Value>;
    fn get_block(&self, chain_id: &str, height: u64) -> CanvasResult<serde_json::Value>;
    fn get_block_by_hash(
        &self,
        chain_id: &str,
        block_hash: &str,
    ) -> CanvasResult<serde_json::Value>;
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
    fn get_checkpoint_anchor(&self, chain_id: &str, height: u64)
        -> CanvasResult<serde_json::Value>;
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
    fn list_attestations(&self, chain_id: &str) -> CanvasResult<serde_json::Value>;
    fn submit_attestation(
        &self,
        chain_id: &str,
        address: &str,
        evm_wallet: Option<&str>,
        api_key: Option<&str>,
    ) -> CanvasResult<serde_json::Value>;
    fn get_dormancy_proof(
        &self,
        chain_id: &str,
        address: &str,
        evm_wallet: Option<&str>,
        api_key: Option<&str>,
    ) -> CanvasResult<serde_json::Value>;
    fn get_sp1_proof(
        &self,
        address: &str,
        recipient: Option<&str>,
        mock: bool,
        api_key: Option<&str>,
    ) -> CanvasResult<serde_json::Value>;
    fn verify_sp1_proof(
        &self,
        proof_hex: &str,
        public_inputs_hex: &str,
        mock: bool,
        api_key: Option<&str>,
    ) -> CanvasResult<bool>;
}

/// Unwraps ChronoNode's `{ "proof": ... }` response envelope (used by the
/// block/dormancy/SP1 proof endpoints) while leaving already-unwrapped proof
/// objects untouched.
fn unwrap_proof_envelope(value: serde_json::Value) -> serde_json::Value {
    if let Some(object) = value.as_object() {
        if object.len() == 1 {
            if let Some(inner) = object.get("proof") {
                if inner.is_object() || inner.is_array() {
                    return inner.clone();
                }
            }
        }
    }
    value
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

    fn endpoint(&self, segments: &[&str], query: &[(&str, String)]) -> CanvasResult<String> {
        let mut url = reqwest::Url::parse(&self.base_url).map_err(|error| {
            CanvasError::Config(format!(
                "Invalid ChronoNode URL '{}': {error}",
                self.base_url
            ))
        })?;
        {
            let mut path = url.path_segments_mut().map_err(|_| {
                CanvasError::Config(format!(
                    "ChronoNode URL '{}' cannot be used as a base URL",
                    self.base_url
                ))
            })?;
            path.pop_if_empty();
            for segment in segments {
                path.push(segment);
            }
        }
        if !query.is_empty() {
            let mut pairs = url.query_pairs_mut();
            for (key, value) in query {
                pairs.append_pair(key, value);
            }
        }
        Ok(url.to_string())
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

    fn get_with_api_key(
        &self,
        url: &str,
        api_key: Option<&str>,
        context: &str,
    ) -> CanvasResult<serde_json::Value> {
        let mut request = self.client.get(url);
        if let Some(key) = api_key.map(str::trim).filter(|key| !key.is_empty()) {
            request = request.header("X-API-Key", key);
        }
        self.decode_response(request.send(), context)
    }

    fn post_json(
        &self,
        url: &str,
        body: &serde_json::Value,
        api_key: Option<&str>,
        context: &str,
    ) -> CanvasResult<serde_json::Value> {
        let mut request = self.client.post(url).json(body);
        if let Some(key) = api_key.map(str::trim).filter(|key| !key.is_empty()) {
            request = request.header("X-API-Key", key);
        }
        self.decode_response(request.send(), context)
    }
}

impl ChronoNodeClient for HttpChronoNodeClient {
    fn list_chains(
        &self,
        page: Option<u64>,
        per_page: Option<u64>,
    ) -> CanvasResult<serde_json::Value> {
        let mut query: Vec<(&str, String)> = Vec::new();
        if let Some(page) = page {
            query.push(("page", page.to_string()));
        }
        if let Some(per_page) = per_page {
            query.push(("per_page", per_page.to_string()));
        }
        let url = self.endpoint(&["v1", "chains"], &query)?;
        self.get(&url, "chains query")
    }

    fn get_block(&self, chain_id: &str, height: u64) -> CanvasResult<serde_json::Value> {
        let height = height.to_string();
        let url = self.endpoint(&["v1", "chains", chain_id, "blocks", &height], &[])?;
        self.get(&url, "block query")
    }

    fn get_block_by_hash(
        &self,
        chain_id: &str,
        block_hash: &str,
    ) -> CanvasResult<serde_json::Value> {
        let url = self.endpoint(
            &["v1", "chains", chain_id, "blocks", "hash", block_hash],
            &[],
        )?;
        self.get(&url, "block-by-hash query")
    }

    fn get_block_range(
        &self,
        chain_id: &str,
        from: u64,
        to: u64,
    ) -> CanvasResult<serde_json::Value> {
        let url = self.endpoint(
            &["v1", "chains", chain_id, "blocks"],
            &[("from", from.to_string()), ("to", to.to_string())],
        )?;
        self.get(&url, "range query")
    }

    fn get_proof(&self, chain_id: &str, height: u64) -> CanvasResult<serde_json::Value> {
        let height = height.to_string();
        let url = self.endpoint(&["v1", "chains", chain_id, "proofs", "block", &height], &[])?;
        let response = self.get(&url, "proof query")?;
        Ok(unwrap_proof_envelope(response))
    }

    fn verify_proof(&self, proof: serde_json::Value) -> CanvasResult<bool> {
        let url = self.endpoint(&["v1", "proofs", "verify"], &[])?;
        // ChronoNode's `/v1/proofs/verify` expects `{ "proof_json": <value> }`.
        let body = serde_json::json!({ "proof_json": proof });
        let result = self.post_json(&url, &body, None, "proof verification")?;
        Ok(result
            .get("valid")
            .and_then(|value| value.as_bool())
            .unwrap_or(false))
    }

    fn get_tx_by_sender(&self, chain_id: &str, sender: &str) -> CanvasResult<serde_json::Value> {
        let url = self.endpoint(&["v1", "chains", chain_id, "txs", "sender", sender], &[])?;
        self.get(&url, "tx by sender query")
    }

    fn get_tx_by_recipient(
        &self,
        chain_id: &str,
        recipient: &str,
    ) -> CanvasResult<serde_json::Value> {
        let url = self.endpoint(
            &["v1", "chains", chain_id, "txs", "recipient", recipient],
            &[],
        )?;
        self.get(&url, "tx by recipient query")
    }

    fn get_events(&self, chain_id: &str, event_type: &str) -> CanvasResult<serde_json::Value> {
        let url = self.endpoint(&["v1", "chains", chain_id, "events", event_type], &[])?;
        self.get(&url, "events query")
    }

    fn get_checkpoint(&self, checkpoint_id: &str) -> CanvasResult<serde_json::Value> {
        let url = self.endpoint(&["v1", "checkpoints", checkpoint_id], &[])?;
        self.get(&url, "checkpoint query")
    }

    fn get_checkpoint_anchor(
        &self,
        chain_id: &str,
        height: u64,
    ) -> CanvasResult<serde_json::Value> {
        let height = height.to_string();
        let url = self.endpoint(
            &["v1", "chains", chain_id, "checkpoints", &height, "anchor"],
            &[],
        )?;
        self.get(&url, "checkpoint anchor query")
    }

    fn get_address_last_seen(
        &self,
        chain_id: &str,
        address: &str,
    ) -> CanvasResult<serde_json::Value> {
        let url = self.endpoint(
            &["v1", "chains", chain_id, "addresses", address, "last-seen"],
            &[],
        )?;
        self.get(&url, "address last-seen query")
    }

    fn get_address_dormancy(
        &self,
        chain_id: &str,
        address: &str,
    ) -> CanvasResult<serde_json::Value> {
        let url = self.endpoint(
            &["v1", "chains", chain_id, "addresses", address, "dormancy"],
            &[],
        )?;
        self.get(&url, "address dormancy query")
    }

    fn get_address_evidence(
        &self,
        chain_id: &str,
        address: &str,
    ) -> CanvasResult<serde_json::Value> {
        let url = self.endpoint(
            &["v1", "chains", chain_id, "addresses", address, "evidence"],
            &[],
        )?;
        self.get(&url, "address evidence query")
    }

    fn list_attestations(&self, chain_id: &str) -> CanvasResult<serde_json::Value> {
        let url = self.endpoint(
            &["v1", "attestations"],
            &[("chain_id", chain_id.to_string())],
        )?;
        self.get(&url, "attestations query")
    }

    fn submit_attestation(
        &self,
        chain_id: &str,
        address: &str,
        evm_wallet: Option<&str>,
        api_key: Option<&str>,
    ) -> CanvasResult<serde_json::Value> {
        let url = self.endpoint(&["v1", "attestations", "submit"], &[])?;
        let mut body = serde_json::json!({
            "chain_id": chain_id,
            "address": address,
        });
        if let Some(wallet) = evm_wallet {
            body["evm_wallet"] = serde_json::json!(wallet);
        }
        self.post_json(&url, &body, api_key, "attestation submit")
    }

    fn get_dormancy_proof(
        &self,
        chain_id: &str,
        address: &str,
        evm_wallet: Option<&str>,
        api_key: Option<&str>,
    ) -> CanvasResult<serde_json::Value> {
        let mut query: Vec<(&str, String)> = Vec::new();
        if let Some(wallet) = evm_wallet {
            query.push(("evm_wallet", wallet.to_string()));
        }
        let url = self.endpoint(
            &[
                "v1",
                "chains",
                chain_id,
                "addresses",
                address,
                "dormancy",
                "proof",
            ],
            &query,
        )?;
        let response = self.get_with_api_key(&url, api_key, "dormancy proof query")?;
        Ok(unwrap_proof_envelope(response))
    }

    fn get_sp1_proof(
        &self,
        address: &str,
        recipient: Option<&str>,
        mock: bool,
        api_key: Option<&str>,
    ) -> CanvasResult<serde_json::Value> {
        let mut query: Vec<(&str, String)> = Vec::new();
        if let Some(recipient) = recipient {
            query.push(("recipient", recipient.to_string()));
        }
        if mock {
            query.push(("mock", "true".to_string()));
        }
        let url = self.endpoint(&["v1", "proofs", address, "sp1"], &query)?;
        let response = self.get_with_api_key(&url, api_key, "SP1 proof query")?;
        Ok(unwrap_proof_envelope(response))
    }

    fn verify_sp1_proof(
        &self,
        proof_hex: &str,
        public_inputs_hex: &str,
        mock: bool,
        api_key: Option<&str>,
    ) -> CanvasResult<bool> {
        let url = self.endpoint(&["v1", "proofs", "verify", "sp1"], &[])?;
        let body = serde_json::json!({
            "proof_hex": proof_hex,
            "public_inputs_hex": public_inputs_hex,
            "mock": mock,
        });
        let result = self.post_json(&url, &body, api_key, "SP1 proof verification")?;
        Ok(result
            .get("valid")
            .and_then(|value| value.as_bool())
            .unwrap_or(false))
    }
}

/// Mock implementation of the ChronoNode client for test and local use cases
pub struct MockChronoNodeClient;

impl ChronoNodeClient for MockChronoNodeClient {
    fn list_chains(
        &self,
        _page: Option<u64>,
        _per_page: Option<u64>,
    ) -> CanvasResult<serde_json::Value> {
        Ok(serde_json::json!([
            {"chain_id": "mock", "display_name": "Mock Chain"}
        ]))
    }

    fn get_block(&self, chain_id: &str, height: u64) -> CanvasResult<serde_json::Value> {
        Ok(serde_json::json!({
            "chain_id": chain_id,
            "height": height,
            "block_hash": format!("0x{:064x}", height),
            "timestamp": 1716500000,
            "tx_count": 1,
            "event_count": 0
        }))
    }

    fn get_block_by_hash(
        &self,
        chain_id: &str,
        block_hash: &str,
    ) -> CanvasResult<serde_json::Value> {
        Ok(serde_json::json!({
            "chain_id": chain_id,
            "height": 1,
            "block_hash": block_hash,
            "timestamp": 1716500000,
            "tx_count": 0,
            "event_count": 0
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
                "block_hash": format!("0x{:064x}", from),
                "timestamp": 1716500000,
                "tx_count": 0,
                "event_count": 0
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

    fn get_checkpoint_anchor(
        &self,
        chain_id: &str,
        height: u64,
    ) -> CanvasResult<serde_json::Value> {
        Ok(serde_json::json!({
            "chain_id": chain_id,
            "height": height,
            "arweave_tx_id": format!("mock-anchor-{height}")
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

    fn list_attestations(&self, chain_id: &str) -> CanvasResult<serde_json::Value> {
        Ok(serde_json::json!([
            {
                "chain_id": chain_id,
                "status": "mock"
            }
        ]))
    }

    fn submit_attestation(
        &self,
        chain_id: &str,
        address: &str,
        evm_wallet: Option<&str>,
        _api_key: Option<&str>,
    ) -> CanvasResult<serde_json::Value> {
        Ok(serde_json::json!({
            "status": "mock",
            "tx_hash": null,
            "message": "mock attestation submission",
            "chain_id": chain_id,
            "address": address,
            "evm_wallet": evm_wallet
        }))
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
            "threshold_blocks": 1,
            "signer_pubkey": null,
            "signature": null,
            "claim_type": 5,
            "proof_type": "ed25519",
            "confidence_tier": 2,
            "zk_proof_version": 0
        }))
    }

    fn get_sp1_proof(
        &self,
        address: &str,
        recipient: Option<&str>,
        mock: bool,
        _api_key: Option<&str>,
    ) -> CanvasResult<serde_json::Value> {
        Ok(serde_json::json!({
            "version": "chrononode:dormancy:v1",
            "chain_id": "mock",
            "address": address,
            "dormant_since_block": 1,
            "current_block": 2,
            "threshold_blocks": 1,
            "signer_pubkey": null,
            "signature": null,
            "evm_wallet": recipient,
            "claim_type": 8,
            "proof_type": "sp1_groth16",
            "zk_proof": mock.then_some("mock"),
            "public_inputs": mock.then_some("mock"),
            "confidence_tier": 1,
            "zk_proof_version": 0
        }))
    }

    fn verify_sp1_proof(
        &self,
        _proof_hex: &str,
        _public_inputs_hex: &str,
        _mock: bool,
        _api_key: Option<&str>,
    ) -> CanvasResult<bool> {
        Ok(true)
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
