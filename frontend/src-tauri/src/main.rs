#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use canvas_contracts::{
    adapter::ChronoNodeClient,
    artifact::bundle::pack_artifact_bundle,
    artifact::hash::{
        canonical_graph_hash, canonicalize_json_value, hash_bytes_prefixed, hash_value_prefixed,
        GRAPH_CANONICALIZATION,
    },
    artifact::manifest::SignatureEntry,
    artifact::{build_artifact_bundle, ArtifactBuildOutput, TrustedSigners},
    chrononode::{resolve_archive_chrononode_url, submit_artifact_bundle},
    config::Config,
    create_client,
    debugger::DebugSession,
    deployment::{
        build_deployment_plan, DeploymentConfig, DeploymentPlan, RolloutManager, RolloutMode,
        RolloutReceipt, RolloutSlot, StagedRollout,
    },
    error::{CanvasError, CanvasResult},
    evm::{
        build_evm_artifact, compile_graph_to_solidity, deploy_evm_artifact, package_evm_artifact,
        parse_wei_amount, plan_evm_deployment, sign_evm_deployment_receipt, verify_evm_artifact,
        verify_evm_build, verify_evm_deployment_receipt, EvmArtifactInput, EvmArtifactManifest,
        EvmArtifactVerifyReport, EvmBuildManifest, EvmBuildVerifyReport, EvmDeployOptions,
        EvmDeploymentPlan, EvmDeploymentReport, EvmReceiptVerifyOptions, EvmReceiptVerifyReport,
        EvmSolcCompiler, EVM_ARTIFACT_CORE_CBOR_FILE, EVM_ARTIFACT_CORE_JSON_FILE,
        EVM_ARTIFACT_MANIFEST_FILE, EVM_BACKEND_SCHEMA, EVM_BUILD_MANIFEST_FILE,
        EVM_RECEIPT_SIG_FILE, SOLIDITY_PRAGMA,
    },
    monitoring::{PerformanceProfiler, ProfileSummary},
    nodes::builtin_node_definitions,
    nodes::NodeRegistry,
    types::{ExecutionStep, VisualGraph},
    BaalsClient, Compiler, WasmRuntime,
};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use tauri::{Manager, State};

struct AppState {
    compiler: Mutex<Option<Compiler>>,
    runtime: Mutex<Option<WasmRuntime>>,
    baals_client: Mutex<Option<Box<dyn BaalsClient>>>,
    chrononode_client: Mutex<Option<Box<dyn ChronoNodeClient>>>,
    /// In-memory registry of artifact bundles built during this desktop session.
    registry: Mutex<Vec<ArtifactRecord>>,
    /// Staged rollout orchestration state for this desktop session. Deployment
    /// receipts are recorded only from a real rollout backend.
    rollouts: Mutex<Option<RolloutManager>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WitFileEntry {
    name: String,
    content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct ArchiveInfo {
    status: String,
    storage_pointer: Option<String>,
    content_hash: Option<String>,
    checkpoint_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ArtifactRecord {
    id: String,
    name: String,
    graph_hash: String,
    wasm_hash: String,
    manifest_hash: String,
    safety_report_hash: String,
    wit_package: String,
    wit_hash: String,
    updated_at: String,
    wasm_size_bytes: usize,
    wasm_bytes: String,
    abi: serde_json::Value,
    manifest: serde_json::Value,
    safety_report: serde_json::Value,
    canonical_graph: serde_json::Value,
    wit_files: Vec<WitFileEntry>,
    lock: serde_json::Value,
    validation_report: serde_json::Value,
    archive: ArchiveInfo,
    #[serde(skip)]
    archive_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ArtifactSummary {
    id: String,
    name: String,
    graph_hash: String,
    wasm_hash: String,
    manifest_hash: String,
    safety_report_hash: String,
    wit_package: String,
    wit_hash: String,
    updated_at: String,
    wasm_size_bytes: usize,
    archive_status: String,
    archive_pointer: Option<String>,
}

impl ArtifactRecord {
    fn summary(&self) -> ArtifactSummary {
        ArtifactSummary {
            id: self.id.clone(),
            name: self.name.clone(),
            graph_hash: self.graph_hash.clone(),
            wasm_hash: self.wasm_hash.clone(),
            manifest_hash: self.manifest_hash.clone(),
            safety_report_hash: self.safety_report_hash.clone(),
            wit_package: self.wit_package.clone(),
            wit_hash: self.wit_hash.clone(),
            updated_at: self.updated_at.clone(),
            wasm_size_bytes: self.wasm_size_bytes,
            archive_status: self.archive.status.clone(),
            archive_pointer: self.archive.storage_pointer.clone(),
        }
    }
}

fn lock_compiler(state: &AppState) -> Result<std::sync::MutexGuard<'_, Option<Compiler>>, String> {
    state
        .compiler
        .lock()
        .map_err(|_| "Internal error: compiler mutex poisoned".to_string())
}

fn lock_client(
    state: &AppState,
) -> Result<std::sync::MutexGuard<'_, Option<Box<dyn BaalsClient>>>, String> {
    state
        .baals_client
        .lock()
        .map_err(|_| "Internal error: BaaLS client mutex poisoned".to_string())
}

fn lock_mut<T>(m: &Mutex<T>) -> Result<std::sync::MutexGuard<'_, T>, String> {
    m.lock()
        .map_err(|_| "Internal error: mutex poisoned".to_string())
}

#[derive(Debug, Serialize, Deserialize)]
struct CompileRequest {
    graph: VisualGraph,
    optimization_level: u8,
}

#[derive(Debug, Serialize, Deserialize)]
struct CompileResponse {
    success: bool,
    wasm_size: usize,
    wasm_bytes: String, // hex-encoded
    gas_estimate: u64,
    error: Option<String>,
}

#[tauri::command]
async fn compile_contract(
    state: State<'_, AppState>,
    request: CompileRequest,
) -> Result<CompileResponse, String> {
    let compiler = lock_compiler(&state)?;
    let compiler = compiler.as_ref().ok_or("Compiler not initialized")?;

    match compiler.compile_with_coreir(&request.graph) {
        Ok(result) => {
            let wasm_bytes_hex = hex::encode(&result.wasm_bytes);
            Ok(CompileResponse {
                success: true,
                wasm_size: result.wasm_bytes.len(),
                wasm_bytes: wasm_bytes_hex,
                gas_estimate: result.gas_estimate,
                error: None,
            })
        }
        Err(e) => Ok(CompileResponse {
            success: false,
            wasm_size: 0,
            wasm_bytes: String::new(),
            gas_estimate: 0,
            error: Some(e.to_string()),
        }),
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct EvmCompileResponse {
    contract_name: String,
    source: String,
    source_size_bytes: usize,
    source_sha256: String,
    core_ir_hash: String,
    graph_hash: String,
    backend_schema: String,
    solidity_pragma: String,
    lowering_notes: Vec<String>,
}

/// Generate a Solidity prototype preview for the current graph using the same
/// validation/lowering/codegen path as `canvas-contracts evm compile`. This
/// desktop command writes no files and returns only source plus hashes/metadata.
#[tauri::command]
fn evm_compile_graph(graph: VisualGraph) -> Result<EvmCompileResponse, String> {
    let result =
        compile_graph_to_solidity(&graph, &Config::default()).map_err(|e| e.to_string())?;
    let source_size_bytes = result.compiled.source.len();
    let source_sha256 = hash_bytes_prefixed(result.compiled.source.as_bytes());
    Ok(EvmCompileResponse {
        contract_name: result.compiled.contract_name,
        source: result.compiled.source,
        source_size_bytes,
        source_sha256,
        core_ir_hash: result.core_ir_hash,
        graph_hash: result.graph_hash,
        backend_schema: EVM_BACKEND_SCHEMA.to_string(),
        solidity_pragma: SOLIDITY_PRAGMA.to_string(),
        lowering_notes: result.lowering_notes,
    })
}

#[derive(Debug, Serialize, Deserialize)]
struct EvmPackageResponse {
    artifact_dir: String,
    manifest_path: String,
    files: Vec<String>,
    manifest: EvmArtifactManifest,
}

/// Package the current graph's Solidity/CoreIR source artifact into a
/// non-existent or empty directory (same files/manifest as `evm package`).
#[tauri::command]
fn evm_package_graph(graph: VisualGraph, out_dir: String) -> Result<EvmPackageResponse, String> {
    let result =
        compile_graph_to_solidity(&graph, &Config::default()).map_err(|e| e.to_string())?;
    let input = EvmArtifactInput {
        input_kind: "graph".to_string(),
        core: result.core,
        compiled: result.compiled,
        graph_hash: Some(result.graph_hash),
        ccl_text_hash: None,
        lowering_notes: result.lowering_notes,
    };
    let (manifest, manifest_path) =
        package_evm_artifact(std::path::Path::new(&out_dir), &input).map_err(|e| e.to_string())?;
    let files = vec![
        manifest.source_file.clone(),
        manifest.core_json_file.clone(),
        manifest.core_ir_file.clone(),
        EVM_ARTIFACT_MANIFEST_FILE.to_string(),
    ];
    Ok(EvmPackageResponse {
        artifact_dir: out_dir,
        manifest_path: manifest_path.display().to_string(),
        files,
        manifest,
    })
}

/// Verify an EVM source artifact manifest (`canvas.evm-artifact.json`).
#[tauri::command]
fn evm_verify_artifact(manifest: String) -> Result<EvmArtifactVerifyReport, String> {
    verify_evm_artifact(std::path::Path::new(&manifest)).map_err(|e| e.to_string())
}

fn default_evm_output_directory(contract_name: &str, extension: &str) -> String {
    let safe: String = contract_name
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '_' || *ch == '-')
        .collect();
    let filename = format!(
        "{}.{}",
        if safe.is_empty() { "contract" } else { &safe },
        extension
    );
    let base = std::env::var_os("USERPROFILE")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(std::path::PathBuf::from))
        .map(|home| home.join("Downloads"))
        .unwrap_or_else(std::env::temp_dir);
    base.join(filename).display().to_string()
}

/// Default artifact directory under the user's Downloads folder. The contract
/// name is reduced to a safe file-name component before appending `.evm`.
#[tauri::command]
fn evm_default_artifact_dir(contract_name: String) -> Result<String, String> {
    Ok(default_evm_output_directory(&contract_name, "evm"))
}

/// Default build directory under Downloads for `evm_build_graph` output.
#[tauri::command]
fn evm_default_build_dir(contract_name: String) -> Result<String, String> {
    Ok(default_evm_output_directory(&contract_name, "build"))
}

#[derive(Debug, Serialize, Deserialize)]
struct EvmBuildResponse {
    artifact_dir: String,
    manifest_path: String,
    files: Vec<String>,
    manifest: EvmBuildManifest,
}

/// Build ABI/creation/runtime bytecode and the `canvas.evm-build.v1` manifest
/// with the pinned local Node/solc helper (dev checkout prerequisite).
#[tauri::command]
fn evm_build_graph(graph: VisualGraph, out_dir: String) -> Result<EvmBuildResponse, String> {
    let result =
        compile_graph_to_solidity(&graph, &Config::default()).map_err(|e| e.to_string())?;
    let input = EvmArtifactInput {
        input_kind: "graph".to_string(),
        core: result.core,
        compiled: result.compiled,
        graph_hash: Some(result.graph_hash),
        ccl_text_hash: None,
        lowering_notes: result.lowering_notes,
    };
    let compiler = EvmSolcCompiler::resolve(None).map_err(|e| e.to_string())?;
    let (manifest, manifest_path) =
        build_evm_artifact(std::path::Path::new(&out_dir), &input, &compiler)
            .map_err(|e| e.to_string())?;
    let files = vec![
        manifest.source_file.clone(),
        EVM_ARTIFACT_CORE_JSON_FILE.to_string(),
        EVM_ARTIFACT_CORE_CBOR_FILE.to_string(),
        manifest.artifact_manifest_file.clone(),
        manifest.abi_file.clone(),
        manifest.bytecode_file.clone(),
        manifest.runtime_bytecode_file.clone(),
        EVM_BUILD_MANIFEST_FILE.to_string(),
    ];
    Ok(EvmBuildResponse {
        artifact_dir: out_dir,
        manifest_path: manifest_path.display().to_string(),
        files,
        manifest,
    })
}

/// Verify ABI/bytecode outputs by source verification plus pinned-solc
/// recompilation (requires local Node/solc and resolvable imports).
#[tauri::command]
fn evm_verify_build_command(manifest: String) -> Result<EvmBuildVerifyReport, String> {
    let compiler = EvmSolcCompiler::resolve(None).map_err(|e| e.to_string())?;
    verify_evm_build(std::path::Path::new(&manifest), &compiler).map_err(|e| e.to_string())
}

/// Local deployment dry-run: verify the build, deploy recorded bytecode on the
/// ephemeral ethereumjs Cancun EVM and report local gas/address/runtime parity.
/// Never signs, broadcasts or writes a receipt.
#[tauri::command]
fn evm_plan_command(
    manifest: String,
    deployer: Option<String>,
) -> Result<EvmDeploymentPlan, String> {
    let deployer = deployer.as_deref().filter(|value| !value.trim().is_empty());
    plan_evm_deployment(std::path::Path::new(&manifest), deployer, None, None)
        .map_err(|e| e.to_string())
}

fn clean_optional(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Request for desktop RPC deployment. Private keys are supplied only as an
/// environment-variable name or a key-file path; raw key material never crosses
/// the Tauri IPC boundary.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EvmDeployRequest {
    manifest: String,
    rpc_url: Option<String>,
    chain_id: Option<u64>,
    private_key_env: Option<String>,
    private_key_file: Option<String>,
    nonce: Option<u64>,
    gas_limit: Option<u64>,
    max_fee_per_gas: Option<String>,
    max_priority_fee_per_gas: Option<String>,
    receipt_timeout_seconds: Option<u64>,
    confirmations: Option<u64>,
    finalized: Option<bool>,
    finality_timeout_seconds: Option<u64>,
    receipt_out: Option<String>,
    trusted_signers: Option<String>,
    solc_script: Option<String>,
    tx_script: Option<String>,
}

fn evm_deploy_command_impl(request: EvmDeployRequest) -> Result<EvmDeploymentReport, String> {
    let trusted_signers = clean_optional(request.trusted_signers)
        .map(|path| TrustedSigners::load(std::path::Path::new(&path)))
        .transpose()
        .map_err(|e| e.to_string())?;
    let max_fee_per_gas = clean_optional(request.max_fee_per_gas)
        .map(|value| parse_wei_amount(&value))
        .transpose()
        .map_err(|e| e.to_string())?;
    let max_priority_fee_per_gas = clean_optional(request.max_priority_fee_per_gas)
        .map(|value| parse_wei_amount(&value))
        .transpose()
        .map_err(|e| e.to_string())?;
    let options = EvmDeployOptions {
        rpc_url: clean_optional(request.rpc_url),
        chain_id: request.chain_id,
        private_key_env: clean_optional(request.private_key_env),
        private_key_file: clean_optional(request.private_key_file),
        nonce: request.nonce,
        gas_limit: request.gas_limit,
        max_fee_per_gas,
        max_priority_fee_per_gas,
        receipt_timeout_secs: request.receipt_timeout_seconds,
        confirmations: request.confirmations,
        finalized: request.finalized.unwrap_or(false),
        finality_timeout_secs: request.finality_timeout_seconds,
        receipt_out: clean_optional(request.receipt_out).map(std::path::PathBuf::from),
        solc_script: clean_optional(request.solc_script),
        tx_script: clean_optional(request.tx_script),
    };
    deploy_evm_artifact(
        std::path::Path::new(&request.manifest),
        &options,
        trusted_signers.as_ref(),
    )
    .map_err(|e| e.to_string())
}

/// Broadcast a verified EIP-1559 contract deployment over JSON-RPC and return
/// the verified receipt. Runs on the async runtime so receipt polling does not
/// block the UI event loop.
#[tauri::command]
async fn evm_deploy_command(request: EvmDeployRequest) -> Result<EvmDeploymentReport, String> {
    // The deploy implementation uses a blocking HTTP client (also used by the
    // CLI). Run it on the blocking pool: constructing a nested blocking runtime
    // from directly inside an async runtime can panic/hang.
    tauri::async_runtime::spawn_blocking(move || evm_deploy_command_impl(request))
        .await
        .map_err(|error| format!("EVM deployment task failed: {error}"))?
}

/// Request for desktop deployment-receipt verification. No keys are needed;
/// `rpcUrl` enables live JSON-RPC checks and blank/absent means offline only.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EvmVerifyReceiptRequest {
    receipt: String,
    manifest: Option<String>,
    rpc_url: Option<String>,
    chain_id: Option<u64>,
    confirmations: Option<u64>,
    finalized: Option<bool>,
    finality_timeout_seconds: Option<u64>,
    solc_script: Option<String>,
    tx_script: Option<String>,
    trusted_signers: Option<String>,
}

