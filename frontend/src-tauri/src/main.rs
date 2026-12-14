#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use canvas_contracts::{
    create_client, BaalsClient, Compiler, WasmRuntime,
    adapter::ChronoNodeClient,
    artifact::hash::{canonical_graph_hash, hash_bytes_prefixed, GRAPH_CANONICALIZATION},
    artifact::build_artifact_bundle,
    debugger::DebugSession,
    error::CanvasError,
    nodes::NodeRegistry,
    nodes::builtin_node_definitions,
    types::{ExecutionStep, VisualGraph},
};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use tauri::{Manager, State};

struct AppState {
    compiler: Mutex<Option<Compiler>>,
    runtime: Mutex<Option<WasmRuntime>>,
    baals_client: Mutex<Option<Box<dyn BaalsClient>>>,
    chrononode_client: Mutex<Option<Box<dyn ChronoNodeClient>>>,
}

fn lock_compiler(state: &AppState) -> Result<std::sync::MutexGuard<'_, Option<Compiler>>, String> {
    state.compiler.lock().map_err(|_| "Internal error: compiler mutex poisoned".to_string())
}

fn lock_client(state: &AppState) -> Result<std::sync::MutexGuard<'_, Option<Box<dyn BaalsClient>>>, String> {
    state.baals_client.lock().map_err(|_| "Internal error: BaaLS client mutex poisoned".to_string())
}

