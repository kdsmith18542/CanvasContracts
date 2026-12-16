//! EVM source artifact packaging and verification.
//!
//! An artifact is a directory containing the generated Solidity source, the
//! canonical CoreIR CBOR bytes, a lossless CoreIR JSON representation, and a
//! manifest binding them by size and SHA-256. Verification recomputes canonical
//! CoreIR bytes and regenerates Solidity from `core.json`, so a bundle cannot
//! silently pair unrelated source with a different CoreIR contract.

use super::{compile_core_to_solidity, EvmCompilation, EVM_BACKEND_SCHEMA, SOLIDITY_PRAGMA};
use crate::artifact::hash::hash_bytes_prefixed;
use crate::core::CoreContract;
use crate::error::{CanvasError, CanvasResult};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Schema identifier for the EVM source artifact manifest.
pub const EVM_ARTIFACT_SCHEMA: &str = "canvas.evm-artifact.v1";
/// Schema identifier for verification reports.
pub const EVM_ARTIFACT_VERIFY_SCHEMA: &str = "canvas.evm-artifact-verify.v1";
/// Fixed manifest file name inside an artifact directory.
pub const EVM_ARTIFACT_MANIFEST_FILE: &str = "canvas.evm-artifact.json";
/// Fixed Solidity source file name inside an artifact directory.
pub const EVM_ARTIFACT_SOURCE_FILE: &str = "contract.sol";
/// Fixed lossless CoreIR JSON file name inside an artifact directory.
pub const EVM_ARTIFACT_CORE_JSON_FILE: &str = "core.json";
/// Fixed canonical CoreIR CBOR file name inside an artifact directory.
pub const EVM_ARTIFACT_CORE_CBOR_FILE: &str = "core.cbor";

/// Deterministic limitations/usage notes recorded in every manifest.
pub const EVM_ARTIFACT_NOTES: &[&str] = &[
    "Prototype Solidity source artifact; it does not contain solc bytecode, ABI metadata or deployment receipts.",
    "Compile with pinned solc 0.8.30 and @openzeppelin/contracts 5.6.1 when AccessControl imports are present.",
];

/// Manifest stored as `canvas.evm-artifact.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvmArtifactManifest {
    pub schema: String,
    pub backend_schema: String,
    pub input_kind: String,
    pub contract: String,
    pub contract_name: String,
    pub handlers: Vec<String>,
    pub solidity_pragma: String,
    pub source_file: String,
    pub source_size_bytes: usize,
    pub source_sha256: String,
    pub core_json_file: String,
    pub core_json_size_bytes: usize,
    pub core_json_sha256: String,
    pub core_ir_file: String,
    pub core_ir_size_bytes: usize,
    pub core_ir_sha256: String,
    pub core_ir_hash: String,
    pub graph_hash: Option<String>,
    pub ccl_text_hash: Option<String>,
    pub lowering_notes: Vec<String>,
    pub notes: Vec<String>,
}

/// Inputs required to prepare an EVM source artifact.
#[derive(Debug, Clone)]
pub struct EvmArtifactInput {
    pub input_kind: String,
    pub core: CoreContract,
    pub compiled: EvmCompilation,
    pub graph_hash: Option<String>,
    pub ccl_text_hash: Option<String>,
    pub lowering_notes: Vec<String>,
}

/// Fully prepared artifact files and manifest, before writing to disk.
#[derive(Debug, Clone)]
pub struct PreparedEvmArtifact {
    pub manifest: EvmArtifactManifest,
    pub source: String,
    pub core_json: String,
    pub core_cbor: Vec<u8>,
}

/// Result of verifying an EVM source artifact directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvmArtifactVerifyReport {
    pub schema: String,
    pub manifest_path: String,
    pub artifact_schema: String,
    pub backend_schema: String,
    pub contract: String,
    pub contract_name: String,
    pub handlers: Vec<String>,
    pub input_kind: String,
    pub graph_hash: Option<String>,
    pub ccl_text_hash: Option<String>,
    pub source_file: String,
    pub source_size_bytes: usize,
    pub source_sha256: String,
    pub core_json_sha256: String,
    pub core_ir_hash: String,
    pub core_ir_sha256: String,
    pub verified: bool,
    pub checks: Vec<String>,
}

fn artifact_error(message: impl Into<String>) -> CanvasError {
    CanvasError::Validation(format!(
        "EVM artifact verification failed: {}",
        message.into()
    ))
}

