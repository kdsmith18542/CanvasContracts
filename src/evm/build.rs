//! Pinned-solc ABI/bytecode build packaging and verification for the EVM
//! prototype. This layer sits on top of the source artifact: it records the
//! exact source bytes, artifact manifest hash, ABI, creation bytecode, runtime
//! bytecode and compiler settings, then can recompile and compare every output
//! with a local Node/solc helper.

use super::artifact::{
    prepare_evm_artifact, verify_evm_artifact, write_evm_artifact, EvmArtifactInput,
    EVM_ARTIFACT_MANIFEST_FILE, EVM_ARTIFACT_SOURCE_FILE,
};
use super::{EVM_BACKEND_SCHEMA, SOLIDITY_PRAGMA};
use crate::artifact::hash::{canonicalize_json_value, hash_bytes_prefixed, hash_value_prefixed};
use crate::artifact::manifest::SignatureEntry;
use crate::artifact::signing::{
    decode_signing_key, make_signature_entry, verify_signature_entries, PqSigningKey,
    SignatureCheck, SignatureStatus, TrustedSigners,
};
use crate::error::{CanvasError, CanvasResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Schema identifier for `canvas.evm-build.json`.
pub const EVM_BUILD_SCHEMA: &str = "canvas.evm-build.v1";
/// Schema identifier for `evm verify-build --json` output.
pub const EVM_BUILD_VERIFY_SCHEMA: &str = "canvas.evm-build-verify.v1";
/// JSON build report emitted by `evm build --json`.
pub const EVM_BUILD_REPORT_SCHEMA: &str = "canvas.evm-build-report.v1";
/// Build manifest file inside an EVM build directory.
pub const EVM_BUILD_MANIFEST_FILE: &str = "canvas.evm-build.json";
/// Schema identifier for the detached EVM build signature sidecar.
pub const EVM_BUILD_SIG_SCHEMA: &str = "canvas.evm-build.sig.v1";
/// Detached hybrid signature sidecar file inside an EVM build directory.
pub const EVM_BUILD_SIG_FILE: &str = "canvas.evm-build.sig.json";
/// Domain separation for EVM build signatures; distinct from contract
/// manifests, safety reports and release manifests.
const EVM_BUILD_SIG_DOMAIN: &[u8] = b"canvas.evm.build.sig.v1\n";
/// FIPS 204 context string for ML-DSA-65 EVM build signatures.
const EVM_BUILD_SIG_PQ_CONTEXT: &[u8] = b"canvas-evm-build-v1";
/// Canonical pretty-printed ABI JSON file.
pub const EVM_BUILD_ABI_FILE: &str = "contract.abi.json";
/// `0x`-prefixed lowercase creation bytecode (no trailing newline).
pub const EVM_BUILD_BYTECODE_FILE: &str = "contract.bytecode.hex";
/// `0x`-prefixed lowercase runtime bytecode (no trailing newline).
pub const EVM_BUILD_RUNTIME_BYTECODE_FILE: &str = "contract.runtime.hex";
/// Optimizer is disabled; runs is still recorded for reproducibility.
pub const EVM_BUILD_OPTIMIZER_RUNS: u32 = 200;
/// EVM target used by the pinned compiler and the test harness.
pub const EVM_BUILD_EVM_VERSION: &str = "cancun";
/// Pinned solc version prefix required for builds and verification.
pub const EVM_SOLC_VERSION_PREFIX: &str = "0.8.30";
/// Environment override for the Node helper script path.
pub const EVM_SOLC_SCRIPT_ENV: &str = "CANVAS_EVM_SOLC_SCRIPT";
/// Environment override for the Node executable.
pub const EVM_NODE_ENV: &str = "CANVAS_NODE";
/// Deterministic notes stored in every build manifest.
pub const EVM_BUILD_NOTES: &[&str] = &[
    "ABI and bytecode are produced by pinned solc 0.8.30 with optimizer disabled, optimizer runs 200, evmVersion cancun; resolving generated imports requires @openzeppelin/contracts@5.6.1 when AccessControl is used.",
    "The build bundle is unsigned by default and contains no deployment receipt; evm sign-build writes a detached hybrid signature sidecar, and evm verify-build recompiles contract.sol locally with Node/solc and the recorded settings.",
    "Original graph/CCL input is not bundled; recorded graph/CCL provenance hashes are shape-checked by the source artifact verifier only.",
];

fn evm_build_error(message: impl Into<String>) -> CanvasError {
    CanvasError::Validation(format!("EVM build failed: {}", message.into()))
}

fn build_error(message: impl Into<String>) -> CanvasError {
    CanvasError::Validation(format!("EVM build verification failed: {}", message.into()))
}

/// Compiler settings recorded in `canvas.evm-build.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvmCompilerSettings {
    pub name: String,
    pub version: String,
    pub optimizer_enabled: bool,
    pub optimizer_runs: u32,
    pub evm_version: String,
}

/// Deterministic manifest for a solc-compiled EVM artifact directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvmBuildManifest {
    pub schema: String,
    pub backend_schema: String,
    pub artifact_schema: String,
    pub contract: String,
    pub contract_name: String,
    pub handlers: Vec<String>,
    pub solidity_pragma: String,
    pub compiler: EvmCompilerSettings,
    pub source_file: String,
    pub source_size_bytes: usize,
    pub source_sha256: String,
    pub artifact_manifest_file: String,
    pub artifact_manifest_sha256: String,
    pub abi_file: String,
    pub abi_size_bytes: usize,
    pub abi_sha256: String,
    pub bytecode_file: String,
    pub bytecode_size_bytes: usize,
    pub bytecode_sha256: String,
    pub bytecode_bytes: usize,
    pub runtime_bytecode_file: String,
    pub runtime_bytecode_size_bytes: usize,
    pub runtime_bytecode_sha256: String,
    pub runtime_bytecode_bytes: usize,
    pub notes: Vec<String>,
}

