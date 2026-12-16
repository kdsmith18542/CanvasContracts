//! Local deployment dry-run/preflight for built EVM artifacts.
//!
//! `evm plan` verifies the build (including pinned-solc recompilation), deploys
//! its recorded creation bytecode on the local ethereumjs Cancun EVM, checks
//! that the deployed runtime code matches `contract.runtime.hex`, and reports
//! the local address and execution gas with `broadcast: false`. It never signs
//! or broadcasts a transaction and is not a deployment receipt.

use super::build::{read_evm_build_manifest, verify_evm_build, EvmSolcCompiler, EVM_NODE_ENV};
use crate::artifact::hash::hash_bytes_prefixed;
use crate::error::{CanvasError, CanvasResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Schema identifier emitted by `evm plan --json`.
pub const EVM_PLAN_SCHEMA: &str = "canvas.evm-deployment-plan.v1";
/// Environment override for the local ethereumjs harness script path.
pub const EVM_HARNESS_SCRIPT_ENV: &str = "CANVAS_EVM_HARNESS_SCRIPT";
/// Local dry-run network label recorded in plans.
pub const EVM_PLAN_NETWORK: &str = "local-ethereumjs";
/// Hardfork used by the local dry-run EVM.
pub const EVM_PLAN_HARDFORK: &str = "cancun";
/// Default local deployer address (same as the test harness default).
pub const EVM_PLAN_DEFAULT_DEPLOYER: &str = "0x00000000000000000000000000000000000000ee";

/// Deterministic limitation notes stored in every deployment plan.
pub const EVM_PLAN_NOTES: &[&str] = &[
    "Local deployment dry-run only: bytecode is executed on an ephemeral in-process ethereumjs EVM (Cancun); no transaction is signed, broadcast or stored and there is no deployment receipt.",
    "Gas used is execution gas from this local dry-run with a fresh funded deployer account; network gas and contract address depend on the target chain, sender nonce and transaction envelope.",
    "The deployed runtime code is compared byte-for-byte with contract.runtime.hex; evm plan also re-verifies the build by pinned-solc recompilation.",
    "Planning requires local Node, the frontend ethereumjs dev dependencies, pinned solc, and resolvable OpenZeppelin imports.",
];

fn plan_error(message: impl Into<String>) -> CanvasError {
    CanvasError::Validation(format!("EVM deployment plan failed: {}", message.into()))
}

/// Local deployment dry-run result (`canvas.evm-deployment-plan.v1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvmDeploymentPlan {
    pub schema: String,
    pub backend_schema: String,
    pub build_schema: String,
    pub contract: String,
    pub contract_name: String,
    pub handlers: Vec<String>,
    pub compiler_version: String,
    pub network: String,
    pub hardfork: String,
    pub broadcast: bool,
    pub deployer: String,
    pub local_contract_address: String,
    pub gas_used: u64,
    pub bytecode_file: String,
    pub bytecode_sha256: String,
    pub bytecode_bytes: usize,
    pub runtime_bytecode_file: String,
    pub runtime_bytecode_sha256: String,
    pub runtime_bytecode_bytes: usize,
    pub deployed_runtime_bytes: usize,
    pub deployed_runtime_sha256: String,
    pub runtime_matches_build: bool,
    pub notes: Vec<String>,
}

/// Default harness path in this checkout (compile-time manifest directory).
pub fn default_evm_harness_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("frontend/scripts/evm_harness.cjs")
}

fn resolve_harness_script(script: Option<&str>) -> CanvasResult<PathBuf> {
    let path = match script {
        Some(path) if !path.trim().is_empty() => PathBuf::from(path),
        _ => match std::env::var(EVM_HARNESS_SCRIPT_ENV) {
            Ok(path) if !path.trim().is_empty() => PathBuf::from(path),
            _ => default_evm_harness_script(),
        },
    };
    if !path.is_file() {
        return Err(plan_error(format!(
            "local EVM harness script not found: {} (pass --harness-script or set {})",
            path.display(),
            EVM_HARNESS_SCRIPT_ENV
        )));
    }
    Ok(path)
}

fn resolve_node() -> String {
    std::env::var(EVM_NODE_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "node".to_string())
}

fn validate_address(value: &str, label: &str) -> CanvasResult<String> {
    let trimmed = value.trim();
    let hex_body = trimmed.strip_prefix("0x").unwrap_or("");
    if hex_body.len() == 40 && hex_body.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(trimmed.to_ascii_lowercase())
    } else {
        Err(plan_error(format!(
            "{label} must be a 0x-prefixed 20-byte hex address, found `{value}`"
        )))
    }
}

fn decode_hex_bytes(value: &str, label: &str) -> CanvasResult<Vec<u8>> {
    let body = value
        .strip_prefix("0x")
        .ok_or_else(|| plan_error(format!("{label} must be 0x-prefixed hex")))?;
    if body.is_empty() || body.len() % 2 != 0 || !body.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(plan_error(format!(
            "{label} must be non-empty, even-length 0x-prefixed hex"
        )));
    }
    hex::decode(body).map_err(|error| plan_error(format!("{label} hex decode failed: {error}")))
}

fn run_harness(script: &Path, node: &str, request: &Value) -> CanvasResult<Value> {
    let mut child = Command::new(node)
        .arg(script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            plan_error(format!(
                "could not launch Node executable `{node}` for {}: {error}",
                script.display()
            ))
        })?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(request.to_string().as_bytes())
            .map_err(|error| plan_error(format!("could not send harness request: {error}")))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|error| plan_error(format!("local EVM harness process failed: {error}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let detail = if stderr.trim().is_empty() {
            stdout.trim()
        } else {
            stderr.trim()
        };
        return Err(plan_error(format!(
            "local EVM harness exited with {}: {detail}",
            output.status
        )));
    }
    serde_json::from_slice(&output.stdout).map_err(|error| {
        plan_error(format!(
            "local EVM harness returned invalid JSON: {error}; stdout: {}",
            String::from_utf8_lossy(&output.stdout)
        ))
    })
}

