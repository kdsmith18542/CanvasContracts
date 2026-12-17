//! Real EIP-1559 contract deployment over JSON-RPC.
//!
//! `evm deploy` verifies the build, signs a contract-creation transaction
//! locally with a secp256k1 key from an environment variable or file, broadcasts
//! it via `eth_sendRawTransaction`, waits for a receipt and only writes a
//! `canvas.evm-deployment-receipt.v1` receipt after the receipt succeeds and
//! the on-chain runtime code matches `contract.runtime.hex`, optionally also
//! waiting for node-reported confirmations and/or a finalized block. The RPC
//! URL, signed raw transaction and private key are never persisted in the
//! receipt.

use super::build::{
    read_evm_build_manifest, verify_evm_build_with_trust, EvmSolcCompiler, EVM_NODE_ENV,
};
use crate::artifact::hash::hash_bytes_prefixed;
use crate::artifact::signing::TrustedSigners;
use crate::error::{CanvasError, CanvasResult};
use crate::tls::ensure_crypto_provider;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use zeroize::Zeroize;

/// Schema identifier for `canvas.evm-deployment-receipt.json`.
pub const EVM_DEPLOY_RECEIPT_SCHEMA: &str = "canvas.evm-deployment-receipt.v1";
/// Schema identifier for `evm deploy --json` output.
pub const EVM_DEPLOY_REPORT_SCHEMA: &str = "canvas.evm-deploy-report.v1";
/// Default deployment receipt file written inside the build directory.
pub const EVM_DEPLOY_RECEIPT_FILE: &str = "canvas.evm-deployment-receipt.json";
/// Environment fallback for the JSON-RPC endpoint URL.
pub const EVM_DEPLOY_RPC_URL_ENV: &str = "CANVAS_EVM_RPC_URL";
/// Default environment variable for the secp256k1 private key (when no
/// explicit `--private-key-env`/`--private-key-file` is supplied).
pub const EVM_DEPLOY_PRIVATE_KEY_ENV: &str = "CANVAS_EVM_DEPLOY_PRIVATE_KEY";
/// Environment override for the Node transaction helper script.
pub const EVM_DEPLOY_TX_SCRIPT_ENV: &str = "CANVAS_EVM_TX_SCRIPT";
/// Default receipt wait timeout in seconds.
pub const EVM_DEPLOY_DEFAULT_TIMEOUT_SECS: u64 = 120;
/// Receipt polling interval in milliseconds.
pub const EVM_DEPLOY_RECEIPT_POLL_MS: u64 = 500;
/// Default confirmations required before a receipt is written (1 = receipt only).
pub const EVM_DEPLOY_DEFAULT_CONFIRMATIONS: u64 = 1;
/// Largest chain ID representable by the Node helper's safe-integer chain config.
pub const EVM_DEPLOY_MAX_CHAIN_ID: u64 = 9_007_199_254_740_991;

/// Deterministic limitation notes stored in every deployment receipt.
pub const EVM_DEPLOY_NOTES: &[&str] = &[
    "This receipt is written only after a JSON-RPC node returned a successful EIP-1559 transaction receipt whose contract address matches the locally computed sender+nonce address and whose on-chain code matches contract.runtime.hex; failed, reverted, mismatched, unfinalized or timed-out deployments write no receipt.",
    "The receipt records a broadcast contract-creation transaction reported by the node; it does not prove publisher/build authenticity beyond the verification performed before broadcast.",
    "The RPC endpoint URL, signed raw transaction and private key are intentionally not persisted in the receipt.",
    "Contract address, transaction hash, block metadata, gas values and on-chain code come from the JSON-RPC node; runtime code is compared byte-for-byte with contract.runtime.hex before the receipt is written.",
    "Confirmation and finalized-block checks (when requested) rely on node-reported head/finalized blocks and a canonical-block hash check at the receipt height; they do not eliminate reorg risk, and no automatic retry or replacement transaction is broadcast.",
];

fn deploy_error(message: impl Into<String>) -> CanvasError {
    CanvasError::Validation(format!("EVM deployment failed: {}", message.into()))
}

/// Options for `evm deploy` / [`deploy_evm_artifact`].
#[derive(Debug, Clone, Default)]
pub struct EvmDeployOptions {
    pub rpc_url: Option<String>,
    pub chain_id: Option<u64>,
    pub private_key_env: Option<String>,
    pub private_key_file: Option<String>,
    pub nonce: Option<u64>,
    pub gas_limit: Option<u64>,
    pub max_fee_per_gas: Option<u128>,
    pub max_priority_fee_per_gas: Option<u128>,
    pub receipt_timeout_secs: Option<u64>,
    /// Required confirmations including the receipt block (`None` = 1, which
    /// writes the receipt without extra confirmation RPC calls).
    pub confirmations: Option<u64>,
    /// When true, wait for the receipt block to be reported finalized and
    /// still canonical before checking code/writing the receipt.
    pub finalized: bool,
    /// Timeout in seconds for confirmation/finality checks (`None` = 120).
    pub finality_timeout_secs: Option<u64>,
    pub receipt_out: Option<PathBuf>,
    pub solc_script: Option<String>,
    pub tx_script: Option<String>,
}