/// Detached hybrid signature sidecar for an EVM build manifest
/// (`canvas.evm-build.sig.json`, schema `canvas.evm-build.sig.v1`).
///
/// The signed payload is the canonical build manifest under a dedicated
/// `canvas.evm.build.sig.v1` domain. The recorded hashes/bindings make a
/// sidecar copied from a different build fail with a clear error.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvmBuildSignatureFile {
    pub schema: String,
    pub build_manifest_sha256: String,
    pub contract_name: String,
    pub source_sha256: String,
    pub bytecode_sha256: String,
    pub runtime_bytecode_sha256: String,
    pub signatures: Vec<SignatureEntry>,
}

/// Result of `evm verify-build --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvmBuildVerifyReport {
    pub schema: String,
    pub manifest_path: String,
    pub artifact_manifest_path: String,
    pub verified: bool,
    pub checks: Vec<String>,
    pub contract: String,
    pub contract_name: String,
    pub handlers: Vec<String>,
    pub compiler_version: String,
    pub optimizer_enabled: bool,
    pub optimizer_runs: u32,
    pub evm_version: String,
    pub source_sha256: String,
    pub abi_sha256: String,
    pub bytecode_sha256: String,
    pub runtime_bytecode_sha256: String,
    pub bytecode_bytes: usize,
    pub runtime_bytecode_bytes: usize,
    /// Present when the build has a signature sidecar or a trust policy was
    /// supplied. Omitted from JSON for an unsigned build verified without a
    /// trust policy, keeping the existing report shape unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<SignatureCheck>,
}

/// Output returned by a Solidity compiler implementation.
#[derive(Debug, Clone, PartialEq)]
pub struct EvmSolcOutput {
    pub compiler_version: String,
    pub abi: Value,
    pub bytecode: String,
    pub runtime_bytecode: String,
}

/// Small injectable compiler boundary so verification can be tested without
/// Node and production code can use the pinned `solc` helper.
pub trait EvmSolidityCompiler {
    fn compile(
        &self,
        source: &str,
        contract_name: &str,
        optimizer_enabled: bool,
        optimizer_runs: u32,
        evm_version: &str,
    ) -> CanvasResult<EvmSolcOutput>;
}

/// Node-based compiler invoking `frontend/scripts/evm_solc.cjs` with the
/// pinned `solc` npm dev dependency.
#[derive(Debug, Clone)]
pub struct EvmSolcCompiler {
    pub script: PathBuf,
    pub node: String,
}

/// Default helper location in this checkout (compile-time manifest directory).
pub fn default_evm_solc_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("frontend/scripts/evm_solc.cjs")
}

impl EvmSolcCompiler {
    /// Resolve the helper from `--solc-script`, `CANVAS_EVM_SOLC_SCRIPT`, or the
    /// checkout's `frontend/scripts/evm_solc.cjs`; Node comes from
    /// `CANVAS_NODE` or `node` on `PATH`.
    pub fn resolve(script: Option<&str>) -> CanvasResult<Self> {
        let script = match script {
            Some(path) if !path.trim().is_empty() => PathBuf::from(path),
            _ => match std::env::var(EVM_SOLC_SCRIPT_ENV) {
                Ok(path) if !path.trim().is_empty() => PathBuf::from(path),
                _ => default_evm_solc_script(),
            },
        };
        if !script.is_file() {
            return Err(evm_build_error(format!(
                "solc helper script not found: {} (pass --solc-script or set {})",
                script.display(),
                EVM_SOLC_SCRIPT_ENV
            )));
        }
        let node = std::env::var(EVM_NODE_ENV)
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "node".to_string());
        Ok(Self { script, node })
    }
}

impl EvmSolidityCompiler for EvmSolcCompiler {
    fn compile(
        &self,
        source: &str,
        contract_name: &str,
        optimizer_enabled: bool,
        optimizer_runs: u32,
        evm_version: &str,
    ) -> CanvasResult<EvmSolcOutput> {
        let request = serde_json::json!({
            "source": source,
            "contract_name": contract_name,
            "optimizer": { "enabled": optimizer_enabled, "runs": optimizer_runs },
            "evm_version": evm_version,
        });
        let mut child = Command::new(&self.node)
            .arg(&self.script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| {
                evm_build_error(format!(
                    "could not launch Node executable `{}` for {}: {error}",
                    self.node,
                    self.script.display()
                ))
            })?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(request.to_string().as_bytes())
                .map_err(|error| {
                    evm_build_error(format!("could not send solc request: {error}"))
                })?;
        }
        let output = child
            .wait_with_output()
            .map_err(|error| evm_build_error(format!("solc helper process failed: {error}")))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            let detail = if stderr.trim().is_empty() {
                stdout.trim()
            } else {
                stderr.trim()
            };
            return Err(evm_build_error(format!(
                "solc helper exited with {}: {detail}",
                output.status
            )));
        }
        let parsed: Value = serde_json::from_slice(&output.stdout).map_err(|error| {
            evm_build_error(format!(
                "solc helper returned invalid JSON: {error}; stdout: {}",
                String::from_utf8_lossy(&output.stdout)
            ))
        })?;
        let compiler_version = parsed
            .get("compiler_version")
            .and_then(Value::as_str)
            .ok_or_else(|| evm_build_error("solc helper output is missing `compiler_version`"))?
            .to_string();
        let abi = parsed
            .get("abi")
            .cloned()
            .ok_or_else(|| evm_build_error("solc helper output is missing `abi`"))?;
        let bytecode = parsed
            .get("bytecode")
            .and_then(Value::as_str)
            .ok_or_else(|| evm_build_error("solc helper output is missing `bytecode`"))?
            .to_string();
        let runtime_bytecode = parsed
            .get("runtime_bytecode")
            .and_then(Value::as_str)
            .ok_or_else(|| evm_build_error("solc helper output is missing `runtime_bytecode`"))?
            .to_string();
        Ok(EvmSolcOutput {
            compiler_version,
            abi,
            bytecode,
            runtime_bytecode,
        })
    }
}