fn validate_input_provenance(
    input_kind: &str,
    graph_hash: &Option<String>,
    ccl_text_hash: &Option<String>,
) -> CanvasResult<()> {
    let validate_hash = |value: &Option<String>, label: &str| -> CanvasResult<()> {
        if let Some(hash) = value {
            if !hash.starts_with("sha256:") || hash.len() != 71 {
                return Err(artifact_error(format!(
                    "{label} must be a `sha256:`-prefixed 32-byte hash"
                )));
            }
        }
        Ok(())
    };
    validate_hash(graph_hash, "graph_hash")?;
    validate_hash(ccl_text_hash, "ccl_text_hash")?;
    match input_kind {
        "graph" => {
            if graph_hash.is_none() || ccl_text_hash.is_some() {
                return Err(artifact_error(
                    "graph artifacts require graph_hash and must not record ccl_text_hash",
                ));
            }
        }
        "ccl" => {
            if ccl_text_hash.is_none() || graph_hash.is_some() {
                return Err(artifact_error(
                    "CCL artifacts require ccl_text_hash and must not record graph_hash",
                ));
            }
        }
        other => {
            return Err(artifact_error(format!(
                "unsupported input_kind `{other}` (expected `graph` or `ccl`)"
            )))
        }
    }
    Ok(())
}

/// Build manifest and files from compiled inputs without touching the filesystem.
pub fn prepare_evm_artifact(input: &EvmArtifactInput) -> CanvasResult<PreparedEvmArtifact> {
    validate_input_provenance(&input.input_kind, &input.graph_hash, &input.ccl_text_hash)?;
    let core_cbor = input
        .core
        .canonical_bytes()
        .map_err(|error| CanvasError::Validation(format!("CoreIR encoding failed: {error}")))?;
    let core_ir_hash = input
        .core
        .core_ir_hash()
        .map_err(|error| CanvasError::Validation(format!("CoreIR hashing failed: {error}")))?;
    let core_cbor_sha256 = hash_bytes_prefixed(&core_cbor);
    if core_cbor_sha256 != core_ir_hash {
        return Err(CanvasError::Validation(format!(
            "CoreIR hash mismatch while preparing EVM artifact: {core_ir_hash} != {core_cbor_sha256}"
        )));
    }
    let core_json = format!(
        "{}\n",
        serde_json::to_string_pretty(&input.core).map_err(CanvasError::Serialization)?
    );
    let source = input.compiled.source.clone();
    let handlers: Vec<String> = input
        .core
        .handlers
        .iter()
        .map(|handler| handler.name.clone())
        .collect();
    let manifest = EvmArtifactManifest {
        schema: EVM_ARTIFACT_SCHEMA.to_string(),
        backend_schema: EVM_BACKEND_SCHEMA.to_string(),
        input_kind: input.input_kind.clone(),
        contract: input.core.name.clone(),
        contract_name: input.compiled.contract_name.clone(),
        handlers,
        solidity_pragma: SOLIDITY_PRAGMA.to_string(),
        source_file: EVM_ARTIFACT_SOURCE_FILE.to_string(),
        source_size_bytes: source.len(),
        source_sha256: hash_bytes_prefixed(source.as_bytes()),
        core_json_file: EVM_ARTIFACT_CORE_JSON_FILE.to_string(),
        core_json_size_bytes: core_json.len(),
        core_json_sha256: hash_bytes_prefixed(core_json.as_bytes()),
        core_ir_file: EVM_ARTIFACT_CORE_CBOR_FILE.to_string(),
        core_ir_size_bytes: core_cbor.len(),
        core_ir_sha256: core_cbor_sha256,
        core_ir_hash,
        graph_hash: input.graph_hash.clone(),
        ccl_text_hash: input.ccl_text_hash.clone(),
        lowering_notes: input.lowering_notes.clone(),
        notes: EVM_ARTIFACT_NOTES
            .iter()
            .map(|note| note.to_string())
            .collect(),
    };
    Ok(PreparedEvmArtifact {
        manifest,
        source,
        core_json,
        core_cbor,
    })
}