fn evm_verify_receipt_command_impl(
    request: EvmVerifyReceiptRequest,
) -> Result<EvmReceiptVerifyReport, String> {
    let trusted_signers = clean_optional(request.trusted_signers)
        .map(|path| TrustedSigners::load(std::path::Path::new(&path)))
        .transpose()
        .map_err(|error| error.to_string())?;
    let options = EvmReceiptVerifyOptions {
        manifest: clean_optional(request.manifest),
        rpc_url: clean_optional(request.rpc_url),
        chain_id: request.chain_id,
        confirmations: request.confirmations,
        finalized: request.finalized.unwrap_or(false),
        finality_timeout_secs: request.finality_timeout_seconds,
        solc_script: clean_optional(request.solc_script),
        tx_script: clean_optional(request.tx_script),
        trusted_signers,
    };
    verify_evm_deployment_receipt(std::path::Path::new(&request.receipt), &options)
        .map_err(|error| error.to_string())
}

/// Re-verify a deployment receipt against a freshly verified build, with
/// optional live JSON-RPC transaction/code/finality checks. Runs on the
/// blocking pool because RPC verification uses a blocking HTTP client.
#[tauri::command]
async fn evm_verify_receipt_command(
    request: EvmVerifyReceiptRequest,
) -> Result<EvmReceiptVerifyReport, String> {
    tauri::async_runtime::spawn_blocking(move || evm_verify_receipt_command_impl(request))
        .await
        .map_err(|error| format!("EVM receipt verification task failed: {error}"))?
}

/// Request for desktop deployment-receipt signing. Signing keys are supplied
/// only as environment-variable names or key-file paths; raw key material never
/// crosses the Tauri IPC boundary and the receipt is not modified.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EvmSignReceiptRequest {
    receipt: String,
    key_env: Option<String>,
    key_file: Option<String>,
    pq_key_env: Option<String>,
    pq_key_file: Option<String>,
    classical_only: Option<bool>,
}

fn resolve_receipt_signing_key(
    env: Option<String>,
    file: Option<String>,
    label: &str,
    flags: &str,
) -> Result<Option<String>, String> {
    let env = clean_optional(env);
    let file = clean_optional(file);
    match (env, file) {
        (Some(_), Some(_)) => Err(format!("Use only one of {flags}")),
        (Some(name), None) => {
            let value = std::env::var(&name)
                .map_err(|_| format!("{label} environment variable '{name}' is not set"))?;
            let trimmed = value.trim().to_string();
            if trimmed.is_empty() {
                return Err(format!("{label} environment variable '{name}' is empty"));
            }
            Ok(Some(trimmed))
        }
        (None, Some(path)) => {
            let value = std::fs::read_to_string(&path)
                .map_err(|error| format!("could not read {label} key file '{path}': {error}"))?;
            let trimmed = value.trim().to_string();
            if trimmed.is_empty() {
                return Err(format!("{label} key file '{path}' is empty"));
            }
            Ok(Some(trimmed))
        }
        (None, None) => Ok(None),
    }
}