fn canonical_abi_bytes(abi: &Value) -> CanvasResult<Vec<u8>> {
    if !abi.is_array() {
        return Err(CanvasError::Validation(
            "EVM build ABI must be a JSON array".to_string(),
        ));
    }
    let mut bytes = serde_json::to_vec_pretty(abi).map_err(CanvasError::Serialization)?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn normalize_hex_bytecode(label: &str, value: &str) -> Result<(String, usize), String> {
    let digits = value
        .strip_prefix("0x")
        .ok_or_else(|| format!("{label} must be 0x-prefixed hex"))?;
    if digits.is_empty() {
        return Err(format!("{label} must not be empty"));
    }
    if digits.len() % 2 != 0 {
        return Err(format!("{label} must contain an even number of hex digits"));
    }
    if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(format!("{label} contains non-hex characters"));
    }
    let decoded =
        hex::decode(digits).map_err(|error| format!("{label} hex decode failed: {error}"))?;
    if decoded.is_empty() {
        return Err(format!("{label} must not be empty"));
    }
    Ok((format!("0x{}", hex::encode(&decoded)), decoded.len()))
}

/// Compile a prepared source artifact with `compiler` and write the combined
/// source + ABI + bytecode build into a non-existent or empty directory.
/// Compilation happens before creating the output directory, so compiler
/// refusals leave no partial artifact behind.
pub fn build_evm_artifact(
    out_dir: &Path,
    input: &EvmArtifactInput,
    compiler: &dyn EvmSolidityCompiler,
) -> CanvasResult<(EvmBuildManifest, PathBuf)> {
    let prepared = prepare_evm_artifact(input)?;
    let optimizer_enabled = false;
    let optimizer_runs = EVM_BUILD_OPTIMIZER_RUNS;
    let output = compiler.compile(
        &prepared.source,
        &prepared.manifest.contract_name,
        optimizer_enabled,
        optimizer_runs,
        EVM_BUILD_EVM_VERSION,
    )?;
    if !output.compiler_version.starts_with(EVM_SOLC_VERSION_PREFIX) {
        return Err(evm_build_error(format!(
            "compiler version `{}` is not pinned solc {}",
            output.compiler_version, EVM_SOLC_VERSION_PREFIX
        )));
    }
    let abi_bytes = canonical_abi_bytes(&output.abi)
        .map_err(|error| evm_build_error(format!("compiler returned an invalid ABI: {error}")))?;
    let (bytecode, bytecode_bytes) =
        normalize_hex_bytecode("creation bytecode", &output.bytecode).map_err(evm_build_error)?;
    let (runtime_bytecode, runtime_bytecode_bytes) =
        normalize_hex_bytecode("runtime bytecode", &output.runtime_bytecode)
            .map_err(evm_build_error)?;
    let mut artifact_manifest_bytes =
        serde_json::to_vec_pretty(&prepared.manifest).map_err(CanvasError::Serialization)?;
    artifact_manifest_bytes.push(b'\n');
    let manifest = EvmBuildManifest {
        schema: EVM_BUILD_SCHEMA.to_string(),
        backend_schema: EVM_BACKEND_SCHEMA.to_string(),
        artifact_schema: prepared.manifest.schema.clone(),
        contract: prepared.manifest.contract.clone(),
        contract_name: prepared.manifest.contract_name.clone(),
        handlers: prepared.manifest.handlers.clone(),
        solidity_pragma: prepared.manifest.solidity_pragma.clone(),
        compiler: EvmCompilerSettings {
            name: "solc".to_string(),
            version: output.compiler_version.clone(),
            optimizer_enabled,
            optimizer_runs,
            evm_version: EVM_BUILD_EVM_VERSION.to_string(),
        },
        source_file: prepared.manifest.source_file.clone(),
        source_size_bytes: prepared.manifest.source_size_bytes,
        source_sha256: prepared.manifest.source_sha256.clone(),
        artifact_manifest_file: EVM_ARTIFACT_MANIFEST_FILE.to_string(),
        artifact_manifest_sha256: hash_bytes_prefixed(&artifact_manifest_bytes),
        abi_file: EVM_BUILD_ABI_FILE.to_string(),
        abi_size_bytes: abi_bytes.len(),
        abi_sha256: hash_bytes_prefixed(&abi_bytes),
        bytecode_file: EVM_BUILD_BYTECODE_FILE.to_string(),
        bytecode_size_bytes: bytecode.len(),
        bytecode_sha256: hash_bytes_prefixed(bytecode.as_bytes()),
        bytecode_bytes,
        runtime_bytecode_file: EVM_BUILD_RUNTIME_BYTECODE_FILE.to_string(),
        runtime_bytecode_size_bytes: runtime_bytecode.len(),
        runtime_bytecode_sha256: hash_bytes_prefixed(runtime_bytecode.as_bytes()),
        runtime_bytecode_bytes,
        notes: EVM_BUILD_NOTES
            .iter()
            .map(|note| note.to_string())
            .collect(),
    };
    // `write_evm_artifact` refuses a non-empty directory without modifying it
    // and cleans up only a directory it created/claimed itself. Only after it
    // succeeds do the extra files belong to this build and become safe to
    // remove on a later write failure.
    write_evm_artifact(out_dir, &prepared)?;
    let write_extra_result = (|| -> CanvasResult<()> {
        std::fs::write(out_dir.join(EVM_BUILD_ABI_FILE), &abi_bytes).map_err(CanvasError::Io)?;
        std::fs::write(out_dir.join(EVM_BUILD_BYTECODE_FILE), bytecode.as_bytes())
            .map_err(CanvasError::Io)?;
        std::fs::write(
            out_dir.join(EVM_BUILD_RUNTIME_BYTECODE_FILE),
            runtime_bytecode.as_bytes(),
        )
        .map_err(CanvasError::Io)?;
        let manifest_json = format!(
            "{}\n",
            serde_json::to_string_pretty(&manifest).map_err(CanvasError::Serialization)?
        );
        std::fs::write(
            out_dir.join(EVM_BUILD_MANIFEST_FILE),
            manifest_json.as_bytes(),
        )
        .map_err(CanvasError::Io)?;
        Ok(())
    })();
    if let Err(error) = write_extra_result {
        let _ = std::fs::remove_dir_all(out_dir);
        return Err(error);
    }
    Ok((manifest, out_dir.join(EVM_BUILD_MANIFEST_FILE)))
}

