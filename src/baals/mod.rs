pub mod args;
pub mod events;
pub mod tx;

use crate::{
    config::Config,
    error::{CanvasError, CanvasResult},
    types::{ContractAddress, Event, Gas, TransactionHash},
};
use ed25519_dalek::Signer;
use std::collections::HashMap;
use std::convert::TryInto;

fn decode_signing_key(private_key_hex: &str) -> CanvasResult<ed25519_dalek::SigningKey> {
    use zeroize::Zeroize;

    let mut key_bytes = hex::decode(private_key_hex)
        .map_err(|_| CanvasError::Baals("Invalid private key hex".to_string()))?;

    let key = match key_bytes.len() {
        32 => {
            let mut seed_bytes: [u8; 32] = key_bytes
                .as_slice()
                .try_into()
                .map_err(|_| CanvasError::Baals("Invalid private key length".to_string()))?;
            let key = ed25519_dalek::SigningKey::from_bytes(&seed_bytes);
            seed_bytes.zeroize();
            key
        }
        64 => {
            let mut keypair_bytes: [u8; 64] = key_bytes.as_slice().try_into().map_err(|_| {
                CanvasError::Baals(
                    "Private key must be 32-byte seed or 64-byte keypair".to_string(),
                )
            })?;
            let key = ed25519_dalek::SigningKey::from_keypair_bytes(&keypair_bytes)
                .map_err(|e| CanvasError::Baals(format!("Invalid Ed25519 key: {}", e)))?;
            keypair_bytes.zeroize();
            key
        }
        _ => {
            key_bytes.zeroize();
            return Err(CanvasError::Baals(
                "Private key must be 32-byte seed or 64-byte keypair".to_string(),
            ));
        }
    };

    key_bytes.zeroize();
    Ok(key)
}

pub trait BaalsClient: Send + Sync {
    fn deploy_contract(
        &self,
        wasm_bytes: &[u8],
        constructor_args: serde_json::Value,
        private_key: &str,
    ) -> CanvasResult<DeploymentResult>;
    fn call_contract(
        &self,
        contract_address: &str,
        function_name: &str,
        arguments: Vec<serde_json::Value>,
        private_key: &str,
    ) -> CanvasResult<TransactionResult>;
    fn get_contract_state(&self, contract_address: &str) -> CanvasResult<ContractState>;
    fn read_storage(&self, contract_address: &str, key: &str) -> CanvasResult<serde_json::Value>;
    fn get_transaction_status(&self, transaction_hash: &str) -> CanvasResult<TransactionStatus>;
    fn get_block_info(&self, block_number: u64) -> CanvasResult<BlockInfo>;
    /// Runs a read-only view call (`POST /api/v1/contracts/call`). BaaLS
    /// passes `payload` to the handler as its single argument; nothing is
    /// written to the ledger. Returns the handler's raw result bytes.
    fn query_contract(
        &self,
        contract_address: &str,
        method: &str,
        payload: &[u8],
    ) -> CanvasResult<Vec<u8>> {
        let _ = (contract_address, method, payload);
        Err(CanvasError::Baals(
            "this BaaLS client does not support view calls".to_string(),
        ))
    }
    /// Asks the node to estimate gas for a call
    /// (`POST /api/v1/contracts/estimate-gas`).
    fn estimate_call_gas(
        &self,
        contract_address: &str,
        method: &str,
        args: &[Vec<u8>],
    ) -> CanvasResult<CallGasEstimate> {
        let _ = (contract_address, method, args);
        Err(CanvasError::Baals(
            "this BaaLS client does not support gas estimates".to_string(),
        ))
    }
    /// WebSocket URL of the node's chain-event stream (`ws_port` from
    /// `/api/v1/health`).
    fn event_stream_url(&self) -> CanvasResult<String> {
        Err(CanvasError::Baals(
            "this BaaLS client has no event stream".to_string(),
        ))
    }
    /// True for the in-memory mock, which talks to no node. Callers must not
    /// treat its results as real deployments.
    fn is_mock(&self) -> bool {
        false
    }
}

/// Returns the client for the configured BaaLS node.
///
/// The in-memory mock is used only when asked for explicitly, with
/// `baals.node_url = "mock"` or `development.mock_baals = true`. Running a
/// local node (`enable_local_node`) still talks to that node over HTTP, and an
/// empty node URL is a configuration error rather than a silent mock.
pub fn create_client(config: &Config) -> CanvasResult<Box<dyn BaalsClient>> {
    if config.baals.node_url == "mock" || config.development.mock_baals {
        log::warn!("Using the in-memory mock BaaLS client; nothing is sent to a node");
        return Ok(Box::new(MockBaalsClient::new(config)?));
    }
    if config.baals.node_url.trim().is_empty() {
        return Err(CanvasError::Config(
            "baals.node_url is empty; set it to your BaaLS node, or to \"mock\" for the \
             in-memory mock"
                .to_string(),
        ));
    }
    Ok(Box::new(HttpBaalsClient::new(config)?))
}

/// Reads a BaaLS HTTP response, turning non-2xx statuses (the node answers
/// errors with 400 and `{"error": ...}`) into errors.
fn read_json_response(
    resp: reqwest::blocking::Response,
    what: &str,
) -> CanvasResult<serde_json::Value> {
    let status = resp.status();
    let text = resp
        .text()
        .map_err(|e| CanvasError::Baals(format!("{} response read failed: {}", what, e)))?;
    let body: serde_json::Value = serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
    if !status.is_success() {
        let reason = body
            .get("error")
            .and_then(|e| e.as_str())
            .map(str::to_string)
            .unwrap_or_else(|| text.chars().take(200).collect());
        return Err(CanvasError::Baals(format!(
            "{} failed with HTTP {}: {}",
            what,
            status.as_u16(),
            reason
        )));
    }
    if body.is_null() {
        return Err(CanvasError::Baals(format!(
            "{} response was not JSON",
            what
        )));
    }
    Ok(body)
}

#[derive(Debug, Clone)]
pub struct DeploymentResult {
    pub contract_address: ContractAddress,
    pub transaction_hash: TransactionHash,
    pub gas_used: Gas,
    pub block_number: u64,
}