fn default_receipt_confirmations() -> u64 {
    EVM_DEPLOY_DEFAULT_CONFIRMATIONS
}

/// A verified, broadcast EIP-1559 contract-deployment receipt
/// (`canvas.evm-deployment-receipt.v1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvmDeploymentReceipt {
    pub schema: String,
    pub backend_schema: String,
    pub build_schema: String,
    pub contract: String,
    pub contract_name: String,
    pub handlers: Vec<String>,
    pub compiler_version: String,
    pub chain_id: u64,
    pub transaction_type: String,
    pub deployer: String,
    pub nonce: u64,
    pub contract_address: String,
    pub transaction_hash: String,
    pub block_number: u64,
    pub block_hash: String,
    /// Confirmations observed when the receipt was written (at least
    /// `required_confirmations`; 1 when no extra confirmation wait was requested).
    #[serde(default = "default_receipt_confirmations")]
    pub confirmations: u64,
    /// Requested confirmations including the receipt block (default 1).
    #[serde(default = "default_receipt_confirmations")]
    pub required_confirmations: u64,
    /// True only when a finalized-block check was requested and passed.
    #[serde(default)]
    pub finalized: bool,
    /// Finalized block observed when `finalized` is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finalized_block_number: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finalized_block_hash: Option<String>,
    pub gas_used: u64,
    pub gas_limit: u64,
    pub effective_gas_price_wei: Option<String>,
    pub max_fee_per_gas_wei: String,
    pub max_priority_fee_per_gas_wei: String,
    pub value_wei: String,
    pub confirmed: bool,
    pub on_chain_code_verified: bool,
    pub source_sha256: String,
    pub bytecode_sha256: String,
    pub bytecode_bytes: usize,
    pub runtime_bytecode_sha256: String,
    pub runtime_bytecode_bytes: usize,
    pub deployed_runtime_bytes: usize,
    pub deployed_runtime_sha256: String,
    pub runtime_matches_build: bool,
    pub build_manifest_sha256: String,
    pub notes: Vec<String>,
}

/// Output of `evm deploy --json`: the receipt plus the path it was written to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvmDeploymentReport {
    pub schema: String,
    pub receipt_path: String,
    pub receipt: EvmDeploymentReceipt,
}

/// Default Node transaction helper location in this checkout.
pub fn default_evm_tx_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("frontend/scripts/evm_tx.cjs")
}

fn resolve_node() -> String {
    std::env::var(EVM_NODE_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "node".to_string())
}

fn resolve_tx_script(script: Option<&str>) -> CanvasResult<PathBuf> {
    let path = match script {
        Some(path) if !path.trim().is_empty() => PathBuf::from(path),
        _ => match std::env::var(EVM_DEPLOY_TX_SCRIPT_ENV) {
            Ok(path) if !path.trim().is_empty() => PathBuf::from(path),
            _ => default_evm_tx_script(),
        },
    };
    if !path.is_file() {
        return Err(deploy_error(format!(
            "transaction helper script not found: {} (pass --tx-script or set {EVM_DEPLOY_TX_SCRIPT_ENV})",
            path.display()
        )));
    }
    Ok(path)
}

/// Parse a CLI wei amount as decimal or `0x`-prefixed hex.
pub fn parse_wei_amount(value: &str) -> CanvasResult<u128> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(deploy_error("wei amount must not be empty"));
    }
    if let Some(hex) = trimmed.strip_prefix("0x") {
        if hex.is_empty() || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(deploy_error(format!(
                "invalid wei amount `{value}` (expected decimal wei or 0x-prefixed hex)"
            )));
        }
        return u128::from_str_radix(hex, 16)
            .map_err(|_| deploy_error(format!("wei amount `{value}` overflows u128")));
    }
    if !trimmed.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(deploy_error(format!(
            "invalid wei amount `{value}` (expected decimal wei or 0x-prefixed hex)"
        )));
    }
    trimmed
        .parse::<u128>()
        .map_err(|_| deploy_error(format!("wei amount `{value}` overflows u128")))
}

