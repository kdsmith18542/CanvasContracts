//! Independent verification of `canvas.evm-deployment-receipt.v1` receipts.
//!
//! Offline verification binds a receipt back to a freshly verified build
//! (pinned-solc recompilation + canonical build-manifest SHA-256), checks
//! receipt invariants and derives the contract address from deployer+nonce.
//! Supplying an explicit JSON-RPC endpoint additionally re-queries the
//! transaction receipt, code at the receipt block, the canonical receipt block
//! and recorded/requested confirmation and finality requirements.

use super::build::{
    evm_build_manifest_sha256, read_evm_build_manifest, verify_evm_build_with_trust,
    EvmSolcCompiler, EVM_BUILD_MANIFEST_FILE, EVM_NODE_ENV,
};
use super::deploy::{
    default_evm_tx_script, EvmDeploymentReceipt, EVM_DEPLOY_DEFAULT_CONFIRMATIONS,
    EVM_DEPLOY_DEFAULT_TIMEOUT_SECS, EVM_DEPLOY_MAX_CHAIN_ID, EVM_DEPLOY_RECEIPT_POLL_MS,
    EVM_DEPLOY_RECEIPT_SCHEMA, EVM_DEPLOY_TX_SCRIPT_ENV,
};
use crate::artifact::hash::{canonicalize_json_value, hash_bytes_prefixed, hash_value_prefixed};
use crate::artifact::manifest::SignatureEntry;
use crate::artifact::signing::{
    decode_signing_key, make_signature_entry, verify_signature_entries, PqSigningKey,
    SignatureCheck, SignatureStatus, TrustedSigners,
};
use crate::error::{CanvasError, CanvasResult};
use crate::tls::ensure_crypto_provider;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Schema identifier for `evm verify-receipt --json` reports.
pub const EVM_RECEIPT_VERIFY_SCHEMA: &str = "canvas.evm-receipt-verify.v1";
/// Schema identifier for the detached deployment-receipt signature sidecar.
pub const EVM_RECEIPT_SIG_SCHEMA: &str = "canvas.evm-receipt.sig.v1";
/// Detached hybrid signature sidecar written next to a deployment receipt.
pub const EVM_RECEIPT_SIG_FILE: &str = "canvas.evm-deployment-receipt.sig.json";
/// Domain separation for deployment-receipt signatures; distinct from build,
/// manifest, safety-report and release signatures.
const EVM_RECEIPT_SIG_DOMAIN: &[u8] = b"canvas.evm.receipt.sig.v1\n";
/// FIPS 204 context string for ML-DSA-65 deployment-receipt signatures.
const EVM_RECEIPT_SIG_PQ_CONTEXT: &[u8] = b"canvas-evm-receipt-v1";

/// Deterministic notes explaining what receipt verification does and does not
/// establish.
pub const EVM_RECEIPT_VERIFY_NOTES: &[&str] = &[
    "Offline checks re-verify the build (pinned-solc recompilation and canonical build-manifest SHA-256), validate receipt invariants and derive the contract address from deployer+nonce; the transaction hash cannot be recomputed offline because the signed raw transaction is intentionally not persisted.",
    "When an explicit JSON-RPC URL is supplied, the receipt is compared with eth_getTransactionReceipt, eth_getCode at the receipt block, the canonical block at receipt height and any recorded or requested confirmation/finalized-block requirements.",
    "Receipts are unsigned by default: evm sign-receipt writes a detached hybrid Ed25519+ML-DSA-65 sidecar, and --trusted-signers requires a valid hybrid signature from a listed signer. Verification trusts the configured build inputs, toolchain, JSON-RPC endpoint and trust policy; a signature attests the signer's binding of the receipt, not build correctness or RPC honesty, and checks are point-in-time with no ongoing reorg monitoring.",
];

fn verify_error(message: impl Into<String>) -> CanvasError {
    CanvasError::Validation(format!(
        "EVM receipt verification failed: {}",
        message.into()
    ))
}

fn receipt_sign_error(message: impl Into<String>) -> CanvasError {
    CanvasError::Validation(format!(
        "EVM deployment receipt signing failed: {}",
        message.into()
    ))
}

fn receipt_signature_error(message: impl Into<String>) -> CanvasError {
    CanvasError::Validation(format!(
        "EVM deployment receipt signature verification failed: {}",
        message.into()
    ))
}

/// Options for [`verify_evm_deployment_receipt`] / `evm verify-receipt`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EvmReceiptVerifyOptions {
    /// Build manifest path. When omitted, `canvas.evm-build.json` next to the
    /// receipt is used.
    pub manifest: Option<String>,
    /// Explicit JSON-RPC endpoint for online re-verification. When absent, only
    /// offline build/invariant/address checks run (no env fallback).
    pub rpc_url: Option<String>,
    /// Optional expected chain id; must match the receipt (and RPC if online).
    pub chain_id: Option<u64>,
    /// Additional confirmations required online (the receipt's recorded
    /// observed and required confirmations are always enforced).
    pub confirmations: Option<u64>,
    /// Require a finalized block at/above the receipt online (recorded
    /// finality is always enforced when present on the receipt).
    pub finalized: bool,
    /// Timeout for online confirmation/finality waiting (`None` = 120 s).
    pub finality_timeout_secs: Option<u64>,
    /// Node solc helper override for build verification.
    pub solc_script: Option<String>,
    /// Node transaction helper override used for contract-address derivation.
    pub tx_script: Option<String>,
    /// Trusted signers policy; when given, the receipt must carry a valid
    /// hybrid Ed25519 + ML-DSA-65 signature from a listed signer.
    pub trusted_signers: Option<TrustedSigners>,
}