#[derive(Debug, Clone)]
pub struct TransactionResult {
    pub transaction_hash: TransactionHash,
    pub gas_used: Gas,
    pub block_number: u64,
    pub success: bool,
    pub output: serde_json::Value,
    pub events: Vec<Event>,
}

/// Node gas estimate for a contract call.
#[derive(Debug, Clone, PartialEq)]
pub struct CallGasEstimate {
    pub gas_used: u64,
    pub gas_limit_recommended: u64,
    pub confidence_level: f64,
}

#[derive(Debug, Clone)]
pub struct ContractState {
    pub address: ContractAddress,
    pub balance: u64,
    pub code_hash: String,
    pub storage: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone)]
pub struct TransactionStatus {
    pub hash: String,
    pub status: TransactionState,
    pub block_number: u64,
    pub gas_used: Gas,
    pub confirmations: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TransactionState {
    Pending,
    Confirmed,
    Failed,
    Reverted,
}

#[derive(Debug, Clone)]
pub struct BlockInfo {
    pub number: u64,
    pub hash: String,
    pub timestamp: u64,
    pub transactions: Vec<String>,
}

pub struct MockBaalsClient {
    #[allow(dead_code)]
    config: Config,
    storage: HashMap<String, HashMap<String, serde_json::Value>>,
    deployed: HashMap<String, Vec<u8>>,
    block_counter: u64,
}

impl MockBaalsClient {
    pub fn new(config: &Config) -> CanvasResult<Self> {
        Ok(Self {
            config: config.clone(),
            storage: HashMap::new(),
            deployed: HashMap::new(),
            block_counter: 12345,
        })
    }

    #[allow(dead_code)]
    fn contract_id(wasm: &[u8]) -> String {
        use sha2::Digest;
        hex::encode(sha2::Sha256::digest(wasm))
    }
}

impl BaalsClient for MockBaalsClient {
    fn is_mock(&self) -> bool {
        true
    }

    fn deploy_contract(
        &self,
        wasm_bytes: &[u8],
        _constructor_args: serde_json::Value,
        _private_key: &str,
    ) -> CanvasResult<DeploymentResult> {
        let contract_id = Self::contract_id(wasm_bytes);
        // Clearly labelled so it can't be mistaken for a real transaction.
        let tx_hash = format!("mock-{:032x}", rand::random::<u128>());

        log::info!(
            "[MockBaaLS] Deploy contract {} ({} bytes)",
            contract_id,
            wasm_bytes.len()
        );

        Ok(DeploymentResult {
            contract_address: contract_id,
            transaction_hash: tx_hash,
            gas_used: (wasm_bytes.len() as u64 * 100).max(1000),
            block_number: self.block_counter,
        })
    }

    fn call_contract(
        &self,
        contract_address: &str,
        function_name: &str,
        arguments: Vec<serde_json::Value>,
        _private_key: &str,
    ) -> CanvasResult<TransactionResult> {
        let tx_hash = format!("mock-{:032x}", rand::random::<u128>());

        log::info!(
            "[MockBaaLS] Call {} on {} ({} args)",
            function_name,
            contract_address,
            arguments.len()
        );

        Ok(TransactionResult {
            transaction_hash: tx_hash,
            gas_used: (arguments.len() as u64 * 50).max(100),
            block_number: self.block_counter,
            success: true,
            output: serde_json::json!({"function": function_name, "args": arguments}),
            events: vec![],
        })
    }

    fn get_contract_state(&self, contract_address: &str) -> CanvasResult<ContractState> {
        let code_hash = if self.deployed.contains_key(contract_address) {
            use sha2::Digest;
            hex::encode(sha2::Sha256::digest(&self.deployed[contract_address]))
        } else {
            format!("0x{:064x}", rand::random::<u128>())
        };

        Ok(ContractState {
            address: contract_address.to_string(),
            balance: 1_000_000,
            code_hash,
            storage: self
                .storage
                .get(contract_address)
                .cloned()
                .unwrap_or_default(),
        })
    }

    fn read_storage(&self, contract_address: &str, key: &str) -> CanvasResult<serde_json::Value> {
        Ok(self
            .storage
            .get(contract_address)
            .and_then(|s| s.get(key))
            .cloned()
            .unwrap_or(serde_json::Value::Null))
    }

    fn get_transaction_status(&self, transaction_hash: &str) -> CanvasResult<TransactionStatus> {
        Ok(TransactionStatus {
            hash: transaction_hash.to_string(),
            status: TransactionState::Confirmed,
            block_number: self.block_counter,
            gas_used: 100_000,
            confirmations: 12,
        })
    }

    fn get_block_info(&self, block_number: u64) -> CanvasResult<BlockInfo> {
        Ok(BlockInfo {
            number: block_number,
            hash: format!("0x{:064x}", rand::random::<u128>()),
            timestamp: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs(),
            transactions: vec![],
        })
    }

    fn query_contract(
        &self,
        _contract_address: &str,
        _method: &str,
        _payload: &[u8],
    ) -> CanvasResult<Vec<u8>> {
        Err(CanvasError::Baals(
            "the in-memory mock BaaLS client runs no contracts; view calls need a BaaLS node"
                .to_string(),
        ))
    }

    fn estimate_call_gas(
        &self,
        _contract_address: &str,
        _method: &str,
        _args: &[Vec<u8>],
    ) -> CanvasResult<CallGasEstimate> {
        Err(CanvasError::Baals(
            "the in-memory mock BaaLS client cannot estimate gas; use a BaaLS node".to_string(),
        ))
    }

    fn event_stream_url(&self) -> CanvasResult<String> {
        Err(CanvasError::Baals(
            "the in-memory mock BaaLS client has no event stream".to_string(),
        ))
    }
}

pub struct HttpBaalsClient {
    config: Config,
    client: reqwest::blocking::Client,
    base_url: String,
}

impl HttpBaalsClient {
    pub fn new(config: &Config) -> CanvasResult<Self> {
        let node_url = config.baals.node_url.trim();
        let parsed_url = reqwest::Url::parse(node_url).map_err(|e| {
            CanvasError::Baals(format!("Invalid BaaLS node URL '{}': {}", node_url, e))
        })?;

        match parsed_url.scheme() {
            "https" => {}
            "http" => {
                let local_host = matches!(
                    parsed_url.host_str(),
                    Some("localhost") | Some("127.0.0.1") | Some("::1")
                );
                if !local_host {
                    return Err(CanvasError::Baals(format!(
                        "Refusing insecure HTTP BaaLS URL '{}'; use HTTPS for non-local endpoints",
                        node_url
                    )));
                }
            }
            other => {
                return Err(CanvasError::Baals(format!(
                    "Unsupported BaaLS URL scheme '{}'; expected http or https",
                    other
                )));
            }
        }

        crate::tls::ensure_crypto_provider();
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(
                config.baals.connection_timeout.max(30),
            ))
            .build()
            .map_err(|e| CanvasError::Baals(format!("Failed to create HTTP client: {}", e)))?;