#[derive(Debug, Serialize)]
struct EvmSignReceiptResponse {
    receipt: String,
    signature_path: String,
    entry: SignatureEntry,
}

fn evm_sign_receipt_command_impl(
    request: EvmSignReceiptRequest,
) -> Result<EvmSignReceiptResponse, String> {
    let classical_only = request.classical_only.unwrap_or(false);
    let ed25519_hex = resolve_receipt_signing_key(
        request.key_env,
        request.key_file,
        "Ed25519",
        "keyEnv or keyFile",
    )?
    .ok_or_else(|| "Provide keyEnv or keyFile to sign the receipt".to_string())?;
    let pq_hex = resolve_receipt_signing_key(
        request.pq_key_env,
        request.pq_key_file,
        "ML-DSA-65",
        "pqKeyEnv or pqKeyFile",
    )?;
    let pq_hex = match (pq_hex, classical_only) {
        (Some(_), true) => {
            return Err("classicalOnly cannot be combined with an ML-DSA-65 key".to_string())
        }
        (Some(value), false) => Some(value),
        (None, true) => None,
        (None, false) => {
            return Err(
                "Provide pqKeyEnv or pqKeyFile for the ML-DSA-65 half of the signature \
                 (or enable classicalOnly to sign with Ed25519 alone)."
                    .to_string(),
            )
        }
    };
    let receipt_path = std::path::Path::new(&request.receipt);
    let entry = sign_evm_deployment_receipt(receipt_path, &ed25519_hex, pq_hex.as_deref())
        .map_err(|error| error.to_string())?;
    let base_dir = receipt_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    let signature_path = base_dir.join(EVM_RECEIPT_SIG_FILE).display().to_string();
    Ok(EvmSignReceiptResponse {
        receipt: request.receipt,
        signature_path,
        entry,
    })
}

/// Sign a deployment receipt and write its detached hybrid sidecar next to it.
/// Returns the new signature entry and the sidecar path written next to the
/// receipt. Signing does not verify build or chain state.
#[tauri::command]
fn evm_sign_receipt_command(
    request: EvmSignReceiptRequest,
) -> Result<EvmSignReceiptResponse, String> {
    evm_sign_receipt_command_impl(request)
}

#[tauri::command]
async fn validate_graph(
    state: State<'_, AppState>,
    graph: VisualGraph,
) -> Result<serde_json::Value, String> {
    let compiler = lock_compiler(&state)?;
    let compiler = compiler.as_ref().ok_or("Compiler not initialized")?;

    let validator = compiler.validator().map_err(|e| e.to_string())?;
    let result = validator.validate(&graph).map_err(|e| e.to_string())?;

    serde_json::to_value(result).map_err(|e| e.to_string())
}

/// Advisory AI pre-audit: runs the local rule-based `AiAssistant` over the
/// current graph and returns its `PatternAnalysis` JSON for the AI panel.
/// It is opt-in (button click), never sends the graph anywhere, and is not
/// part of the signed safety report's pass/fail result.
#[tauri::command]
async fn analyze_patterns(graph: VisualGraph) -> Result<serde_json::Value, String> {
    let config = canvas_contracts::config::Config::default();
    let assistant = canvas_contracts::ai::AiAssistant::new(&config).map_err(|e| e.to_string())?;
    let analysis = assistant
        .analyze_patterns(&graph)
        .map_err(|e| e.to_string())?;
    serde_json::to_value(analysis).map_err(|e| e.to_string())
}