fn resolve_rpc_url(options: &EvmDeployOptions) -> CanvasResult<String> {
    let raw = options
        .rpc_url
        .clone()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            std::env::var(EVM_DEPLOY_RPC_URL_ENV)
                .ok()
                .filter(|value| !value.trim().is_empty())
        })
        .ok_or_else(|| {
            deploy_error(format!(
                "no JSON-RPC endpoint: provide --rpc-url or set {EVM_DEPLOY_RPC_URL_ENV}"
            ))
        })?;
    let trimmed = raw.trim();
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err(deploy_error("RPC URL must start with http:// or https://"));
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err(deploy_error("RPC URL must not contain whitespace"));
    }
    Ok(trimmed.to_string())
}

struct SecretKey(String);

impl SecretKey {
    fn expose(&self) -> &str {
        &self.0
    }
}

impl Drop for SecretKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

fn resolve_private_key(options: &EvmDeployOptions) -> CanvasResult<SecretKey> {
    let env = options
        .private_key_env
        .as_deref()
        .filter(|value| !value.trim().is_empty());
    let file = options
        .private_key_file
        .as_deref()
        .filter(|value| !value.trim().is_empty());
    if env.is_some() && file.is_some() {
        return Err(deploy_error(
            "provide only one of --private-key-env or --private-key-file",
        ));
    }
    let (source, value) = if let Some(name) = env {
        let value = std::env::var(name).map_err(|_| {
            deploy_error(format!(
                "private key environment variable `{name}` is not set"
            ))
        })?;
        (format!("environment variable `{name}`"), value)
    } else if let Some(path) = file {
        let value = std::fs::read_to_string(path).map_err(|error| {
            deploy_error(format!("could not read private key file `{path}`: {error}"))
        })?;
        (format!("private key file `{path}`"), value)
    } else {
        match std::env::var(EVM_DEPLOY_PRIVATE_KEY_ENV) {
            Ok(value) if !value.trim().is_empty() => (
                format!("environment variable `{EVM_DEPLOY_PRIVATE_KEY_ENV}`"),
                value,
            ),
            _ => {
                return Err(deploy_error(format!(
                    "no private key: provide --private-key-env, --private-key-file or set {EVM_DEPLOY_PRIVATE_KEY_ENV}"
                )))
            }
        }
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(deploy_error(format!("private key from {source} is empty")));
    }
    if trimmed.len() != 66
        || !trimmed.starts_with("0x")
        || !trimmed[2..].bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(deploy_error(format!(
            "private key from {source} must be a 0x-prefixed 32-byte hex string"
        )));
    }
    Ok(SecretKey(trimmed.to_string()))
}

fn run_tx_helper(script: &Path, node: &str, request: &Value) -> CanvasResult<Value> {
    let mut child = Command::new(node)
        .arg(script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            deploy_error(format!(
                "could not launch Node executable `{node}` for {}: {error}",
                script.display()
            ))
        })?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(request.to_string().as_bytes())
            .map_err(|error| {
                deploy_error(format!(
                    "could not send transaction helper request: {error}"
                ))
            })?;
    }
    let output = child
        .wait_with_output()
        .map_err(|error| deploy_error(format!("transaction helper process failed: {error}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(deploy_error(format!(
            "transaction helper failed: {}",
            stderr.trim()
        )));
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|error| deploy_error(format!("transaction helper returned invalid JSON: {error}")))
}

fn decode_hex(value: &str, label: &str) -> CanvasResult<Vec<u8>> {
    let body = value
        .strip_prefix("0x")
        .ok_or_else(|| deploy_error(format!("{label} must be 0x-prefixed hex")))?;
    if body.len() % 2 != 0 || !body.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(deploy_error(format!(
            "{label} must be even-length 0x-prefixed hex"
        )));
    }
    hex::decode(body).map_err(|error| deploy_error(format!("{label} is not valid hex: {error}")))
}

fn require_hex(value: &str, bytes: usize, label: &str) -> CanvasResult<String> {
    let decoded = decode_hex(value, label)?;
    if decoded.len() != bytes {
        return Err(deploy_error(format!(
            "{label} must be a {bytes}-byte 0x-prefixed hex value"
        )));
    }
    Ok(value.to_ascii_lowercase())
}

fn helper_string<'a>(value: &'a Value, field: &str) -> CanvasResult<&'a str> {
    value
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| deploy_error(format!("transaction helper output is missing `{field}`")))
}

fn parse_quantity_u64(value: &Value, label: &str) -> CanvasResult<u64> {
    let text = value
        .as_str()
        .ok_or_else(|| deploy_error(format!("{label} must be a 0x-prefixed hex quantity")))?;
    let digits = text
        .strip_prefix("0x")
        .ok_or_else(|| deploy_error(format!("{label} must be a 0x-prefixed hex quantity")))?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(deploy_error(format!(
            "{label} must be a 0x-prefixed hex quantity"
        )));
    }
    u64::from_str_radix(digits, 16).map_err(|_| deploy_error(format!("{label} overflows u64")))
}