/// Live JSON-RPC observations that matched the receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvmReceiptRpcCheck {
    pub chain_id: u64,
    pub transaction_hash: String,
    pub transaction_status: u64,
    pub block_number: u64,
    pub block_hash: String,
    pub from: String,
    pub contract_address: String,
    pub gas_used: u64,
    pub effective_gas_price_wei: Option<String>,
    pub code_block_tag: String,
    pub code_bytes: usize,
    pub code_sha256: String,
    pub canonical_block_number: u64,
    pub canonical_block_hash: String,
    pub confirmations: u64,
    pub required_confirmations: u64,
    pub finality_verified: bool,
    pub finalized_block_number: Option<u64>,
    pub finalized_block_hash: Option<String>,
    pub checks: Vec<String>,
}

/// Detached hybrid signature sidecar for a deployment receipt
/// (`canvas.evm-deployment-receipt.sig.json`, schema `canvas.evm-receipt.sig.v1`).
///
/// The signed payload is the canonical deployment receipt under a dedicated
/// `canvas.evm.receipt.sig.v1` domain. Bound fields make a sidecar copied from a
/// different deployment fail with a clear error; they are not trusted on their
/// own because the signature and the canonical receipt hash are always checked.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvmDeploymentReceiptSignatureFile {
    pub schema: String,
    pub receipt_sha256: String,
    pub chain_id: u64,
    pub contract_name: String,
    pub contract_address: String,
    pub transaction_hash: String,
    pub block_hash: String,
    pub build_manifest_sha256: String,
    pub signatures: Vec<SignatureEntry>,
}

/// Result of `evm verify-receipt`. Failures return `Err` rather than a report
/// with `verified: false`, matching the other EVM verification commands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvmReceiptVerifyReport {
    pub schema: String,
    pub verified: bool,
    /// `"offline"` or `"json-rpc"`.
    pub mode: String,
    pub receipt_path: String,
    pub manifest_path: String,
    pub checks: Vec<String>,
    pub receipt: EvmDeploymentReceipt,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rpc: Option<EvmReceiptRpcCheck>,
    /// Present when the receipt has a signature sidecar or a trust policy was
    /// supplied; omitted for an unsigned receipt verified without trust.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<SignatureCheck>,
    pub notes: Vec<String>,
}

fn decode_hex(value: &str, label: &str) -> CanvasResult<Vec<u8>> {
    let body = value
        .strip_prefix("0x")
        .ok_or_else(|| verify_error(format!("{label} must be 0x-prefixed hex")))?;
    if body.len() % 2 != 0 || !body.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(verify_error(format!(
            "{label} must be even-length 0x-prefixed hex"
        )));
    }
    hex::decode(body).map_err(|error| verify_error(format!("{label} is not valid hex: {error}")))
}

fn require_hex(value: &str, bytes: usize, label: &str) -> CanvasResult<String> {
    let decoded = decode_hex(value, label)?;
    if decoded.len() != bytes {
        return Err(verify_error(format!(
            "{label} must be a {bytes}-byte 0x-prefixed hex value"
        )));
    }
    Ok(value.to_ascii_lowercase())
}

fn parse_decimal_u128(value: &str, label: &str) -> CanvasResult<u128> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(verify_error(format!(
            "{label} must be a decimal unsigned integer"
        )));
    }
    value
        .parse::<u128>()
        .map_err(|_| verify_error(format!("{label} overflows u128")))
}

fn parse_quantity_u64(value: &Value, label: &str) -> CanvasResult<u64> {
    let text = value
        .as_str()
        .ok_or_else(|| verify_error(format!("{label} must be a 0x-prefixed hex quantity")))?;
    let digits = text
        .strip_prefix("0x")
        .ok_or_else(|| verify_error(format!("{label} must be a 0x-prefixed hex quantity")))?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(verify_error(format!(
            "{label} must be a 0x-prefixed hex quantity"
        )));
    }
    u64::from_str_radix(digits, 16).map_err(|_| verify_error(format!("{label} overflows u64")))
}

fn parse_quantity_u128(value: &Value, label: &str) -> CanvasResult<u128> {
    let text = value
        .as_str()
        .ok_or_else(|| verify_error(format!("{label} must be a 0x-prefixed hex quantity")))?;
    let digits = text
        .strip_prefix("0x")
        .ok_or_else(|| verify_error(format!("{label} must be a 0x-prefixed hex quantity")))?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(verify_error(format!(
            "{label} must be a 0x-prefixed hex quantity"
        )));
    }
    u128::from_str_radix(digits, 16).map_err(|_| verify_error(format!("{label} overflows u128")))
}

fn parse_rpc_block(value: &Value, label: &str) -> CanvasResult<(u64, String)> {
    let object = value
        .as_object()
        .ok_or_else(|| verify_error(format!("{label} block response is not an object")))?;
    let number_value = object
        .get("number")
        .ok_or_else(|| verify_error(format!("{label} block is missing `number`")))?;
    let number = parse_quantity_u64(number_value, &format!("{label} block number"))?;
    let hash_value = object
        .get("hash")
        .and_then(Value::as_str)
        .ok_or_else(|| verify_error(format!("{label} block is missing hex `hash`")))?;
    let hash = require_hex(hash_value, 32, &format!("{label} block hash"))?;
    Ok((number, hash))
}

fn rpc_field<'a>(object: &'a Map<String, Value>, field: &str) -> CanvasResult<&'a Value> {
    object
        .get(field)
        .ok_or_else(|| verify_error(format!("RPC transaction receipt is missing `{field}`")))
}

fn helper_string<'a>(value: &'a Value, field: &str) -> CanvasResult<&'a str> {
    value
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| verify_error(format!("transaction helper output is missing `{field}`")))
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
        return Err(verify_error(format!(
            "transaction helper script not found: {} (pass --tx-script or set {EVM_DEPLOY_TX_SCRIPT_ENV})",
            path.display()
        )));
    }
    Ok(path)
}