#[derive(Debug, Serialize, Deserialize)]
struct DeployRequest {
    wasm_bytes: Vec<u8>,
    private_key: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct DeployResponse {
    success: bool,
    contract_address: String,
    transaction_hash: String,
    gas_used: u64,
    is_mock: bool,
    error: Option<String>,
}

#[tauri::command]
async fn deploy_contract(
    state: State<'_, AppState>,
    request: DeployRequest,
) -> Result<DeployResponse, String> {
    let client = lock_client(&state)?;
    let client = client.as_ref().ok_or("BaaLS client not initialized")?;
    let is_mock = client.is_mock();

    match client.deploy_contract(
        &request.wasm_bytes,
        serde_json::json!({}),
        &request.private_key,
    ) {
        Ok(result) => Ok(DeployResponse {
            success: true,
            contract_address: result.contract_address,
            transaction_hash: result.transaction_hash,
            gas_used: result.gas_used,
            is_mock,
            error: None,
        }),
        Err(e) => Ok(DeployResponse {
            success: false,
            contract_address: String::new(),
            transaction_hash: String::new(),
            gas_used: 0,
            is_mock,
            error: Some(e.to_string()),
        }),
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct ContractStateSnapshot {
    success: bool,
    address: String,
    is_mock: bool,
    balance: u64,
    code_hash: String,
    storage: std::collections::HashMap<String, serde_json::Value>,
    error: Option<String>,
}

/// Reads a deployed contract's state from the configured BaaLS node for the
/// monitoring dashboard. A mock client is explicitly flagged in the response
/// so the UI never presents mock state as a real node query.
#[tauri::command]
async fn monitor_contract_state(
    state: State<'_, AppState>,
    contract_address: String,
) -> Result<ContractStateSnapshot, String> {
    let client = lock_client(&state)?;
    let client = client.as_ref().ok_or("BaaLS client not initialized")?;
    let is_mock = client.is_mock();

    match client.get_contract_state(&contract_address) {
        Ok(snapshot) => Ok(ContractStateSnapshot {
            success: true,
            address: snapshot.address,
            is_mock,
            balance: snapshot.balance,
            code_hash: snapshot.code_hash,
            storage: snapshot.storage,
            error: None,
        }),
        Err(e) => Ok(ContractStateSnapshot {
            success: false,
            address: contract_address,
            is_mock,
            balance: 0,
            code_hash: String::new(),
            storage: std::collections::HashMap::new(),
            error: Some(e.to_string()),
        }),
    }
}

fn with_rollout_manager<T>(
    state: &AppState,
    operation: impl FnOnce(&RolloutManager) -> Result<T, String>,
) -> Result<T, String> {
    let manager = lock_mut(&state.rollouts)?;
    let manager = manager.as_ref().ok_or("Rollout manager not initialized")?;
    operation(manager)
}

#[derive(Debug, Serialize, Deserialize)]
struct RolloutCreateRequest {
    id: String,
    name: String,
    mode: RolloutMode,
    replicas: Option<u32>,
    min_replicas: Option<u32>,
    max_replicas: Option<u32>,
}

#[derive(Debug, Serialize, Deserialize)]
struct RolloutListResponse {
    backend: String,
    is_mock: bool,
    rollouts: Vec<StagedRollout>,
}

#[derive(Debug, Serialize, Deserialize)]
struct RolloutDeployRequest {
    id: String,
    slot: RolloutSlot,
    graph: VisualGraph,
    private_key: String,
    #[serde(default)]
    constructor_args: Option<serde_json::Value>,
}

#[tauri::command]
async fn list_rollouts(state: State<'_, AppState>) -> Result<RolloutListResponse, String> {
    with_rollout_manager(&state, |manager| {
        Ok(RolloutListResponse {
            backend: manager.backend_name().to_string(),
            is_mock: manager.backend_is_mock(),
            rollouts: manager.list_rollouts(),
        })
    })
}

#[tauri::command]
async fn get_rollout(state: State<'_, AppState>, id: String) -> Result<StagedRollout, String> {
    with_rollout_manager(&state, |manager| {
        manager
            .get_rollout(&id)
            .ok_or_else(|| format!("Rollout '{id}' not found"))
    })
}

#[tauri::command]
async fn create_rollout(
    state: State<'_, AppState>,
    request: RolloutCreateRequest,
) -> Result<StagedRollout, String> {
    with_rollout_manager(&state, |manager| {
        let config = DeploymentConfig::for_replicas(
            request.replicas.unwrap_or(1),
            request.min_replicas.unwrap_or(1),
            request.max_replicas.unwrap_or(10),
        );
        manager
            .create_rollout(&request.id, &request.name, request.mode, config)
            .map_err(|error| error.to_string())
    })
}

#[tauri::command]
async fn deploy_rollout_slot(
    state: State<'_, AppState>,
    request: RolloutDeployRequest,
) -> Result<RolloutReceipt, String> {
    with_rollout_manager(&state, |manager| {
        manager
            .deploy_slot(
                &request.id,
                request.slot,
                &request.graph,
                &request.private_key,
                &request.constructor_args.unwrap_or(serde_json::Value::Null),
            )
            .map_err(|error| error.to_string())
    })
}

#[tauri::command]
async fn activate_rollout_slot(
    state: State<'_, AppState>,
    id: String,
    slot: RolloutSlot,
) -> Result<StagedRollout, String> {
    with_rollout_manager(&state, |manager| {
        manager
            .activate_slot(&id, slot)
            .map_err(|error| error.to_string())?;
        manager
            .get_rollout(&id)
            .ok_or_else(|| format!("Rollout '{id}' not found"))
    })
}

#[tauri::command]
async fn rollback_rollout(state: State<'_, AppState>, id: String) -> Result<StagedRollout, String> {
    with_rollout_manager(&state, |manager| {
        manager.rollback(&id).map_err(|error| error.to_string())?;
        manager
            .get_rollout(&id)
            .ok_or_else(|| format!("Rollout '{id}' not found"))
    })
}

#[tauri::command]
async fn update_rollout_split(
    state: State<'_, AppState>,
    id: String,
    stable_percentage: f64,
    canary_percentage: f64,
) -> Result<StagedRollout, String> {
    with_rollout_manager(&state, |manager| {
        manager
            .update_canary_split(&id, stable_percentage, canary_percentage)
            .map_err(|error| error.to_string())?;
        manager
            .get_rollout(&id)
            .ok_or_else(|| format!("Rollout '{id}' not found"))
    })
}

#[derive(Debug, Serialize, Deserialize)]
struct DebugStartResponse {
    success: bool,
    state: String,
    total_steps: usize,
    current_step: usize,
    error: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct DebugStepResponse {
    success: bool,
    state: String,
    current_step: usize,
    total_steps: usize,
    variables: std::collections::HashMap<String, serde_json::Value>,
    error: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct DebugTraceResponse {
    success: bool,
    trace: Vec<ExecutionStep>,
    total_gas: u64,
    success_at_end: bool,
    error: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct NodeDefinitionResponse {
    id: String,
    name: String,
    description: String,
    category: String,
    inputs: Vec<PortInfo>,
    outputs: Vec<PortInfo>,
}

#[derive(Debug, Serialize, Deserialize)]
struct PortInfo {
    name: String,
    value_type: String,
    required: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct NodePackSummary {
    name: String,
    version: String,
    description: String,
    manifest_hash: String,
    nodes: Vec<String>,
    security: canvas_contracts::node_packs::NodePackSecurityMetadata,
}

#[tauri::command]
async fn get_node_packs() -> Result<Vec<NodePackSummary>, String> {
    let registry =
        canvas_contracts::node_packs::NodePackRegistry::official().map_err(|e| e.to_string())?;
    Ok(registry
        .packs()
        .iter()
        .map(|pack| NodePackSummary {
            name: pack.manifest.name.clone(),
            version: pack.manifest.version.clone(),
            description: pack.manifest.description.clone(),
            manifest_hash: pack.manifest_hash.clone(),
            nodes: pack
                .manifest
                .nodes
                .iter()
                .map(|node| node.node_type.clone())
                .collect(),
            security: pack.security.clone(),
        })
        .collect())
}

#[tauri::command]
async fn get_node_definitions() -> Result<Vec<NodeDefinitionResponse>, String> {
    let definitions = builtin_node_definitions();
    let response: Vec<NodeDefinitionResponse> = definitions
        .iter()
        .map(|d| NodeDefinitionResponse {
            id: d.id.clone(),
            name: d.name.clone(),
            description: d.description.clone(),
            category: d.category.clone(),
            inputs: d
                .inputs
                .iter()
                .map(|p| PortInfo {
                    name: p.name.clone(),
                    value_type: format!("{:?}", p.value_type),
                    required: p.required,
                })
                .collect(),
            outputs: d
                .outputs
                .iter()
                .map(|p| PortInfo {
                    name: p.name.clone(),
                    value_type: format!("{:?}", p.value_type),
                    required: p.required,
                })
                .collect(),
        })
        .collect();
    Ok(response)
}

#[derive(Debug, Deserialize)]
struct DeploymentPlanRequest {
    graph: VisualGraph,
    name: Option<String>,
    replicas: Option<u32>,
    min_replicas: Option<u32>,
    max_replicas: Option<u32>,
}

#[tauri::command]
async fn deployment_plan(request: DeploymentPlanRequest) -> Result<DeploymentPlan, String> {
    let config = Config::default();
    let replicas = request.replicas.unwrap_or(1);
    let min_replicas = request.min_replicas.unwrap_or(1);
    let max_replicas = request.max_replicas.unwrap_or(10);
    let deployment_config = DeploymentConfig::for_replicas(replicas, min_replicas, max_replicas);
    let name = request.name.unwrap_or_else(|| request.graph.name.clone());
    build_deployment_plan(&config, &name, &request.graph, &deployment_config)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn monitor_compile_profile(
    state: State<'_, AppState>,
    graph: VisualGraph,
) -> Result<ProfileSummary, String> {
    let config = Config::default();
    let profiler = PerformanceProfiler::new(&config);
    let handle = profiler.start_profile("compile_contract");
    let (gas_estimate, wasm_bytes, compiler_metadata) = {
        let compiler = lock_compiler(&state)?;
        let compiler = compiler.as_ref().ok_or("Compiler not initialized")?;
        let compilation = compiler
            .compile_with_coreir(&graph)
            .map_err(|e| e.to_string())?;
        (
            compilation.gas_estimate,
            compilation.wasm_bytes,
            compilation.metadata,
        )
    };
    let mut metadata = std::collections::HashMap::new();
    metadata.insert("graph_name".to_string(), graph.name.clone());
    metadata.insert("wasm_size_bytes".to_string(), wasm_bytes.len().to_string());
    metadata.insert("wasm_hash".to_string(), hash_bytes_prefixed(&wasm_bytes));
    metadata.insert("gas_estimate".to_string(), gas_estimate.to_string());
    if let Some(backend) = compiler_metadata.get("backend") {
        metadata.insert("backend".to_string(), backend.clone());
    }
    if let Some(core_ir_hash) = compiler_metadata.get("core_ir_hash") {
        metadata.insert("core_ir_hash".to_string(), core_ir_hash.clone());
    }
    handle
        .finish(gas_estimate, metadata)
        .map_err(|e| e.to_string())?;
    let profiles = profiler.get_profiles();
    let profile = profiles
        .get("compile_contract")
        .ok_or("Compile profile was not recorded")?;
    Ok(profile.summary())
}

fn main() {
    tauri::Builder::default()
        .manage(AppState {
            compiler: Mutex::new(None),
            runtime: Mutex::new(None),
            baals_client: Mutex::new(None),
            chrononode_client: Mutex::new(None),
            registry: Mutex::new(Vec::new()),
            rollouts: Mutex::new(None),
        })
        .setup(|app| {
            let config = canvas_contracts::config::Config::from_env().unwrap_or_default();

            if let Ok(compiler) = Compiler::new(&config) {
                *lock_mut(&app.state::<AppState>().compiler).unwrap_or_else(|_| panic!("lock")) =
                    Some(compiler);
            }
            if let Ok(runtime) = WasmRuntime::new(&config) {
                *lock_mut(&app.state::<AppState>().runtime).unwrap_or_else(|_| panic!("lock")) =
                    Some(runtime);
            }
            if let Ok(client) = create_client(&config) {
                *lock_mut(&app.state::<AppState>().baals_client)
                    .unwrap_or_else(|_| panic!("lock")) = Some(client);
            }
            if let Ok(client) = canvas_contracts::adapter::create_chrononode_client(&config) {
                *lock_mut(&app.state::<AppState>().chrononode_client)
                    .unwrap_or_else(|_| panic!("lock")) = Some(client);
            }
            if let Ok(manager) = RolloutManager::from_config(&config) {
                *lock_mut(&app.state::<AppState>().rollouts).unwrap_or_else(|_| panic!("lock")) =
                    Some(manager);
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            compile_contract,
            evm_compile_graph,
            evm_package_graph,
            evm_verify_artifact,
            evm_default_artifact_dir,
            evm_default_build_dir,
            evm_build_graph,
            evm_verify_build_command,
            evm_plan_command,
            evm_deploy_command,
            evm_verify_receipt_command,
            evm_sign_receipt_command,
            validate_graph,
            analyze_patterns,
            get_node_definitions,
            get_node_packs,
            deploy_contract,
            debug_start,
            debug_step,
            debug_continue,
            debug_get_trace,
            query_history,
            verify_proof,
            export_audit_bundle,
            list_artifacts,
            get_artifact,
            archive_artifact,
            deployment_plan,
            monitor_compile_profile,
            monitor_contract_state,
            list_rollouts,
            get_rollout,
            create_rollout,
            deploy_rollout_slot,
            activate_rollout_slot,
            rollback_rollout,
            update_rollout_split,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

// Debug commands - using a separate mutex-guarded session
static DEBUG_SESSION: std::sync::OnceLock<Mutex<Option<DebugSession>>> = std::sync::OnceLock::new();

fn get_debug_session() -> &'static Mutex<Option<DebugSession>> {
    DEBUG_SESSION.get_or_init(|| Mutex::new(None))
}

#[tauri::command]
fn debug_start(graph: VisualGraph) -> Result<DebugStartResponse, String> {
    let mut registry = NodeRegistry::new();
    for def in builtin_node_definitions() {
        registry.register_node(def);
    }

    let session = DebugSession::new(graph, registry);
    let mut guard = get_debug_session()
        .lock()
        .map_err(|_| "Debug mutex poisoned")?;
    *guard = Some(session);

    Ok(DebugStartResponse {
        success: true,
        state: "paused".to_string(),
        total_steps: 0,
        current_step: 0,
        error: None,
    })
}

#[tauri::command]
fn debug_step() -> Result<DebugStepResponse, String> {
    let guard = get_debug_session()
        .lock()
        .map_err(|_| "Debug mutex poisoned")?;
    let session = guard.as_ref().ok_or("Debug session not started")?;

    let trace = session.get_trace();
    let current = session.get_variables();

    Ok(DebugStepResponse {
        success: true,
        state: "stepping".to_string(),
        current_step: trace.len(),
        total_steps: trace.len(),
        variables: current.clone(),
        error: None,
    })
}

#[tauri::command]
fn debug_continue() -> Result<DebugStepResponse, String> {
    let guard = get_debug_session()
        .lock()
        .map_err(|_| "Debug mutex poisoned")?;
    let session = guard.as_ref().ok_or("Debug session not started")?;

    let trace = session.get_trace();
    let current = session.get_variables();

    Ok(DebugStepResponse {
        success: true,
        state: "finished".to_string(),
        current_step: trace.len(),
        total_steps: trace.len(),
        variables: current.clone(),
        error: None,
    })
}

#[tauri::command]
fn debug_get_trace() -> Result<DebugTraceResponse, String> {
    let guard = get_debug_session()
        .lock()
        .map_err(|_| "Debug mutex poisoned")?;
    let session = guard.as_ref().ok_or("Debug session not started")?;

    let trace = session.get_trace();
    let total_gas: u64 = trace.iter().map(|s| s.gas_consumed).sum();

    Ok(DebugTraceResponse {
        success: true,
        trace: trace.to_vec(),
        total_gas,
        success_at_end: trace.iter().all(|s| s.error.is_none()),
        error: None,
    })
}

#[tauri::command]
async fn query_history(
    state: State<'_, AppState>,
    contract_address: String,
    query_type: String,
    chain_id: Option<String>,
) -> Result<serde_json::Value, String> {
    let client_guard = lock_mut(&state.chrononode_client)?;
    let client = client_guard
        .as_ref()
        .ok_or("ChronoNode client not initialized")?;

    let chain_id = match chain_id
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    {
        Some(chain_id) => chain_id,
        None => match std::env::var("CANVAS_CHRONONODE_CHAIN")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
        {
            Some(chain_id) => chain_id,
            None => {
                let chains = client
                    .list_chains(Some(1), Some(100))
                    .map_err(|error| error.to_string())?;
                chains
                    .as_array()
                    .and_then(|chains| chains.first())
                    .and_then(|chain| chain.get("chain_id"))
                    .and_then(|chain| chain.as_str())
                    .map(str::to_string)
                    .ok_or_else(|| {
                        "ChronoNode has no indexed chains; set CANVAS_CHRONONODE_CHAIN".to_string()
                    })?
            }
        },
    };

    match query_type.as_str() {
        "blocks" => client
            .get_block_range(&chain_id, 0, 100)
            .map_err(|error| error.to_string()),
        "transactions" => client
            .get_tx_by_sender(&chain_id, &contract_address)
            .map_err(|error| error.to_string()),
        "events" => client
            .get_events(&chain_id, "DormancyOracleResult")
            .map_err(|error| error.to_string()),
        _ => Err("Invalid query type".to_string()),
    }
}

#[tauri::command]
async fn verify_proof(
    state: State<'_, AppState>,
    proof: serde_json::Value,
) -> Result<bool, String> {
    let client_guard = lock_mut(&state.chrononode_client)?;
    let client = client_guard
        .as_ref()
        .ok_or("ChronoNode client not initialized")?;

    client.verify_proof(proof).map_err(|e| e.to_string())
}

fn build_artifact_record(
    graph: &VisualGraph,
    build_output: &ArtifactBuildOutput,
) -> CanvasResult<ArtifactRecord> {
    let wasm_bytes = std::fs::read(&build_output.wasm_path).map_err(CanvasError::Io)?;
    let wasm_hash = hash_bytes_prefixed(&wasm_bytes);
    let abi: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&build_output.abi_path).map_err(CanvasError::Io)?,
    )
    .map_err(CanvasError::Serialization)?;
    let manifest: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&build_output.manifest_path).map_err(CanvasError::Io)?,
    )
    .map_err(CanvasError::Serialization)?;
    let safety_report: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&build_output.safety_report_path).map_err(CanvasError::Io)?,
    )
    .map_err(CanvasError::Serialization)?;
    let canonical_graph: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&build_output.canonical_graph_path).map_err(CanvasError::Io)?,
    )
    .map_err(CanvasError::Serialization)?;

    let mut wit_entries: Vec<_> = std::fs::read_dir(&build_output.wit_dir)
        .map_err(CanvasError::Io)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(CanvasError::Io)?;
    wit_entries.sort_by_key(|entry| entry.file_name());
    let mut wit_files = Vec::new();
    for entry in wit_entries {
        if !entry.file_type().map_err(CanvasError::Io)?.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let content = std::fs::read_to_string(entry.path()).map_err(CanvasError::Io)?;
        wit_files.push(WitFileEntry { name, content });
    }

    let graph_hash = canonical_graph_hash(graph)?;
    let manifest_hash = hash_value_prefixed(&canonicalize_json_value(&manifest))?;
    let safety_report_hash = hash_value_prefixed(&canonicalize_json_value(&safety_report))?;
    let name = manifest
        .get("name")
        .and_then(|value| value.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| graph.name.clone());
    let wit_package = manifest
        .pointer("/abi/wit_package")
        .and_then(|value| value.as_str())
        .unwrap_or("baals:contract@1.0.0")
        .to_string();
    let wit_hash = manifest
        .pointer("/abi/wit_hash")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .to_string();
    let updated_at = manifest
        .get("created_at")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .to_string();

    let archive_pointer = manifest
        .pointer("/archive/chrononode_pointer")
        .and_then(|value| value.as_str())
        .filter(|pointer| !pointer.is_empty())
        .map(str::to_string);
    let checkpoint_id = manifest
        .pointer("/archive/checkpoint_id")
        .and_then(|value| value.as_str())
        .filter(|id| !id.is_empty())
        .map(str::to_string);
    let archive = if archive_pointer.is_some() {
        ArchiveInfo {
            status: "archived".to_string(),
            storage_pointer: archive_pointer,
            content_hash: None,
            checkpoint_id,
        }
    } else {
        ArchiveInfo {
            status: "not_archived".to_string(),
            storage_pointer: None,
            content_hash: None,
            checkpoint_id: None,
        }
    };

    let mut node_types: Vec<String> = graph.nodes.iter().map(|n| n.node_type.clone()).collect();
    node_types.sort();
    node_types.dedup();
    let lock_json = serde_json::json!({
        "schema_version": "canvas.graph.lock.v1",
        "graph_schema_version": graph.schema_version,
        "project_name": graph.name,
        "target_adapter": graph.metadata.get("target_adapter").cloned().unwrap_or_else(|| "baals".to_string()),
        "graph_canonicalization": GRAPH_CANONICALIZATION,
        "node_count": graph.nodes.len(),
        "connection_count": graph.connections.len(),
        "node_types": node_types,
        "compiler": {
            "name": env!("CARGO_PKG_NAME"),
            "version": canvas_contracts::VERSION,
        },
        "graph_hash": graph_hash,
        "wasm_hash": wasm_hash,
    });
    let validation_report = serde_json::json!({
        "schema_version": "canvas.validation.v1",
        "graph_hash": graph_hash,
        "is_valid": safety_report.get("status").and_then(|v| v.as_str()) == Some("pass"),
        "warnings": safety_report.get("warnings").cloned().unwrap_or_else(|| serde_json::json!([])),
        "errors": safety_report.get("errors").cloned().unwrap_or_else(|| serde_json::json!([])),
    });

    Ok(ArtifactRecord {
        id: wasm_hash.clone(),
        name,
        graph_hash,
        wasm_hash,
        manifest_hash,
        safety_report_hash,
        wit_package,
        wit_hash,
        updated_at,
        wasm_size_bytes: wasm_bytes.len(),
        wasm_bytes: hex::encode(&wasm_bytes),
        abi,
        manifest,
        safety_report,
        canonical_graph,
        wit_files,
        lock: lock_json,
        validation_report,
        archive,
        archive_path: None,
    })
}

#[tauri::command]
async fn export_audit_bundle(
    state: State<'_, AppState>,
    graph: VisualGraph,
) -> Result<serde_json::Value, String> {
    let config = Config::default();
    let temp_dir = std::env::temp_dir().join(format!(
        "canvas-audit-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos()
    ));
    let build_output =
        build_artifact_bundle(&graph, &config, &temp_dir).map_err(|e| e.to_string())?;
    let archive_path = temp_dir.with_extension("canvasbundle.tar.zst");
    let record = (|| -> CanvasResult<ArtifactRecord> {
        let mut record = build_artifact_record(&graph, &build_output)?;
        pack_artifact_bundle(&build_output.output_dir, &archive_path)?;
        record.archive_path = Some(archive_path.to_string_lossy().to_string());
        Ok(record)
    })();
    let _ = std::fs::remove_dir_all(&temp_dir);
    let record = record.map_err(|e| e.to_string())?;

    {
        let mut registry = lock_mut(&state.registry)?;
        if let Some(existing) = registry.iter_mut().find(|item| item.id == record.id) {
            if let Some(old_path) = &existing.archive_path {
                if old_path.as_str() != record.archive_path.as_deref().unwrap_or("") {
                    let _ = std::fs::remove_file(old_path);
                }
            }
            *existing = record.clone();
        } else {
            registry.push(record.clone());
        }
    }
    serde_json::to_value(&record).map_err(|e| e.to_string())
}

#[tauri::command]
fn list_artifacts(state: State<'_, AppState>) -> Result<Vec<ArtifactSummary>, String> {
    let registry = lock_mut(&state.registry)?;
    let mut summaries: Vec<ArtifactSummary> =
        registry.iter().map(ArtifactRecord::summary).collect();
    summaries.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.wasm_hash.cmp(&b.wasm_hash))
    });
    Ok(summaries)
}