        Ok(Self {
            config: config.clone(),
            client,
            base_url: node_url.trim_end_matches('/').to_string(),
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    #[allow(dead_code)]
    fn contract_id(wasm: &[u8]) -> String {
        use sha2::Digest;
        hex::encode(sha2::Sha256::digest(wasm))
    }

    fn auth_token(&self, private_key_hex: &str) -> CanvasResult<String> {
        let signing_key = decode_signing_key(private_key_hex)?;
        let verifying_key = signing_key.verifying_key();

        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let nonce: u64 = rand::random();
        let challenge = format!("baals-auth-token:{}:{}", timestamp, nonce);
        let signature = signing_key.sign(challenge.as_bytes());

        // The node's AuthTokenRequest takes the nonce as a string.
        let body = serde_json::json!({
            "timestamp": timestamp,
            "nonce": nonce.to_string(),
            "public_key": hex::encode(verifying_key.to_bytes()),
            "signature": hex::encode(signature.to_bytes()),
        });

        let resp = self
            .client
            .post(self.url("/api/v1/auth/token"))
            .json(&body)
            .send()
            .map_err(|e| CanvasError::Baals(format!("Auth request failed: {}", e)))?;
        let resp = read_json_response(resp, "Auth")?;

        resp.get("token")
            .and_then(|t| t.as_str())
            .map(|s| s.to_string())
            .ok_or_else(|| CanvasError::Baals("No token in auth response".to_string()))
    }

    fn headers_with_auth(&self, private_key: &str) -> CanvasResult<reqwest::header::HeaderMap> {
        let token = self.auth_token(private_key)?;
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::AUTHORIZATION,
            reqwest::header::HeaderValue::from_str(&format!("Bearer {}", token))
                .map_err(|e| CanvasError::Baals(format!("Invalid header: {}", e)))?,
        );
        Ok(headers)
    }

    /// Creates a wallet account with an opening balance through the node's
    /// admin endpoint (`POST /api/v1/accounts`). BaaLS only allows this from
    /// loopback with an admin token minted for the node's own key, so it is
    /// for funding keys on a local development node.
    pub fn create_account(
        &self,
        pubkey_hex: &str,
        balance: u64,
        admin_key: &str,
    ) -> CanvasResult<()> {
        let headers = self.headers_with_auth(admin_key)?;
        let resp = self
            .client
            .post(self.url("/api/v1/accounts"))
            .headers(headers)
            .json(&serde_json::json!({ "pubkey": pubkey_hex, "balance": balance }))
            .send()
            .map_err(|e| CanvasError::Baals(format!("Account create request failed: {}", e)))?;
        read_json_response(resp, "Account create").map(|_| ())
    }

    /// Calls a contract method in a signed `ContractCall` transaction that
    /// carries `value` native units from the signer to the contract (0 sends
    /// none), waits for its receipt and reports the outcome.
    pub fn call_contract_with_value(
        &self,
        contract_address: &str,
        function_name: &str,
        arguments: Vec<serde_json::Value>,
        value: u64,
        private_key: &str,
    ) -> CanvasResult<TransactionResult> {
        let contract_id = tx::parse_contract_id(contract_address)?;

        let args = arguments
            .iter()
            .map(args::encode_call_arg)
            .collect::<CanvasResult<Vec<_>>>()?;
        let signing_key = decode_signing_key(private_key)?;
        let gas_limit = self.config.baals.call_gas_limit;
        let (tx_hash, receipt) = self.submit_signed(&signing_key, gas_limit, |header| {
            tx::ContractCallTx {
                nonce: header.nonce,
                timestamp: header.timestamp,
                contract_id,
                method: function_name.to_string(),
                args: args.clone(),
                value: (value > 0).then_some(value),
                gas_limit: header.gas_limit,
                gas_price: header.gas_price,
                priority: header.priority,
                chain_id: header.chain_id,
            }
            .sign(&signing_key)
        })?;
        let success = receipt
            .get("success")
            .and_then(|v| v.as_bool())
            .ok_or_else(|| CanvasError::Baals("Receipt had no success flag".to_string()))?;
        let gas_used = receipt
            .get("gas_used")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let block_number = receipt
            .get("block_height")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let error_message = receipt
            .get("error_message")
            .and_then(|v| v.as_str())
            .map(str::to_string);

        if success {
            log::info!(
                "[BaaLS] Call {} on {} included in block {} (tx {})",
                function_name,
                contract_address,
                block_number,
                tx_hash
            );
        } else {
            log::warn!(
                "[BaaLS] Call {} on {} failed in block {}: {}",
                function_name,
                contract_address,
                block_number,
                error_message.as_deref().unwrap_or("unknown error")
            );
        }

        Ok(TransactionResult {
            transaction_hash: tx_hash,
            gas_used,
            block_number,
            success,
            output: match error_message {
                Some(error) => serde_json::json!({ "error": error }),
                None => serde_json::Value::Null,
            },
            events: vec![],
        })
    }

    /// Signs a transaction built by `build` from the next nonce, submits it
    /// (retrying once with the nonce the node asks for, since the mempool may
    /// already hold this sender's transactions) and waits for its receipt.
    /// Returns the hex transaction hash and the receipt JSON.
    fn submit_signed(
        &self,
        signing_key: &ed25519_dalek::SigningKey,
        gas_limit: u64,
        build: impl Fn(tx::TxHeader) -> CanvasResult<tx::SignedTx>,
    ) -> CanvasResult<(String, serde_json::Value)> {
        let sender_hex = hex::encode(signing_key.verifying_key().to_bytes());
        let mut header = tx::TxHeader {
            nonce: self.account_nonce(&sender_hex)? + 1,
            timestamp: unix_now(),
            gas_limit,
            gas_price: self.config.baals.gas_price,
            priority: 0,
            chain_id: self.config.baals.chain_id,
        };
        let mut signed = build(header)?;
        if let Err(error) = self.submit_transaction(&signed) {
            match tx::expected_nonce_from_error(&error.to_string()) {
                Some(expected) if expected > header.nonce => {
                    header.nonce = expected;
                    header.timestamp = unix_now();
                    signed = build(header)?;
                    self.submit_transaction(&signed)?;
                }
                _ => return Err(error),
            }
        }
        let tx_hash = hex::encode(signed.hash);
        let receipt = self.wait_for_receipt(&tx_hash)?;
        Ok((tx_hash, receipt))
    }

    /// Current account nonce from `/api/v1/accounts/{pubkey}`; an account the
    /// node has never seen has nonce 0.
    fn account_nonce(&self, pubkey_hex: &str) -> CanvasResult<u64> {
        self.account_field(pubkey_hex, "nonce")
    }

    /// Native balance of a wallet public key, or of a contract's account key
    /// (both 64 hex digits); an account the node has never seen holds 0.
    pub fn account_balance(&self, pubkey_hex: &str) -> CanvasResult<u64> {
        self.account_field(pubkey_hex, "balance")
    }

    fn account_field(&self, pubkey_hex: &str, field: &str) -> CanvasResult<u64> {
        let resp = self
            .client
            .get(self.url(&format!("/api/v1/accounts/{}", pubkey_hex)))
            .send()
            .map_err(|e| CanvasError::Baals(format!("Account request failed: {}", e)))?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(0);
        }
        let body = read_json_response(resp, "Account")?;
        let account = body
            .get("account")
            .and_then(|a| a.as_object())
            .and_then(|a| a.values().next())
            .ok_or_else(|| CanvasError::Baals("Account response had no account".to_string()))?;
        account
            .get(field)
            .and_then(|n| n.as_u64())
            .ok_or_else(|| CanvasError::Baals(format!("Account response had no {field}")))
    }