fn parse_quantity_u128(value: &Value, label: &str) -> CanvasResult<u128> {
    let text = value
        .as_str()
        .ok_or_else(|| deploy_error(format!("{label} must be a 0x-prefixed hex quantity")))?;
    let digits = text
        .strip_prefix("0x")
        .ok_or_else(|| deploy_error(format!("{label} must be a 0x-prefixed hex quantity")))?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(deploy_error(format!(
            "{label} must be a 0x-prefixed hex quantity"
        )));
    }
    u128::from_str_radix(digits, 16).map_err(|_| deploy_error(format!("{label} overflows u128")))
}

struct JsonRpcClient {
    http: reqwest::blocking::Client,
    url: String,
    next_id: u64,
}

impl JsonRpcClient {
    fn new(url: &str) -> CanvasResult<Self> {
        ensure_crypto_provider();
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|error| deploy_error(format!("could not create RPC HTTP client: {error}")))?;
        Ok(Self {
            http,
            url: url.to_string(),
            next_id: 0,
        })
    }

    fn call(&mut self, method: &str, params: Value) -> CanvasResult<Value> {
        self.next_id += 1;
        let body = json!({
            "jsonrpc": "2.0",
            "id": self.next_id,
            "method": method,
            "params": params,
        });
        let response = self
            .http
            .post(&self.url)
            .json(&body)
            .send()
            .map_err(|error| {
                let reason = if error.is_timeout() {
                    "request timed out"
                } else if error.is_connect() {
                    "connection failed"
                } else {
                    "transport error"
                };
                deploy_error(format!("RPC `{method}` request failed: {reason}"))
            })?;
        let status = response.status();
        let text = response.text().map_err(|error| {
            deploy_error(format!(
                "RPC `{method}` response could not be read: {error}"
            ))
        })?;
        if !status.is_success() {
            let excerpt: String = text.chars().take(300).collect();
            return Err(deploy_error(format!(
                "RPC `{method}` returned HTTP {status}: {excerpt}"
            )));
        }
        let value: Value = serde_json::from_str(&text).map_err(|error| {
            deploy_error(format!("RPC `{method}` returned invalid JSON: {error}"))
        })?;
        if let Some(error) = value.get("error") {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown JSON-RPC error");
            return Err(deploy_error(format!("RPC `{method}` error: {message}")));
        }
        value
            .get("result")
            .cloned()
            .ok_or_else(|| deploy_error(format!("RPC `{method}` response is missing `result`")))
    }
}

fn receipt_field<'a>(receipt: &'a Map<String, Value>, field: &str) -> CanvasResult<&'a Value> {
    receipt
        .get(field)
        .ok_or_else(|| deploy_error(format!("transaction receipt is missing `{field}`")))
}

fn parse_rpc_block(value: &Value, label: &str) -> CanvasResult<(u64, String)> {
    let object = value
        .as_object()
        .ok_or_else(|| deploy_error(format!("{label} block response is not an object")))?;
    let number_value = object
        .get("number")
        .ok_or_else(|| deploy_error(format!("{label} block is missing `number`")))?;
    let number = parse_quantity_u64(number_value, &format!("{label} block number"))?;
    let hash_value = object
        .get("hash")
        .and_then(Value::as_str)
        .ok_or_else(|| deploy_error(format!("{label} block is missing hex `hash`")))?;
    let hash = require_hex(hash_value, 32, &format!("{label} block hash"))?;
    Ok((number, hash))
}

#[derive(Debug)]
struct DeploymentFinality {
    confirmations: u64,
    finalized: bool,
    finalized_block_number: Option<u64>,
    finalized_block_hash: Option<String>,
}