/// Read and deserialize `canvas.evm-build.json`.
pub fn read_evm_build_manifest(manifest_path: &Path) -> CanvasResult<EvmBuildManifest> {
    let content = std::fs::read_to_string(manifest_path).map_err(CanvasError::Io)?;
    serde_json::from_str(&content)
        .map_err(|error| build_error(format!("invalid canvas.evm-build.json: {error}")))
}

fn signature_error(message: impl Into<String>) -> CanvasError {
    CanvasError::Validation(format!(
        "EVM build signature verification failed: {}",
        message.into()
    ))
}

/// Canonical SHA-256 of an EVM build manifest, independent of file formatting.
pub fn evm_build_manifest_sha256(manifest: &EvmBuildManifest) -> CanvasResult<String> {
    let value = serde_json::to_value(manifest).map_err(CanvasError::Serialization)?;
    hash_value_prefixed(&canonicalize_json_value(&value))
}

/// Bytes covered by EVM build signatures: a dedicated domain prefix followed
/// by the canonicalized build manifest. This cannot be replayed as a contract
/// manifest, safety-report or release signature.
pub fn evm_build_signing_payload(manifest: &EvmBuildManifest) -> CanvasResult<Vec<u8>> {
    let value = serde_json::to_value(manifest).map_err(CanvasError::Serialization)?;
    let canonical = canonicalize_json_value(&value);
    let mut payload = EVM_BUILD_SIG_DOMAIN.to_vec();
    payload.extend(serde_json::to_vec(&canonical).map_err(CanvasError::Serialization)?);
    Ok(payload)
}

fn signature_file_matches_manifest(
    file: &EvmBuildSignatureFile,
    manifest: &EvmBuildManifest,
    manifest_hash: &str,
) -> bool {
    file.build_manifest_sha256 == manifest_hash
        && file.contract_name == manifest.contract_name
        && file.source_sha256 == manifest.source_sha256
        && file.bytecode_sha256 == manifest.bytecode_sha256
        && file.runtime_bytecode_sha256 == manifest.runtime_bytecode_sha256
}

/// Signs `manifest_path` and writes/updates `canvas.evm-build.sig.json` next
/// to it. With `pq_seed_hex` the signature is hybrid Ed25519 + ML-DSA-65;
/// without it, Ed25519 only (never satisfies a trust policy).
///
/// Signing does not recompile or prove the build; run `evm verify-build` for
/// reproducibility and `evm verify-build --trusted-signers` for authenticity.
pub fn sign_evm_build(
    manifest_path: &Path,
    ed25519_key_hex: &str,
    pq_seed_hex: Option<&str>,
) -> CanvasResult<SignatureEntry> {
    let manifest = read_evm_build_manifest(manifest_path)?;
    let base_dir = manifest_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let manifest_hash = evm_build_manifest_sha256(&manifest)?;
    let ed25519_key = decode_signing_key(ed25519_key_hex)?;
    let pq_key = pq_seed_hex.map(PqSigningKey::from_seed_hex).transpose()?;
    let payload = evm_build_signing_payload(&manifest)?;
    let entry = make_signature_entry(
        &payload,
        &ed25519_key,
        pq_key.as_ref(),
        EVM_BUILD_SIG_PQ_CONTEXT,
    )?;
    let sig_path = base_dir.join(EVM_BUILD_SIG_FILE);
    let mut file = if sig_path.exists() {
        let existing: EvmBuildSignatureFile =
            serde_json::from_str(&std::fs::read_to_string(&sig_path).map_err(CanvasError::Io)?)
                .map_err(|error| {
                    signature_error(format!("Invalid {EVM_BUILD_SIG_FILE}: {error}"))
                })?;
        if existing.schema != EVM_BUILD_SIG_SCHEMA
            || !signature_file_matches_manifest(&existing, &manifest, &manifest_hash)
        {
            return Err(signature_error(format!(
                "{EVM_BUILD_SIG_FILE} belongs to a different EVM build; refusing to mix signatures"
            )));
        }
        existing
    } else {
        EvmBuildSignatureFile {
            schema: EVM_BUILD_SIG_SCHEMA.to_string(),
            build_manifest_sha256: manifest_hash,
            contract_name: manifest.contract_name.clone(),
            source_sha256: manifest.source_sha256.clone(),
            bytecode_sha256: manifest.bytecode_sha256.clone(),
            runtime_bytecode_sha256: manifest.runtime_bytecode_sha256.clone(),
            signatures: Vec::new(),
        }
    };
    file.signatures.push(entry.clone());
    let mut json = serde_json::to_string_pretty(&file).map_err(CanvasError::Serialization)?;
    json.push('\n');
    std::fs::write(&sig_path, json).map_err(CanvasError::Io)?;
    Ok(entry)
}

