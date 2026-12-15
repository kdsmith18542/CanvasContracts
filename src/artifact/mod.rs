pub mod bundle;
pub mod hash;
pub mod manifest;
pub mod signing;

pub use signing::{
    generate_signer, manifest_signing_payload, safety_report_signing_payload, sign_artifact_bundle,
    sign_artifact_manifest, sign_artifact_safety_report, verify_manifest_signatures,
    verify_safety_report_signatures, SafetyReportSignatureFile, SignatureCheck, SignatureStatus,
    TrustedSigner, TrustedSigners, SAFETY_REPORT_SIG_FILE, SAFETY_REPORT_SIG_SCHEMA,
};

use std::path::{Path, PathBuf};

use crate::timestamp::UtcTimestamp;
use serde::{Deserialize, Serialize};
use sha2::Digest;

use crate::{
    abi::validate_wit_package,
    compiler::Compiler,
    config::Config,
    core::{
        graph_lowering::lower_graph,
        lean_checker::{locate_core_cli, run_lean_checker, CheckerViolation},
        schema::{check_schema_compatibility, SchemaCompatibility},
        value_flow::{analyze_value_flow, ValueFlowReport},
        wasm_backend::compile_core_contract,
        CoreContract,
    },
    error::{CanvasError, CanvasResult},
    node_packs::{resolve_lock_for_graph, NodePackLock, NodePackRegistry},
    types::VisualGraph,
    validation::{baals_wasm_v1_profile, validate_wasm_against_profile},
    wasm::WasmRuntime,
};

use self::{
    hash::{
        canonical_graph_hash, canonical_graph_json, canonical_graph_value, canonicalize_json_value,
        hash_bytes_prefixed, hash_value_prefixed, GRAPH_CANONICALIZATION,
    },
    manifest::{
        default_compiler_section, AbiSection, ArchiveSection, ArtifactSection, ContractManifest,
        DeploymentSection, RuntimeSection, SourceSection, ValidationSection, MANIFEST_SCHEMA,
        TARGET_PROFILE_BAALS_WASM_V1,
    },
};

const DEFAULT_WIT_PACKAGE: &str = "baals:contract@1.0.0";
const MAX_MEMORY_PAGES: u32 = 16;
const DEFAULT_FUEL: u64 = 1_000_000;
const REPO_WIT_DIR: &str = "wit/baals-contract-v1";
/// Canonical CoreIR CBOR emitted for graphs that lower to CoreIR v1.
const CORE_CBOR_FILE: &str = "core.cbor";
/// Sidecar report written when the Lean per-build checker runs.
const CORE_CHECK_FILE: &str = "core-check.json";
pub const CORE_CHECK_SCHEMA: &str = "canvas.core-check.v1";
const COREIR_BACKEND_NOTE: &str =
    "contract.wasm was emitted by the CoreIR WASM back end (baals-wasm-v1)";

const DEFAULT_WIT_FILES: &[(&str, &str)] = &[
    ("package.wit", "package baals:contract@1.0.0;\n"),
    (
        "types.wit",
        "interface types {\n  type address = list<u8>;\n  type bytes32 = list<u8>;\n\n  record call-context {\n    caller: address,\n    contract: address,\n    value: u64,\n    gas-limit: u64,\n  }\n\n  variant storage-error {\n    not-found,\n    permission-denied,\n    invalid-key,\n    host-error(string),\n  }\n}\n",
    ),
    (
        "storage.wit",
        "interface storage {\n  use types.{storage-error};\n\n  read: func(key: string) -> result<option<list<u8>>, storage-error>;\n  write: func(key: string, value: list<u8>) -> result<_, storage-error>;\n  delete: func(key: string) -> result<_, storage-error>;\n}\n",
    ),
    (
        "crypto.wit",
        "interface crypto {\n  verify-ed25519: func(pubkey: list<u8>, message: list<u8>, signature: list<u8>) -> bool;\n  sha256: func(input: list<u8>) -> list<u8>;\n}\n",
    ),
    (
        "proof.wit",
        "interface proof {\n  decode-json-proof: func(input: list<u8>) -> result<list<u8>, string>;\n}\n",
    ),
    (
        "contract.wit",
        "world baals-contract {\n  import storage;\n  import crypto;\n  import proof;\n\n  export init: func(args: list<u8>) -> result<_, string>;\n  export call: func(method: string, args: list<list<u8>>) -> result<list<u8>, string>;\n  export query: func(method: string, args: list<list<u8>>) -> result<list<u8>, string>;\n}\n",
    ),
];