/// Wait for opt-in confirmation and/or finalized-block requirements. The
/// default (`required_confirmations == 1`, `wait_finalized == false`) performs
/// no extra RPC calls and records one confirmation. When a wait is requested,
/// this polls the node head/finalized block, then requires the canonical block
/// at the receipt height to still equal the receipt's `blockHash`.
#[allow(clippy::too_many_arguments)]
fn wait_for_finality(
    rpc: &mut JsonRpcClient,
    receipt_block_number: u64,
    receipt_block_hash: &str,
    required_confirmations: u64,
    wait_finalized: bool,
    timeout_secs: u64,
    transaction_hash: &str,
) -> CanvasResult<DeploymentFinality> {
    if required_confirmations <= 1 && !wait_finalized {
        return Ok(DeploymentFinality {
            confirmations: 1,
            finalized: false,
            finalized_block_number: None,
            finalized_block_hash: None,
        });
    }
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        let head = parse_quantity_u64(&rpc.call("eth_blockNumber", json!([]))?, "eth_blockNumber")?;
        let observed_confirmations = if head >= receipt_block_number {
            (head - receipt_block_number).saturating_add(1)
        } else {
            0
        };
        let confirmations_ready = observed_confirmations >= required_confirmations;

        let mut finalized_observed: Option<(u64, String)> = None;
        let mut finalized_ready = !wait_finalized;
        if wait_finalized {
            let finalized_value = rpc.call("eth_getBlockByNumber", json!(["finalized", false]))?;
            if finalized_value.is_null() {
                return Err(deploy_error(format!(
                    "RPC returned no finalized block for eth_getBlockByNumber(\"finalized\"); the endpoint may not support finality; transaction {transaction_hash} was broadcast but no receipt was written"
                )));
            }
            let (number, hash) = parse_rpc_block(&finalized_value, "finalized")?;
            finalized_ready = number >= receipt_block_number;
            finalized_observed = Some((number, hash));
        }

        if confirmations_ready && finalized_ready {
            let block_tag = format!("0x{receipt_block_number:x}");
            let canonical_value = rpc.call("eth_getBlockByNumber", json!([block_tag, false]))?;
            if canonical_value.is_null() {
                return Err(deploy_error(format!(
                    "canonical block {receipt_block_number} is unavailable; cannot verify receipt block {receipt_block_hash}; transaction {transaction_hash} was broadcast but no receipt was written"
                )));
            }
            let (canonical_number, canonical_hash) =
                parse_rpc_block(&canonical_value, "canonical")?;
            if canonical_number != receipt_block_number || canonical_hash != receipt_block_hash {
                return Err(deploy_error(format!(
                    "receipt block {receipt_block_number} ({receipt_block_hash}) is no longer canonical: block {canonical_number} hash is {canonical_hash}; transaction {transaction_hash} was broadcast but no receipt was written"
                )));
            }
            return Ok(DeploymentFinality {
                confirmations: observed_confirmations,
                finalized: wait_finalized,
                finalized_block_number: finalized_observed.as_ref().map(|(number, _)| *number),
                finalized_block_hash: finalized_observed.map(|(_, hash)| hash),
            });
        }

        if Instant::now() >= deadline {
            let reason = if !confirmations_ready {
                format!(
                    "needed {required_confirmations} confirmations at head {head}, observed {observed_confirmations}"
                )
            } else {
                match finalized_observed {
                    Some((number, _)) => format!(
                        "latest finalized block {number} is behind receipt block {receipt_block_number}"
                    ),
                    None => "finalized block did not reach the receipt block height".to_string(),
                }
            };
            return Err(deploy_error(format!(
                "timed out after {timeout_secs}s waiting for deployment finality ({reason}); transaction {transaction_hash} was broadcast but no receipt was written"
            )));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        std::thread::sleep(remaining.min(Duration::from_millis(EVM_DEPLOY_RECEIPT_POLL_MS)));
    }
}