/// Verifies the detached `canvas.evm-build.sig.json` sidecar when present.
///
/// A missing sidecar is `Unsigned` without a trust policy, and an error when
/// a trust policy is supplied. Any present signature must verify in full;
/// trust additionally requires a valid hybrid signature from a listed signer.
pub fn verify_evm_build_signatures(
    manifest: &EvmBuildManifest,
    base_dir: &Path,
    trust: Option<&TrustedSigners>,
) -> CanvasResult<SignatureCheck> {
    let sig_path = base_dir.join(EVM_BUILD_SIG_FILE);
    if !sig_path.exists() {
        if trust.is_some() {
            return Err(signature_error(format!(
                "EVM build is not signed: missing {EVM_BUILD_SIG_FILE}; sign the build with `evm sign-build`"
            )));
        }
        return Ok(SignatureCheck {
            status: SignatureStatus::Unsigned,
            signature_count: 0,
            hybrid_count: 0,
            trusted_signers: Vec::new(),
        });
    }
    let file: EvmBuildSignatureFile =
        serde_json::from_str(&std::fs::read_to_string(&sig_path).map_err(CanvasError::Io)?)
            .map_err(|error| signature_error(format!("Invalid {EVM_BUILD_SIG_FILE}: {error}")))?;
    if file.schema != EVM_BUILD_SIG_SCHEMA {
        return Err(signature_error(format!(
            "Unsupported {EVM_BUILD_SIG_FILE} schema '{}', expected '{}'",
            file.schema, EVM_BUILD_SIG_SCHEMA
        )));
    }
    let manifest_hash = evm_build_manifest_sha256(manifest)?;
    if file.build_manifest_sha256 != manifest_hash {
        return Err(signature_error(format!(
            "{EVM_BUILD_SIG_FILE} belongs to a different build manifest"
        )));
    }
    if file.contract_name != manifest.contract_name
        || file.source_sha256 != manifest.source_sha256
        || file.bytecode_sha256 != manifest.bytecode_sha256
        || file.runtime_bytecode_sha256 != manifest.runtime_bytecode_sha256
    {
        return Err(signature_error(format!(
            "{EVM_BUILD_SIG_FILE} is bound to a different EVM build"
        )));
    }
    let payload = evm_build_signing_payload(manifest)?;
    verify_signature_entries(
        &payload,
        &file.signatures,
        trust,
        EVM_BUILD_SIG_PQ_CONTEXT,
        "EVM build signature",
        "EVM build has no valid Ed25519 + ML-DSA-65 signature from a trusted signer",
    )
}

/// Verify a solc build directory: source artifact integrity, fixed files,
/// ABI/bytecode hashes and shapes, then recompile with the recorded compiler
/// settings and require identical ABI and bytecode.
pub fn verify_evm_build(
    manifest_path: &Path,
    compiler: &dyn EvmSolidityCompiler,
) -> CanvasResult<EvmBuildVerifyReport> {
    verify_evm_build_with_trust(manifest_path, compiler, None)
}