fn run_tx_helper(script: &Path, node: &str, request: &Value) -> CanvasResult<Value> {
    let mut child = Command::new(node)
        .arg(script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            verify_error(format!(
                "could not launch Node executable `{node}` for {}: {error}",
                script.display()
            ))
        })?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(request.to_string().as_bytes())
            .map_err(|error| {
                verify_error(format!(
                    "could not send transaction helper request: {error}"
                ))
            })?;
    }
    let output = child
        .wait_with_output()
        .map_err(|error| verify_error(format!("transaction helper process failed: {error}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(verify_error(format!(
            "transaction helper failed: {}",
            stderr.trim()
        )));
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|error| verify_error(format!("transaction helper returned invalid JSON: {error}")))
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
            .map_err(|error| verify_error(format!("could not create RPC HTTP client: {error}")))?;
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
                verify_error(format!("RPC `{method}` request failed: {reason}"))
            })?;
        let status = response.status();
        let text = response.text().map_err(|error| {
            verify_error(format!(
                "RPC `{method}` response could not be read: {error}"
            ))
        })?;
        if !status.is_success() {
            let excerpt: String = text.chars().take(300).collect();
            return Err(verify_error(format!(
                "RPC `{method}` returned HTTP {status}: {excerpt}"
            )));
        }
        let value: Value = serde_json::from_str(&text).map_err(|error| {
            verify_error(format!("RPC `{method}` returned invalid JSON: {error}"))
        })?;
        if let Some(error) = value.get("error") {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown JSON-RPC error");
            return Err(verify_error(format!("RPC `{method}` error: {message}")));
        }
        value
            .get("result")
            .cloned()
            .ok_or_else(|| verify_error(format!("RPC `{method}` response is missing `result`")))
    }
}

fn ensure_equal<T: PartialEq + std::fmt::Debug>(
    actual: &T,
    expected: &T,
    label: &str,
) -> CanvasResult<()> {
    if actual != expected {
        return Err(verify_error(format!(
            "{label} mismatch: receipt has {actual:?}, verified build has {expected:?}"
        )));
    }
    Ok(())
}

struct FinalityObservation {
    confirmations: u64,
    required_confirmations: u64,
    finality_verified: bool,
    finalized_block_number: Option<u64>,
    finalized_block_hash: Option<String>,
    checks: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
fn verify_rpc_finality(
    rpc: &mut JsonRpcClient,
    receipt: &EvmDeploymentReceipt,
    block_hash: &str,
    required_confirmations: u64,
    require_finality: bool,
    recorded_finalized: Option<&(u64, String)>,
    timeout_secs: u64,
) -> CanvasResult<FinalityObservation> {
    let target_finalized_number = recorded_finalized
        .map(|(number, _)| *number)
        .unwrap_or(receipt.block_number);
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        let head = parse_quantity_u64(&rpc.call("eth_blockNumber", json!([]))?, "eth_blockNumber")?;
        let observed_confirmations = if head >= receipt.block_number {
            (head - receipt.block_number).saturating_add(1)
        } else {
            0
        };
        let confirmations_ready = observed_confirmations >= required_confirmations;

        let mut finalized_observed: Option<(u64, String)> = None;
        let mut finality_ready = !require_finality;
        if require_finality {
            let finalized_value = rpc.call("eth_getBlockByNumber", json!(["finalized", false]))?;
            if finalized_value.is_null() {
                return Err(verify_error(
                    "RPC returned no finalized block for eth_getBlockByNumber(\"finalized\"); the endpoint may not support finality",
                ));
            }
            let (number, hash) = parse_rpc_block(&finalized_value, "RPC finalized")?;
            finality_ready = number >= target_finalized_number;
            finalized_observed = Some((number, hash));
        }

        if confirmations_ready && finality_ready {
            let receipt_block_tag = format!("0x{:x}", receipt.block_number);
            let canonical_value =
                rpc.call("eth_getBlockByNumber", json!([receipt_block_tag, false]))?;
            if canonical_value.is_null() {
                return Err(verify_error(format!(
                    "canonical block {} is unavailable at receipt height; receipt block {block_hash} cannot be confirmed",
                    receipt.block_number
                )));
            }
            let (canonical_number, canonical_hash) =
                parse_rpc_block(&canonical_value, "RPC canonical")?;
            if canonical_number != receipt.block_number || canonical_hash != block_hash {
                return Err(verify_error(format!(
                    "receipt block {} ({block_hash}) is no longer canonical: block {canonical_number} hash is {canonical_hash}",
                    receipt.block_number
                )));
            }
            if let Some((recorded_number, recorded_hash)) = recorded_finalized {
                let recorded_tag = format!("0x{recorded_number:x}");
                let recorded_value =
                    rpc.call("eth_getBlockByNumber", json!([recorded_tag, false]))?;
                if recorded_value.is_null() {
                    return Err(verify_error(format!(
                        "recorded finalized block {recorded_number} is unavailable; its canonical hash cannot be confirmed"
                    )));
                }
                let (number, hash) = parse_rpc_block(&recorded_value, "RPC recorded finalized")?;
                if number != *recorded_number || hash != *recorded_hash {
                    return Err(verify_error(format!(
                        "recorded finalized block {recorded_number} ({recorded_hash}) is no longer canonical: block {number} hash is {hash}"
                    )));
                }
            }
            let mut checks = Vec::new();
            checks.push(
                "canonical block at receipt height matches the receipt block hash".to_string(),
            );
            if recorded_finalized.is_some() {
                checks.push(
                    "recorded finalized block hash is still canonical at its height".to_string(),
                );
            }
            if require_finality {
                let number = finalized_observed
                    .as_ref()
                    .map(|(number, _)| *number)
                    .unwrap_or(target_finalized_number);
                checks.push(format!(
                    "RPC finalized block {number} covers required finalized height {target_finalized_number}"
                ));
            }
            checks.push(format!(
                "observed {observed_confirmations} confirmations meet required {required_confirmations}"
            ));
            return Ok(FinalityObservation {
                confirmations: observed_confirmations,
                required_confirmations,
                finality_verified: require_finality,
                finalized_block_number: finalized_observed.as_ref().map(|(number, _)| *number),
                finalized_block_hash: finalized_observed.map(|(_, hash)| hash),
                checks,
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
                        "latest finalized block {number} is below required finalized height {target_finalized_number}"
                    ),
                    None => "finalized block did not reach the required height".to_string(),
                }
            };
            return Err(verify_error(format!(
                "timed out after {timeout_secs}s waiting for RPC confirmation/finality checks ({reason})"
            )));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        std::thread::sleep(remaining.min(Duration::from_millis(EVM_DEPLOY_RECEIPT_POLL_MS)));
    }
}