#[derive(Debug, Clone)]
pub struct ArtifactBuildOutput {
    pub output_dir: PathBuf,
    pub graph_path: PathBuf,
    pub canonical_graph_path: PathBuf,
    pub node_pack_lock_path: PathBuf,
    pub wasm_path: PathBuf,
    pub abi_path: PathBuf,
    pub wit_dir: PathBuf,
    pub safety_report_path: PathBuf,
    /// Canonical CoreIR CBOR written when the graph lowers to CoreIR v1.
    pub core_path: Option<PathBuf>,
    /// Lean checker report written when `core_cli` was available at build time.
    pub core_check_path: Option<PathBuf>,
    pub manifest_path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct ArtifactVerifyOutput {
    pub manifest_path: PathBuf,
    pub status: String,
    pub graph_hash: String,
    pub node_pack_lock_hash: String,
    pub wasm_hash: String,
    pub wit_hash: String,
    pub json_abi_hash: String,
    pub safety_report_hash: String,
    /// CoreIR hash from the safety report when the graph lowered to CoreIR.
    pub core_ir_hash: Option<String>,
    /// Canonical hash of `core-check.json` when the Lean checker report is bound.
    pub core_check_hash: Option<String>,
    /// Storage-schema compatibility report when verified against a previous
    /// artifact (`verify_artifact_manifest_upgrade`).
    pub schema_compatibility: Option<SchemaCompatibility>,
    pub signatures: SignatureCheck,
    pub safety_report_signatures: SignatureCheck,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SafetyReport {
    pub status: String,
    pub target_profile: String,
    pub wasm: WasmReport,
    pub graph: GraphReport,
    pub gas: GasReport,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
    /// Deterministic, sorted assumptions the contract relies on (for example
    /// classical Ed25519 signature verification or SHA-256 hashing), derived
    /// from the graph's nodes and the compiled WASM imports.
    #[serde(default)]
    pub trust_assumptions: Vec<String>,
    #[serde(default)]
    pub core_ir: CoreIrReport,
    /// Deterministic conservative outgoing value-flow analysis of the lowered
    /// CoreIR (`canvas.value-flow.v1`); present only for lowered bundles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_flow: Option<ValueFlowReport>,
}

/// Deterministic CoreIR section of the safety report.
///
/// `status` is `"lowered"` when `core.cbor` carries the canonical CoreIR for
/// this graph, with contract/handler/hash/size/notes; `"not_lowerable"` when
/// graph → CoreIR lowering still refuses the graph, with the refusal `reason`.
/// The environment-dependent Lean checker outcome is kept in the separate
/// `core-check.json` sidecar (bound by `manifest.validation.core_check_hash`)
/// so `safety-report.json` stays byte-for-byte reproducible.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CoreIrReport {
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handler: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core_ir_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cbor_size_bytes: Option<usize>,
    #[serde(default)]
    pub notes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl Default for CoreIrReport {
    fn default() -> Self {
        Self {
            status: "not_lowerable".to_string(),
            contract: None,
            handler: None,
            core_ir_hash: None,
            cbor_size_bytes: None,
            notes: Vec::new(),
            reason: None,
        }
    }
}

/// Report from the Lean per-build CoreIR checker (`core_cli check`), written
/// as `core-check.json` when the checker was available during the build.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CoreCheckReport {
    pub schema: String,
    pub core_ir_hash: String,
    pub checker: String,
    /// SHA-256 of the Lean `core_cli` executable that produced this report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checker_sha256: Option<String>,
    pub accepted: bool,
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub violations: Vec<CheckerViolation>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WasmReport {
    pub valid: bool,
    pub size_bytes: usize,
    pub imports: Vec<String>,
    pub exports: Vec<String>,
    pub memory_pages: u32,
    pub forbidden_features: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphReport {
    pub nodes: usize,
    pub connections: usize,
    pub cycles: usize,
    pub unreachable_nodes: usize,
    pub storage_writes: usize,
    pub auth_guards: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GasReport {
    pub estimate: u64,
    pub max_configured: u64,
}

pub fn build_artifact_bundle(
    graph: &VisualGraph,
    config: &Config,
    output_dir: &Path,
) -> CanvasResult<ArtifactBuildOutput> {
    std::fs::create_dir_all(output_dir).map_err(CanvasError::Io)?;

    let compiler = Compiler::new(config)?;
    let validator = compiler.validator()?;
    let validation_result = validator.validate(graph)?;
    if !validation_result.is_valid {
        return Err(CanvasError::Validation(format!(
            "Graph validation failed with {} error(s)",
            validation_result.errors.len()
        )));
    }

    let lowered_result = lower_graph(graph);
    let (wasm_bytes, abi, gas_estimate) = match &lowered_result {
        Ok(lowered) => {
            let module = compile_core_contract(&lowered.contract).map_err(|error| {
                CanvasError::Compilation(format!("CoreIR WASM back end failed: {error}"))
            })?;
            let abi = compiler.abi_for_wasm(graph, &module.wasm_bytes);
            let gas_estimate = compiler.gas_estimate_for_wasm(graph, &module.wasm_bytes);
            (module.wasm_bytes, abi, gas_estimate)
        }
        Err(_) => {
            // Graphs outside the current CoreIR subset still use the legacy
            // graph -> AST -> WASM pipeline (for example DormancyOracle).
            let compilation = compiler.compile(graph)?;
            (
                compilation.wasm_bytes,
                compilation.abi,
                compilation.gas_estimate,
            )
        }
    };
    let runtime = WasmRuntime::new(config)?;
    runtime.validate_module(&wasm_bytes)?;
    let wasm_validation = validate_wasm_against_profile(&wasm_bytes, &baals_wasm_v1_profile())?;

    let mut warnings = validation_result.warnings.clone();
    warnings.extend(wasm_validation.warnings.clone());
    let errors = wasm_validation.errors.clone();
    let imports = wasm_validation.inspection.imports.clone();
    let exports = wasm_validation.inspection.exports.clone();

    let mut forbidden_features = Vec::new();
    if wasm_validation.inspection.has_wasi {
        forbidden_features.push("wasi".to_string());
    }
    if wasm_validation.inspection.has_threads {
        forbidden_features.push("threads".to_string());
    }
    if wasm_validation.inspection.has_multi_memory {
        forbidden_features.push("multi-memory".to_string());
    }
    if wasm_validation.inspection.has_memory64 {
        forbidden_features.push("memory64".to_string());
    }
    if wasm_validation.inspection.float_operator_count > 0 {
        forbidden_features.push("floating-point".to_string());
    }

    let (core_ir_report, core_bytes, core_check, value_flow) = match lowered_result {
        Ok(lowered) => {
            let bytes = lowered.contract.canonical_bytes().map_err(|error| {
                CanvasError::Validation(format!("CoreIR CBOR encoding failed: {error}"))
            })?;
            let core_ir_hash = lowered.contract.core_ir_hash().map_err(|error| {
                CanvasError::Validation(format!("CoreIR hashing failed: {error}"))
            })?;
            let check = run_build_core_check(&bytes, &core_ir_hash)?;
            let value_flow = analyze_value_flow(&lowered.contract);
            let mut notes = lowered.notes.clone();
            notes.push(COREIR_BACKEND_NOTE.to_string());
            (
                CoreIrReport {
                    status: "lowered".to_string(),
                    contract: Some(lowered.contract.name.clone()),
                    handler: Some(lowered.handler_name.clone()),
                    core_ir_hash: Some(core_ir_hash),
                    cbor_size_bytes: Some(bytes.len()),
                    notes,
                    reason: None,
                },
                Some(bytes),
                Some(check),
                Some(value_flow),
            )
        }
        Err(error) => (
            CoreIrReport {
                status: "not_lowerable".to_string(),
                contract: None,
                handler: None,
                core_ir_hash: None,
                cbor_size_bytes: None,
                notes: Vec::new(),
                reason: Some(error.message.clone()),
            },
            None,
            None,
            None,
        ),
    };

    let graph_json = serde_json::to_string_pretty(graph).map_err(CanvasError::Serialization)?;
    let canonical_graph = canonical_graph_json(graph)?;
    let node_pack_lock = resolve_lock_for_graph(graph)?;
    let node_pack_lock_json = node_pack_lock.canonical_value()?;
    let abi_value = serde_json::to_value(&abi).map_err(CanvasError::Serialization)?;
    let canonical_abi_value = canonicalize_json_value(&abi_value);

    let graph_hash = canonical_graph_hash(graph)?;
    let node_pack_lock_hash = hash_value_prefixed(&node_pack_lock_json)?;
    let wasm_hash = hash_bytes_prefixed(&wasm_bytes);
    let wit_hash = hash_default_wit_files()?;
    let json_abi_hash = hash_value_prefixed(&canonical_abi_value)?;

    let safety_report = SafetyReport {
        status: if errors.is_empty() {
            "pass".to_string()
        } else {
            "fail".to_string()
        },
        target_profile: TARGET_PROFILE_BAALS_WASM_V1.to_string(),
        wasm: WasmReport {
            valid: errors.is_empty(),
            size_bytes: wasm_bytes.len(),
            imports: imports.clone(),
            exports: exports.clone(),
            memory_pages: wasm_validation.inspection.memory_pages,
            forbidden_features,
        },
        graph: GraphReport {
            nodes: graph.nodes.len(),
            connections: graph.connections.len(),
            cycles: 0,
            unreachable_nodes: 0,
            storage_writes: count_graph_nodes(graph, "WriteStorage"),
            auth_guards: count_graph_nodes(graph, "VerifySignature"),
        },
        gas: GasReport {
            estimate: gas_estimate,
            max_configured: config.compiler.max_gas_limit,
        },
        warnings,
        errors,
        trust_assumptions: expected_trust_assumptions(graph, &imports),
        core_ir: core_ir_report,
        value_flow,
    };

    let safety_report_value =
        serde_json::to_value(&safety_report).map_err(CanvasError::Serialization)?;
    let safety_report_hash = hash_value_prefixed(&canonicalize_json_value(&safety_report_value))?;

    let output = ArtifactBuildOutput {
        output_dir: output_dir.to_path_buf(),
        graph_path: output_dir.join("graph.json"),
        canonical_graph_path: output_dir.join("graph.canonical.json"),
        node_pack_lock_path: output_dir.join("node-pack.lock"),
        wasm_path: output_dir.join("contract.wasm"),
        abi_path: output_dir.join("abi.json"),
        wit_dir: output_dir.join("wit"),
        safety_report_path: output_dir.join("safety-report.json"),
        core_path: core_bytes.as_ref().map(|_| output_dir.join(CORE_CBOR_FILE)),
        core_check_path: core_check
            .as_ref()
            .map(|_| output_dir.join(CORE_CHECK_FILE)),
        manifest_path: output_dir.join("canvas.contract.json"),
    };

    std::fs::write(&output.graph_path, graph_json).map_err(CanvasError::Io)?;
    std::fs::write(&output.canonical_graph_path, canonical_graph).map_err(CanvasError::Io)?;
    std::fs::write(
        &output.node_pack_lock_path,
        serde_json::to_string_pretty(&node_pack_lock_json).map_err(CanvasError::Serialization)?,
    )
    .map_err(CanvasError::Io)?;
    std::fs::write(&output.wasm_path, &wasm_bytes).map_err(CanvasError::Io)?;
    std::fs::write(
        &output.abi_path,
        serde_json::to_string_pretty(&canonical_abi_value).map_err(CanvasError::Serialization)?,
    )
    .map_err(CanvasError::Io)?;
    std::fs::write(
        &output.safety_report_path,
        serde_json::to_string_pretty(&safety_report).map_err(CanvasError::Serialization)?,
    )
    .map_err(CanvasError::Io)?;
    write_default_wit_files(&output.wit_dir)?;

    if let (Some(path), Some(bytes)) = (&output.core_path, &core_bytes) {
        std::fs::write(path, bytes).map_err(CanvasError::Io)?;
    }
    let core_check_hash = if let (Some(path), Some(check)) = (&output.core_check_path, &core_check)
    {
        let check_value = serde_json::to_value(check).map_err(CanvasError::Serialization)?;
        let check_hash = hash_value_prefixed(&canonicalize_json_value(&check_value))?;
        std::fs::write(
            path,
            serde_json::to_string_pretty(check).map_err(CanvasError::Serialization)?,
        )
        .map_err(CanvasError::Io)?;
        Some(check_hash)
    } else {
        None
    };

    let manifest = ContractManifest {
        schema: MANIFEST_SCHEMA.to_string(),
        name: graph.name.clone(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        target: TARGET_PROFILE_BAALS_WASM_V1.to_string(),
        created_at: UtcTimestamp::now().to_rfc3339(),
        compiler: default_compiler_section(),
        source: SourceSection {
            graph_hash,
            graph_canonicalization: GRAPH_CANONICALIZATION.to_string(),
            node_pack_lock_hash,
        },
        abi: AbiSection {
            wit_package: DEFAULT_WIT_PACKAGE.to_string(),
            wit_hash,
            json_abi_hash,
        },
        artifact: ArtifactSection {
            wasm_hash,
            wasm_size_bytes: wasm_bytes.len(),
            exports,
            imports,
        },
        runtime: RuntimeSection {
            profile: TARGET_PROFILE_BAALS_WASM_V1.to_string(),
            max_memory_pages: MAX_MEMORY_PAGES,
            default_fuel: DEFAULT_FUEL,
            deterministic: true,
        },
        validation: ValidationSection {
            safety_report_hash,
            status: safety_report.status.clone(),
            warnings: safety_report.warnings.clone(),
            errors: safety_report.errors.clone(),
            core_check_hash,
        },
        deployment: DeploymentSection {
            network: graph
                .metadata
                .get("target_adapter")
                .cloned()
                .unwrap_or_else(|| "baals-local".to_string()),
            contract_id: None,
            transaction_hash: None,
            block_height: None,
        },
        archive: ArchiveSection {
            chrononode_pointer: None,
            checkpoint_id: None,
            checkpoint_root: None,
        },
        signatures: Vec::new(),
    };

    manifest.write_to_path(&output.manifest_path)?;

    if safety_report.status == "fail" {
        return Err(CanvasError::Validation(
            "Artifact build failed runtime compatibility checks".to_string(),
        ));
    }

    Ok(output)
}

fn run_build_core_check(cbor: &[u8], core_ir_hash: &str) -> CanvasResult<CoreCheckReport> {
    let Some(cli) = locate_core_cli() else {
        return Err(CanvasError::Validation(
            "the Lean CoreIR checker (core_cli) is required for lowerable CoreIR artifacts; \
             run `cd lean && lake build` or set CANVAS_LEAN_CORE_CLI"
                .to_string(),
        ));
    };
    let checker_sha256 = hash_bytes_prefixed(&std::fs::read(&cli).map_err(|error| {
        CanvasError::Validation(format!(
            "failed to read Lean CoreIR checker `{}`: {error}",
            cli.display()
        ))
    })?);
    let run = run_lean_checker(&cli, cbor).map_err(|error| {
        CanvasError::Validation(format!("Lean CoreIR checker failed to run: {error}"))
    })?;
    if !run.report.accepted() {
        let detail = match (&run.report.error, run.report.violations.is_empty()) {
            (Some(error), _) => error.clone(),
            (None, false) => format!("{:?}", run.report.violations),
            (None, true) => "checker did not accept the core form".to_string(),
        };
        return Err(CanvasError::Validation(format!(
            "Lean CoreIR checker refused the lowered contract: {detail}"
        )));
    }
    Ok(CoreCheckReport {
        schema: CORE_CHECK_SCHEMA.to_string(),
        core_ir_hash: core_ir_hash.to_string(),
        checker: "lean-core-cli".to_string(),
        checker_sha256: Some(checker_sha256),
        accepted: true,
        exit_code: run.exit_code,
        violations: run.report.violations,
        error: run.report.error,
    })
}

/// Verifies bundle hashes, runtime compatibility and signatures, without a
/// trust policy. Any signature present must verify; the result's
/// `signatures.status` says whether the bundle is signed at all.
pub fn verify_artifact_manifest(manifest_path: &Path) -> CanvasResult<ArtifactVerifyOutput> {
    verify_artifact_manifest_with_trust(manifest_path, None)
}

/// Like [`verify_artifact_manifest`], and with `trust` also requires a valid
/// Ed25519 + ML-DSA-65 signature from one of the trusted signers.
///
/// `manifest_path` may also be a packed `*.canvasbundle.tar.zst`: it is
/// unpacked with [`bundle::unpack_artifact_bundle`] into a temporary
/// directory and verified there in full.
pub fn verify_artifact_manifest_with_trust(
    manifest_path: &Path,
    trust: Option<&TrustedSigners>,
) -> CanvasResult<ArtifactVerifyOutput> {
    if bundle::is_bundle_archive(manifest_path) {
        let unpacked = tempfile::tempdir().map_err(CanvasError::Io)?;
        bundle::unpack_artifact_bundle(manifest_path, unpacked.path())?;
        let mut output =
            verify_artifact_directory(&unpacked.path().join("canvas.contract.json"), trust)?;
        output.manifest_path = manifest_path.to_path_buf();
        return Ok(output);
    }
    verify_artifact_directory(manifest_path, trust)
}

/// Verifies a new artifact manifest and checks that its lowered CoreIR
/// storage/typestate schema is a backward-compatible upgrade of the previous
/// artifact (directory or packed `*.canvasbundle.tar.zst`).
///
/// The new and previous bundles must both carry lowered CoreIR (`core.cbor`)
/// whose bytes, safety-report `core_ir_hash`, manifest graph hash and safety
/// report hash are internally consistent. Schema compatibility follows
/// [`check_schema_compatibility`]: only appended storage fields and states are
/// allowed, with existing order, names, types and effective initial state
/// unchanged. Incompatible upgrades fail verification with the joined
/// violation list.
pub fn verify_artifact_manifest_upgrade(
    manifest_path: &Path,
    previous_manifest_path: &Path,
    trust: Option<&TrustedSigners>,
) -> CanvasResult<ArtifactVerifyOutput> {
    let mut output = verify_artifact_manifest_with_trust(manifest_path, trust)?;
    let new_contract = load_artifact_contract_for_upgrade(manifest_path)?;
    let previous_contract = load_artifact_contract_for_upgrade(previous_manifest_path)?;
    let compatibility = check_schema_compatibility(&previous_contract, &new_contract);
    if !compatibility.compatible {
        return Err(CanvasError::Validation(format!(
            "Storage schema is not backward-compatible with the previous artifact: {}",
            compatibility.violations.join("; ")
        )));
    }
    output.schema_compatibility = Some(compatibility);
    Ok(output)
}

/// Loads the lowered CoreIR contract from an artifact bundle after checking
/// that its manifest hashes, safety report and `core.cbor` agree with the
/// artifact's `graph.json`. Supports bundle directories and packed archives.
fn load_artifact_contract_for_upgrade(manifest_path: &Path) -> CanvasResult<CoreContract> {
    if bundle::is_bundle_archive(manifest_path) {
        let unpacked = tempfile::tempdir().map_err(CanvasError::Io)?;
        bundle::unpack_artifact_bundle(manifest_path, unpacked.path())?;
        return load_artifact_contract_from_directory(
            &unpacked.path().join("canvas.contract.json"),
        );
    }
    load_artifact_contract_from_directory(manifest_path)
}

fn load_artifact_contract_from_directory(manifest_path: &Path) -> CanvasResult<CoreContract> {
    let manifest = ContractManifest::read_from_path(manifest_path)?;
    manifest.validate_required_fields()?;
    let base_dir = manifest_path.parent().ok_or_else(|| {
        CanvasError::Validation("Manifest path must have a parent directory".to_string())
    })?;

    let graph: VisualGraph = serde_json::from_str(
        &std::fs::read_to_string(base_dir.join("graph.json")).map_err(CanvasError::Io)?,
    )
    .map_err(CanvasError::Serialization)?;
    let graph_hash = canonical_graph_hash(&graph)?;
    if graph_hash != manifest.source.graph_hash {
        return Err(CanvasError::Validation(format!(
            "Artifact `{}` graph hash mismatch: manifest={}, actual={}",
            manifest_path.display(),
            manifest.source.graph_hash,
            graph_hash
        )));
    }

    let safety_value: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(base_dir.join("safety-report.json")).map_err(CanvasError::Io)?,
    )
    .map_err(CanvasError::Serialization)?;
    let safety_report_hash = hash_value_prefixed(&canonicalize_json_value(&safety_value))?;
    if safety_report_hash != manifest.validation.safety_report_hash {
        return Err(CanvasError::Validation(format!(
            "Artifact `{}` safety report hash mismatch: manifest={}, actual={}",
            manifest_path.display(),
            manifest.validation.safety_report_hash,
            safety_report_hash
        )));
    }
    let safety_report: SafetyReport =
        serde_json::from_value(safety_value).map_err(CanvasError::Serialization)?;
    if safety_report.core_ir.status != "lowered" {
        return Err(CanvasError::Validation(format!(
            "Artifact `{}` has no lowered CoreIR (status `{}`); storage-schema upgrade compatibility needs a lowered CoreIR bundle",
            manifest_path.display(),
            safety_report.core_ir.status
        )));
    }

    let lowered = lower_graph(&graph).map_err(|error| {
        CanvasError::Validation(format!(
            "Artifact `{}` graph does not lower to CoreIR: {}",
            manifest_path.display(),
            error.message
        ))
    })?;
    let derived_bytes = lowered.contract.canonical_bytes().map_err(|error| {
        CanvasError::Validation(format!("CoreIR CBOR encoding failed: {error}"))
    })?;
    let derived_hash = lowered
        .contract
        .core_ir_hash()
        .map_err(|error| CanvasError::Validation(format!("CoreIR hashing failed: {error}")))?;
    match safety_report.core_ir.core_ir_hash.as_deref() {
        Some(reported) if reported == derived_hash => {}
        Some(reported) => {
            return Err(CanvasError::Validation(format!(
                "Artifact `{}` safety report core_ir_hash mismatch: report={}, derived={}",
                manifest_path.display(),
                reported,
                derived_hash
            )));
        }
        None => {
            return Err(CanvasError::Validation(format!(
                "Artifact `{}` safety report has no core_ir_hash",
                manifest_path.display()
            )));
        }
    }
    if safety_report.core_ir.cbor_size_bytes != Some(derived_bytes.len()) {
        return Err(CanvasError::Validation(format!(
            "Artifact `{}` safety report cbor_size_bytes mismatch: report={:?}, derived={}",
            manifest_path.display(),
            safety_report.core_ir.cbor_size_bytes,
            derived_bytes.len()
        )));
    }
    let core_path = base_dir.join(CORE_CBOR_FILE);
    let core_bytes = std::fs::read(&core_path).map_err(|error| {
        CanvasError::Validation(format!(
            "CoreIR file `{}` is missing or unreadable: {error}",
            core_path.display()
        ))
    })?;
    if core_bytes != derived_bytes {
        return Err(CanvasError::Validation(format!(
            "CoreIR file `{}` does not match its graph",
            core_path.display()
        )));
    }
    Ok(lowered.contract)
}

fn verify_artifact_directory(
    manifest_path: &Path,
    trust: Option<&TrustedSigners>,
) -> CanvasResult<ArtifactVerifyOutput> {
    let manifest = ContractManifest::read_from_path(manifest_path)?;
    manifest.validate_required_fields()?;

    let base_dir = manifest_path.parent().ok_or_else(|| {
        CanvasError::Validation("Manifest path must have a parent directory".to_string())
    })?;

    let graph_source_path = base_dir.join("graph.json");
    let graph_canonical_path = base_dir.join("graph.canonical.json");
    let wasm_path = base_dir.join("contract.wasm");
    let abi_path = base_dir.join("abi.json");
    let safety_report_path = base_dir.join("safety-report.json");
    let node_pack_lock_path = base_dir.join("node-pack.lock");
    let wit_dir = base_dir.join("wit");

    let graph_source_value: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&graph_source_path).map_err(CanvasError::Io)?,
    )
    .map_err(CanvasError::Serialization)?;
    let graph: VisualGraph =
        serde_json::from_value(graph_source_value).map_err(CanvasError::Serialization)?;
    let graph_value: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&graph_canonical_path).map_err(CanvasError::Io)?,
    )
    .map_err(CanvasError::Serialization)?;
    let graph_hash = hash_value_prefixed(&canonicalize_json_value(&graph_value))?;
    if canonicalize_json_value(&graph_value) != canonical_graph_value(&graph)? {
        return Err(CanvasError::Validation(
            "graph.canonical.json does not match the canonical form of graph.json".to_string(),
        ));
    }