/// Like [`verify_evm_build`], optionally requiring a valid hybrid signature
/// from a trusted signer. When the build has a signature sidecar it is
/// validated even without a trust policy; when a trust policy is supplied an
/// unsigned or untrusted build fails closed.
pub fn verify_evm_build_with_trust(
    manifest_path: &Path,
    compiler: &dyn EvmSolidityCompiler,
    trust: Option<&TrustedSigners>,
) -> CanvasResult<EvmBuildVerifyReport> {
    let manifest = read_evm_build_manifest(manifest_path)?;
    let dir = manifest_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut checks: Vec<String> = Vec::new();

    if manifest.schema != EVM_BUILD_SCHEMA {
        return Err(build_error(format!(
            "manifest schema must be `{EVM_BUILD_SCHEMA}`, found `{}`",
            manifest.schema
        )));
    }
    if manifest.backend_schema != EVM_BACKEND_SCHEMA {
        return Err(build_error(format!(
            "manifest backend_schema must be `{EVM_BACKEND_SCHEMA}`, found `{}`",
            manifest.backend_schema
        )));
    }
    if manifest.solidity_pragma != SOLIDITY_PRAGMA {
        return Err(build_error(format!(
            "manifest solidity_pragma must be `{SOLIDITY_PRAGMA}`, found `{}`",
            manifest.solidity_pragma
        )));
    }
    if manifest.source_file != EVM_ARTIFACT_SOURCE_FILE
        || manifest.artifact_manifest_file != EVM_ARTIFACT_MANIFEST_FILE
        || manifest.abi_file != EVM_BUILD_ABI_FILE
        || manifest.bytecode_file != EVM_BUILD_BYTECODE_FILE
        || manifest.runtime_bytecode_file != EVM_BUILD_RUNTIME_BYTECODE_FILE
    {
        return Err(build_error(
            "manifest file names must be the fixed EVM build artifact names",
        ));
    }
    if manifest.compiler.name != "solc" {
        return Err(build_error(format!(
            "manifest compiler name must be `solc`, found `{}`",
            manifest.compiler.name
        )));
    }
    if !manifest
        .compiler
        .version
        .starts_with(EVM_SOLC_VERSION_PREFIX)
    {
        return Err(build_error(format!(
            "compiler version `{}` is not pinned solc {}",
            manifest.compiler.version, EVM_SOLC_VERSION_PREFIX
        )));
    }
    if manifest.compiler.optimizer_enabled
        || manifest.compiler.optimizer_runs != EVM_BUILD_OPTIMIZER_RUNS
        || manifest.compiler.evm_version != EVM_BUILD_EVM_VERSION
    {
        return Err(build_error(format!(
            "compiler settings must be optimizer disabled/runs {EVM_BUILD_OPTIMIZER_RUNS}/evmVersion {EVM_BUILD_EVM_VERSION}"
        )));
    }
    checks.push(
        "manifest schema, backend/pragma, fixed file names and pinned compiler settings"
            .to_string(),
    );

    let artifact_manifest_path = dir.join(&manifest.artifact_manifest_file);
    let artifact_manifest_bytes = std::fs::read(&artifact_manifest_path).map_err(|error| {
        build_error(format!(
            "could not read {}: {error}",
            artifact_manifest_path.display()
        ))
    })?;
    if hash_bytes_prefixed(&artifact_manifest_bytes) != manifest.artifact_manifest_sha256 {
        return Err(build_error(
            "canvas.evm-artifact.json sha256 mismatch against canvas.evm-build.json",
        ));
    }
    checks.push("canvas.evm-artifact.json sha256 matches the build manifest".to_string());

    let artifact_report = verify_evm_artifact(&artifact_manifest_path)?;
    if !artifact_report.verified {
        return Err(build_error(
            "source artifact verification did not report verified",
        ));
    }
    checks.push("source artifact verification passed".to_string());

    if artifact_report.source_sha256 != manifest.source_sha256
        || artifact_report.source_size_bytes != manifest.source_size_bytes
        || artifact_report.contract != manifest.contract
        || artifact_report.contract_name != manifest.contract_name
        || artifact_report.handlers != manifest.handlers
    {
        return Err(build_error(
            "build manifest source/contract/handler metadata differs from the source artifact",
        ));
    }
    checks.push("source metadata matches the source artifact manifest".to_string());

    let source_path = dir.join(&manifest.source_file);
    let source_bytes = std::fs::read(&source_path)
        .map_err(|error| build_error(format!("could not read contract.sol: {error}")))?;
    let source = std::str::from_utf8(&source_bytes)
        .map_err(|_| build_error("contract.sol is not valid UTF-8"))?;

    let abi_path = dir.join(&manifest.abi_file);
    let abi_bytes = std::fs::read(&abi_path)
        .map_err(|error| build_error(format!("could not read contract.abi.json: {error}")))?;
    if abi_bytes.len() != manifest.abi_size_bytes {
        return Err(build_error(format!(
            "contract.abi.json size mismatch: expected {}, found {}",
            manifest.abi_size_bytes,
            abi_bytes.len()
        )));
    }
    if hash_bytes_prefixed(&abi_bytes) != manifest.abi_sha256 {
        return Err(build_error("contract.abi.json sha256 mismatch"));
    }
    let abi_value: Value = serde_json::from_slice(&abi_bytes)
        .map_err(|error| build_error(format!("contract.abi.json is not valid JSON: {error}")))?;
    if !abi_value.is_array() {
        return Err(build_error("contract.abi.json must contain a JSON array"));
    }
    let canonical = canonical_abi_bytes(&abi_value)
        .map_err(|error| build_error(format!("contract.abi.json is not canonical: {error}")))?;
    if canonical != abi_bytes {
        return Err(build_error(
            "contract.abi.json is not canonical pretty-printed ABI JSON",
        ));
    }
    checks.push("contract.abi.json size, hash and canonical ABI JSON".to_string());

    let bytecode_path = dir.join(&manifest.bytecode_file);
    let bytecode_bytes_file = std::fs::read(&bytecode_path)
        .map_err(|error| build_error(format!("could not read contract.bytecode.hex: {error}")))?;
    if bytecode_bytes_file.len() != manifest.bytecode_size_bytes {
        return Err(build_error(format!(
            "contract.bytecode.hex size mismatch: expected {}, found {}",
            manifest.bytecode_size_bytes,
            bytecode_bytes_file.len()
        )));
    }
    if hash_bytes_prefixed(&bytecode_bytes_file) != manifest.bytecode_sha256 {
        return Err(build_error("contract.bytecode.hex sha256 mismatch"));
    }
    let bytecode_text = std::str::from_utf8(&bytecode_bytes_file)
        .map_err(|_| build_error("contract.bytecode.hex is not UTF-8 text"))?;
    let (bytecode, bytecode_len) =
        normalize_hex_bytecode("contract.bytecode.hex", bytecode_text).map_err(build_error)?;
    if bytecode_len != manifest.bytecode_bytes {
        return Err(build_error(format!(
            "contract.bytecode.hex byte length mismatch: expected {}, found {bytecode_len}",
            manifest.bytecode_bytes
        )));
    }
    if bytecode != bytecode_text {
        return Err(build_error(
            "contract.bytecode.hex must be lowercase 0x-prefixed hex without whitespace",
        ));
    }
    checks
        .push("contract.bytecode.hex size, hash and lowercase 0x-prefixed hex length".to_string());

    let runtime_path = dir.join(&manifest.runtime_bytecode_file);
    let runtime_bytes_file = std::fs::read(&runtime_path)
        .map_err(|error| build_error(format!("could not read contract.runtime.hex: {error}")))?;
    if runtime_bytes_file.len() != manifest.runtime_bytecode_size_bytes {
        return Err(build_error(format!(
            "contract.runtime.hex size mismatch: expected {}, found {}",
            manifest.runtime_bytecode_size_bytes,
            runtime_bytes_file.len()
        )));
    }
    if hash_bytes_prefixed(&runtime_bytes_file) != manifest.runtime_bytecode_sha256 {
        return Err(build_error("contract.runtime.hex sha256 mismatch"));
    }
    let runtime_text = std::str::from_utf8(&runtime_bytes_file)
        .map_err(|_| build_error("contract.runtime.hex is not UTF-8 text"))?;
    let (runtime_bytecode, runtime_len) =
        normalize_hex_bytecode("contract.runtime.hex", runtime_text).map_err(build_error)?;
    if runtime_len != manifest.runtime_bytecode_bytes {
        return Err(build_error(format!(
            "contract.runtime.hex byte length mismatch: expected {}, found {runtime_len}",
            manifest.runtime_bytecode_bytes
        )));
    }
    if runtime_bytecode != runtime_text {
        return Err(build_error(
            "contract.runtime.hex must be lowercase 0x-prefixed hex without whitespace",
        ));
    }
    checks.push("contract.runtime.hex size, hash and lowercase 0x-prefixed hex length".to_string());

    let recompiled = compiler.compile(
        source,
        &manifest.contract_name,
        manifest.compiler.optimizer_enabled,
        manifest.compiler.optimizer_runs,
        &manifest.compiler.evm_version,
    )?;
    if recompiled.compiler_version != manifest.compiler.version {
        return Err(build_error(format!(
            "compiler version mismatch: manifest `{}`, actual `{}`",
            manifest.compiler.version, recompiled.compiler_version
        )));
    }
    checks.push("recompilation used the pinned compiler and matching version".to_string());

    let recompiled_abi = canonical_abi_bytes(&recompiled.abi)
        .map_err(|error| build_error(format!("recompiled ABI is invalid: {error}")))?;
    if recompiled_abi != abi_bytes {
        return Err(build_error("recompiled ABI differs from contract.abi.json"));
    }
    checks.push("recompiled ABI matches contract.abi.json".to_string());

    let (recompiled_bytecode, _) =
        normalize_hex_bytecode("recompiled creation bytecode", &recompiled.bytecode)
            .map_err(build_error)?;
    let (recompiled_runtime, _) =
        normalize_hex_bytecode("recompiled runtime bytecode", &recompiled.runtime_bytecode)
            .map_err(build_error)?;
    if recompiled_bytecode != bytecode_text || recompiled_runtime != runtime_text {
        return Err(build_error(
            "recompiled bytecode differs from contract.bytecode.hex or contract.runtime.hex",
        ));
    }
    checks.push(
        "recompiled creation and runtime bytecode match contract.bytecode.hex and contract.runtime.hex".to_string(),
    );

    let signature = if dir.join(EVM_BUILD_SIG_FILE).exists() || trust.is_some() {
        Some(verify_evm_build_signatures(&manifest, dir, trust)?)
    } else {
        None
    };

    Ok(EvmBuildVerifyReport {
        schema: EVM_BUILD_VERIFY_SCHEMA.to_string(),
        manifest_path: manifest_path.display().to_string(),
        artifact_manifest_path: artifact_manifest_path.display().to_string(),
        verified: true,
        checks,
        contract: manifest.contract,
        contract_name: manifest.contract_name,
        handlers: manifest.handlers,
        compiler_version: manifest.compiler.version,
        optimizer_enabled: manifest.compiler.optimizer_enabled,
        optimizer_runs: manifest.compiler.optimizer_runs,
        evm_version: manifest.compiler.evm_version,
        source_sha256: manifest.source_sha256,
        abi_sha256: manifest.abi_sha256,
        bytecode_sha256: manifest.bytecode_sha256,
        runtime_bytecode_sha256: manifest.runtime_bytecode_sha256,
        bytecode_bytes: manifest.bytecode_bytes,
        runtime_bytecode_bytes: manifest.runtime_bytecode_bytes,
        signature,
    })
}