/// Verify `manifest_path`'s build, deploy its recorded bytecode on the local
/// ethereumjs EVM, and return a local-only deployment plan (`broadcast: false`).
///
/// `deployer` defaults to [`EVM_PLAN_DEFAULT_DEPLOYER`]; `solc_script` and
/// `harness_script` override the default Node helpers.
pub fn plan_evm_deployment(
    manifest_path: &Path,
    deployer: Option<&str>,
    solc_script: Option<&str>,
    harness_script: Option<&str>,
) -> CanvasResult<EvmDeploymentPlan> {
    let deployer = validate_address(deployer.unwrap_or(EVM_PLAN_DEFAULT_DEPLOYER), "deployer")?;
    let script = resolve_harness_script(harness_script)?;
    let node = resolve_node();
    let compiler = EvmSolcCompiler::resolve(solc_script)?;
    let verified = verify_evm_build(manifest_path, &compiler)?;
    if !verified.verified {
        return Err(plan_error(
            "build verification did not report verified; refusing to deploy locally",
        ));
    }
    let manifest = read_evm_build_manifest(manifest_path)?;
    let directory = manifest_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let abi: Value = serde_json::from_str(
        &std::fs::read_to_string(directory.join(&manifest.abi_file))
            .map_err(|error| plan_error(format!("could not read contract.abi.json: {error}")))?,
    )
    .map_err(|error| plan_error(format!("contract.abi.json is not valid JSON: {error}")))?;
    if !abi.is_array() {
        return Err(plan_error("contract.abi.json must contain a JSON array"));
    }
    let bytecode = std::fs::read_to_string(directory.join(&manifest.bytecode_file))
        .map_err(|error| plan_error(format!("could not read contract.bytecode.hex: {error}")))?;
    let runtime_bytecode = std::fs::read_to_string(directory.join(&manifest.runtime_bytecode_file))
        .map_err(|error| plan_error(format!("could not read contract.runtime.hex: {error}")))?;
    let request = serde_json::json!({
        "bytecode": bytecode.trim(),
        "abi": abi,
        "contract_name": manifest.contract_name,
        "deployCaller": deployer,
    });
    let response = run_harness(&script, &node, &request)?;
    let local_contract_address = validate_address(
        response
            .get("deployed")
            .and_then(Value::as_str)
            .ok_or_else(|| plan_error("local EVM harness output is missing `deployed`"))?,
        "local contract address",
    )?;
    let gas_used = response
        .get("deployGasUsed")
        .and_then(Value::as_str)
        .ok_or_else(|| plan_error("local EVM harness output is missing `deployGasUsed`"))?
        .parse::<u64>()
        .map_err(|error| plan_error(format!("invalid deployGasUsed value: {error}")))?;
    let deployed_code = response
        .get("deployedCode")
        .and_then(Value::as_str)
        .ok_or_else(|| plan_error("local EVM harness output is missing `deployedCode`"))?;
    let deployed_bytes = decode_hex_bytes(deployed_code, "deployed runtime code")?;
    let deployed_code_lower = deployed_code.to_ascii_lowercase();
    // Match the build manifest's `runtime_bytecode_sha256` domain: SHA-256 of
    // the lowercase 0x-prefixed hex text, not of the decoded binary.
    let deployed_runtime_sha256 = hash_bytes_prefixed(deployed_code_lower.as_bytes());
    let runtime_digits = runtime_bytecode
        .trim()
        .strip_prefix("0x")
        .unwrap_or("")
        .to_ascii_lowercase();
    let deployed_digits = deployed_code
        .strip_prefix("0x")
        .unwrap_or("")
        .to_ascii_lowercase();
    if runtime_digits.is_empty() || deployed_digits != runtime_digits {
        return Err(plan_error(format!(
            "deployed runtime code does not match contract.runtime.hex (expected {} bytes/sha256 {}, deployed {} bytes/sha256 {})",
            manifest.runtime_bytecode_bytes,
            manifest.runtime_bytecode_sha256,
            deployed_bytes.len(),
            deployed_runtime_sha256
        )));
    }
    Ok(EvmDeploymentPlan {
        schema: EVM_PLAN_SCHEMA.to_string(),
        backend_schema: manifest.backend_schema,
        build_schema: manifest.schema,
        contract: manifest.contract,
        contract_name: manifest.contract_name,
        handlers: manifest.handlers,
        compiler_version: manifest.compiler.version,
        network: EVM_PLAN_NETWORK.to_string(),
        hardfork: EVM_PLAN_HARDFORK.to_string(),
        broadcast: false,
        deployer,
        local_contract_address,
        gas_used,
        bytecode_file: manifest.bytecode_file,
        bytecode_sha256: manifest.bytecode_sha256,
        bytecode_bytes: manifest.bytecode_bytes,
        runtime_bytecode_file: manifest.runtime_bytecode_file,
        runtime_bytecode_sha256: manifest.runtime_bytecode_sha256,
        runtime_bytecode_bytes: manifest.runtime_bytecode_bytes,
        deployed_runtime_bytes: deployed_bytes.len(),
        deployed_runtime_sha256,
        runtime_matches_build: true,
        notes: EVM_PLAN_NOTES.iter().map(|note| note.to_string()).collect(),
    })
}