    let wasm_bytes = std::fs::read(&wasm_path).map_err(CanvasError::Io)?;
    let wasm_hash = hash_bytes_prefixed(&wasm_bytes);

    let node_pack_value: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&node_pack_lock_path).map_err(CanvasError::Io)?,
    )
    .map_err(CanvasError::Serialization)?;
    let node_pack_lock: NodePackLock =
        serde_json::from_value(node_pack_value.clone()).map_err(CanvasError::Serialization)?;
    let node_pack_lock_hash = hash_value_prefixed(&canonicalize_json_value(&node_pack_value))?;

    let wit_hash = hash_wit_directory(&wit_dir)?;

    let abi_value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&abi_path).map_err(CanvasError::Io)?)
            .map_err(CanvasError::Serialization)?;
    let json_abi_hash = hash_value_prefixed(&canonicalize_json_value(&abi_value))?;

    let safety_value: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&safety_report_path).map_err(CanvasError::Io)?,
    )
    .map_err(CanvasError::Serialization)?;
    let safety_report_hash = hash_value_prefixed(&canonicalize_json_value(&safety_value))?;

    if graph_hash != manifest.source.graph_hash {
        return Err(CanvasError::Validation(format!(
            "Graph hash mismatch: manifest={}, actual={}",
            manifest.source.graph_hash, graph_hash
        )));
    }

    if wasm_hash != manifest.artifact.wasm_hash {
        return Err(CanvasError::Validation(format!(
            "WASM hash mismatch: manifest={}, actual={}",
            manifest.artifact.wasm_hash, wasm_hash
        )));
    }

    if node_pack_lock_hash != manifest.source.node_pack_lock_hash {
        return Err(CanvasError::Validation(format!(
            "Node-pack lock hash mismatch: manifest={}, actual={}",
            manifest.source.node_pack_lock_hash, node_pack_lock_hash
        )));
    }

    NodePackRegistry::official()?.validate_lock(&node_pack_lock)?;

    if wit_hash != manifest.abi.wit_hash {
        return Err(CanvasError::Validation(format!(
            "WIT hash mismatch: manifest={}, actual={}",
            manifest.abi.wit_hash, wit_hash
        )));
    }

    if json_abi_hash != manifest.abi.json_abi_hash {
        return Err(CanvasError::Validation(format!(
            "ABI hash mismatch: manifest={}, actual={}",
            manifest.abi.json_abi_hash, json_abi_hash
        )));
    }

    if safety_report_hash != manifest.validation.safety_report_hash {
        return Err(CanvasError::Validation(format!(
            "Safety report hash mismatch: manifest={}, actual={}",
            manifest.validation.safety_report_hash, safety_report_hash
        )));
    }

    let safety_report: SafetyReport =
        serde_json::from_value(safety_value.clone()).map_err(CanvasError::Serialization)?;

    let lowered_result = lower_graph(&graph);

    let core_ir_hash = if safety_report.core_ir.status == "lowered" {
        let expected_hash = safety_report
            .core_ir
            .core_ir_hash
            .clone()
            .filter(|hash| !hash.is_empty())
            .ok_or_else(|| {
                CanvasError::Validation(
                    "Safety report marks CoreIR as lowered but has no core_ir_hash".to_string(),
                )
            })?;
        let core_path = base_dir.join(CORE_CBOR_FILE);
        let core_bytes = std::fs::read(&core_path).map_err(|error| {
            CanvasError::Validation(format!(
                "CoreIR file `{}` is missing or unreadable: {error}",
                core_path.display()
            ))
        })?;
        let actual_hash = hash_bytes_prefixed(&core_bytes);
        if actual_hash != expected_hash {
            return Err(CanvasError::Validation(format!(
                "CoreIR hash mismatch: report={}, actual={}",
                expected_hash, actual_hash
            )));
        }
        let lowered = lowered_result.as_ref().map_err(|error| {
            CanvasError::Validation(format!(
                "Safety report marks CoreIR as lowered but graph lowering failed: {error}"
            ))
        })?;
        let expected_bytes = lowered.contract.canonical_bytes().map_err(|error| {
            CanvasError::Validation(format!("CoreIR CBOR encoding failed: {error}"))
        })?;
        if core_bytes != expected_bytes {
            return Err(CanvasError::Validation(
                "CoreIR file does not match the graph's canonical CoreIR".to_string(),
            ));
        }
        if safety_report.core_ir.cbor_size_bytes != Some(core_bytes.len()) {
            return Err(CanvasError::Validation(format!(
                "CoreIR report cbor_size_bytes mismatch: report={:?}, actual={}",
                safety_report.core_ir.cbor_size_bytes,
                core_bytes.len()
            )));
        }
        let mut expected_notes = lowered.notes.clone();
        expected_notes.push(COREIR_BACKEND_NOTE.to_string());
        if safety_report.core_ir.notes != expected_notes {
            return Err(CanvasError::Validation(
                "CoreIR report notes do not match the graph's lowering notes".to_string(),
            ));
        }
        if let Some(contract) = &safety_report.core_ir.contract {
            if contract != &lowered.contract.name {
                return Err(CanvasError::Validation(format!(
                    "CoreIR contract name mismatch: report={}, actual={}",
                    contract, lowered.contract.name
                )));
            }
        }
        if let Some(handler) = &safety_report.core_ir.handler {
            if handler != &lowered.handler_name {
                return Err(CanvasError::Validation(format!(
                    "CoreIR handler name mismatch: report={}, actual={}",
                    handler, lowered.handler_name
                )));
            }
        }
        let expected_value_flow = analyze_value_flow(&lowered.contract);
        match &safety_report.value_flow {
            Some(reported) if reported == &expected_value_flow => {}
            Some(_) => {
                return Err(CanvasError::Validation(
                    "Safety report value_flow does not match the graph's lowered CoreIR analysis"
                        .to_string(),
                ));
            }
            None => {
                return Err(CanvasError::Validation(
                    "Safety report is missing the value_flow section for a lowered CoreIR bundle"
                        .to_string(),
                ));
            }
        }
        if manifest.validation.core_check_hash.is_none() {
            return Err(CanvasError::Validation(
                "Manifest has no validation.core_check_hash for a lowered CoreIR bundle; the Lean checker report is required"
                    .to_string(),
            ));
        }
        Some(expected_hash)
    } else if safety_report.core_ir.status == "not_lowerable" {
        if let Some(check_hash) = &manifest.validation.core_check_hash {
            return Err(CanvasError::Validation(format!(
                "Manifest binds CoreIR check {} but the safety report has no lowered CoreIR",
                check_hash
            )));
        }
        match &lowered_result {
            Ok(_) => {
                return Err(CanvasError::Validation(
                    "Safety report marks CoreIR as not_lowerable but the graph lowers to CoreIR; lowered graphs must include core.cbor and the Lean checker report"
                        .to_string(),
                ));
            }
            Err(error) => {
                let actual_reason = error.message.as_str();
                let reported_reason = safety_report.core_ir.reason.as_deref();
                if reported_reason != Some(actual_reason) {
                    return Err(CanvasError::Validation(format!(
                        "CoreIR not_lowerable reason does not match graph lowering: report={:?}, actual={:?}",
                        reported_reason, actual_reason
                    )));
                }
            }
        }
        if safety_report.core_ir.contract.is_some()
            || safety_report.core_ir.handler.is_some()
            || safety_report.core_ir.core_ir_hash.is_some()
            || safety_report.core_ir.cbor_size_bytes.is_some()
        {
            return Err(CanvasError::Validation(
                "Safety report marks CoreIR as not_lowerable but carries lowered CoreIR metadata"
                    .to_string(),
            ));
        }
        if !safety_report.core_ir.notes.is_empty() {
            return Err(CanvasError::Validation(
                "Safety report marks CoreIR as not_lowerable but carries CoreIR notes".to_string(),
            ));
        }
        if safety_report.value_flow.is_some() {
            return Err(CanvasError::Validation(
                "Safety report marks CoreIR as not_lowerable but carries value_flow data"
                    .to_string(),
            ));
        }
        if base_dir.join(CORE_CBOR_FILE).exists() {
            return Err(CanvasError::Validation(
                "Safety report marks CoreIR as not_lowerable but core.cbor is present".to_string(),
            ));
        }
        None
    } else {
        return Err(CanvasError::Validation(format!(
            "Unknown CoreIR report status '{}'",
            safety_report.core_ir.status
        )));
    };

    let core_check_hash = if let (Some(expected_check_hash), Some(core_hash)) =
        (&manifest.validation.core_check_hash, &core_ir_hash)
    {
        let check_path = base_dir.join(CORE_CHECK_FILE);
        let check_text = std::fs::read_to_string(&check_path).map_err(|error| {
            CanvasError::Validation(format!(
                "CoreIR checker report `{}` is missing or unreadable: {error}",
                check_path.display()
            ))
        })?;
        let check_value: serde_json::Value =
            serde_json::from_str(&check_text).map_err(CanvasError::Serialization)?;
        let actual_check_hash = hash_value_prefixed(&canonicalize_json_value(&check_value))?;
        if actual_check_hash != *expected_check_hash {
            return Err(CanvasError::Validation(format!(
                "CoreIR checker report hash mismatch: manifest={}, actual={}",
                expected_check_hash, actual_check_hash
            )));
        }
        let check: CoreCheckReport =
            serde_json::from_value(check_value).map_err(CanvasError::Serialization)?;
        if check.schema != CORE_CHECK_SCHEMA {
            return Err(CanvasError::Validation(format!(
                "Unsupported core-check schema '{}', expected '{}'",
                check.schema, CORE_CHECK_SCHEMA
            )));
        }
        if check.core_ir_hash != *core_hash {
            return Err(CanvasError::Validation(format!(
                "CoreIR checker report is for a different CoreIR hash: check={}, bundle={}",
                check.core_ir_hash, core_hash
            )));
        }
        let checker_sha256 = check.checker_sha256.as_deref().ok_or_else(|| {
            CanvasError::Validation("CoreIR checker report is missing checker_sha256".to_string())
        })?;
        if !is_prefixed_sha256(checker_sha256) {
            return Err(CanvasError::Validation(format!(
                "CoreIR checker report has malformed checker_sha256 `{checker_sha256}`"
            )));
        }
        if !check.accepted || !check.violations.is_empty() || check.error.is_some() {
            return Err(CanvasError::Validation(
                "CoreIR checker report is not an accepted check".to_string(),
            ));
        }
        // The stored report is only the builder's claim: anyone can write an
        // "accepted" core-check.json and re-hash the manifest. Re-run the
        // checker on the canonical CoreIR (already proven equal to core.cbor)
        // so verification never rests on a self-reported result.
        let lowered = lowered_result.as_ref().map_err(|error| {
            CanvasError::Validation(format!("CoreIR re-check needs a lowerable graph: {error}"))
        })?;
        let canonical = lowered.contract.canonical_bytes().map_err(|error| {
            CanvasError::Validation(format!("CoreIR CBOR encoding failed: {error}"))
        })?;
        run_build_core_check(&canonical, core_hash).map_err(|error| {
            CanvasError::Validation(format!(
                "artifact verify re-ran the Lean CoreIR checker and it did not accept: {error}"
            ))
        })?;
        Some(actual_check_hash)
    } else {
        None
    };

    let wit_validation = validate_wit_package(&wit_dir)?;
    if !wit_validation.valid {
        return Err(CanvasError::Validation(format!(
            "WIT package validation failed: {}",
            wit_validation.errors.join("; ")
        )));
    }

    let wasm_validation = validate_wasm_against_profile(&wasm_bytes, &baals_wasm_v1_profile())?;
    if wasm_validation.status != "pass" {
        return Err(CanvasError::Validation(format!(
            "WASM runtime profile validation failed: {}",
            wasm_validation.errors.join("; ")
        )));
    }

    if safety_report.status != "pass" {
        return Err(CanvasError::Validation(format!(
            "Safety report status is '{}'; only 'pass' bundles can verify",
            safety_report.status
        )));
    }
    if !safety_report.wasm.valid || !safety_report.errors.is_empty() {
        return Err(CanvasError::Validation(
            "Safety report records runtime validation failures".to_string(),
        ));
    }
    if manifest.validation.status != "pass" {
        return Err(CanvasError::Validation(format!(
            "Manifest validation status is '{}'; only 'pass' bundles can verify",
            manifest.validation.status
        )));
    }
    if !manifest.validation.errors.is_empty()
        || manifest.validation.errors != safety_report.errors
        || manifest.validation.warnings != safety_report.warnings
    {
        return Err(CanvasError::Validation(
            "Manifest validation warnings/errors do not match the safety report".to_string(),
        ));
    }
    if safety_report.target_profile != TARGET_PROFILE_BAALS_WASM_V1
        || manifest.runtime.profile != TARGET_PROFILE_BAALS_WASM_V1
    {
        return Err(CanvasError::Validation(format!(
            "Target profile mismatch: report='{}', manifest='{}', expected='{}'",
            safety_report.target_profile, manifest.runtime.profile, TARGET_PROFILE_BAALS_WASM_V1
        )));
    }
    if manifest.runtime.max_memory_pages != MAX_MEMORY_PAGES || !manifest.runtime.deterministic {
        return Err(CanvasError::Validation(
            "Manifest runtime limits do not match the deterministic baals-wasm-v1 profile"
                .to_string(),
        ));
    }

    let inspection = &wasm_validation.inspection;
    if safety_report.wasm.size_bytes != wasm_bytes.len()
        || manifest.artifact.wasm_size_bytes != wasm_bytes.len()
    {
        return Err(CanvasError::Validation(format!(
            "WASM size mismatch: file={}, report={}, manifest={}",
            wasm_bytes.len(),
            safety_report.wasm.size_bytes,
            manifest.artifact.wasm_size_bytes
        )));
    }
    if safety_report.wasm.imports != inspection.imports
        || manifest.artifact.imports != inspection.imports
    {
        return Err(CanvasError::Validation(
            "WASM imports do not match the safety report/manifest".to_string(),
        ));
    }
    if safety_report.wasm.exports != inspection.exports
        || manifest.artifact.exports != inspection.exports
    {
        return Err(CanvasError::Validation(
            "WASM exports do not match the safety report/manifest".to_string(),
        ));
    }
    if safety_report.wasm.memory_pages != inspection.memory_pages {
        return Err(CanvasError::Validation(format!(
            "WASM memory pages mismatch: report={}, actual={}",
            safety_report.wasm.memory_pages, inspection.memory_pages
        )));
    }
    if !safety_report.wasm.forbidden_features.is_empty() {
        return Err(CanvasError::Validation(format!(
            "Safety report lists forbidden WASM features: {}",
            safety_report.wasm.forbidden_features.join(", ")
        )));
    }
    if !safety_value
        .get("trust_assumptions")
        .is_some_and(serde_json::Value::is_array)
    {
        return Err(CanvasError::Validation(
            "Safety report is missing the trust_assumptions array".to_string(),
        ));
    }
    let expected_assumptions = expected_trust_assumptions(&graph, &inspection.imports);
    if safety_report.trust_assumptions != expected_assumptions {
        return Err(CanvasError::Validation(format!(
            "Safety report trust assumptions do not match the graph/WASM: report={:?}, expected={:?}",
            safety_report.trust_assumptions, expected_assumptions
        )));
    }

    let expected_storage_writes = count_graph_nodes(&graph, "WriteStorage");
    let expected_auth_guards = count_graph_nodes(&graph, "VerifySignature");
    if safety_report.graph.nodes != graph.nodes.len()
        || safety_report.graph.connections != graph.connections.len()
        || safety_report.graph.cycles != 0
        || safety_report.graph.unreachable_nodes != 0
        || safety_report.graph.storage_writes != expected_storage_writes
        || safety_report.graph.auth_guards != expected_auth_guards
    {
        return Err(CanvasError::Validation(
            "Safety report graph summary does not match the canonical graph".to_string(),
        ));
    }

    let expected_lock = resolve_lock_for_graph(&graph)?;
    if canonicalize_json_value(&node_pack_value) != expected_lock.canonical_value()? {
        return Err(CanvasError::Validation(
            "Node-pack lock does not match the graph's node packs".to_string(),
        ));
    }

    let compiler = Compiler::new(&Config::default())?;
    let rebuilt = compiler.compile_with_coreir(&graph)?;
    if rebuilt.wasm_bytes != wasm_bytes {
        return Err(CanvasError::Validation(
            "WASM bytecode does not match the deterministic rebuild from the graph".to_string(),
        ));
    }
    let rebuilt_abi_value =
        serde_json::to_value(&rebuilt.abi).map_err(CanvasError::Serialization)?;
    let rebuilt_abi_hash = hash_value_prefixed(&canonicalize_json_value(&rebuilt_abi_value))?;
    if rebuilt_abi_hash != manifest.abi.json_abi_hash {
        return Err(CanvasError::Validation(format!(
            "ABI does not match the deterministic rebuild from the graph: manifest={}, rebuilt={}",
            manifest.abi.json_abi_hash, rebuilt_abi_hash
        )));
    }
    if rebuilt.gas_estimate != safety_report.gas.estimate {
        return Err(CanvasError::Validation(format!(
            "Safety report gas estimate does not match the deterministic rebuild: report={}, rebuilt={}",
            safety_report.gas.estimate, rebuilt.gas_estimate
        )));
    }

    let signatures = verify_manifest_signatures(&manifest, trust)?;
    let safety_report_signatures =
        verify_safety_report_signatures(&safety_value, &manifest, base_dir, trust)?;

    Ok(ArtifactVerifyOutput {
        manifest_path: manifest_path.to_path_buf(),
        status: manifest.validation.status,
        graph_hash,
        node_pack_lock_hash,
        wasm_hash,
        wit_hash,
        json_abi_hash,
        safety_report_hash,
        core_ir_hash,
        core_check_hash,
        schema_compatibility: None,
        signatures,
        safety_report_signatures,
    })
}