#[cfg(test)]
mod signing_tests {
    use super::*;
    use crate::artifact::signing::{generate_signer, ALG_ED25519, ALG_HYBRID};

    fn fixture_manifest(contract_name: &str) -> EvmBuildManifest {
        EvmBuildManifest {
            schema: EVM_BUILD_SCHEMA.to_string(),
            backend_schema: EVM_BACKEND_SCHEMA.to_string(),
            artifact_schema: super::super::artifact::EVM_ARTIFACT_SCHEMA.to_string(),
            contract: "Fixture".to_string(),
            contract_name: contract_name.to_string(),
            handlers: vec!["main".to_string()],
            solidity_pragma: SOLIDITY_PRAGMA.to_string(),
            compiler: EvmCompilerSettings {
                name: "solc".to_string(),
                version: "0.8.30+commit.73712a01.Emscripten.clang".to_string(),
                optimizer_enabled: false,
                optimizer_runs: EVM_BUILD_OPTIMIZER_RUNS,
                evm_version: EVM_BUILD_EVM_VERSION.to_string(),
            },
            source_file: EVM_ARTIFACT_SOURCE_FILE.to_string(),
            source_size_bytes: 10,
            source_sha256: "sha256:source".to_string(),
            artifact_manifest_file: EVM_ARTIFACT_MANIFEST_FILE.to_string(),
            artifact_manifest_sha256: "sha256:artifact".to_string(),
            abi_file: EVM_BUILD_ABI_FILE.to_string(),
            abi_size_bytes: 2,
            abi_sha256: "sha256:abi".to_string(),
            bytecode_file: EVM_BUILD_BYTECODE_FILE.to_string(),
            bytecode_size_bytes: 6,
            bytecode_sha256: "sha256:bytecode".to_string(),
            bytecode_bytes: 3,
            runtime_bytecode_file: EVM_BUILD_RUNTIME_BYTECODE_FILE.to_string(),
            runtime_bytecode_size_bytes: 6,
            runtime_bytecode_sha256: "sha256:runtime".to_string(),
            runtime_bytecode_bytes: 3,
            notes: vec!["fixture".to_string()],
        }
    }