/// Verify a persisted deployment receipt offline against its build and
/// invariants, and optionally against live JSON-RPC state when `rpc_url` is
/// supplied. Any failed check returns an error; a successful report always has
/// `verified: true`.
pub fn verify_evm_deployment_receipt(
    receipt_path: &Path,
    options: &EvmReceiptVerifyOptions,
) -> CanvasResult<EvmReceiptVerifyReport> {
    if options.confirmations == Some(0) {
        return Err(verify_error("confirmations must be at least 1"));
    }
    if let Some(expected) = options.chain_id {
        if expected == 0 || expected > EVM_DEPLOY_MAX_CHAIN_ID {
            return Err(verify_error(format!(
                "chain id {expected} is outside the supported range (1..={EVM_DEPLOY_MAX_CHAIN_ID})"
            )));
        }
    }

    let receipt_text = std::fs::read_to_string(receipt_path).map_err(|error| {
        verify_error(format!(
            "could not read receipt {}: {error}",
            receipt_path.display()
        ))
    })?;
    let receipt: EvmDeploymentReceipt = serde_json::from_str(&receipt_text).map_err(|error| {
        verify_error(format!(
            "could not parse receipt {} as {EVM_DEPLOY_RECEIPT_SCHEMA} JSON: {error}",
            receipt_path.display()
        ))
    })?;
    if receipt.schema != EVM_DEPLOY_RECEIPT_SCHEMA {
        return Err(verify_error(format!(
            "receipt schema is {:?}, expected {EVM_DEPLOY_RECEIPT_SCHEMA:?}",
            receipt.schema
        )));
    }
    if receipt.transaction_type != "eip-1559" {
        return Err(verify_error(format!(
            "receipt transaction_type is {:?}, expected \"eip-1559\"",
            receipt.transaction_type
        )));
    }
    if receipt.value_wei != "0" {
        return Err(verify_error(format!(
            "receipt value_wei is {:?}, expected \"0\" for contract creation",
            receipt.value_wei
        )));
    }
    if !receipt.confirmed || !receipt.on_chain_code_verified || !receipt.runtime_matches_build {
        return Err(verify_error(
            "receipt confirmed, on_chain_code_verified and runtime_matches_build flags must all be true",
        ));
    }
    if receipt.chain_id == 0 || receipt.chain_id > EVM_DEPLOY_MAX_CHAIN_ID {
        return Err(verify_error(format!(
            "receipt chain id {} is outside the supported range (1..={EVM_DEPLOY_MAX_CHAIN_ID})",
            receipt.chain_id
        )));
    }
    if let Some(expected) = options.chain_id {
        if expected != receipt.chain_id {
            return Err(verify_error(format!(
                "chain id mismatch: --chain-id {expected}, but receipt records {}",
                receipt.chain_id
            )));
        }
    }
    let deployer = require_hex(&receipt.deployer, 20, "receipt deployer")?;
    let contract_address = require_hex(&receipt.contract_address, 20, "receipt contract_address")?;
    let transaction_hash = require_hex(&receipt.transaction_hash, 32, "receipt transaction_hash")?;
    let block_hash = require_hex(&receipt.block_hash, 32, "receipt block_hash")?;
    if receipt.gas_limit == 0 {
        return Err(verify_error("receipt gas_limit must be greater than zero"));
    }
    if receipt.gas_used > receipt.gas_limit {
        return Err(verify_error(format!(
            "receipt gas_used {} exceeds gas_limit {}",
            receipt.gas_used, receipt.gas_limit
        )));
    }
    if receipt.required_confirmations < EVM_DEPLOY_DEFAULT_CONFIRMATIONS {
        return Err(verify_error(
            "receipt required_confirmations must be at least 1",
        ));
    }
    if receipt.confirmations < receipt.required_confirmations {
        return Err(verify_error(format!(
            "receipt confirmations {} is below required_confirmations {}",
            receipt.confirmations, receipt.required_confirmations
        )));
    }
    let max_fee = parse_decimal_u128(&receipt.max_fee_per_gas_wei, "receipt max_fee_per_gas_wei")?;
    let priority = parse_decimal_u128(
        &receipt.max_priority_fee_per_gas_wei,
        "receipt max_priority_fee_per_gas_wei",
    )?;
    if priority > max_fee {
        return Err(verify_error(format!(
            "receipt max_priority_fee_per_gas_wei {priority} exceeds max_fee_per_gas_wei {max_fee}"
        )));
    }
    let effective_gas_price = match receipt.effective_gas_price_wei.as_deref() {
        Some(value) => {
            let parsed = parse_decimal_u128(value, "receipt effective_gas_price_wei")?;
            if parsed > max_fee {
                return Err(verify_error(format!(
                    "receipt effective_gas_price_wei {parsed} exceeds max_fee_per_gas_wei {max_fee}"
                )));
            }
            Some(parsed)
        }
        None => None,
    };
    let recorded_finalized = match (
        receipt.finalized,
        receipt.finalized_block_number,
        receipt.finalized_block_hash.as_deref(),
    ) {
        (false, None, None) => None,
        (false, _, _) => {
            return Err(verify_error(
                "receipt finalized is false but finalized block fields are present",
            ))
        }
        (true, Some(number), Some(hash)) => {
            if number < receipt.block_number {
                return Err(verify_error(format!(
                    "receipt finalized block {number} is below receipt block {}",
                    receipt.block_number
                )));
            }
            let normalized = require_hex(hash, 32, "receipt finalized_block_hash")?;
            Some((number, normalized))
        }
        (true, _, _) => return Err(verify_error(
            "receipt finalized is true but finalized_block_number/finalized_block_hash are missing",
        )),
    };

    // A present sidecar is always validated; a trust policy additionally
    // requires a valid hybrid signature from a listed signer.
    let signature = if receipt_sidecar_dir(receipt_path)
        .join(EVM_RECEIPT_SIG_FILE)
        .exists()
        || options.trusted_signers.is_some()
    {
        Some(verify_evm_deployment_receipt_signatures(
            &receipt,
            receipt_path,
            options.trusted_signers.as_ref(),
        )?)
    } else {
        None
    };

    // Derive the contract-creation address independently from deployer + nonce.
    let tx_script = resolve_tx_script(options.tx_script.as_deref())?;
    let node = resolve_node();
    let address_output = run_tx_helper(
        &tx_script,
        &node,
        &json!({
            "action": "contract-address",
            "sender": deployer,
            "nonce": receipt.nonce.to_string(),
        }),
    )
    .map_err(|error| verify_error(format!("could not derive contract address: {error}")))?;
    let derived = require_hex(
        helper_string(&address_output, "contractAddress")?,
        20,
        "transaction helper contractAddress",
    )?;
    if derived != contract_address {
        return Err(verify_error(format!(
            "receipt contract address {contract_address} does not match the sender+nonce derived address {derived} for deployer {deployer} nonce {}",
            receipt.nonce
        )));
    }

    // Resolve and re-verify the build bound to the receipt.
    let manifest_arg = options
        .manifest
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let manifest_path = match manifest_arg {
        Some(path) => PathBuf::from(path),
        None => receipt_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .join(EVM_BUILD_MANIFEST_FILE),
    };
    if !manifest_path.is_file() {
        return Err(verify_error(format!(
            "build manifest not found at {}; pass --manifest <FILE>",
            manifest_path.display()
        )));
    }
    let compiler = EvmSolcCompiler::resolve(options.solc_script.as_deref()).map_err(|error| {
        verify_error(format!("could not resolve pinned solc compiler: {error}"))
    })?;
    let build_report = verify_evm_build_with_trust(&manifest_path, &compiler, None)
        .map_err(|error| verify_error(format!("build verification failed: {error}")))?;
    if !build_report.verified {
        return Err(verify_error(
            "build verification did not report verified; refusing receipt",
        ));
    }
    let manifest = read_evm_build_manifest(&manifest_path).map_err(|error| {
        verify_error(format!("could not read verified build manifest: {error}"))
    })?;
    let manifest_sha256 = evm_build_manifest_sha256(&manifest).map_err(|error| {
        verify_error(format!("could not hash verified build manifest: {error}"))
    })?;
    ensure_equal(
        &receipt.build_manifest_sha256,
        &manifest_sha256,
        "build_manifest_sha256",
    )?;
    ensure_equal(
        &receipt.backend_schema,
        &manifest.backend_schema,
        "backend_schema",
    )?;
    ensure_equal(&receipt.build_schema, &manifest.schema, "build_schema")?;
    ensure_equal(&receipt.contract, &manifest.contract, "contract")?;
    ensure_equal(
        &receipt.contract_name,
        &manifest.contract_name,
        "contract_name",
    )?;
    ensure_equal(&receipt.handlers, &manifest.handlers, "handlers")?;
    ensure_equal(
        &receipt.compiler_version,
        &manifest.compiler.version,
        "compiler_version",
    )?;
    ensure_equal(
        &receipt.source_sha256,
        &manifest.source_sha256,
        "source_sha256",
    )?;
    ensure_equal(
        &receipt.bytecode_sha256,
        &manifest.bytecode_sha256,
        "bytecode_sha256",
    )?;
    ensure_equal(
        &receipt.bytecode_bytes,
        &manifest.bytecode_bytes,
        "bytecode_bytes",
    )?;
    ensure_equal(
        &receipt.runtime_bytecode_sha256,
        &manifest.runtime_bytecode_sha256,
        "runtime_bytecode_sha256",
    )?;
    ensure_equal(
        &receipt.runtime_bytecode_bytes,
        &manifest.runtime_bytecode_bytes,
        "runtime_bytecode_bytes",
    )?;
    ensure_equal(
        &receipt.deployed_runtime_bytes,
        &manifest.runtime_bytecode_bytes,
        "deployed_runtime_bytes",
    )?;
    ensure_equal(
        &receipt.deployed_runtime_sha256,
        &manifest.runtime_bytecode_sha256,
        "deployed_runtime_sha256",
    )?;

    let mut checks = vec![
        "receipt schema, hex encodings and gas/fee/confirmation/finality invariants".to_string(),
        "contract address equals the sender+nonce deployment address derived from the deployer"
            .to_string(),
        format!(
            "build verified with pinned-solc recompilation ({} checks) and canonical build-manifest sha256",
            build_report.checks.len()
        ),
        "receipt build metadata, hashes/lengths, runtime parity and build-manifest sha256 match the verified build"
            .to_string(),
    ];

    let mut rpc_report: Option<EvmReceiptRpcCheck> = None;
    if let Some(raw_rpc_url) = options
        .rpc_url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        if !(raw_rpc_url.starts_with("http://") || raw_rpc_url.starts_with("https://")) {
            return Err(verify_error("RPC URL must start with http:// or https://"));
        }
        if raw_rpc_url.chars().any(char::is_whitespace) {
            return Err(verify_error("RPC URL must not contain whitespace"));
        }
        let mut rpc = JsonRpcClient::new(raw_rpc_url)?;
        let rpc_chain_id = parse_quantity_u64(&rpc.call("eth_chainId", json!([]))?, "eth_chainId")?;
        if rpc_chain_id != receipt.chain_id {
            return Err(verify_error(format!(
                "RPC chain id {rpc_chain_id} does not match receipt chain id {}",
                receipt.chain_id
            )));
        }
        let mut rpc_checks = vec!["RPC eth_chainId matches receipt chain id".to_string()];

        let tx_value = rpc.call("eth_getTransactionReceipt", json!([transaction_hash]))?;
        if tx_value.is_null() {
            return Err(verify_error(format!(
                "RPC returned no transaction receipt for {transaction_hash}; it may be pending, dropped or reorged"
            )));
        }
        let tx_object = tx_value.as_object().ok_or_else(|| {
            verify_error("RPC eth_getTransactionReceipt did not return an object")
        })?;
        let rpc_tx_hash = require_hex(
            rpc_field(tx_object, "transactionHash")?
                .as_str()
                .ok_or_else(|| verify_error("RPC receipt transactionHash must be a hex string"))?,
            32,
            "RPC receipt transactionHash",
        )?;
        if rpc_tx_hash != transaction_hash {
            return Err(verify_error(format!(
                "RPC receipt transactionHash {rpc_tx_hash} does not match receipt transaction_hash {transaction_hash}"
            )));
        }
        let rpc_status = parse_quantity_u64(rpc_field(tx_object, "status")?, "RPC receipt status")?;
        if rpc_status != 1 {
            return Err(verify_error(format!(
                "RPC receipt status is {rpc_status}, expected 1 (success)"
            )));
        }
        let rpc_block_number = parse_quantity_u64(
            rpc_field(tx_object, "blockNumber")?,
            "RPC receipt blockNumber",
        )?;
        if rpc_block_number != receipt.block_number {
            return Err(verify_error(format!(
                "RPC receipt blockNumber {rpc_block_number} does not match receipt block_number {}",
                receipt.block_number
            )));
        }
        let rpc_block_hash = require_hex(
            rpc_field(tx_object, "blockHash")?
                .as_str()
                .ok_or_else(|| verify_error("RPC receipt blockHash must be a hex string"))?,
            32,
            "RPC receipt blockHash",
        )?;
        if rpc_block_hash != block_hash {
            return Err(verify_error(format!(
                "RPC receipt blockHash {rpc_block_hash} does not match receipt block_hash {block_hash}"
            )));
        }
        let rpc_from = require_hex(
            rpc_field(tx_object, "from")?
                .as_str()
                .ok_or_else(|| verify_error("RPC receipt from must be a hex string"))?,
            20,
            "RPC receipt from",
        )?;
        if rpc_from != deployer {
            return Err(verify_error(format!(
                "RPC receipt from {rpc_from} does not match receipt deployer {deployer}"
            )));
        }
        if let Some(to) = tx_object.get("to") {
            if !to.is_null() {
                return Err(verify_error(
                    "RPC receipt has a non-null `to`; expected a contract-creation receipt",
                ));
            }
        }
        let rpc_contract_address = require_hex(
            rpc_field(tx_object, "contractAddress")?
                .as_str()
                .ok_or_else(|| verify_error("RPC receipt contractAddress must be a hex string"))?,
            20,
            "RPC receipt contractAddress",
        )?;
        if rpc_contract_address != contract_address {
            return Err(verify_error(format!(
                "RPC receipt contractAddress {rpc_contract_address} does not match receipt contract_address {contract_address}"
            )));
        }
        let rpc_gas_used =
            parse_quantity_u64(rpc_field(tx_object, "gasUsed")?, "RPC receipt gasUsed")?;
        if rpc_gas_used != receipt.gas_used {
            return Err(verify_error(format!(
                "RPC receipt gasUsed {rpc_gas_used} does not match receipt gas_used {}",
                receipt.gas_used
            )));
        }
        let rpc_effective_gas_price = match tx_object.get("effectiveGasPrice") {
            Some(value) if !value.is_null() => {
                Some(parse_quantity_u128(value, "RPC receipt effectiveGasPrice")?)
            }
            _ => None,
        };
        match (effective_gas_price, rpc_effective_gas_price) {
            (Some(expected), Some(actual)) if actual != expected => {
                return Err(verify_error(format!(
                    "RPC receipt effectiveGasPrice {actual} does not match receipt effective_gas_price_wei {expected}"
                )));
            }
            (Some(expected), None) => {
                return Err(verify_error(format!(
                    "RPC receipt is missing effectiveGasPrice but receipt records effective_gas_price_wei {expected}"
                )));
            }
            _ => {}
        }
        rpc_checks.push(
            "RPC transaction receipt matches hash, status, block, sender, contract address, gas and fees"
                .to_string(),
        );

        let required_confirmations = receipt
            .confirmations
            .max(receipt.required_confirmations)
            .max(
                options
                    .confirmations
                    .unwrap_or(EVM_DEPLOY_DEFAULT_CONFIRMATIONS),
            );
        let require_finality = receipt.finalized || options.finalized;
        let finality_timeout = options
            .finality_timeout_secs
            .unwrap_or(EVM_DEPLOY_DEFAULT_TIMEOUT_SECS);
        let finality = verify_rpc_finality(
            &mut rpc,
            &receipt,
            &block_hash,
            required_confirmations,
            require_finality,
            recorded_finalized.as_ref(),
            finality_timeout,
        )?;
        rpc_checks.extend(finality.checks);

        let code_tag = format!("0x{:x}", receipt.block_number);
        let code_value = rpc.call("eth_getCode", json!([contract_address, code_tag]))?;
        let code_raw = code_value
            .as_str()
            .ok_or_else(|| verify_error("RPC eth_getCode did not return 0x-prefixed hex"))?;
        let code_lower = code_raw.to_ascii_lowercase();
        let code_bytes = decode_hex(&code_lower, "RPC eth_getCode runtime code")?;
        let code_sha256 = hash_bytes_prefixed(code_lower.as_bytes());
        let runtime_path = manifest_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .join(&manifest.runtime_bytecode_file);
        let runtime_hex = std::fs::read_to_string(&runtime_path)
            .map_err(|error| {
                verify_error(format!(
                    "could not read contract.runtime.hex from the verified build: {error}"
                ))
            })?
            .trim()
            .to_ascii_lowercase();
        if code_lower != runtime_hex {
            return Err(verify_error(format!(
                "RPC eth_getCode at block {} does not match contract.runtime.hex (expected {} bytes/sha256 {}, got {} bytes/sha256 {})",
                receipt.block_number,
                manifest.runtime_bytecode_bytes,
                manifest.runtime_bytecode_sha256,
                code_bytes.len(),
                code_sha256
            )));
        }
        rpc_checks.push(format!(
            "RPC eth_getCode at receipt block {code_tag} matches contract.runtime.hex byte-for-byte"
        ));

        rpc_report = Some(EvmReceiptRpcCheck {
            chain_id: rpc_chain_id,
            transaction_hash: rpc_tx_hash,
            transaction_status: rpc_status,
            block_number: rpc_block_number,
            block_hash: rpc_block_hash,
            from: rpc_from,
            contract_address: rpc_contract_address,
            gas_used: rpc_gas_used,
            effective_gas_price_wei: rpc_effective_gas_price.map(|value| value.to_string()),
            code_block_tag: code_tag,
            code_bytes: code_bytes.len(),
            code_sha256,
            canonical_block_number: receipt.block_number,
            canonical_block_hash: block_hash,
            confirmations: finality.confirmations,
            required_confirmations: finality.required_confirmations,
            finality_verified: finality.finality_verified,
            finalized_block_number: finality.finalized_block_number,
            finalized_block_hash: finality.finalized_block_hash,
            checks: rpc_checks.clone(),
        });
        checks.extend(rpc_checks);
    }

    let mode = if rpc_report.is_some() {
        "json-rpc".to_string()
    } else {
        "offline".to_string()
    };
    Ok(EvmReceiptVerifyReport {
        schema: EVM_RECEIPT_VERIFY_SCHEMA.to_string(),
        verified: true,
        mode,
        receipt_path: receipt_path.display().to_string(),
        manifest_path: manifest_path.display().to_string(),
        checks,
        receipt,
        rpc: rpc_report,
        signature,
        notes: EVM_RECEIPT_VERIFY_NOTES
            .iter()
            .map(|note| note.to_string())
            .collect(),
    })
}