pub fn inspect_artifact_manifest(manifest_path: &Path) -> CanvasResult<ContractManifest> {
    ContractManifest::read_from_path(manifest_path)
}

fn is_prefixed_sha256(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|digest| {
        digest.len() == 64
            && digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

fn write_default_wit_files(wit_dir: &Path) -> CanvasResult<()> {
    std::fs::create_dir_all(wit_dir).map_err(CanvasError::Io)?;
    for (name, bytes) in load_wit_files()? {
        let path = wit_dir.join(name);
        std::fs::write(path, bytes).map_err(CanvasError::Io)?;
    }
    Ok(())
}

fn hash_default_wit_files() -> CanvasResult<String> {
    hash_named_files(&load_wit_files()?)
}

fn hash_wit_directory(wit_dir: &Path) -> CanvasResult<String> {
    let mut files = Vec::new();
    let mut entries: Vec<_> = std::fs::read_dir(wit_dir)
        .map_err(CanvasError::Io)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(CanvasError::Io)?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if !entry.file_type().map_err(CanvasError::Io)?.is_file() {
            continue;
        }
        let name = entry
            .file_name()
            .to_str()
            .ok_or_else(|| {
                CanvasError::Validation("Invalid UTF-8 file name in wit dir".to_string())
            })?
            .to_string();
        let bytes = std::fs::read(entry.path()).map_err(CanvasError::Io)?;
        files.push((name, bytes));
    }
    hash_named_files(&files)
}

/// Canonicalizes WIT file bytes to LF line endings. Git's `core.autocrlf` and
/// other tooling can leave CRLF in checked-out sources; artifact hashes must
/// not depend on the platform's line-ending convention.
fn normalize_wit_line_endings(bytes: Vec<u8>) -> Vec<u8> {
    let mut normalized = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            normalized.push(b'\n');
            i += 2;
            continue;
        }
        normalized.push(bytes[i]);
        i += 1;
    }
    normalized
}