    /// Posts a signed transaction. BaaLS accepts signed transactions from
    /// any client and checks them itself, so no admin token is sent.
    fn submit_transaction(&self, signed: &tx::SignedTx) -> CanvasResult<()> {
        let resp = self
            .client
            .post(self.url("/api/v1/transactions"))
            .json(&signed.json)
            .send()
            .map_err(|e| CanvasError::Baals(format!("Transaction submit failed: {}", e)))?;
        read_json_response(resp, "Transaction submission").map(|_| ())
    }

    /// Polls `/api/v1/transactions/{hash}/receipt` until the transaction is
    /// in a block or `baals.confirmation_timeout` seconds pass.
    fn wait_for_receipt(&self, tx_hash: &str) -> CanvasResult<serde_json::Value> {
        let deadline = std::time::Instant::now()
            + std::time::Duration::from_secs(self.config.baals.confirmation_timeout.max(1));
        let url = self.url(&format!("/api/v1/transactions/{}/receipt", tx_hash));
        loop {
            let resp = self
                .client
                .get(&url)
                .send()
                .map_err(|e| CanvasError::Baals(format!("Receipt request failed: {}", e)))?;
            if resp.status() != reqwest::StatusCode::NOT_FOUND {
                return read_json_response(resp, "Receipt");
            }
            if std::time::Instant::now() >= deadline {
                return Err(CanvasError::Timeout(format!(
                    "BaaLS transaction {} was submitted but not included in a block within {}s",
                    tx_hash, self.config.baals.confirmation_timeout
                )));
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl BaalsClient for HttpBaalsClient {
    fn deploy_contract(
        &self,
        wasm_bytes: &[u8],
        constructor_args: serde_json::Value,
        private_key: &str,
    ) -> CanvasResult<DeploymentResult> {
        if wasm_bytes.len() < 8 || wasm_bytes[..4] != *b"\0asm" {
            return Err(CanvasError::Baals(
                "deploy needs a WASM module (missing magic bytes)".to_string(),
            ));
        }
        let signing_key = decode_signing_key(private_key)?;
        let init_payload = deploy_init_payload(wasm_bytes, &constructor_args)?;
        let gas_limit = self.config.baals.deploy_gas_limit;
        let (tx_hash, receipt) = self.submit_signed(&signing_key, gas_limit, |header| {
            tx::ContractDeployTx {
                header,
                wasm_bytes: wasm_bytes.to_vec(),
                init_payload: init_payload.clone(),
            }
            .sign(&signing_key)
        })?;
        if receipt.get("success").and_then(|v| v.as_bool()) != Some(true) {
            let reason = receipt
                .get("error_message")
                .and_then(|v| v.as_str())
                .unwrap_or("no reason given");
            return Err(CanvasError::Baals(format!(
                "Deploy transaction {tx_hash} failed: {reason}"
            )));
        }
        let contract_id = receipt
            .get("contract_address")
            .and_then(|c| c.get("id"))
            .and_then(|id| serde_json::from_value::<Vec<u8>>(id.clone()).ok())
            .filter(|id| id.len() == 32)
            .map(hex::encode)
            .ok_or_else(|| {
                CanvasError::Baals(format!(
                    "Deploy receipt for {tx_hash} has no contract address"
                ))
            })?;
        let gas_used = receipt
            .get("gas_used")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let block_number = receipt
            .get("block_height")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);

        log::info!(
            "[BaaLS] Deployed contract {} ({} bytes) in block {} (tx {})",
            contract_id,
            wasm_bytes.len(),
            block_number,
            tx_hash
        );
        Ok(DeploymentResult {
            contract_address: contract_id,
            transaction_hash: tx_hash,
            gas_used,
            block_number,
        })
    }

    /// Submits a signed `ContractCall` transaction and waits for its receipt.
    ///
    /// Only transactions included in a block have their storage writes and
    /// events applied by BaaLS, so state-changing calls go through
    /// `/api/v1/transactions` rather than the node's direct invoke endpoint.
    /// Arguments use the typed encoding of [`args::encode_call_arg`]. A mined
    /// but failed call returns `success: false` with the node's error in
    /// `output.error`; transactions return no handler output (use
    /// [`BaalsClient::query_contract`] for that).
    fn call_contract(
        &self,
        contract_address: &str,
        function_name: &str,
        arguments: Vec<serde_json::Value>,
        private_key: &str,
    ) -> CanvasResult<TransactionResult> {
        self.call_contract_with_value(contract_address, function_name, arguments, 0, private_key)
    }

    fn query_contract(
        &self,
        contract_address: &str,
        method: &str,
        payload: &[u8],
    ) -> CanvasResult<Vec<u8>> {
        tx::parse_contract_id(contract_address)?;
        let body = serde_json::json!({
            "contract_id": contract_address,
            "method": method,
            "payload_hex": hex::encode(payload),
        });
        let resp = self
            .client
            .post(self.url("/api/v1/contracts/call"))
            .json(&body)
            .send()
            .map_err(|e| CanvasError::Baals(format!("View call request failed: {}", e)))?;
        let resp = read_json_response(resp, "View call")?;
        let result_hex = resp
            .get("result_hex")
            .and_then(|r| r.as_str())
            .ok_or_else(|| {
                CanvasError::Baals("View call response had no result_hex".to_string())
            })?;
        hex::decode(result_hex)
            .map_err(|_| CanvasError::Baals("View call result_hex is not hex".to_string()))
    }

    fn estimate_call_gas(
        &self,
        contract_address: &str,
        method: &str,
        args: &[Vec<u8>],
    ) -> CanvasResult<CallGasEstimate> {
        tx::parse_contract_id(contract_address)?;
        // The node's estimate-gas route takes each argument as a JSON string
        // and uses its UTF-8 bytes, so only UTF-8 arguments can be sent.
        let args = args
            .iter()
            .map(|arg| {
                String::from_utf8(arg.clone()).map_err(|_| {
                    CanvasError::Baals(
                        "BaaLS estimate-gas only accepts UTF-8 text arguments".to_string(),
                    )
                })
            })
            .collect::<CanvasResult<Vec<_>>>()?;
        let body = serde_json::json!({
            "contract_id": contract_address,
            "method": method,
            "args": args,
        });
        let resp = self
            .client
            .post(self.url("/api/v1/contracts/estimate-gas"))
            .json(&body)
            .send()
            .map_err(|e| CanvasError::Baals(format!("Gas estimate request failed: {}", e)))?;
        let resp = read_json_response(resp, "Gas estimate")?;
        let gas_used = resp
            .get("gas_used")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| CanvasError::Baals("Gas estimate had no gas_used".to_string()))?;
        Ok(CallGasEstimate {
            gas_used,
            gas_limit_recommended: resp
                .get("gas_limit_recommended")
                .and_then(|v| v.as_u64())
                .unwrap_or(gas_used),
            confidence_level: resp
                .get("confidence_level")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
        })
    }

    fn event_stream_url(&self) -> CanvasResult<String> {
        let resp = self
            .client
            .get(self.url("/api/v1/health"))
            .send()
            .map_err(|e| CanvasError::Baals(format!("Health request failed: {}", e)))?;
        let resp = read_json_response(resp, "Health")?;
        let ws_port = resp
            .get("ws_port")
            .and_then(|p| p.as_u64())
            .and_then(|p| u16::try_from(p).ok())
            .ok_or_else(|| {
                CanvasError::Baals("Node health response did not report a ws_port".to_string())
            })?;
        let url = reqwest::Url::parse(&self.base_url)
            .map_err(|e| CanvasError::Baals(format!("Invalid BaaLS node URL: {}", e)))?;
        let host = url
            .host_str()
            .ok_or_else(|| CanvasError::Baals("BaaLS node URL has no host".to_string()))?;
        let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
        let host = if host.contains(':') {
            format!("[{}]", host)
        } else {
            host.to_string()
        };
        Ok(format!("{}://{}:{}", scheme, host, ws_port))
    }

    fn get_contract_state(&self, contract_address: &str) -> CanvasResult<ContractState> {
        let response = self
            .client
            .get(self.url(&format!("/api/v1/contracts/{}/state", contract_address)))
            .send()
            .map_err(|e| CanvasError::Baals(format!("State request failed: {}", e)))?;
        let resp = read_json_response(response, "State")?;

        let storage_list = resp
            .get("storage")
            .and_then(|s| s.as_array())
            .cloned()
            .unwrap_or_default();
        let mut storage = HashMap::new();
        for entry in &storage_list {
            if let (Some(k), Some(v)) = (
                entry.get("key").and_then(|k| k.as_str()),
                entry.get("value"),
            ) {
                storage.insert(k.to_string(), v.clone());
            }
        }

        Ok(ContractState {
            address: contract_address.to_string(),
            balance: 0,
            code_hash: String::new(),
            storage,
        })
    }

    fn read_storage(&self, contract_address: &str, key: &str) -> CanvasResult<serde_json::Value> {
        let key_hex = hex::encode(key);
        let response = self
            .client
            .get(self.url(&format!(
                "/api/v1/proofs/contract/{}/storage/{}",
                contract_address, key_hex
            )))
            .send()
            .map_err(|e| CanvasError::Baals(format!("Storage read failed: {}", e)))?;
        let resp = read_json_response(response, "Storage read")?;

        let value_hex = resp.get("value_hex").and_then(|v| v.as_str()).unwrap_or("");
        let value_bytes = hex::decode(value_hex).unwrap_or_default();
        let value_str = String::from_utf8(value_bytes).unwrap_or_default();

        Ok(serde_json::Value::String(value_str))
    }

    fn get_transaction_status(&self, transaction_hash: &str) -> CanvasResult<TransactionStatus> {
        let response = self
            .client
            .get(self.url(&format!(
                "/api/v1/transactions/{}/finality",
                transaction_hash
            )))
            .send()
            .map_err(|e| CanvasError::Baals(format!("Tx status request failed: {}", e)))?;
        let resp = read_json_response(response, "Tx status")?;

        let finality = resp.get("finality").unwrap_or(&resp);
        let status_str = finality
            .get("status")
            .and_then(|s| s.as_str())
            .unwrap_or("Pending");
        let status = match status_str {
            "Success" => TransactionState::Confirmed,
            "Failed" => TransactionState::Failed,
            _ => TransactionState::Pending,
        };
        let block_height = finality
            .get("block_height")
            .and_then(|b| b.as_u64())
            .unwrap_or(0);
        let confirmations = finality
            .get("confirmations")
            .and_then(|c| c.as_u64())
            .unwrap_or(0);

        Ok(TransactionStatus {
            hash: transaction_hash.to_string(),
            status,
            block_number: block_height,
            gas_used: 0,
            confirmations,
        })
    }

    fn get_block_info(&self, block_number: u64) -> CanvasResult<BlockInfo> {
        let response = self
            .client
            .get(self.url(&format!("/api/v1/blocks/{}", block_number)))
            .send()
            .map_err(|e| CanvasError::Baals(format!("Block request failed: {}", e)))?;
        let resp = read_json_response(response, "Block")?;

        // BaaLS returns the block hash already hex-encoded; keep it verbatim
        // instead of hex-encoding the string a second time.
        let hash = resp
            .get("hash")
            .and_then(|h| h.as_str())
            .map(str::to_string)
            .unwrap_or_default();
        let timestamp = resp.get("timestamp").and_then(|t| t.as_u64()).unwrap_or(0);
        let txs = resp
            .get("transactions")
            .and_then(|t| t.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|t| {
                        t.as_str().map(str::to_string).or_else(|| {
                            t.get("hash")
                                .and_then(|hash| hash.as_str())
                                .map(str::to_string)
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        Ok(BlockInfo {
            number: block_number,
            hash,
            timestamp,
            transactions: txs,
        })
    }
}

pub struct BaalsNodeManager {
    config: Config,
    process: Option<std::process::Child>,
}

impl Drop for BaalsNodeManager {
    fn drop(&mut self) {
        let _ = self.stop_local_node();
    }
}

impl BaalsNodeManager {
    pub fn new(config: &Config) -> CanvasResult<Self> {
        Ok(Self {
            config: config.clone(),
            process: None,
        })
    }

    pub fn initialize(&mut self) -> CanvasResult<()> {
        if self.config.baals.enable_local_node {
            self.start_local_node()?;
        }
        Ok(())
    }

    pub fn shutdown(&mut self) -> CanvasResult<()> {
        self.stop_local_node()
    }

    pub fn is_local_node_running(&mut self) -> bool {
        self.process
            .as_mut()
            .is_some_and(|p| p.try_wait().map(|s| s.is_none()).unwrap_or(false))
    }

    fn start_local_node(&mut self) -> CanvasResult<()> {
        let port = self.config.baals.local_node_port;
        log::info!("Starting local BaaLS node on port {}", port);

        let baals_binary = std::env::var("CANVAS_BAALSD_PATH").unwrap_or_else(|_| {
            log::warn!(
                "CANVAS_BAALSD_PATH not set; resolving 'baalsd' from PATH. Set CANVAS_BAALSD_PATH to an absolute path for hardened startup."
            );
            "baalsd".to_string()
        });
        let baals_binary_path = std::path::Path::new(&baals_binary);
        if baals_binary.contains(std::path::MAIN_SEPARATOR) && !baals_binary_path.is_absolute() {
            return Err(CanvasError::Baals(
                "CANVAS_BAALSD_PATH must be an absolute path when provided".to_string(),
            ));
        }

        let data_dir = self.config.app.data_dir.join("baals-node");
        std::fs::create_dir_all(&data_dir).map_err(|e| {
            CanvasError::Baals(format!("Failed to create local BaaLS data dir: {}", e))
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&data_dir, std::fs::Permissions::from_mode(0o700));
        }

        // baalsd takes `node start`; without the subcommand it prints usage
        // and exits. It runs inside its own data directory because, without
        // BAALS_CONFIG, it loads `config.toml`/`baals.toml` from its working
        // directory, which would otherwise be this project's own config.toml.
        // Its health endpoint port is configured separately
        // (BAALS_HEALTH_PORT, default 18080), so pin it to the API port to
        // avoid colliding with another node on 18080.
        match std::process::Command::new(&baals_binary)
            .current_dir(&data_dir)
            .arg("node")
            .arg("start")
            .arg("--port")
            .arg(port.to_string())
            .arg("--data-dir")
            .arg(&data_dir)
            .env("BAALS_HEALTH_PORT", port.to_string())
            .spawn()
        {
            Ok(child) => {
                self.process = Some(child);
                std::thread::sleep(std::time::Duration::from_millis(500));

                if let Some(ref mut p) = self.process {
                    match p.try_wait() {
                        Ok(Some(status)) => {
                            return Err(CanvasError::Baals(format!(
                                "BaaLS node exited immediately with status: {}",
                                status
                            )));
                        }
                        Ok(None) => {} // still running — good
                        Err(e) => {
                            return Err(CanvasError::Baals(format!(
                                "Failed to check BaaLS node status: {}",
                                e
                            )));
                        }
                    }
                }
                Ok(())
            }
            Err(e) => Err(CanvasError::Baals(format!(
                "Failed to spawn BaaLS node: {} — is 'baalsd' installed?",
                e
            ))),
        }
    }

    fn stop_local_node(&mut self) -> CanvasResult<()> {
        if let Some(mut child) = self.process.take() {
            log::info!("Stopping local BaaLS node (PID {})", child.id());
            let _ = child.kill();
            match child.wait() {
                Ok(status) => {
                    if !status.success() && status.code() != Some(-9) && status.code() != Some(143)
                    {
                        log::warn!("BaaLS node exited with non-zero status: {}", status);
                    }
                }
                Err(e) => log::warn!("Failed to wait on BaaLS node process: {}", e),
            }
        }
        Ok(())
    }
}

/// Init payload for deploy. No constructor arguments means no init call: the
/// node only runs `init` when the payload is non-empty.
/// Constructor arguments as the deploy's init payload (JSON bytes), or none.
/// BaaLS runs a contract's `init` export at deploy only when the deploy
/// carries a non-empty init payload. Modules that export `init` (Canvas
/// emits one to make the deployer admin) always get one, so `init` runs in
/// the deploy transaction and nobody else can call it first.
fn deploy_init_payload(
    wasm_bytes: &[u8],
    constructor_args: &serde_json::Value,
) -> CanvasResult<Option<Vec<u8>>> {
    let payload = encode_init_payload(constructor_args)?;
    if payload.as_ref().is_some_and(|bytes| !bytes.is_empty()) || !exports_init(wasm_bytes) {
        return Ok(payload);
    }
    Ok(Some(b"{}".to_vec()))
}

fn exports_init(wasm_bytes: &[u8]) -> bool {
    for payload in wasmparser::Parser::new(0).parse_all(wasm_bytes) {
        let Ok(wasmparser::Payload::ExportSection(reader)) = payload else {
            continue;
        };
        for export in reader.into_iter().flatten() {
            if export.name == "init" && matches!(export.kind, wasmparser::ExternalKind::Func) {
                return true;
            }
        }
    }
    false
}

fn encode_init_payload(constructor_args: &serde_json::Value) -> CanvasResult<Option<Vec<u8>>> {
    if constructor_args.is_null() {
        return Ok(None);
    }
    serde_json::to_vec(constructor_args)
        .map(Some)
        .map_err(|e| CanvasError::Baals(format!("Failed to serialize constructor args: {}", e)))
}

pub fn sign_payload(payload: &[u8], private_key_hex: &str) -> CanvasResult<Vec<u8>> {
    let key = decode_signing_key(private_key_hex)?;
    Ok(key.sign(payload).to_bytes().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mock_deploy_and_call() {
        let config = Config::default();
        let client = MockBaalsClient::new(&config).unwrap();
        let deploy = client
            .deploy_contract(b"wasm", serde_json::json!({}), "key")
            .unwrap();
        assert!(deploy.contract_address.starts_with("0x") || deploy.contract_address.len() == 64);
        let call = client
            .call_contract(&deploy.contract_address, "test", vec![], "key")
            .unwrap();
        assert!(call.success);
    }

    #[test]
    fn test_mock_deterministic_contract_id() {
        let id1 = MockBaalsClient::contract_id(b"hello");
        let id2 = MockBaalsClient::contract_id(b"hello");
        let id3 = MockBaalsClient::contract_id(b"world");
        assert_eq!(id1, id2);
        assert_ne!(id1, id3);
    }

    #[test]
    fn test_factory_uses_mock_only_when_asked() {
        // Defaults point at a node, even with enable_local_node on.
        let config = Config::default();
        assert!(config.baals.enable_local_node);
        assert!(!create_client(&config).unwrap().is_mock());

        let mut config = Config::default();
        config.baals.node_url = "mock".to_string();
        let client = create_client(&config).unwrap();
        assert!(client.is_mock());
        let deploy = client
            .deploy_contract(b"t", serde_json::json!({}), "key")
            .unwrap();
        assert!(deploy.transaction_hash.starts_with("mock-"));

        let mut config = Config::default();
        config.development.mock_baals = true;
        assert!(create_client(&config).unwrap().is_mock());
    }

    #[test]
    fn test_factory_rejects_empty_node_url() {
        let mut config = Config::default();
        config.baals.node_url = String::new();
        assert!(create_client(&config).is_err());
    }

    #[test]
    fn test_modules_exporting_init_always_get_an_init_payload() {
        let with_init = wat::parse_str(
            r#"(module (memory (export "memory") 1)
                (func (export "init") (param i32 i32) (result i32) i32.const 0))"#,
        )
        .unwrap();
        let without = wat::parse_str(r#"(module (memory (export "memory") 1))"#).unwrap();
        let none = serde_json::Value::Null;
        assert_eq!(
            deploy_init_payload(&with_init, &none).unwrap(),
            Some(b"{}".to_vec())
        );
        assert_eq!(deploy_init_payload(&without, &none).unwrap(), None);
        let args = serde_json::json!({"a": 1});
        assert_eq!(
            deploy_init_payload(&with_init, &args).unwrap(),
            Some(br#"{"a":1}"#.to_vec())
        );
    }

    #[test]
    fn test_init_payload_empty_without_constructor_args() {
        assert_eq!(encode_init_payload(&serde_json::Value::Null).unwrap(), None);
        assert_eq!(
            encode_init_payload(&serde_json::json!({"a": 1})).unwrap(),
            Some(br#"{"a":1}"#.to_vec())
        );
    }

    /// Serves one HTTP response on a local port and returns the base URL.
    /// Serves `replies` to successive requests and returns the base URL.
    fn reply_server(replies: Vec<(&'static str, &'static str)>) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for (status_line, body) in replies {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut buf = [0u8; 65536];
                    let _ = stream.read(&mut buf);
                    let response = format!(
                        "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        status_line,
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(response.as_bytes());
                }
            }
        });
        format!("http://{}", addr)
    }

    #[test]
    fn test_http_deploy_reports_node_errors() {
        let mut config = Config::default();
        // Account lookup (unknown: nonce 0), then the rejected submission.
        config.baals.node_url = reply_server(vec![
            ("404 Not Found", r#"{"error":"not found"}"#),
            ("400 Bad Request", r#"{"error":"bad wasm"}"#),
        ]);
        let client = HttpBaalsClient::new(&config).unwrap();
        let key = hex::encode([7u8; 32]);
        let err = client
            .deploy_contract(b"\0asm\x01\0\0\0", serde_json::Value::Null, &key)
            .unwrap_err()
            .to_string();
        assert!(err.contains("bad wasm"), "{}", err);
    }

    #[test]
    fn test_http_deploy_refuses_non_wasm_before_contacting_the_node() {
        let mut config = Config::default();
        // Nothing listens here: the refusal must come first.
        config.baals.node_url = "http://127.0.0.1:9".to_string();
        let client = HttpBaalsClient::new(&config).unwrap();
        let key = hex::encode([7u8; 32]);
        let err = client
            .deploy_contract(b"test", serde_json::Value::Null, &key)
            .unwrap_err()
            .to_string();
        assert!(err.contains("missing magic bytes"), "{}", err);
    }

    #[test]
    fn test_sign_payload() {
        use ed25519_dalek::SigningKey;
        let secret = [0u8; 32];
        let key = SigningKey::from_bytes(&secret);
        let keypair_bytes = key.to_keypair_bytes();
        let hex_key = hex::encode(keypair_bytes);
        let sig = sign_payload(b"test", &hex_key).unwrap();
        assert_eq!(sig.len(), 64);
    }

    #[test]
    fn test_sign_payload_accepts_32_byte_seed_hex() {
        let secret = [7u8; 32];
        let hex_key = hex::encode(secret);
        let sig = sign_payload(b"seed-format", &hex_key).unwrap();
        assert_eq!(sig.len(), 64);
    }

    #[test]
    fn test_node_manager() {
        let mut config = Config::default();
        config.baals.enable_local_node = false; // don't actually spawn process
        let mut mgr = BaalsNodeManager::new(&config).unwrap();
        assert!(!mgr.is_local_node_running());
        assert!(mgr.initialize().is_ok());
        assert!(mgr.shutdown().is_ok());
    }

    /// Serves one HTTP response for a single GET request and returns the raw
    /// request along with the base URL.
    fn one_shot_get_server(
        status_line: &'static str,
        body: &'static str,
    ) -> (String, std::thread::JoinHandle<String>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 8192];
            let n = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]).to_string();
            let response = format!(
                "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                status_line,
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes());
            request
        });
        (format!("http://{}", addr), handle)
    }

    #[test]
    fn test_http_get_endpoints_report_http_errors() {
        let mut config = Config::default();

        let (url, handle) = one_shot_get_server("404 Not Found", r#"{"error":"contract missing"}"#);
        config.baals.node_url = url;
        let client = HttpBaalsClient::new(&config).unwrap();
        let error = client.get_contract_state("cid").unwrap_err().to_string();
        assert!(
            error.contains("HTTP 404") && error.contains("contract missing"),
            "{error}"
        );
        let request = handle.join().unwrap();
        assert!(
            request.starts_with("GET /api/v1/contracts/cid/state "),
            "{request}"
        );

        let (url, handle) = one_shot_get_server("400 Bad Request", r#"{"error":"bad key"}"#);
        config.baals.node_url = url;
        let client = HttpBaalsClient::new(&config).unwrap();
        let error = client.read_storage("cid", "key").unwrap_err().to_string();
        assert!(
            error.contains("HTTP 400") && error.contains("bad key"),
            "{error}"
        );
        let request = handle.join().unwrap();
        assert!(
            request.starts_with("GET /api/v1/proofs/contract/cid/storage/6b6579 "),
            "{request}"
        );

        let (url, handle) = one_shot_get_server(
            "500 Internal Server Error",
            r#"{"error":"tx backend down"}"#,
        );
        config.baals.node_url = url;
        let client = HttpBaalsClient::new(&config).unwrap();
        let error = client
            .get_transaction_status("txhash")
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("HTTP 500") && error.contains("tx backend down"),
            "{error}"
        );
        let request = handle.join().unwrap();
        assert!(
            request.starts_with("GET /api/v1/transactions/txhash/finality "),
            "{request}"
        );

        let (url, handle) = one_shot_get_server("404 Not Found", r#"{"error":"missing"}"#);
        config.baals.node_url = url;
        let client = HttpBaalsClient::new(&config).unwrap();
        let error = client.get_block_info(7).unwrap_err().to_string();
        assert!(
            error.contains("HTTP 404") && error.contains("missing"),
            "{error}"
        );
        let request = handle.join().unwrap();
        assert!(request.starts_with("GET /api/v1/blocks/7 "), "{request}");
    }

    #[test]
    fn test_http_get_endpoints_parse_success_responses() {
        let mut config = Config::default();

        let block_hash = "ab".repeat(32);
        let block_body = Box::leak(
            format!(
                r#"{{"hash":"{}","number":42,"timestamp":1700000000,"transactions":[{{"hash":"tx-a"}},{{"hash":"tx-b"}},"tx-c"]}}"#,
                block_hash
            )
            .into_boxed_str(),
        );
        let (url, handle) = one_shot_get_server("200 OK", block_body);
        config.baals.node_url = url;
        let client = HttpBaalsClient::new(&config).unwrap();
        let block = client.get_block_info(42).unwrap();
        assert_eq!(block.number, 42);
        assert_eq!(block.hash, block_hash, "hash must not be hex-encoded twice");
        assert_eq!(block.timestamp, 1_700_000_000);
        assert_eq!(block.transactions, vec!["tx-a", "tx-b", "tx-c"]);
        let request = handle.join().unwrap();
        assert!(request.starts_with("GET /api/v1/blocks/42 "), "{request}");

        let (url, handle) = one_shot_get_server(
            "200 OK",
            r#"{"storage":[{"key":"6b6579","value":"76616c7565"}]}"#,
        );
        config.baals.node_url = url;
        let client = HttpBaalsClient::new(&config).unwrap();
        let state = client.get_contract_state("cid").unwrap();
        assert_eq!(
            state.storage.get("6b6579"),
            Some(&serde_json::json!("76616c7565"))
        );
        let _ = handle.join().unwrap();

        let (url, handle) = one_shot_get_server("200 OK", r#"{"value_hex":"68656c6c6f"}"#);
        config.baals.node_url = url;
        let client = HttpBaalsClient::new(&config).unwrap();
        assert_eq!(
            client.read_storage("cid", "key").unwrap(),
            serde_json::json!("hello")
        );
        let _ = handle.join().unwrap();

        let (url, handle) = one_shot_get_server(
            "200 OK",
            r#"{"finality":{"status":"Success","block_height":12,"confirmations":3}}"#,
        );
        config.baals.node_url = url;
        let client = HttpBaalsClient::new(&config).unwrap();
        let status = client.get_transaction_status("txhash").unwrap();
        assert_eq!(status.status, TransactionState::Confirmed);
        assert_eq!(status.block_number, 12);
        assert_eq!(status.confirmations, 3);
        let _ = handle.join().unwrap();
    }

    #[test]
    fn test_http_client_rejects_when_node_down() {
        let mut config = Config::default();
        config.baals.node_url = "http://127.0.0.1:19999".to_string();
        let client = HttpBaalsClient::new(&config).unwrap();
        let result = client.deploy_contract(b"test", serde_json::json!({}), "deadbeef");
        assert!(result.is_err());
    }
}