fn receipt_sidecar_dir(receipt_path: &Path) -> &Path {
    receipt_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

/// Canonical SHA-256 of a deployment receipt, independent of file formatting.
pub fn evm_deployment_receipt_sha256(receipt: &EvmDeploymentReceipt) -> CanvasResult<String> {
    let value = serde_json::to_value(receipt).map_err(CanvasError::Serialization)?;
    hash_value_prefixed(&canonicalize_json_value(&value))
}

/// Bytes covered by deployment-receipt signatures: a dedicated domain prefix
/// followed by the canonicalized receipt. This cannot be replayed as a build,
/// contract-manifest, safety-report or release signature.
pub fn evm_deployment_receipt_signing_payload(
    receipt: &EvmDeploymentReceipt,
) -> CanvasResult<Vec<u8>> {
    let value = serde_json::to_value(receipt).map_err(CanvasError::Serialization)?;
    let canonical = canonicalize_json_value(&value);
    let mut payload = EVM_RECEIPT_SIG_DOMAIN.to_vec();
    payload.extend(serde_json::to_vec(&canonical).map_err(CanvasError::Serialization)?);
    Ok(payload)
}

fn receipt_signature_file_matches(
    file: &EvmDeploymentReceiptSignatureFile,
    receipt: &EvmDeploymentReceipt,
    receipt_hash: &str,
) -> bool {
    file.receipt_sha256 == receipt_hash
        && file.chain_id == receipt.chain_id
        && file.contract_name == receipt.contract_name
        && file.contract_address == receipt.contract_address
        && file.transaction_hash == receipt.transaction_hash
        && file.block_hash == receipt.block_hash
        && file.build_manifest_sha256 == receipt.build_manifest_sha256
}

fn read_receipt_for_signing(receipt_path: &Path) -> CanvasResult<(EvmDeploymentReceipt, String)> {
    let content = std::fs::read_to_string(receipt_path).map_err(|error| {
        receipt_sign_error(format!(
            "could not read receipt {}: {error}",
            receipt_path.display()
        ))
    })?;
    let receipt: EvmDeploymentReceipt = serde_json::from_str(&content).map_err(|error| {
        receipt_sign_error(format!(
            "could not parse receipt {} as {EVM_DEPLOY_RECEIPT_SCHEMA} JSON: {error}",
            receipt_path.display()
        ))
    })?;
    if receipt.schema != EVM_DEPLOY_RECEIPT_SCHEMA {
        return Err(receipt_sign_error(format!(
            "receipt schema must be `{EVM_DEPLOY_RECEIPT_SCHEMA}`, found `{}`",
            receipt.schema
        )));
    }
    let receipt_hash = evm_deployment_receipt_sha256(&receipt).map_err(|error| {
        receipt_sign_error(format!("could not hash deployment receipt: {error}"))
    })?;
    Ok((receipt, receipt_hash))
}

/// Signs a deployment receipt and writes/updates
/// `canvas.evm-deployment-receipt.sig.json` next to it. With `pq_seed_hex` the
/// signature is hybrid Ed25519 + ML-DSA-65; without it, Ed25519 only (never
/// satisfies a trust policy).
///
/// Signing attests to the exact canonical receipt and does not re-verify the
/// build, chain state or receipt invariants; run `evm verify-receipt
/// --trusted-signers` to verify the receipt, its build/chain state and the
/// signer policy together.
pub fn sign_evm_deployment_receipt(
    receipt_path: &Path,
    ed25519_key_hex: &str,
    pq_seed_hex: Option<&str>,
) -> CanvasResult<SignatureEntry> {
    let (receipt, receipt_hash) = read_receipt_for_signing(receipt_path)?;
    let base_dir = receipt_sidecar_dir(receipt_path);
    let ed25519_key = decode_signing_key(ed25519_key_hex)
        .map_err(|error| receipt_sign_error(format!("invalid Ed25519 signing key: {error}")))?;
    let pq_key = pq_seed_hex
        .map(PqSigningKey::from_seed_hex)
        .transpose()
        .map_err(|error| receipt_sign_error(format!("invalid ML-DSA-65 signing key: {error}")))?;
    let payload = evm_deployment_receipt_signing_payload(&receipt)?;
    let entry = make_signature_entry(
        &payload,
        &ed25519_key,
        pq_key.as_ref(),
        EVM_RECEIPT_SIG_PQ_CONTEXT,
    )
    .map_err(|error| receipt_sign_error(format!("could not sign receipt: {error}")))?;
    let sig_path = base_dir.join(EVM_RECEIPT_SIG_FILE);
    let mut file = if sig_path.exists() {
        let existing_text = std::fs::read_to_string(&sig_path).map_err(CanvasError::Io)?;
        let existing: EvmDeploymentReceiptSignatureFile = serde_json::from_str(&existing_text)
            .map_err(|error| {
                receipt_sign_error(format!("Invalid {EVM_RECEIPT_SIG_FILE}: {error}"))
            })?;
        if existing.schema != EVM_RECEIPT_SIG_SCHEMA
            || !receipt_signature_file_matches(&existing, &receipt, &receipt_hash)
        {
            return Err(receipt_sign_error(format!(
                "{EVM_RECEIPT_SIG_FILE} belongs to a different deployment receipt; refusing to mix signatures"
            )));
        }
        existing
    } else {
        EvmDeploymentReceiptSignatureFile {
            schema: EVM_RECEIPT_SIG_SCHEMA.to_string(),
            receipt_sha256: receipt_hash,
            chain_id: receipt.chain_id,
            contract_name: receipt.contract_name.clone(),
            contract_address: receipt.contract_address.clone(),
            transaction_hash: receipt.transaction_hash.clone(),
            block_hash: receipt.block_hash.clone(),
            build_manifest_sha256: receipt.build_manifest_sha256.clone(),
            signatures: Vec::new(),
        }
    };
    file.signatures.push(entry.clone());
    let mut json = serde_json::to_string_pretty(&file).map_err(CanvasError::Serialization)?;
    json.push('\n');
    std::fs::write(&sig_path, json).map_err(CanvasError::Io)?;
    Ok(entry)
}

/// Verifies the detached `canvas.evm-deployment-receipt.sig.json` sidecar next
/// to `receipt_path` when present.
///
/// A missing sidecar is `Unsigned` without a trust policy, and an error when a
/// trust policy is supplied. Any present signature must verify in full; trust
/// additionally requires a valid hybrid signature from a listed signer.
pub fn verify_evm_deployment_receipt_signatures(
    receipt: &EvmDeploymentReceipt,
    receipt_path: &Path,
    trust: Option<&TrustedSigners>,
) -> CanvasResult<SignatureCheck> {
    let sig_path = receipt_sidecar_dir(receipt_path).join(EVM_RECEIPT_SIG_FILE);
    if !sig_path.exists() {
        if trust.is_some() {
            return Err(receipt_signature_error(format!(
                "EVM deployment receipt is not signed: missing {EVM_RECEIPT_SIG_FILE}; sign the receipt with `evm sign-receipt`"
            )));
        }
        return Ok(SignatureCheck {
            status: SignatureStatus::Unsigned,
            signature_count: 0,
            hybrid_count: 0,
            trusted_signers: Vec::new(),
        });
    }
    let file_text = std::fs::read_to_string(&sig_path).map_err(CanvasError::Io)?;
    let file: EvmDeploymentReceiptSignatureFile =
        serde_json::from_str(&file_text).map_err(|error| {
            receipt_signature_error(format!("Invalid {EVM_RECEIPT_SIG_FILE}: {error}"))
        })?;
    if file.schema != EVM_RECEIPT_SIG_SCHEMA {
        return Err(receipt_signature_error(format!(
            "Unsupported {EVM_RECEIPT_SIG_FILE} schema '{}', expected '{}'",
            file.schema, EVM_RECEIPT_SIG_SCHEMA
        )));
    }
    let receipt_hash = evm_deployment_receipt_sha256(receipt)?;
    if file.receipt_sha256 != receipt_hash {
        return Err(receipt_signature_error(format!(
            "{EVM_RECEIPT_SIG_FILE} belongs to a different deployment receipt"
        )));
    }
    if !receipt_signature_file_matches(&file, receipt, &receipt_hash) {
        return Err(receipt_signature_error(format!(
            "{EVM_RECEIPT_SIG_FILE} is bound to a different deployment receipt"
        )));
    }
    let payload = evm_deployment_receipt_signing_payload(receipt)?;
    verify_signature_entries(
        &payload,
        &file.signatures,
        trust,
        EVM_RECEIPT_SIG_PQ_CONTEXT,
        "EVM deployment receipt signature",
        "EVM deployment receipt has no valid Ed25519 + ML-DSA-65 signature from a trusted signer",
    )
    .map_err(|error| receipt_signature_error(error.to_string()))
}