fn hash_named_files(files: &[(String, Vec<u8>)]) -> CanvasResult<String> {
    let mut sorted = files.to_vec();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));

    let mut hasher = sha2::Sha256::new();
    for (name, bytes) in sorted {
        hasher.update(name.as_bytes());
        hasher.update([0u8]);
        hasher.update((bytes.len() as u64).to_be_bytes());
        hasher.update([0u8]);
        hasher.update(bytes);
    }
    Ok(format!("sha256:{}", hex::encode(hasher.finalize())))
}

fn load_wit_files() -> CanvasResult<Vec<(String, Vec<u8>)>> {
    let repo_wit_dir = Path::new(REPO_WIT_DIR);
    if repo_wit_dir.exists() && repo_wit_dir.is_dir() {
        let mut files = Vec::new();
        let mut entries: Vec<_> = std::fs::read_dir(repo_wit_dir)
            .map_err(CanvasError::Io)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(CanvasError::Io)?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            if !entry.file_type().map_err(CanvasError::Io)?.is_file() {
                continue;
            }
            let name = entry
                .file_name()
                .to_str()
                .ok_or_else(|| {
                    CanvasError::Validation(
                        "Invalid UTF-8 filename in repository wit directory".to_string(),
                    )
                })?
                .to_string();
            let bytes =
                normalize_wit_line_endings(std::fs::read(entry.path()).map_err(CanvasError::Io)?);
            files.push((name, bytes));
        }
        if !files.is_empty() {
            return Ok(files);
        }
    }

    let mut fallback = Vec::with_capacity(DEFAULT_WIT_FILES.len());
    for (name, content) in DEFAULT_WIT_FILES {
        fallback.push((
            name.to_string(),
            normalize_wit_line_endings(content.as_bytes().to_vec()),
        ));
    }
    Ok(fallback)
}