/// Deploy a verified EVM build over JSON-RPC as an EIP-1559 contract-creation
/// transaction and return the verified receipt.
///
/// A receipt is written only after the node returns a successful receipt whose
/// `contractAddress` matches the locally computed sender+nonce address and
/// whose `eth_getCode` result matches `contract.runtime.hex` byte-for-byte,
/// plus any requested confirmation/finalized-block checks. Failed, reverted,
/// mismatched, unfinalized or timed-out deployments write no receipt.
pub fn deploy_evm_artifact(
    manifest_path: &Path,
    options: &EvmDeployOptions,
    trust: Option<&TrustedSigners>,
) -> CanvasResult<EvmDeploymentReport> {
    let required_confirmations = options
        .confirmations
        .unwrap_or(EVM_DEPLOY_DEFAULT_CONFIRMATIONS);
    if required_confirmations == 0 {
        return Err(deploy_error("confirmations must be at least 1"));
    }
    let finality_timeout_secs = options
        .finality_timeout_secs
        .unwrap_or(EVM_DEPLOY_DEFAULT_TIMEOUT_SECS);
    let rpc_url = resolve_rpc_url(options)?;
    let key = resolve_private_key(options)?;
    let tx_script = resolve_tx_script(options.tx_script.as_deref())?;
    let node = resolve_node();
    let compiler = EvmSolcCompiler::resolve(options.solc_script.as_deref())?;

    let dir = manifest_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let receipt_path = options
        .receipt_out
        .clone()
        .unwrap_or_else(|| dir.join(EVM_DEPLOY_RECEIPT_FILE));
    if receipt_path.exists() {
        return Err(deploy_error(format!(
            "deployment receipt already exists: {}; refusing to overwrite (pass --receipt-out <FILE>)",
            receipt_path.display()
        )));
    }
    if let Some(parent) = receipt_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent).map_err(|error| {
            deploy_error(format!(
                "could not create receipt directory {}: {error}",
                parent.display()
            ))
        })?;
    }

    let verified = verify_evm_build_with_trust(manifest_path, &compiler, trust)?;
    if !verified.verified {
        return Err(deploy_error(
            "build verification did not report verified; refusing to deploy",
        ));
    }
    let manifest = read_evm_build_manifest(manifest_path)?;
    let bytecode_text = std::fs::read_to_string(dir.join(&manifest.bytecode_file))
        .map_err(|error| deploy_error(format!("could not read contract.bytecode.hex: {error}")))?;
    let bytecode = bytecode_text.trim().to_ascii_lowercase();
    if decode_hex(&bytecode, "contract.bytecode.hex").is_err() {
        return Err(deploy_error("contract.bytecode.hex is not valid hex"));
    }
    let runtime_text = std::fs::read_to_string(dir.join(&manifest.runtime_bytecode_file))
        .map_err(|error| deploy_error(format!("could not read contract.runtime.hex: {error}")))?;
    let runtime_hex = runtime_text.trim().to_ascii_lowercase();
    decode_hex(&runtime_hex, "contract.runtime.hex")?;

    let account = run_tx_helper(
        &tx_script,
        &node,
        &json!({ "action": "account", "privateKey": key.expose() }),
    )?;
    let deployer = require_hex(
        helper_string(&account, "sender")?,
        20,
        "transaction helper sender",
    )?;

    let mut rpc = JsonRpcClient::new(&rpc_url)?;
    let rpc_chain_id = parse_quantity_u64(&rpc.call("eth_chainId", json!([]))?, "eth_chainId")?;
    if rpc_chain_id == 0 || rpc_chain_id > EVM_DEPLOY_MAX_CHAIN_ID {
        return Err(deploy_error(format!(
            "RPC chain id {rpc_chain_id} is outside the supported range (1..={EVM_DEPLOY_MAX_CHAIN_ID})"
        )));
    }
    if let Some(requested) = options.chain_id {
        if requested != rpc_chain_id {
            return Err(deploy_error(format!(
                "chain id mismatch: --chain-id {requested}, but RPC reports {rpc_chain_id}; refusing to sign or broadcast"
            )));
        }
    }
    let chain_id = rpc_chain_id;

    let nonce = match options.nonce {
        Some(nonce) => nonce,
        None => parse_quantity_u64(
            &rpc.call(
                "eth_getTransactionCount",
                json!([deployer.clone(), "pending"]),
            )?,
            "eth_getTransactionCount",
        )?,
    };

    let (max_priority_fee_per_gas, max_fee_per_gas) = match (
        options.max_fee_per_gas,
        options.max_priority_fee_per_gas,
    ) {
        (Some(max_fee), Some(priority_fee)) => {
            if priority_fee > max_fee {
                return Err(deploy_error(
                    "max priority fee per gas must not exceed max fee per gas",
                ));
            }
            (priority_fee, max_fee)
        }
        (None, None) => {
            let priority_fee = parse_quantity_u128(
                &rpc.call("eth_maxPriorityFeePerGas", json!([]))?,
                "eth_maxPriorityFeePerGas",
            )?;
            let block = rpc.call("eth_getBlockByNumber", json!(["latest", false]))?;
            let base_fee_value = block
                .get("baseFeePerGas")
                .ok_or_else(|| {
                    deploy_error(
                        "latest block has no baseFeePerGas; evm deploy requires an EIP-1559 (London+) chain or explicit fee flags",
                    )
                })?;
            let base_fee = parse_quantity_u128(base_fee_value, "latest block baseFeePerGas")?;
            let max_fee = base_fee
                .checked_mul(2)
                .and_then(|value| value.checked_add(priority_fee))
                .ok_or_else(|| {
                    deploy_error(
                        "computed EIP-1559 max fee overflows u128; pass explicit fee flags",
                    )
                })?;
            (priority_fee, max_fee)
        }
        _ => {
            return Err(deploy_error(
                "provide both --max-fee-per-gas and --max-priority-fee-per-gas (or neither to use RPC fee data)",
            ))
        }
    };

    let gas_limit = match options.gas_limit {
        Some(gas_limit) => gas_limit,
        None => parse_quantity_u64(
            &rpc.call(
                "eth_estimateGas",
                json!([{ "from": deployer, "data": bytecode }]),
            )?,
            "eth_estimateGas",
        )?,
    };
    if gas_limit == 0 {
        return Err(deploy_error("gas limit must be greater than zero"));
    }

    let signed = run_tx_helper(
        &tx_script,
        &node,
        &json!({
            "action": "sign",
            "privateKey": key.expose(),
            "chainId": chain_id.to_string(),
            "nonce": nonce.to_string(),
            "gasLimit": gas_limit.to_string(),
            "maxFeePerGas": max_fee_per_gas.to_string(),
            "maxPriorityFeePerGas": max_priority_fee_per_gas.to_string(),
            "value": "0",
            "data": bytecode,
        }),
    )?;
    if helper_string(&signed, "type")? != "eip-1559" {
        return Err(deploy_error(
            "transaction helper did not produce an EIP-1559 transaction",
        ));
    }
    let signed_sender = require_hex(
        helper_string(&signed, "sender")?,
        20,
        "signed transaction sender",
    )?;
    if signed_sender != deployer {
        return Err(deploy_error(
            "signed transaction sender does not match the private key account",
        ));
    }
    let transaction_hash = require_hex(
        helper_string(&signed, "transactionHash")?,
        32,
        "signed transaction hash",
    )?;
    let contract_address = require_hex(
        helper_string(&signed, "contractAddress")?,
        20,
        "signed transaction contract address",
    )?;
    let raw_transaction = helper_string(&signed, "rawTransaction")?.to_ascii_lowercase();
    if !raw_transaction.starts_with("0x02")
        || decode_hex(&raw_transaction, "signed raw transaction").is_err()
    {
        return Err(deploy_error(
            "transaction helper rawTransaction is not a 0x02-prefixed EIP-1559 transaction",
        ));
    }
    let signed_data = helper_string(&signed, "data")?.to_ascii_lowercase();
    if signed_data != bytecode {
        return Err(deploy_error(
            "signed transaction data does not match contract.bytecode.hex",
        ));
    }

    let returned_hash_value = rpc.call("eth_sendRawTransaction", json!([raw_transaction]))?;
    let returned_hash = returned_hash_value
        .as_str()
        .ok_or_else(|| {
            deploy_error("eth_sendRawTransaction did not return a transaction hash string")
        })?
        .to_ascii_lowercase();
    if returned_hash != transaction_hash {
        return Err(deploy_error(format!(
            "RPC returned transaction hash {returned_hash}, expected {transaction_hash} from the signed transaction"
        )));
    }

    let timeout_secs = options
        .receipt_timeout_secs
        .unwrap_or(EVM_DEPLOY_DEFAULT_TIMEOUT_SECS);
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let receipt_value = loop {
        let value = rpc.call("eth_getTransactionReceipt", json!([transaction_hash]))?;
        if !value.is_null() {
            break value;
        }
        if Instant::now() >= deadline {
            return Err(deploy_error(format!(
                "timed out after {timeout_secs}s waiting for a transaction receipt for {transaction_hash}; the transaction was broadcast but no receipt was written"
            )));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        std::thread::sleep(remaining.min(Duration::from_millis(EVM_DEPLOY_RECEIPT_POLL_MS)));
    };
    let receipt_obj = receipt_value
        .as_object()
        .ok_or_else(|| deploy_error("eth_getTransactionReceipt did not return an object"))?;
    let receipt_tx_hash = require_hex(
        receipt_field(receipt_obj, "transactionHash")?
            .as_str()
            .ok_or_else(|| {
                deploy_error("transaction receipt transactionHash must be a hex string")
            })?,
        32,
        "receipt transactionHash",
    )?;
    if receipt_tx_hash != transaction_hash {
        return Err(deploy_error(format!(
            "receipt transaction hash {receipt_tx_hash} does not match the broadcast transaction {transaction_hash}"
        )));
    }
    let status = parse_quantity_u64(receipt_field(receipt_obj, "status")?, "receipt status")?;
    if status != 1 {
        return Err(deploy_error(format!(
            "deployment transaction {transaction_hash} was reverted (receipt status {status}); no receipt was written"
        )));
    }
    let receipt_contract_address = require_hex(
        receipt_field(receipt_obj, "contractAddress")?
            .as_str()
            .ok_or_else(|| {
                deploy_error("transaction receipt contractAddress must be a hex string")
            })?,
        20,
        "receipt contractAddress",
    )?;
    if receipt_contract_address != contract_address {
        return Err(deploy_error(format!(
            "receipt contractAddress {receipt_contract_address} does not match expected address {contract_address} for deployer {deployer} nonce {nonce}"
        )));
    }
    let receipt_from = receipt_field(receipt_obj, "from")?
        .as_str()
        .ok_or_else(|| deploy_error("transaction receipt from must be a hex string"))?;
    let receipt_from = require_hex(receipt_from, 20, "receipt from")?;
    if receipt_from != deployer {
        return Err(deploy_error(format!(
            "receipt from {receipt_from} does not match deployer {deployer}"
        )));
    }
    if let Some(to) = receipt_obj.get("to") {
        if !to.is_null() {
            return Err(deploy_error(
                "transaction receipt has a non-null `to`; expected a contract-creation receipt",
            ));
        }
    }
    let block_number = parse_quantity_u64(
        receipt_field(receipt_obj, "blockNumber")?,
        "receipt blockNumber",
    )?;
    let block_hash = require_hex(
        receipt_field(receipt_obj, "blockHash")?
            .as_str()
            .ok_or_else(|| deploy_error("transaction receipt blockHash must be a hex string"))?,
        32,
        "receipt blockHash",
    )?;
    let gas_used = parse_quantity_u64(receipt_field(receipt_obj, "gasUsed")?, "receipt gasUsed")?;
    let effective_gas_price_wei = match receipt_obj.get("effectiveGasPrice") {
        Some(value) if !value.is_null() => {
            Some(parse_quantity_u128(value, "receipt effectiveGasPrice")?.to_string())
        }
        _ => None,
    };

    let finality = wait_for_finality(
        &mut rpc,
        block_number,
        &block_hash,
        required_confirmations,
        options.finalized,
        finality_timeout_secs,
        &transaction_hash,
    )?;

    let code_value = rpc.call("eth_getCode", json!([contract_address, "latest"]))?;
    let code_raw = code_value
        .as_str()
        .ok_or_else(|| deploy_error("eth_getCode did not return 0x-prefixed code hex"))?;
    let code_lower = code_raw.to_ascii_lowercase();
    let code_bytes = decode_hex(&code_lower, "on-chain runtime code")?;
    let deployed_runtime_sha256 = hash_bytes_prefixed(code_lower.as_bytes());
    if code_lower != runtime_hex {
        return Err(deploy_error(format!(
            "on-chain runtime code does not match contract.runtime.hex (expected {} bytes/sha256 {}, got {} bytes/sha256 {})",
            manifest.runtime_bytecode_bytes,
            manifest.runtime_bytecode_sha256,
            code_bytes.len(),
            deployed_runtime_sha256
        )));
    }

    let build_manifest_sha256 = super::build::evm_build_manifest_sha256(&manifest)?;
    let receipt = EvmDeploymentReceipt {
        schema: EVM_DEPLOY_RECEIPT_SCHEMA.to_string(),
        backend_schema: manifest.backend_schema.clone(),
        build_schema: manifest.schema.clone(),
        contract: manifest.contract.clone(),
        contract_name: manifest.contract_name.clone(),
        handlers: manifest.handlers.clone(),
        compiler_version: manifest.compiler.version.clone(),
        chain_id,
        transaction_type: "eip-1559".to_string(),
        deployer: deployer.clone(),
        nonce,
        contract_address,
        transaction_hash: transaction_hash.clone(),
        block_number,
        block_hash,
        confirmations: finality.confirmations,
        required_confirmations,
        finalized: finality.finalized,
        finalized_block_number: finality.finalized_block_number,
        finalized_block_hash: finality.finalized_block_hash,
        gas_used,
        gas_limit,
        effective_gas_price_wei,
        max_fee_per_gas_wei: max_fee_per_gas.to_string(),
        max_priority_fee_per_gas_wei: max_priority_fee_per_gas.to_string(),
        value_wei: "0".to_string(),
        confirmed: true,
        on_chain_code_verified: true,
        source_sha256: manifest.source_sha256.clone(),
        bytecode_sha256: manifest.bytecode_sha256.clone(),
        bytecode_bytes: manifest.bytecode_bytes,
        runtime_bytecode_sha256: manifest.runtime_bytecode_sha256.clone(),
        runtime_bytecode_bytes: manifest.runtime_bytecode_bytes,
        deployed_runtime_bytes: code_bytes.len(),
        deployed_runtime_sha256,
        runtime_matches_build: true,
        build_manifest_sha256,
        notes: EVM_DEPLOY_NOTES
            .iter()
            .map(|note| note.to_string())
            .collect(),
    };
    let mut json = serde_json::to_string_pretty(&receipt).map_err(|error| {
        deploy_error(format!(
            "transaction {transaction_hash} was broadcast and verified, but the receipt could not be serialized: {error}; no receipt was written"
        ))
    })?;
    json.push('\n');
    std::fs::write(&receipt_path, json).map_err(|error| {
        deploy_error(format!(
            "transaction {transaction_hash} was broadcast and verified, but writing receipt {} failed: {error}; no receipt was written",
            receipt_path.display()
        ))
    })?;
    Ok(EvmDeploymentReport {
        schema: EVM_DEPLOY_REPORT_SCHEMA.to_string(),
        receipt_path: receipt_path.display().to_string(),
        receipt,
    })
}