/// Write a prepared artifact into an empty/non-existent directory.
///
/// Returns the manifest path. On write failure, a directory created or found
/// empty for this operation is removed again.
pub fn write_evm_artifact(out_dir: &Path, prepared: &PreparedEvmArtifact) -> CanvasResult<PathBuf> {
    if out_dir.exists() {
        if !out_dir.is_dir() {
            return Err(CanvasError::Validation(format!(
                "EVM artifact output path exists and is not a directory: {}",
                out_dir.display()
            )));
        }
        let mut entries = std::fs::read_dir(out_dir).map_err(CanvasError::Io)?;
        if entries.next().is_some() {
            return Err(CanvasError::Validation(format!(
                "EVM artifact output directory is not empty: {}",
                out_dir.display()
            )));
        }
    } else {
        std::fs::create_dir_all(out_dir).map_err(CanvasError::Io)?;
    }
    let result = (|| -> CanvasResult<PathBuf> {
        std::fs::write(
            out_dir.join(EVM_ARTIFACT_SOURCE_FILE),
            prepared.source.as_bytes(),
        )
        .map_err(CanvasError::Io)?;
        std::fs::write(
            out_dir.join(EVM_ARTIFACT_CORE_JSON_FILE),
            prepared.core_json.as_bytes(),
        )
        .map_err(CanvasError::Io)?;
        std::fs::write(
            out_dir.join(EVM_ARTIFACT_CORE_CBOR_FILE),
            &prepared.core_cbor,
        )
        .map_err(CanvasError::Io)?;
        let manifest_path = out_dir.join(EVM_ARTIFACT_MANIFEST_FILE);
        let manifest_json = format!(
            "{}\n",
            serde_json::to_string_pretty(&prepared.manifest).map_err(CanvasError::Serialization)?
        );
        std::fs::write(&manifest_path, manifest_json.as_bytes()).map_err(CanvasError::Io)?;
        Ok(manifest_path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(out_dir);
    }
    result
}

/// Prepare and write an EVM source artifact, returning its manifest and path.
pub fn package_evm_artifact(
    out_dir: &Path,
    input: &EvmArtifactInput,
) -> CanvasResult<(EvmArtifactManifest, PathBuf)> {
    let prepared = prepare_evm_artifact(input)?;
    let manifest_path = write_evm_artifact(out_dir, &prepared)?;
    Ok((prepared.manifest, manifest_path))
}

/// Read and parse an EVM artifact manifest.
pub fn read_evm_artifact_manifest(manifest_path: &Path) -> CanvasResult<EvmArtifactManifest> {
    let text = std::fs::read_to_string(manifest_path).map_err(CanvasError::Io)?;
    serde_json::from_str(&text).map_err(CanvasError::Serialization)
}

/// Verify an EVM source artifact directory.
///
/// Recomputes file hashes, canonical CoreIR bytes/hash, contract/handler
/// metadata and the Solidity source regenerated from `core.json`. Input
/// provenance hashes (`graph_hash`/`ccl_text_hash`) are checked for shape and
/// consistency with `input_kind`, but the original graph/CCL input is not
/// bundled and therefore cannot be re-derived here.
pub fn verify_evm_artifact(manifest_path: &Path) -> CanvasResult<EvmArtifactVerifyReport> {
    let manifest = read_evm_artifact_manifest(manifest_path).map_err(|error| {
        artifact_error(format!(
            "cannot read manifest {}: {error}",
            manifest_path.display()
        ))
    })?;
    if manifest.schema != EVM_ARTIFACT_SCHEMA {
        return Err(artifact_error(format!(
            "unsupported artifact schema `{}`",
            manifest.schema
        )));
    }
    if manifest.backend_schema != EVM_BACKEND_SCHEMA {
        return Err(artifact_error(format!(
            "unexpected backend_schema `{}`",
            manifest.backend_schema
        )));
    }
    if manifest.solidity_pragma != SOLIDITY_PRAGMA {
        return Err(artifact_error(format!(
            "unexpected solidity_pragma `{}`",
            manifest.solidity_pragma
        )));
    }
    if manifest.source_file != EVM_ARTIFACT_SOURCE_FILE
        || manifest.core_json_file != EVM_ARTIFACT_CORE_JSON_FILE
        || manifest.core_ir_file != EVM_ARTIFACT_CORE_CBOR_FILE
    {
        return Err(artifact_error(
            "manifest file names must be fixed (contract.sol, core.json, core.cbor)",
        ));
    }
    validate_input_provenance(
        &manifest.input_kind,
        &manifest.graph_hash,
        &manifest.ccl_text_hash,
    )?;
    let dir = manifest_path.parent().unwrap_or_else(|| Path::new("."));
    let source_bytes = std::fs::read(dir.join(EVM_ARTIFACT_SOURCE_FILE)).map_err(|error| {
        artifact_error(format!("cannot read {EVM_ARTIFACT_SOURCE_FILE}: {error}"))
    })?;
    let core_json_bytes =
        std::fs::read(dir.join(EVM_ARTIFACT_CORE_JSON_FILE)).map_err(|error| {
            artifact_error(format!(
                "cannot read {EVM_ARTIFACT_CORE_JSON_FILE}: {error}"
            ))
        })?;
    let core_cbor = std::fs::read(dir.join(EVM_ARTIFACT_CORE_CBOR_FILE)).map_err(|error| {
        artifact_error(format!(
            "cannot read {EVM_ARTIFACT_CORE_CBOR_FILE}: {error}"
        ))
    })?;
    if source_bytes.len() != manifest.source_size_bytes {
        return Err(artifact_error(format!(
            "contract.sol size mismatch: manifest {} != actual {}",
            manifest.source_size_bytes,
            source_bytes.len()
        )));
    }
    if core_json_bytes.len() != manifest.core_json_size_bytes {
        return Err(artifact_error(format!(
            "core.json size mismatch: manifest {} != actual {}",
            manifest.core_json_size_bytes,
            core_json_bytes.len()
        )));
    }
    if core_cbor.len() != manifest.core_ir_size_bytes {
        return Err(artifact_error(format!(
            "core.cbor size mismatch: manifest {} != actual {}",
            manifest.core_ir_size_bytes,
            core_cbor.len()
        )));
    }
    let source_sha256 = hash_bytes_prefixed(&source_bytes);
    if source_sha256 != manifest.source_sha256 {
        return Err(artifact_error(format!(
            "contract.sol sha256 mismatch: manifest {} != actual {source_sha256}",
            manifest.source_sha256
        )));
    }
    let core_json_sha256 = hash_bytes_prefixed(&core_json_bytes);
    if core_json_sha256 != manifest.core_json_sha256 {
        return Err(artifact_error(format!(
            "core.json sha256 mismatch: manifest {} != actual {core_json_sha256}",
            manifest.core_json_sha256
        )));
    }
    let core_ir_sha256 = hash_bytes_prefixed(&core_cbor);
    if core_ir_sha256 != manifest.core_ir_sha256 || core_ir_sha256 != manifest.core_ir_hash {
        return Err(artifact_error(format!(
            "core.cbor hash mismatch: manifest core_ir_hash {} / core_ir_sha256 {} != actual {core_ir_sha256}",
            manifest.core_ir_hash, manifest.core_ir_sha256
        )));
    }
    let core_json = std::str::from_utf8(&core_json_bytes)
        .map_err(|_| artifact_error("core.json is not valid UTF-8"))?;
    let core = CoreContract::from_json(core_json)
        .map_err(|error| artifact_error(format!("core.json is not a CoreContract: {error}")))?;
    let canonical_cbor = core
        .canonical_bytes()
        .map_err(|error| artifact_error(format!("CoreIR encoding failed: {error}")))?;
    if canonical_cbor != core_cbor {
        return Err(artifact_error(
            "core.cbor is not the canonical CoreIR encoding of core.json",
        ));
    }
    let core_ir_hash = core
        .core_ir_hash()
        .map_err(|error| artifact_error(format!("CoreIR hashing failed: {error}")))?;
    if core_ir_hash != manifest.core_ir_hash {
        return Err(artifact_error(format!(
            "core.json CoreIR hash {core_ir_hash} != manifest {}",
            manifest.core_ir_hash
        )));
    }
    let handlers: Vec<String> = core.handlers.iter().map(|h| h.name.clone()).collect();
    if manifest.contract != core.name || manifest.handlers != handlers {
        return Err(artifact_error(
            "manifest contract/handlers do not match core.json",
        ));
    }
    let compiled = compile_core_to_solidity(&core).map_err(|error| {
        artifact_error(format!(
            "Solidity regeneration from core.json failed: {error}"
        ))
    })?;
    if compiled.schema_version != manifest.backend_schema
        || compiled.contract_name != manifest.contract_name
    {
        return Err(artifact_error(
            "regenerated Solidity metadata differs from manifest backend_schema/contract_name",
        ));
    }
    let source = std::str::from_utf8(&source_bytes)
        .map_err(|_| artifact_error("contract.sol is not valid UTF-8"))?;
    if compiled.source != source {
        return Err(artifact_error(
            "contract.sol does not match Solidity regenerated from core.json",
        ));
    }
    let checks = vec![
        "manifest schema, backend schema and pragma".to_string(),
        "fixed artifact file names".to_string(),
        "input_kind and recorded provenance hash shape".to_string(),
        "contract.sol, core.json and core.cbor sizes and sha256".to_string(),
        "core.json parses as CoreContract and matches manifest contract/handlers".to_string(),
        "core.cbor equals canonical CoreIR encoding and core_ir_hash".to_string(),
        "Solidity source regenerated from core.json equals contract.sol".to_string(),
    ];
    Ok(EvmArtifactVerifyReport {
        schema: EVM_ARTIFACT_VERIFY_SCHEMA.to_string(),
        manifest_path: manifest_path.display().to_string(),
        artifact_schema: manifest.schema,
        backend_schema: manifest.backend_schema,
        contract: manifest.contract,
        contract_name: manifest.contract_name,
        handlers: manifest.handlers,
        input_kind: manifest.input_kind,
        graph_hash: manifest.graph_hash,
        ccl_text_hash: manifest.ccl_text_hash,
        source_file: manifest.source_file,
        source_size_bytes: manifest.source_size_bytes,
        source_sha256: manifest.source_sha256,
        core_json_sha256: manifest.core_json_sha256,
        core_ir_hash: manifest.core_ir_hash,
        core_ir_sha256: manifest.core_ir_sha256,
        verified: true,
        checks,
    })
}