fn count_graph_nodes(graph: &VisualGraph, node_type: &str) -> usize {
    graph
        .nodes
        .iter()
        .filter(|node| node.node_type == node_type)
        .count()
}

/// Deterministic trust assumptions derived from the graph's cryptographic
/// nodes and the compiled WASM's host imports. The result is sorted so the
/// safety report stays reproducible.
fn expected_trust_assumptions(graph: &VisualGraph, wasm_imports: &[String]) -> Vec<String> {
    let mut assumptions = Vec::new();
    let has_node = |node_type: &str| graph.nodes.iter().any(|node| node.node_type == node_type);
    let has_import = |import: &str| wasm_imports.iter().any(|entry| entry == import);
    if has_node("VerifySignature") || has_import("env.baals_verify_signature") {
        assumptions.push("Ed25519 signature verification (classical)".to_string());
    }
    if has_node("HashSha256") || has_import("env.baals_hash_sha256") {
        assumptions.push("SHA-256 hashing".to_string());
    }
    assumptions.sort();
    assumptions.dedup();
    assumptions
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_encoder::{
        CodeSection, ExportKind, ExportSection, Function, FunctionSection, Instruction, Module,
        TypeSection, ValType,
    };

    fn load_fixture(name: &str) -> VisualGraph {
        let path = format!("tests/fixtures/{}.json", name);
        let data =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read fixture failed: {}", e));
        serde_json::from_str(&data).unwrap_or_else(|e| panic!("parse fixture failed: {}", e))
    }

    fn float_wasm_module() -> Vec<u8> {
        let mut module = Module::new();
        let mut types = TypeSection::new();
        types.function([], [ValType::I64]);
        module.section(&types);

        let mut funcs = FunctionSection::new();
        funcs.function(0);
        module.section(&funcs);

        let mut exports = ExportSection::new();
        exports.export("main", ExportKind::Func, 0);
        module.section(&exports);

        let mut codes = CodeSection::new();
        let mut func = Function::new(vec![]);
        func.instruction(&Instruction::F32Const(1.0f32));
        func.instruction(&Instruction::Drop);
        func.instruction(&Instruction::I64Const(7));
        func.instruction(&Instruction::End);
        codes.function(&func);
        module.section(&codes);

        module.finish()
    }

    #[test]
    fn wit_files_are_loaded_with_lf_line_endings() {
        for (name, bytes) in load_wit_files().unwrap() {
            assert!(
                !bytes.windows(2).any(|window| window == b"\r\n"),
                "{} still contains CRLF after loading",
                name
            );
        }
    }

    #[test]
    fn normalize_wit_line_endings_converts_crlf_only() {
        assert_eq!(
            normalize_wit_line_endings(b"a\r\nb\nc\r\n".to_vec()),
            b"a\nb\nc\n".to_vec()
        );
    }

    #[test]
    fn build_and_verify_roundtrip() {
        let graph = load_fixture("simple_arithmetic");
        let config = Config::default();
        let tmp = tempfile::tempdir().unwrap();

        let out = build_artifact_bundle(&graph, &config, tmp.path()).unwrap();
        assert!(out.manifest_path.exists());
        assert!(out.wasm_path.exists());
        assert!(out.canonical_graph_path.exists());
        assert!(out.node_pack_lock_path.exists());
        assert!(out.wit_dir.join("package.wit").exists());

        let verified = verify_artifact_manifest(&out.manifest_path).unwrap();
        assert_eq!(verified.status, "pass");
        assert!(verified.wasm_hash.starts_with("sha256:"));
        assert!(verified.wit_hash.starts_with("sha256:"));
    }

    #[test]
    fn verify_fails_when_wasm_is_tampered() {
        let graph = load_fixture("simple_arithmetic");
        let config = Config::default();
        let tmp = tempfile::tempdir().unwrap();

        let out = build_artifact_bundle(&graph, &config, tmp.path()).unwrap();
        std::fs::write(&out.wasm_path, [0, 1, 2, 3]).unwrap();

        let err = verify_artifact_manifest(&out.manifest_path).unwrap_err();
        assert!(err.to_string().contains("WASM hash mismatch"));
    }

    #[test]
    fn verify_fails_when_wit_is_tampered() {
        let graph = load_fixture("simple_arithmetic");
        let config = Config::default();
        let tmp = tempfile::tempdir().unwrap();

        let out = build_artifact_bundle(&graph, &config, tmp.path()).unwrap();
        std::fs::write(out.wit_dir.join("contract.wit"), "world broken {}\n").unwrap();

        let err = verify_artifact_manifest(&out.manifest_path).unwrap_err();
        assert!(err.to_string().contains("WIT hash mismatch"));
    }

    #[test]
    fn verify_fails_when_wit_is_invalid_even_with_matching_hash() {
        let graph = load_fixture("simple_arithmetic");
        let config = Config::default();
        let tmp = tempfile::tempdir().unwrap();

        let out = build_artifact_bundle(&graph, &config, tmp.path()).unwrap();
        std::fs::write(out.wit_dir.join("contract.wit"), "world broken {}\n").unwrap();

        let mut manifest = ContractManifest::read_from_path(&out.manifest_path).unwrap();
        manifest.abi.wit_hash = hash_wit_directory(&out.wit_dir).unwrap();
        manifest.write_to_path(&out.manifest_path).unwrap();

        let err = verify_artifact_manifest(&out.manifest_path).unwrap_err();
        assert!(err.to_string().contains("WIT package validation failed"));
    }

    #[test]
    fn verify_fails_when_wasm_profile_is_invalid_even_with_matching_hash() {
        let graph = load_fixture("simple_arithmetic");
        let config = Config::default();
        let tmp = tempfile::tempdir().unwrap();

        let out = build_artifact_bundle(&graph, &config, tmp.path()).unwrap();
        let wasm_bytes = float_wasm_module();
        std::fs::write(&out.wasm_path, &wasm_bytes).unwrap();

        let mut manifest = ContractManifest::read_from_path(&out.manifest_path).unwrap();
        manifest.artifact.wasm_hash = hash_bytes_prefixed(&wasm_bytes);
        manifest.write_to_path(&out.manifest_path).unwrap();

        let err = verify_artifact_manifest(&out.manifest_path).unwrap_err();
        assert!(err
            .to_string()
            .contains("WASM runtime profile validation failed"));
    }

    const ED_SEED: &str = "0303030303030303030303030303030303030303030303030303030303030303";
    const PQ_SEED: &str = "0404040404040404040404040404040404040404040404040404040404040404";

    fn signed_bundle() -> (tempfile::TempDir, ArtifactBuildOutput) {
        let graph = load_fixture("simple_arithmetic");
        let tmp = tempfile::tempdir().unwrap();
        let out = build_artifact_bundle(&graph, &Config::default(), tmp.path()).unwrap();
        sign_artifact_bundle(&out.manifest_path, ED_SEED, Some(PQ_SEED)).unwrap();
        (tmp, out)
    }

    fn trust_for(ed_seed: &str, pq_seed: &str) -> TrustedSigners {
        let ed = signing::decode_signing_key(ed_seed).unwrap();
        let pq = signing::PqSigningKey::from_seed_hex(pq_seed).unwrap();
        TrustedSigners {
            signers: vec![TrustedSigner {
                name: "release".to_string(),
                ed25519: hex::encode(ed.verifying_key().to_bytes()),
                ml_dsa_65: pq.public_key_hex(),
            }],
        }
    }

    #[test]
    fn hybrid_signature_roundtrip_is_trusted() {
        let (_tmp, out) = signed_bundle();
        let manifest = ContractManifest::read_from_path(&out.manifest_path).unwrap();
        assert_eq!(manifest.signatures[0].algorithm, signing::ALG_HYBRID);
        assert!(manifest.signatures[0].pq_signature.is_some());

        let trust = trust_for(ED_SEED, PQ_SEED);
        let verified =
            verify_artifact_manifest_with_trust(&out.manifest_path, Some(&trust)).unwrap();
        assert_eq!(verified.status, "pass");
        assert_eq!(verified.signatures.status, SignatureStatus::Trusted);
        assert_eq!(
            verified.signatures.trusted_signers,
            vec!["release".to_string()]
        );
        assert_eq!(
            verified.safety_report_signatures.status,
            SignatureStatus::Trusted
        );
        assert_eq!(
            verified.safety_report_signatures.trusted_signers,
            vec!["release".to_string()]
        );
        let sidecar = out
            .safety_report_path
            .with_file_name(SAFETY_REPORT_SIG_FILE);
        let file: SafetyReportSignatureFile =
            serde_json::from_str(&std::fs::read_to_string(sidecar).unwrap()).unwrap();
        assert_eq!(file.schema, SAFETY_REPORT_SIG_SCHEMA);
        assert_eq!(file.signatures.len(), 1);
        assert_eq!(file.signatures[0].algorithm, signing::ALG_HYBRID);
    }

    #[test]
    fn safety_report_signature_is_required_by_trust_policy() {
        let graph = load_fixture("simple_arithmetic");
        let tmp = tempfile::tempdir().unwrap();
        let out = build_artifact_bundle(&graph, &Config::default(), tmp.path()).unwrap();
        // Manifest signed, but safety report sidecar is missing.
        sign_artifact_manifest(&out.manifest_path, ED_SEED, Some(PQ_SEED)).unwrap();
        let trust = trust_for(ED_SEED, PQ_SEED);

        let verified = verify_artifact_manifest(&out.manifest_path).unwrap();
        assert_eq!(
            verified.safety_report_signatures.status,
            SignatureStatus::Unsigned
        );

        let err = verify_artifact_manifest_with_trust(&out.manifest_path, Some(&trust))
            .unwrap_err()
            .to_string();
        assert!(err.contains("Safety report is not signed"), "{}", err);
    }

    #[test]
    fn tampered_safety_report_sidecar_is_rejected() {
        let (_tmp, out) = signed_bundle();
        let sidecar = out
            .safety_report_path
            .with_file_name(SAFETY_REPORT_SIG_FILE);
        let mut file: SafetyReportSignatureFile =
            serde_json::from_str(&std::fs::read_to_string(&sidecar).unwrap()).unwrap();
        file.signatures[0].pq_signature = Some("00".repeat(32));
        std::fs::write(&sidecar, serde_json::to_string_pretty(&file).unwrap()).unwrap();

        let err = verify_artifact_manifest(&out.manifest_path)
            .unwrap_err()
            .to_string();
        assert!(err.contains("Safety report signature 0"), "{}", err);
    }

    #[test]
    fn safety_report_sidecar_from_other_bundle_is_rejected() {
        let (_tmp_a, out_a) = signed_bundle();
        let graph_b = load_fixture("storage_rw");
        let tmp_b = tempfile::tempdir().unwrap();
        let out_b = build_artifact_bundle(&graph_b, &Config::default(), tmp_b.path()).unwrap();
        sign_artifact_bundle(&out_b.manifest_path, ED_SEED, Some(PQ_SEED)).unwrap();

        let sidecar_a = out_a
            .safety_report_path
            .with_file_name(SAFETY_REPORT_SIG_FILE);
        std::fs::copy(
            &sidecar_a,
            out_b
                .safety_report_path
                .with_file_name(SAFETY_REPORT_SIG_FILE),
        )
        .unwrap();
        let err = verify_artifact_manifest(&out_b.manifest_path)
            .unwrap_err()
            .to_string();
        assert!(err.contains("different safety report"), "{}", err);
    }

    #[test]
    fn editing_the_safety_report_breaks_its_signature_and_manifest_hash() {
        let (_tmp, out) = signed_bundle();
        let mut report: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&out.safety_report_path).unwrap())
                .unwrap();
        report["warnings"] = serde_json::json!(["tampered"]);
        std::fs::write(
            &out.safety_report_path,
            serde_json::to_string_pretty(&report).unwrap(),
        )
        .unwrap();
        let err = verify_artifact_manifest(&out.manifest_path)
            .unwrap_err()
            .to_string();
        assert!(err.contains("Safety report hash mismatch"), "{}", err);
    }

    #[test]
    fn classical_only_safety_report_signature_never_satisfies_trust() {
        let graph = load_fixture("simple_arithmetic");
        let tmp = tempfile::tempdir().unwrap();
        let out = build_artifact_bundle(&graph, &Config::default(), tmp.path()).unwrap();
        let (_, report_entry) = sign_artifact_bundle(&out.manifest_path, ED_SEED, None).unwrap();
        assert_eq!(report_entry.algorithm, signing::ALG_ED25519);

        let trust = trust_for(ED_SEED, PQ_SEED);
        let err = verify_artifact_manifest_with_trust(&out.manifest_path, Some(&trust))
            .unwrap_err()
            .to_string();
        assert!(err.contains("trusted signer"), "{}", err);
    }

    #[test]
    fn valid_signature_without_policy_is_reported_untrusted() {
        let (_tmp, out) = signed_bundle();
        let verified = verify_artifact_manifest(&out.manifest_path).unwrap();
        assert_eq!(verified.signatures.status, SignatureStatus::ValidUntrusted);
    }

    #[test]
    fn unsigned_bundle_fails_trust_policy() {
        let graph = load_fixture("simple_arithmetic");
        let tmp = tempfile::tempdir().unwrap();
        let out = build_artifact_bundle(&graph, &Config::default(), tmp.path()).unwrap();

        let verified = verify_artifact_manifest(&out.manifest_path).unwrap();
        assert_eq!(verified.signatures.status, SignatureStatus::Unsigned);

        let trust = trust_for(ED_SEED, PQ_SEED);
        assert!(verify_artifact_manifest_with_trust(&out.manifest_path, Some(&trust)).is_err());
    }

    #[test]
    fn resigned_bundle_fails_trust_policy() {
        let (_tmp, out) = signed_bundle();
        // Change a signed field, drop the original signature and re-sign
        // with someone else's keys.
        let mut manifest = ContractManifest::read_from_path(&out.manifest_path).unwrap();
        manifest.name = "Renamed".to_string();
        manifest.signatures.clear();
        manifest.write_to_path(&out.manifest_path).unwrap();
        let other_ed = "0505050505050505050505050505050505050505050505050505050505050505";
        let other_pq = "0606060606060606060606060606060606060606060606060606060606060606";
        sign_artifact_manifest(&out.manifest_path, other_ed, Some(other_pq)).unwrap();

        // Valid on its own terms, but not from a trusted signer.
        assert!(verify_artifact_manifest(&out.manifest_path).is_ok());
        let trust = trust_for(ED_SEED, PQ_SEED);
        let err = verify_artifact_manifest_with_trust(&out.manifest_path, Some(&trust))
            .unwrap_err()
            .to_string();
        assert!(err.contains("trusted signer"), "{}", err);
    }

    #[test]
    fn editing_a_signed_field_breaks_the_signature() {
        let (_tmp, out) = signed_bundle();
        let mut manifest = ContractManifest::read_from_path(&out.manifest_path).unwrap();
        manifest.version = "9.9.9".to_string();
        manifest.write_to_path(&out.manifest_path).unwrap();
        let err = verify_artifact_manifest(&out.manifest_path).unwrap_err();
        assert!(err.to_string().contains("verification failed"));
    }

    #[test]
    fn classical_only_signature_never_satisfies_trust() {
        let graph = load_fixture("simple_arithmetic");
        let tmp = tempfile::tempdir().unwrap();
        let out = build_artifact_bundle(&graph, &Config::default(), tmp.path()).unwrap();
        let entry = sign_artifact_manifest(&out.manifest_path, ED_SEED, None).unwrap();
        assert_eq!(entry.algorithm, signing::ALG_ED25519);

        assert!(verify_artifact_manifest(&out.manifest_path).is_ok());
        let trust = trust_for(ED_SEED, PQ_SEED);
        assert!(verify_artifact_manifest_with_trust(&out.manifest_path, Some(&trust)).is_err());
    }

    #[test]
    fn stripping_the_ml_dsa_half_is_rejected() {
        let (_tmp, out) = signed_bundle();
        let mut manifest = ContractManifest::read_from_path(&out.manifest_path).unwrap();
        manifest.signatures[0].pq_signature = None;
        manifest.write_to_path(&out.manifest_path).unwrap();
        assert!(verify_artifact_manifest(&out.manifest_path).is_err());

        // Relabelling it as classical-only with the PQ key left in is rejected too.
        let mut manifest = ContractManifest::read_from_path(&out.manifest_path).unwrap();
        manifest.signatures[0].algorithm = signing::ALG_ED25519.to_string();
        manifest.write_to_path(&out.manifest_path).unwrap();
        assert!(verify_artifact_manifest(&out.manifest_path).is_err());
    }

    #[test]
    fn verify_rejects_invalid_signature() {
        let (_tmp, out) = signed_bundle();
        let mut manifest = ContractManifest::read_from_path(&out.manifest_path).unwrap();
        manifest.signatures[0].signature = "00".repeat(64);
        manifest.write_to_path(&out.manifest_path).unwrap();
        let err = verify_artifact_manifest(&out.manifest_path).unwrap_err();
        assert!(err.to_string().contains("verification failed"));
    }

    #[test]
    fn verify_rejects_invalid_ml_dsa_signature() {
        let (_tmp, out) = signed_bundle();
        let mut manifest = ContractManifest::read_from_path(&out.manifest_path).unwrap();
        let mut pq_sig =
            hex::decode(manifest.signatures[0].pq_signature.as_ref().unwrap()).unwrap();
        pq_sig[10] ^= 0xff;
        manifest.signatures[0].pq_signature = Some(hex::encode(pq_sig));
        manifest.write_to_path(&out.manifest_path).unwrap();
        let err = verify_artifact_manifest(&out.manifest_path).unwrap_err();
        assert!(err.to_string().contains("ML-DSA-65"), "{}", err);
    }

    #[test]
    fn deployment_and_archive_receipts_do_not_break_signature() {
        let (_tmp, out) = signed_bundle();
        let mut manifest = ContractManifest::read_from_path(&out.manifest_path).unwrap();
        manifest.deployment.contract_id = Some("ab".repeat(32));
        manifest.deployment.block_height = Some(42);
        manifest.write_to_path(&out.manifest_path).unwrap();

        let trust = trust_for(ED_SEED, PQ_SEED);
        let verified =
            verify_artifact_manifest_with_trust(&out.manifest_path, Some(&trust)).unwrap();
        assert_eq!(verified.signatures.status, SignatureStatus::Trusted);
    }

    #[test]
    fn trust_assumptions_are_sorted_and_derived_from_nodes_and_imports() {
        let mut graph = load_fixture("simple_arithmetic");
        assert!(expected_trust_assumptions(&graph, &[]).is_empty());

        graph.nodes[0].node_type = "VerifySignature".to_string();
        assert_eq!(
            expected_trust_assumptions(&graph, &[]),
            vec!["Ed25519 signature verification (classical)".to_string()]
        );

        graph.nodes[0].node_type = "HashSha256".to_string();
        assert_eq!(
            expected_trust_assumptions(&graph, &[]),
            vec!["SHA-256 hashing".to_string()]
        );

        let both_imports = vec![
            "env.baals_hash_sha256".to_string(),
            "env.baals_verify_signature".to_string(),
        ];
        assert_eq!(
            expected_trust_assumptions(&load_fixture("simple_arithmetic"), &both_imports),
            vec![
                "Ed25519 signature verification (classical)".to_string(),
                "SHA-256 hashing".to_string(),
            ]
        );
        // Duplicate node/import signals still produce one sorted entry each.
        let mut duplicate = graph.nodes[0].clone();
        duplicate.id = uuid::Uuid::new_v4();
        graph.nodes.push(duplicate);
        assert_eq!(
            expected_trust_assumptions(&graph, &["env.baals_hash_sha256".to_string()]),
            vec!["SHA-256 hashing".to_string()]
        );
    }
}