fn lock_mut<T>(m: &Mutex<T>) -> Result<std::sync::MutexGuard<'_, T>, String> {
    m.lock().map_err(|_| "Internal error: mutex poisoned".to_string())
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
    wasm_bytes: String, // base64-encoded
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

    match compiler.compile(&request.graph) {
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

#[tauri::command]
async fn validate_graph(
    state: State<'_, AppState>,
    graph: VisualGraph,
) -> Result<serde_json::Value, String> {
    let compiler = lock_compiler(&state)?;
    let compiler = compiler.as_ref().ok_or("Compiler not initialized")?;

    let validator = compiler.validator().map_err(|e| e.to_string())?;
    let result = validator.validate(&graph).map_err(|e| e.to_string())?;

    Ok(serde_json::to_value(result).map_err(|e| e.to_string())?)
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
    error: Option<String>,
}

#[tauri::command]
async fn deploy_contract(
    state: State<'_, AppState>,
    request: DeployRequest,
) -> Result<DeployResponse, String> {
    let client = lock_client(&state)?;
    let client = client.as_ref().ok_or("BaaLS client not initialized")?;

    match client.deploy_contract(&request.wasm_bytes, serde_json::json!({}), &request.private_key) {
        Ok(result) => Ok(DeployResponse {
            success: true,
            contract_address: result.contract_address,
            transaction_hash: result.transaction_hash,
            gas_used: result.gas_used,
            error: None,
        }),
        Err(e) => Ok(DeployResponse {
            success: false,
            contract_address: String::new(),
            transaction_hash: String::new(),
            gas_used: 0,
            error: Some(e.to_string()),
        }),
    }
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
    let registry = canvas_contracts::node_packs::NodePackRegistry::official()
        .map_err(|e| e.to_string())?;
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
    let response: Vec<NodeDefinitionResponse> = definitions.iter().map(|d| {
        NodeDefinitionResponse {
            id: d.id.clone(),
            name: d.name.clone(),
            description: d.description.clone(),
            category: d.category.clone(),
            inputs: d.inputs.iter().map(|p| PortInfo {
                name: p.name.clone(),
                value_type: format!("{:?}", p.value_type),
                required: p.required,
            }).collect(),
            outputs: d.outputs.iter().map(|p| PortInfo {
                name: p.name.clone(),
                value_type: format!("{:?}", p.value_type),
                required: p.required,
            }).collect(),
        }
    }).collect();
    Ok(response)
}

fn main() {
    tauri::Builder::default()
        .manage(AppState {
            compiler: Mutex::new(None),
            runtime: Mutex::new(None),
            baals_client: Mutex::new(None),
            chrononode_client: Mutex::new(None),
        })
        .setup(|app| {
            let config = canvas_contracts::config::Config::default();

            if let Ok(compiler) = Compiler::new(&config) {
                *lock_mut(&app.state::<AppState>().compiler).unwrap_or_else(|_| panic!("lock")) = Some(compiler);
            }
            if let Ok(runtime) = WasmRuntime::new(&config) {
                *lock_mut(&app.state::<AppState>().runtime).unwrap_or_else(|_| panic!("lock")) = Some(runtime);
            }
            if let Ok(client) = create_client(&config) {
                *lock_mut(&app.state::<AppState>().baals_client).unwrap_or_else(|_| panic!("lock")) = Some(client);
            }
            if let Ok(client) = canvas_contracts::adapter::create_chrononode_client(&config) {
                *lock_mut(&app.state::<AppState>().chrononode_client).unwrap_or_else(|_| panic!("lock")) = Some(client);
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            compile_contract,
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
    let mut guard = get_debug_session().lock().map_err(|_| "Debug mutex poisoned")?;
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
    let guard = get_debug_session().lock().map_err(|_| "Debug mutex poisoned")?;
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
    let guard = get_debug_session().lock().map_err(|_| "Debug mutex poisoned")?;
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
    let guard = get_debug_session().lock().map_err(|_| "Debug mutex poisoned")?;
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
) -> Result<serde_json::Value, String> {
    let client_guard = lock_mut(&state.chrononode_client)?;
    let client = client_guard.as_ref().ok_or("ChronoNode client not initialized")?;

    match query_type.as_str() {
        "blocks" => {
            client.get_block_range("baals-local", 0, 100).map_err(|e| e.to_string())
        }
        "transactions" => {
            client.get_tx_by_sender("baals-local", &contract_address).map_err(|e| e.to_string())
        }
        "events" => {
            client.get_events("baals-local", "DormancyOracleResult").map_err(|e| e.to_string())
        }
        _ => Err("Invalid query type".to_string()),
    }
}

#[tauri::command]
async fn verify_proof(
    state: State<'_, AppState>,
    proof: serde_json::Value,
) -> Result<bool, String> {
    let client_guard = lock_mut(&state.chrononode_client)?;
    let client = client_guard.as_ref().ok_or("ChronoNode client not initialized")?;

    client.verify_proof(proof).map_err(|e| e.to_string())
}

#[tauri::command]
async fn export_audit_bundle(
    _state: State<'_, AppState>,
    graph: VisualGraph,
) -> Result<serde_json::Value, String> {
    let config = canvas_contracts::config::Config::default();
    let temp_dir = std::env::temp_dir().join(format!(
        "canvas-audit-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos()
    ));

    let build_output = build_artifact_bundle(&graph, &config, &temp_dir).map_err(|e| e.to_string())?;

    let bundle = (|| -> Result<serde_json::Value, CanvasError> {
        let wasm_bytes = std::fs::read(&build_output.wasm_path).map_err(CanvasError::Io)?;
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

        let mut wit_files: Vec<serde_json::Value> = Vec::new();
        let mut entries: Vec<_> = std::fs::read_dir(&build_output.wit_dir)
            .map_err(CanvasError::Io)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(CanvasError::Io)?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            if !entry.file_type().map_err(CanvasError::Io)?.is_file() {
                continue;
            }
            let file_name = entry.file_name().to_string_lossy().to_string();
            let content = std::fs::read_to_string(entry.path()).map_err(CanvasError::Io)?;
            wit_files.push(serde_json::json!({
                "name": file_name,
                "content": content,
            }));
        }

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
            "graph_hash": canonical_graph_hash(&graph)?,
            "wasm_hash": hash_bytes_prefixed(&wasm_bytes),
        });

        let validation_report = serde_json::json!({
            "schema_version": "canvas.validation.v1",
            "graph_hash": canonical_graph_hash(&graph)?,
            "is_valid": safety_report.get("status").and_then(|v| v.as_str()) == Some("pass"),
            "warnings": safety_report.get("warnings").cloned().unwrap_or_else(|| serde_json::json!([])),
            "errors": safety_report.get("errors").cloned().unwrap_or_else(|| serde_json::json!([])),
        });

        Ok(serde_json::json!({
            "wasm_bytes": hex::encode(wasm_bytes),
            "abi": abi,
            "manifest": manifest,
            "safety_report": safety_report,
            "canonical_graph": canonical_graph,
            "wit_files": wit_files,
            "lock": lock_json,
            "validation_report": validation_report,
            "archive": {
                "status": "not_archived",
                "storage_pointer": null,
                "content_hash": null
            }
        }))
    })();

    let _ = std::fs::remove_dir_all(&temp_dir);

    bundle.map_err(|e| e.to_string())
}