#[tauri::command]
fn get_artifact(state: State<'_, AppState>, id: String) -> Result<ArtifactRecord, String> {
    let registry = lock_mut(&state.registry)?;
    registry
        .iter()
        .rev()
        .find(|record| {
            record.id == id
                || record.graph_hash == id
                || record.wasm_hash == id
                || record.manifest_hash == id
                || record.safety_report_hash == id
                || record.wit_package == id
        })
        .cloned()
        .ok_or_else(|| {
            format!(
                "No built artifact found for `{id}`. Generate an audit bundle in the editor first."
            )
        })
}

#[tauri::command]
async fn archive_artifact(
    state: State<'_, AppState>,
    graph_hash: String,
) -> Result<ArchiveInfo, String> {
    let archive_path = {
        let registry = lock_mut(&state.registry)?;
        let record = registry
            .iter()
            .rev()
            .find(|record| record.graph_hash == graph_hash || record.id == graph_hash)
            .ok_or_else(|| format!("No built artifact found for `{graph_hash}`"))?;
        record.archive_path.clone().ok_or_else(|| {
            "No packed archive is available for this artifact; rebuild the audit bundle."
                .to_string()
        })?
    };
    let config = Config::default();
    let env_url = std::env::var("CANVAS_CHRONONODE_URL").ok();
    let chrononode_url = resolve_archive_chrononode_url(
        None,
        config.chrononode.api_url.as_deref(),
        env_url.as_deref(),
    )
    .map_err(|e| e.to_string())?;
    let result = submit_artifact_bundle(std::path::Path::new(&archive_path), &chrononode_url)
        .map_err(|e| e.to_string())?;
    let archive = ArchiveInfo {
        status: "archived".to_string(),
        storage_pointer: Some(result.storage_pointer.clone()),
        content_hash: Some(result.content_hash.clone()),
        checkpoint_id: result.checkpoint_id.clone(),
    };

    let mut registry = lock_mut(&state.registry)?;
    if let Some(record) = registry
        .iter_mut()
        .rev()
        .find(|record| record.graph_hash == graph_hash || record.id == graph_hash)
    {
        record.archive = archive.clone();
    }
    Ok(archive)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read};

    fn graph_fixture(name: &str) -> VisualGraph {
        let content = match name {
            "simple_arithmetic" => include_str!("../../../tests/fixtures/simple_arithmetic.json"),
            "dormancy_oracle" => include_str!("../../../tests/fixtures/dormancy_oracle.json"),
            other => panic!("unknown graph fixture {other}"),
        };
        serde_json::from_str(content).expect("fixture must deserialize as VisualGraph")
    }

    #[test]
    fn evm_compile_graph_command_returns_source_hashes_and_notes() {
        let response = evm_compile_graph(graph_fixture("simple_arithmetic"))
            .expect("simple arithmetic graph must generate Solidity");
        assert_eq!(response.contract_name, "CanvasSimple_Arithmetic");
        assert!(response.source.contains("function main()"));
        assert!(response.source.contains("pragma solidity ^0.8.30;"));
        assert_eq!(response.backend_schema, EVM_BACKEND_SCHEMA);
        assert_eq!(response.solidity_pragma, SOLIDITY_PRAGMA);
        assert_eq!(response.source_size_bytes, response.source.len());
        assert_eq!(
            response.source_sha256,
            hash_bytes_prefixed(response.source.as_bytes())
        );
        assert!(response.core_ir_hash.starts_with("sha256:"));
        assert!(response.graph_hash.starts_with("sha256:"));
        assert!(!response.lowering_notes.is_empty());
        assert_eq!(
            response.graph_hash,
            canonical_graph_hash(&graph_fixture("simple_arithmetic")).unwrap()
        );
    }

    #[test]
    fn evm_compile_graph_command_reports_backend_refusal() {
        let error = evm_compile_graph(graph_fixture("dormancy_oracle"))
            .expect_err("dormancy_oracle uses EVM-refused VerifySignature");
        assert!(
            error.contains("EVM Solidity back end"),
            "refusal should identify the EVM back end: {error}"
        );
    }

    #[test]
    fn evm_package_and_verify_commands_roundtrip_and_reject_tampering() {
        let root =
            std::env::temp_dir().join(format!("canvas-evm-tauri-package-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let out = root.join("bundle");
        let out_string = out.to_string_lossy().into_owned();
        let response = evm_package_graph(graph_fixture("simple_arithmetic"), out_string.clone())
            .expect("desktop package command must write a source artifact");
        assert_eq!(response.manifest.contract_name, "CanvasSimple_Arithmetic");
        assert_eq!(response.manifest.input_kind, "graph");
        assert_eq!(
            response.files,
            vec![
                "contract.sol".to_string(),
                "core.json".to_string(),
                "core.cbor".to_string(),
                "canvas.evm-artifact.json".to_string(),
            ]
        );
        for file in &response.files {
            assert!(out.join(file).is_file(), "missing artifact file {file}");
        }
        assert_eq!(
            response.manifest_path,
            out.join("canvas.evm-artifact.json")
                .to_string_lossy()
                .into_owned()
        );
        let report = evm_verify_artifact(response.manifest_path.clone())
            .expect("packaged artifact must verify");
        assert!(report.verified);
        assert_eq!(report.checks.len(), 7);
        assert_eq!(report.contract_name, "CanvasSimple_Arithmetic");
        assert_eq!(report.core_ir_hash, response.manifest.core_ir_hash);
        assert_eq!(report.source_sha256, response.manifest.source_sha256);

        let sentinel = out.join("keep-me.txt");
        std::fs::write(&sentinel, "keep").unwrap();
        let error = evm_package_graph(graph_fixture("simple_arithmetic"), out_string.clone())
            .expect_err("non-empty output must be refused");
        assert!(error.contains("not empty"), "unexpected error: {error}");
        assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "keep");
        std::fs::remove_file(&sentinel).unwrap();

        let source_path = out.join("contract.sol");
        let mut source = std::fs::read(&source_path).unwrap();
        source.extend_from_slice(b"\n// tampered\n");
        std::fs::write(&source_path, source).unwrap();
        let error = evm_verify_artifact(response.manifest_path).expect_err("tampering must fail");
        assert!(
            error.contains("contract.sol"),
            "tamper error should identify contract.sol: {error}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn evm_default_artifact_dir_sanitizes_contract_name() {
        let directory = evm_default_artifact_dir("Canvas/../Evil?".to_string()).unwrap();
        assert!(
            directory.ends_with("CanvasEvil.evm"),
            "unsafe characters must be removed from the folder name: {directory}"
        );
        let empty = evm_default_artifact_dir(String::new()).unwrap();
        assert!(
            empty.ends_with("contract.evm"),
            "empty names must fall back to contract.evm: {empty}"
        );
        let build = evm_default_build_dir("CanvasSimple_Arithmetic".to_string()).unwrap();
        assert!(
            build.ends_with("CanvasSimple_Arithmetic.build"),
            "build folder must use the .build extension: {build}"
        );
    }

    fn evm_toolchain_ready() -> bool {
        let helper = canvas_contracts::evm::default_evm_solc_script();
        let harness = canvas_contracts::evm::default_evm_harness_script();
        let node_modules = helper
            .parent()
            .and_then(|scripts| scripts.parent())
            .map(|frontend| frontend.join("node_modules"))
            .unwrap_or_default();
        let node_ready = std::process::Command::new("node")
            .arg("--version")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false);
        helper.is_file()
            && harness.is_file()
            && node_modules.join("solc").exists()
            && node_modules.join("@ethereumjs/evm").exists()
            && node_ready
    }

    fn evm_deploy_toolchain_ready() -> bool {
        if !evm_toolchain_ready() {
            return false;
        }
        let helper = canvas_contracts::evm::default_evm_tx_script();
        let scripts = match helper.parent() {
            Some(scripts) => scripts,
            None => return false,
        };
        let mock = scripts.join("evm_mock_rpc.cjs");
        let frontend = match scripts.parent() {
            Some(frontend) => frontend,
            None => return false,
        };
        let node_ready = std::process::Command::new("node")
            .arg("-e")
            .arg("require.resolve('@ethereumjs/tx'); require.resolve('@ethereumjs/common'); require.resolve('@ethereumjs/util')")
            .current_dir(frontend)
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false);
        helper.is_file() && mock.is_file() && node_ready
    }

    struct DeployMockRpc {
        child: std::process::Child,
        url: String,
    }

    impl DeployMockRpc {
        fn start(config_path: &std::path::Path) -> Self {
            let script = canvas_contracts::evm::default_evm_tx_script()
                .parent()
                .expect("tx helper scripts directory")
                .join("evm_mock_rpc.cjs");
            let mut child = std::process::Command::new("node")
                .arg(script)
                .arg(config_path)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .expect("spawn mock JSON-RPC server");
            let stdout = child.stdout.take().expect("mock stdout");
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            let read = reader.read_line(&mut line).expect("read mock URL");
            if read == 0 || line.trim().is_empty() {
                let mut stderr = String::new();
                if let Some(mut pipe) = child.stderr.take() {
                    let _ = pipe.read_to_string(&mut stderr);
                }
                let _ = child.kill();
                let _ = child.wait();
                panic!("mock JSON-RPC server did not start: {stderr}");
            }
            let value: serde_json::Value = serde_json::from_str(line.trim())
                .unwrap_or_else(|error| panic!("mock URL line is not JSON: {error}: {line}"));
            let url = value["url"]
                .as_str()
                .expect("mock startup JSON must contain url")
                .to_string();
            Self { child, url }
        }
    }

    impl Drop for DeployMockRpc {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    #[test]
    fn evm_build_and_verify_commands_roundtrip_with_pinned_solc() {
        if !evm_toolchain_ready() {
            eprintln!("skipping Tauri EVM build test: pinned solc/Node unavailable");
            return;
        }
        let root =
            std::env::temp_dir().join(format!("canvas-evm-tauri-build-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let out = root.join("build");
        let response = evm_build_graph(
            graph_fixture("simple_arithmetic"),
            out.to_string_lossy().into_owned(),
        )
        .expect("desktop build command must compile with pinned solc");
        assert_eq!(response.manifest.contract_name, "CanvasSimple_Arithmetic");
        assert!(response.manifest.compiler.version.starts_with("0.8.30"));
        assert_eq!(response.manifest.compiler.optimizer_enabled, false);
        assert_eq!(response.manifest.compiler.optimizer_runs, 200);
        assert_eq!(response.manifest.compiler.evm_version, "cancun");
        assert_eq!(response.files.len(), 8);
        for file in &response.files {
            assert!(out.join(file).is_file(), "missing build file {file}");
        }
        let abi: serde_json::Value =
            serde_json::from_slice(&std::fs::read(out.join("contract.abi.json")).unwrap()).unwrap();
        assert!(abi.is_array());
        assert!(std::fs::read_to_string(out.join("contract.bytecode.hex"))
            .unwrap()
            .starts_with("0x"));
        let report = evm_verify_build_command(response.manifest_path.clone())
            .expect("built artifact must recompile and verify");
        assert!(report.verified);
        assert_eq!(report.checks.len(), 10);
        assert_eq!(report.compiler_version, response.manifest.compiler.version);
        assert_eq!(report.bytecode_bytes, response.manifest.bytecode_bytes);
        assert_eq!(report.abi_sha256, response.manifest.abi_sha256);

        let abi_path = out.join("contract.abi.json");
        let mut abi_bytes = std::fs::read(&abi_path).unwrap();
        abi_bytes.extend_from_slice(b"\n");
        std::fs::write(&abi_path, abi_bytes).unwrap();
        let error = evm_verify_build_command(response.manifest_path)
            .expect_err("tampered ABI must fail verification");
        assert!(
            error.contains("contract.abi.json"),
            "tamper error should identify contract.abi.json: {error}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn evm_plan_command_runs_local_dry_run_without_broadcast() {
        if !evm_toolchain_ready() {
            eprintln!("skipping Tauri EVM plan test: pinned solc/Node unavailable");
            return;
        }
        let root =
            std::env::temp_dir().join(format!("canvas-evm-tauri-plan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let out = root.join("build");
        let response = evm_build_graph(
            graph_fixture("simple_arithmetic"),
            out.to_string_lossy().into_owned(),
        )
        .expect("desktop build command must compile");
        let plan = evm_plan_command(response.manifest_path.clone(), None)
            .expect("desktop plan command must dry-run the built bytecode");
        assert_eq!(plan.schema, "canvas.evm-deployment-plan.v1");
        assert_eq!(plan.build_schema, "canvas.evm-build.v1");
        assert_eq!(plan.contract_name, "CanvasSimple_Arithmetic");
        assert_eq!(plan.network, "local-ethereumjs");
        assert_eq!(plan.hardfork, "cancun");
        assert!(!plan.broadcast);
        assert_eq!(plan.deployer, "0x00000000000000000000000000000000000000ee");
        assert_eq!(plan.local_contract_address.len(), 42);
        assert_ne!(plan.local_contract_address, plan.deployer);
        assert!(plan.gas_used > 21_000 && plan.gas_used < 30_000_000);
        assert_eq!(plan.bytecode_sha256, response.manifest.bytecode_sha256);
        assert_eq!(
            plan.deployed_runtime_sha256,
            response.manifest.runtime_bytecode_sha256
        );
        assert_eq!(
            plan.deployed_runtime_bytes,
            response.manifest.runtime_bytecode_bytes
        );
        assert_eq!(
            plan.runtime_bytecode_sha256,
            response.manifest.runtime_bytecode_sha256
        );
        assert!(plan.runtime_matches_build);
        assert!(plan
            .notes
            .iter()
            .any(|note| note.contains("no transaction is signed")));

        let custom = evm_plan_command(
            response.manifest_path.clone(),
            Some("0x0000000000000000000000000000000000001234".to_string()),
        )
        .expect("custom deployer dry-run must succeed");
        assert_eq!(
            custom.deployer,
            "0x0000000000000000000000000000000000001234"
        );
        assert_ne!(custom.local_contract_address, plan.local_contract_address);
        assert!(!custom.broadcast);

        let error = evm_plan_command(response.manifest_path, Some("not-an-address".to_string()))
            .expect_err("invalid deployer must be refused");
        assert!(error.contains("deployer must be a 0x-prefixed 20-byte hex address"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn evm_deploy_command_broadcasts_to_mock_rpc_and_writes_verified_receipt() {
        if !evm_deploy_toolchain_ready() {
            eprintln!("skipping Tauri EVM deploy test: Node/solc/@ethereumjs unavailable");
            return;
        }
        let root =
            std::env::temp_dir().join(format!("canvas-evm-tauri-deploy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let out = root.join("build");
        let response = evm_build_graph(
            graph_fixture("simple_arithmetic"),
            out.to_string_lossy().into_owned(),
        )
        .expect("desktop build command must compile");
        let manifest = response.manifest_path.clone();
        let runtime = std::fs::read_to_string(out.join("contract.runtime.hex"))
            .unwrap()
            .trim()
            .to_string();
        let bytecode = std::fs::read_to_string(out.join("contract.bytecode.hex"))
            .unwrap()
            .trim()
            .to_string();
        let key_path = root.join("deploy.key");
        std::fs::write(&key_path, format!("0x{}", "11".repeat(32))).unwrap();
        let capture_path = root.join("capture.json");
        let config_path = root.join("mock.json");
        let config = serde_json::json!({
            "chainId": 31337,
            "nonce": 0,
            "maxPriorityFeePerGas": "1000000000",
            "baseFeePerGas": "1000000000",
            "gasEstimate": 250000,
            "gasUsed": 210000,
            "pendingReceiptCalls": 1,
            "headBlockNumber": 17,
            "headBlockIncrement": 2,
            "finalizedBlockNumber": 16,
            "finalizedBlockIncrement": 2,
            "finalizedBlockHash": format!("0x{}", "cd".repeat(32)),
            "runtimeCode": runtime,
            "captureFile": capture_path.to_string_lossy(),
        });
        std::fs::write(&config_path, serde_json::to_string_pretty(&config).unwrap()).unwrap();
        let mock = DeployMockRpc::start(&config_path);
        let receipt_path = out.join("canvas.evm-deployment-receipt.json");
        let mock_url = mock.url.clone();
        let key_string = key_path.to_string_lossy().into_owned();
        let manifest_for_request = manifest.clone();
        let make_request = |chain_id: u64| EvmDeployRequest {
            manifest: manifest_for_request.clone(),
            rpc_url: Some(mock_url.clone()),
            chain_id: Some(chain_id),
            private_key_env: None,
            private_key_file: Some(key_string.clone()),
            nonce: None,
            gas_limit: None,
            max_fee_per_gas: None,
            max_priority_fee_per_gas: None,
            receipt_timeout_seconds: Some(10),
            confirmations: Some(3),
            finalized: Some(true),
            finality_timeout_seconds: Some(10),
            receipt_out: None,
            trusted_signers: None,
            solc_script: None,
            tx_script: None,
        };

        let error = tauri::async_runtime::block_on(evm_deploy_command(make_request(1)))
            .expect_err("wrong chain id must fail before broadcasting");
        assert!(
            error.contains("chain id mismatch"),
            "unexpected wrong-chain error: {error}"
        );
        assert!(!receipt_path.exists());

        let report = tauri::async_runtime::block_on(evm_deploy_command(make_request(31337)))
            .expect("desktop deploy command must succeed against mock RPC");
        assert_eq!(report.schema, "canvas.evm-deploy-report.v1");
        assert_eq!(
            report.receipt_path,
            receipt_path.to_string_lossy().into_owned()
        );
        assert!(receipt_path.is_file());
        let receipt = &report.receipt;
        assert_eq!(receipt.schema, "canvas.evm-deployment-receipt.v1");
        assert_eq!(receipt.build_schema, "canvas.evm-build.v1");
        assert_eq!(receipt.chain_id, 31337);
        assert_eq!(receipt.transaction_type, "eip-1559");
        assert_eq!(
            receipt.deployer,
            "0x19e7e376e7c213b7e7e7e46cc70a5dd086daff2a"
        );
        assert_eq!(
            receipt.contract_address,
            "0xae519fc2ba8e6ffe6473195c092bf1bae986ff90"
        );
        assert_eq!(receipt.nonce, 0);
        assert_eq!(receipt.gas_used, 210000);
        assert_eq!(receipt.gas_limit, 250000);
        assert_eq!(receipt.max_fee_per_gas_wei, "3000000000");
        assert_eq!(receipt.max_priority_fee_per_gas_wei, "1000000000");
        assert_eq!(
            receipt.effective_gas_price_wei.as_deref(),
            Some("2000000000")
        );
        assert_eq!(receipt.block_number, 17);
        assert_eq!(receipt.block_hash, format!("0x{}", "ab".repeat(32)));
        assert_eq!(receipt.confirmations, 3);
        assert_eq!(receipt.required_confirmations, 3);
        assert!(receipt.finalized);
        assert_eq!(receipt.finalized_block_number, Some(18));
        assert_eq!(
            receipt.finalized_block_hash.as_deref(),
            Some(format!("0x{}", "cd".repeat(32)).as_str())
        );
        assert!(receipt.confirmed);
        assert!(receipt.on_chain_code_verified);
        assert!(receipt.runtime_matches_build);
        assert_eq!(
            receipt.deployed_runtime_bytes,
            response.manifest.runtime_bytecode_bytes
        );
        assert_eq!(
            receipt.deployed_runtime_sha256,
            response.manifest.runtime_bytecode_sha256
        );
        let manifest_value =
            canvas_contracts::evm::read_evm_build_manifest(std::path::Path::new(&manifest))
                .unwrap();
        assert_eq!(
            receipt.build_manifest_sha256,
            canvas_contracts::evm::evm_build_manifest_sha256(&manifest_value).unwrap()
        );
        let receipt_file: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&receipt_path).unwrap()).unwrap();
        assert_eq!(receipt_file, serde_json::to_value(receipt).unwrap());
        let receipt_text = std::fs::read_to_string(&receipt_path).unwrap();
        assert!(!receipt_text.contains(&"11".repeat(32)));
        assert!(!receipt_text.contains(&mock_url));
        assert!(!receipt_text.contains("rawTransaction"));
        assert_eq!(receipt.notes.len(), 5);

        let capture: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&capture_path).unwrap()).unwrap();
        let calls: Vec<&str> = capture["calls"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect();
        assert_eq!(calls.first().copied(), Some("eth_chainId"));
        assert_eq!(
            calls
                .iter()
                .filter(|method| **method == "eth_sendRawTransaction")
                .count(),
            1
        );
        assert!(calls.contains(&"eth_getTransactionCount"));
        assert!(calls.contains(&"eth_estimateGas"));
        assert!(calls.contains(&"eth_blockNumber"));
        assert!(calls.contains(&"eth_getCode"));
        assert_eq!(capture["receiptPolls"], 2);
        assert_eq!(capture["headPolls"], 2);
        assert_eq!(capture["finalizedPolls"], 2);
        assert_eq!(capture["receiptBlockLookups"], 1);
        assert_eq!(capture["codeFor"], receipt.contract_address.as_str());
        assert_eq!(capture["tx"]["sender"], receipt.deployer.as_str());
        assert_eq!(capture["tx"]["chainId"], "31337");
        assert_eq!(capture["tx"]["nonce"], "0");
        assert_eq!(capture["tx"]["data"], bytecode.as_str());
        assert_eq!(
            capture["tx"]["computedHash"],
            receipt.transaction_hash.as_str()
        );
        assert_eq!(
            capture["tx"]["computedContractAddress"],
            receipt.contract_address.as_str()
        );
        assert!(capture["tx"]["raw"].as_str().unwrap().starts_with("0x02"));
        assert!(!receipt_text.contains(capture["tx"]["raw"].as_str().unwrap()));

        let verify_request =
            |rpc_url: Option<String>, trusted_signers: Option<String>| EvmVerifyReceiptRequest {
                receipt: receipt_path.to_string_lossy().into_owned(),
                manifest: Some(manifest.clone()),
                rpc_url,
                chain_id: Some(31337),
                confirmations: None,
                finalized: None,
                finality_timeout_seconds: Some(5),
                solc_script: None,
                tx_script: None,
                trusted_signers,
            };
        let offline =
            tauri::async_runtime::block_on(evm_verify_receipt_command(verify_request(None, None)))
                .expect("offline receipt verification must succeed");
        assert_eq!(offline.schema, "canvas.evm-receipt-verify.v1");
        assert!(offline.verified);
        assert_eq!(offline.mode, "offline");
        assert!(offline.rpc.is_none());
        assert_eq!(offline.checks.len(), 4);
        assert_eq!(offline.notes.len(), 3);
        assert_eq!(offline.receipt, report.receipt);

        let online = tauri::async_runtime::block_on(evm_verify_receipt_command(verify_request(
            Some(mock_url.clone()),
            None,
        )))
        .expect("online receipt verification must succeed against the mock RPC");
        assert_eq!(online.mode, "json-rpc");
        assert!(online.verified);
        assert_eq!(online.checks.len(), 11);
        assert_eq!(online.receipt, report.receipt);
        let rpc = online
            .rpc
            .as_ref()
            .expect("online report must include RPC checks");
        assert_eq!(rpc.chain_id, 31337);
        assert_eq!(rpc.transaction_hash, receipt.transaction_hash);
        assert_eq!(rpc.transaction_status, 1);
        assert_eq!(rpc.block_number, 17);
        assert_eq!(rpc.block_hash, format!("0x{}", "ab".repeat(32)));
        assert_eq!(rpc.from, receipt.deployer);
        assert_eq!(rpc.contract_address, receipt.contract_address);
        assert_eq!(rpc.gas_used, 210000);
        assert_eq!(rpc.effective_gas_price_wei.as_deref(), Some("2000000000"));
        assert_eq!(rpc.code_block_tag, "0x11");
        assert_eq!(rpc.code_bytes, response.manifest.runtime_bytecode_bytes);
        assert_eq!(rpc.code_sha256, response.manifest.runtime_bytecode_sha256);
        assert_eq!(rpc.canonical_block_number, 17);
        assert_eq!(rpc.canonical_block_hash, format!("0x{}", "ab".repeat(32)));
        assert_eq!(rpc.confirmations, 5);
        assert_eq!(rpc.required_confirmations, 3);
        assert!(rpc.finality_verified);
        assert_eq!(rpc.finalized_block_number, Some(20));
        assert_eq!(
            rpc.finalized_block_hash.as_deref(),
            Some(format!("0x{}", "cd".repeat(32)).as_str())
        );
        assert_eq!(rpc.checks.len(), 7);
        let capture_after: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&capture_path).unwrap()).unwrap();
        let calls_after: Vec<&str> = capture_after["calls"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect();
        assert_eq!(
            &calls_after[calls.len()..],
            &[
                "eth_chainId",
                "eth_getTransactionReceipt",
                "eth_blockNumber",
                "eth_getBlockByNumber",
                "eth_getBlockByNumber",
                "eth_getBlockByNumber",
                "eth_getCode",
            ]
        );
        assert_eq!(capture_after["receiptPolls"], 3);
        assert_eq!(capture_after["headPolls"], 3);
        assert_eq!(capture_after["finalizedPolls"], 3);
        assert_eq!(capture_after["receiptBlockLookups"], 2);
        assert_eq!(capture_after["codeCalls"], 2);
        assert_eq!(capture_after["codeFor"], receipt.contract_address.as_str());

        // Desktop receipt signing: generate a publisher key pair, sign the
        // receipt through the Tauri command and verify it online under trust.
        let signer = canvas_contracts::artifact::generate_signer("receipt-publisher");
        let ed_key_path = root.join("receipt-ed.key");
        let pq_key_path = root.join("receipt-pq.key");
        std::fs::write(&ed_key_path, format!("{}\n", signer.ed25519_seed_hex)).unwrap();
        std::fs::write(&pq_key_path, format!("{}\n", signer.ml_dsa_65_seed_hex)).unwrap();
        let policy_path = root.join("receipt-trust.json");
        let policy = serde_json::json!({
            "signers": [{
                "name": "receipt-publisher",
                "ed25519": &signer.trusted.ed25519,
                "ml_dsa_65": &signer.trusted.ml_dsa_65,
            }]
        });
        std::fs::write(&policy_path, serde_json::to_string_pretty(&policy).unwrap()).unwrap();
        let policy_string = policy_path.to_string_lossy().into_owned();

        let unsigned_error = tauri::async_runtime::block_on(evm_verify_receipt_command(
            verify_request(None, Some(policy_string.clone())),
        ))
        .expect_err("trust policy must reject an unsigned receipt");
        assert!(
            unsigned_error
                .contains("is not signed: missing canvas.evm-deployment-receipt.sig.json"),
            "unexpected unsigned-trust error: {unsigned_error}"
        );

        let missing_key = evm_sign_receipt_command(EvmSignReceiptRequest {
            receipt: receipt_path.to_string_lossy().into_owned(),
            key_env: None,
            key_file: None,
            pq_key_env: None,
            pq_key_file: None,
            classical_only: Some(false),
        })
        .expect_err("receipt signing needs a key source");
        assert!(
            missing_key.contains("Provide keyEnv or keyFile"),
            "unexpected missing-key error: {missing_key}"
        );

        let signed = evm_sign_receipt_command(EvmSignReceiptRequest {
            receipt: receipt_path.to_string_lossy().into_owned(),
            key_env: None,
            key_file: Some(ed_key_path.to_string_lossy().into_owned()),
            pq_key_env: None,
            pq_key_file: Some(pq_key_path.to_string_lossy().into_owned()),
            classical_only: Some(false),
        })
        .expect("desktop receipt signing must succeed");
        assert_eq!(signed.receipt, receipt_path.to_string_lossy());
        let expected_sidecar_path = out
            .join("canvas.evm-deployment-receipt.sig.json")
            .to_string_lossy()
            .into_owned();
        assert_eq!(signed.signature_path, expected_sidecar_path);
        let signed_ipc = serde_json::to_value(&signed).unwrap();
        assert_eq!(
            signed_ipc["signature_path"].as_str(),
            Some(expected_sidecar_path.as_str())
        );
        assert!(signed_ipc.get("signaturePath").is_none());
        assert_eq!(signed.entry.algorithm, "ed25519+ml-dsa-65");
        assert_eq!(signed.entry.public_key, signer.trusted.ed25519);
        assert_eq!(
            signed.entry.pq_public_key.as_deref(),
            Some(signer.trusted.ml_dsa_65.as_str())
        );
        let sidecar_text = std::fs::read_to_string(&signed.signature_path).unwrap();
        let sidecar: serde_json::Value = serde_json::from_str(&sidecar_text).unwrap();
        assert_eq!(sidecar["schema"], "canvas.evm-receipt.sig.v1");
        assert_eq!(
            sidecar["receipt_sha256"],
            canvas_contracts::evm::evm_deployment_receipt_sha256(receipt).unwrap()
        );
        assert_eq!(sidecar["chain_id"], 31337);
        assert_eq!(sidecar["contract_name"], "CanvasSimple_Arithmetic");
        assert_eq!(
            sidecar["contract_address"],
            receipt.contract_address.as_str()
        );
        assert_eq!(
            sidecar["transaction_hash"],
            receipt.transaction_hash.as_str()
        );
        assert_eq!(sidecar["block_hash"], receipt.block_hash.as_str());
        assert_eq!(
            sidecar["build_manifest_sha256"],
            receipt.build_manifest_sha256.as_str()
        );
        assert_eq!(sidecar["signatures"].as_array().unwrap().len(), 1);
        assert!(!sidecar_text.contains(&signer.ed25519_seed_hex));
        assert!(!sidecar_text.contains(&signer.ml_dsa_65_seed_hex));

        let signed_online = tauri::async_runtime::block_on(evm_verify_receipt_command(
            verify_request(Some(mock_url.clone()), Some(policy_string.clone())),
        ))
        .expect("trusted online receipt verification must succeed");
        assert_eq!(signed_online.mode, "json-rpc");
        assert!(signed_online.verified);
        assert_eq!(signed_online.checks.len(), 11);
        let signature = signed_online
            .signature
            .as_ref()
            .expect("trusted verification must report signature status");
        assert_eq!(
            signature.status,
            canvas_contracts::artifact::SignatureStatus::Trusted
        );
        assert_eq!(signature.signature_count, 1);
        assert_eq!(signature.hybrid_count, 1);
        assert_eq!(
            signature.trusted_signers,
            vec!["receipt-publisher".to_string()]
        );
        assert_eq!(signed_online.receipt, report.receipt);

        drop(mock);
        let _ = std::fs::remove_dir_all(&root);
    }
}