    fn write_fixture(dir: &Path, manifest: &EvmBuildManifest) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(EVM_BUILD_MANIFEST_FILE);
        let mut json = serde_json::to_string_pretty(manifest).unwrap();
        json.push('\n');
        std::fs::write(&path, json).unwrap();
        path
    }

    fn trust_signer(signer: &crate::artifact::signing::GeneratedSigner) -> TrustedSigners {
        TrustedSigners {
            signers: vec![signer.trusted.clone()],
        }
    }

    #[test]
    fn evm_build_signature_roundtrip_domain_and_tamper_rejection() {
        let dir =
            std::env::temp_dir().join(format!("canvas-evm-sign-unit-a-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let manifest = fixture_manifest("FixtureA");
        let path = write_fixture(&dir, &manifest);
        let signer = generate_signer("builder");
        let entry = sign_evm_build(
            &path,
            &signer.ed25519_seed_hex,
            Some(&signer.ml_dsa_65_seed_hex),
        )
        .unwrap();
        assert_eq!(entry.algorithm, ALG_HYBRID);
        assert_eq!(entry.public_key, signer.trusted.ed25519);
        assert_eq!(
            entry.pq_public_key.as_deref(),
            Some(signer.trusted.ml_dsa_65.as_str())
        );
        let saved = read_evm_build_manifest(&path).unwrap();
        let trust = trust_signer(&signer);
        assert!(evm_build_signing_payload(&saved)
            .unwrap()
            .starts_with(EVM_BUILD_SIG_DOMAIN));
        let untrusted = verify_evm_build_signatures(&saved, &dir, None).unwrap();
        assert_eq!(untrusted.status, SignatureStatus::ValidUntrusted);
        assert_eq!(untrusted.signature_count, 1);
        assert_eq!(untrusted.hybrid_count, 1);
        assert!(untrusted.trusted_signers.is_empty());
        let trusted = verify_evm_build_signatures(&saved, &dir, Some(&trust)).unwrap();
        assert_eq!(trusted.status, SignatureStatus::Trusted);
        assert_eq!(trusted.trusted_signers, vec!["builder".to_string()]);

        let sig_path = dir.join(EVM_BUILD_SIG_FILE);
        let mut file: EvmBuildSignatureFile =
            serde_json::from_str(&std::fs::read_to_string(&sig_path).unwrap()).unwrap();
        let wrong = make_signature_entry(
            b"not the EVM build signing payload",
            &decode_signing_key(&signer.ed25519_seed_hex).unwrap(),
            Some(&PqSigningKey::from_seed_hex(&signer.ml_dsa_65_seed_hex).unwrap()),
            b"wrong-context",
        )
        .unwrap();
        file.signatures = vec![wrong];
        std::fs::write(&sig_path, serde_json::to_string_pretty(&file).unwrap()).unwrap();
        let error = verify_evm_build_signatures(&saved, &dir, Some(&trust))
            .expect_err("signatures over another payload must not verify");
        let message = error.to_string();
        assert!(message.contains("EVM build signature 0"), "{message}");
        assert!(message.contains("Ed25519 verification failed"), "{message}");

        let mut changed = saved.clone();
        changed.notes.push("tampered".to_string());
        let _ = write_fixture(&dir, &changed);
        let changed = read_evm_build_manifest(&path).unwrap();
        let error = verify_evm_build_signatures(&changed, &dir, Some(&trust))
            .expect_err("changed manifest must not match the signed binding");
        assert!(
            error.to_string().contains("different build manifest"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn evm_build_signature_classical_never_satisfies_trust_and_mixing_is_refused() {
        let dir =
            std::env::temp_dir().join(format!("canvas-evm-sign-unit-b-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let manifest = fixture_manifest("FixtureB");
        let path = write_fixture(&dir, &manifest);
        let signer = generate_signer("builder");
        let trust = trust_signer(&signer);
        let saved = read_evm_build_manifest(&path).unwrap();
        let error = verify_evm_build_signatures(&saved, &dir, Some(&trust))
            .expect_err("a missing sidecar must fail closed under trust");
        assert!(error.to_string().contains("not signed: missing"), "{error}");
        assert_eq!(
            verify_evm_build_signatures(&saved, &dir, None)
                .unwrap()
                .status,
            SignatureStatus::Unsigned
        );

        let classical = sign_evm_build(&path, &signer.ed25519_seed_hex, None).unwrap();
        assert_eq!(classical.algorithm, ALG_ED25519);
        assert!(classical.pq_public_key.is_none());
        let untrusted = verify_evm_build_signatures(&saved, &dir, None).unwrap();
        assert_eq!(untrusted.status, SignatureStatus::ValidUntrusted);
        assert_eq!(untrusted.hybrid_count, 0);
        let error = verify_evm_build_signatures(&saved, &dir, Some(&trust))
            .expect_err("classical-only must never satisfy a trust policy");
        assert!(
            error
                .to_string()
                .contains("no valid Ed25519 + ML-DSA-65 signature from a trusted signer"),
            "{error}"
        );

        let hybrid = sign_evm_build(
            &path,
            &signer.ed25519_seed_hex,
            Some(&signer.ml_dsa_65_seed_hex),
        )
        .unwrap();
        assert_eq!(hybrid.algorithm, ALG_HYBRID);
        let trusted = verify_evm_build_signatures(&saved, &dir, Some(&trust)).unwrap();
        assert_eq!(trusted.status, SignatureStatus::Trusted);
        assert_eq!(trusted.signature_count, 2);
        assert_eq!(trusted.hybrid_count, 1);

        let mut other = saved.clone();
        other.source_sha256 = "sha256:different".to_string();
        let _ = write_fixture(&dir, &other);
        let error = sign_evm_build(
            &path,
            &signer.ed25519_seed_hex,
            Some(&signer.ml_dsa_65_seed_hex),
        )
        .expect_err("must refuse to mix signatures for a different build");
        assert!(
            error.to_string().contains("refusing to mix signatures"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
