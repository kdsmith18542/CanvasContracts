//! Manifest signing and verification.
//!
//! Signatures are hybrid by default: every signer holds an Ed25519 key and an
//! ML-DSA-65 (FIPS 204) key and signs the same payload with both. A hybrid
//! signature only counts when both halves verify, so it stays sound if either
//! scheme is broken, including Ed25519 by a future quantum computer. This
//! mirrors the Ed25519 + ML-DSA-65 co-signing used by the BaaLS node.
//!
//! What is signed is the build: the manifest minus `signatures`, `deployment`
//! and `archive`. Deploying or archiving a bundle records receipts in those
//! sections without breaking the build signature.
//!
//! An embedded public key proves nothing on its own, since anyone can re-sign
//! a modified bundle with a fresh key. Verification therefore takes an
//! optional list of trusted signers; with one, at least one hybrid signature
//! from a listed signer is required.

use std::path::Path;

use ed25519_dalek::Signer as _;
use fips204::ml_dsa_65;
use fips204::traits::{KeyGen, SerDes, Signer as _, Verifier as _};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use super::hash::{canonicalize_json_value, hash_value_prefixed};
use super::manifest::{ContractManifest, SignatureEntry};
use crate::error::{CanvasError, CanvasResult};

/// Ed25519 and ML-DSA-65 over the same payload; both must verify.
pub const ALG_HYBRID: &str = "ed25519+ml-dsa-65";
/// Ed25519 only. Accepted when valid, but never satisfies a trust policy.
pub const ALG_ED25519: &str = "ed25519";

/// Schema of the standalone safety-report signature sidecar.
pub const SAFETY_REPORT_SIG_SCHEMA: &str = "canvas.safety-report.sig.v1";
/// File name of the safety-report signature sidecar inside a bundle directory.
pub const SAFETY_REPORT_SIG_FILE: &str = "safety-report.sig.json";

/// Domain separation for the signed payload, so a manifest signature can't
/// be replayed as a signature over some other CanvasContracts message.
const PAYLOAD_DOMAIN: &[u8] = b"canvas.contract.manifest.sig.v2\n";
/// FIPS 204 context string for ML-DSA-65 manifest signatures.
const PQ_CONTEXT: &[u8] = b"canvas-contract-manifest-v2";
/// Domain separation for signatures over `safety-report.json`.
const SAFETY_REPORT_PAYLOAD_DOMAIN: &[u8] = b"canvas.safety-report.sig.v1\n";
/// FIPS 204 context string for ML-DSA-65 safety-report signatures.
const SAFETY_REPORT_PQ_CONTEXT: &[u8] = b"canvas-safety-report-v1";

/// Manifest sections that are not part of the signed build.
const UNSIGNED_SECTIONS: &[&str] = &["signatures", "deployment", "archive"];

/// Bytes covered by a manifest signature.
pub fn manifest_signing_payload(manifest: &ContractManifest) -> CanvasResult<Vec<u8>> {
    let mut value = serde_json::to_value(manifest).map_err(CanvasError::Serialization)?;
    if let Some(object) = value.as_object_mut() {
        for section in UNSIGNED_SECTIONS {
            object.remove(*section);
        }
    }
    let canonical = canonicalize_json_value(&value);
    let mut payload = PAYLOAD_DOMAIN.to_vec();
    payload.extend(serde_json::to_vec(&canonical).map_err(CanvasError::Serialization)?);
    Ok(payload)
}

/// Sidecar file `safety-report.sig.json`: signatures over the canonical
/// `safety-report.json` bound to the bundle's manifest hashes.
///
/// The manifest signature already covers `validation.safety_report_hash`, so
/// the report is indirectly signed with the bundle. Signing the report as well
/// lets a recipient verify `safety-report.json` on its own and pins every
/// result to the exact graph/WASM/ABI/node-pack build it was produced for.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SafetyReportSignatureFile {
    pub schema: String,
    pub safety_report_hash: String,
    pub graph_hash: String,
    pub wasm_hash: String,
    pub signatures: Vec<SignatureEntry>,
}

/// Bytes covered by a safety-report signature: the canonical report plus the
/// manifest bindings it belongs to (hashes, target profile and compiler).
pub fn safety_report_signing_payload(
    safety_report: &serde_json::Value,
    manifest: &ContractManifest,
    safety_report_hash: &str,
) -> CanvasResult<Vec<u8>> {
    let bindings = serde_json::json!({
        "safety_report_hash": safety_report_hash,
        "graph_hash": manifest.source.graph_hash,
        "node_pack_lock_hash": manifest.source.node_pack_lock_hash,
        "wasm_hash": manifest.artifact.wasm_hash,
        "wit_hash": manifest.abi.wit_hash,
        "json_abi_hash": manifest.abi.json_abi_hash,
        "target": manifest.target,
        "compiler": manifest.compiler,
    });
    let value = serde_json::json!({
        "schema": SAFETY_REPORT_SIG_SCHEMA,
        "bindings": canonicalize_json_value(&bindings),
        "report": canonicalize_json_value(safety_report),
    });
    let canonical = canonicalize_json_value(&value);
    let mut payload = SAFETY_REPORT_PAYLOAD_DOMAIN.to_vec();
    payload.extend(serde_json::to_vec(&canonical).map_err(CanvasError::Serialization)?);
    Ok(payload)
}

/// Decodes an Ed25519 signing key given as a 32-byte seed or 64-byte keypair.
pub fn decode_signing_key(private_key_hex: &str) -> CanvasResult<ed25519_dalek::SigningKey> {
    let mut key_bytes = hex::decode(private_key_hex.trim().trim_start_matches("0x"))
        .map_err(|_| CanvasError::Validation("Invalid signing key hex".to_string()))?;

    let key = match key_bytes.len() {
        32 => {
            let mut seed: [u8; 32] = [0u8; 32];
            seed.copy_from_slice(&key_bytes);
            let key = ed25519_dalek::SigningKey::from_bytes(&seed);
            seed.zeroize();
            key
        }
        64 => {
            let mut keypair: [u8; 64] = [0u8; 64];
            keypair.copy_from_slice(&key_bytes);
            let key = ed25519_dalek::SigningKey::from_keypair_bytes(&keypair);
            keypair.zeroize();
            key.map_err(|e| CanvasError::Validation(format!("Invalid Ed25519 signing key: {}", e)))?
        }
        _ => {
            key_bytes.zeroize();
            return Err(CanvasError::Validation(
                "Signing key must be 32-byte seed or 64-byte keypair".to_string(),
            ));
        }
    };

    key_bytes.zeroize();
    Ok(key)
}

/// An ML-DSA-65 signing key, derived from a 32-byte seed.
pub struct PqSigningKey {
    sk: ml_dsa_65::PrivateKey,
    pk_bytes: Vec<u8>,
}

impl PqSigningKey {
    pub fn from_seed(seed: &[u8; 32]) -> Self {
        let (pk, sk) = ml_dsa_65::KG::keygen_from_seed(seed);
        Self {
            sk,
            pk_bytes: pk.into_bytes().to_vec(),
        }
    }

    /// Decodes a 32-byte hex seed.
    pub fn from_seed_hex(seed_hex: &str) -> CanvasResult<Self> {
        let mut bytes = hex::decode(seed_hex.trim().trim_start_matches("0x"))
            .map_err(|_| CanvasError::Validation("Invalid ML-DSA-65 seed hex".to_string()))?;
        if bytes.len() != 32 {
            bytes.zeroize();
            return Err(CanvasError::Validation(
                "ML-DSA-65 key must be a 32-byte hex seed".to_string(),
            ));
        }
        let mut seed = [0u8; 32];
        seed.copy_from_slice(&bytes);
        bytes.zeroize();
        let key = Self::from_seed(&seed);
        seed.zeroize();
        Ok(key)
    }

    pub fn public_key_hex(&self) -> String {
        hex::encode(&self.pk_bytes)
    }

    fn sign(&self, msg: &[u8], context: &[u8]) -> CanvasResult<Vec<u8>> {
        let sig = self
            .sk
            .try_sign(msg, context)
            .map_err(|e| CanvasError::Validation(format!("ML-DSA-65 signing failed: {}", e)))?;
        Ok(sig.to_vec())
    }
}

fn verify_ed25519(public_key_hex: &str, msg: &[u8], signature_hex: &str) -> Result<(), String> {
    let pk_bytes = hex::decode(public_key_hex).map_err(|_| "invalid public key hex")?;
    let pk: [u8; 32] = pk_bytes
        .as_slice()
        .try_into()
        .map_err(|_| "Ed25519 public key must be 32 bytes")?;
    let verifying_key = ed25519_dalek::VerifyingKey::from_bytes(&pk)
        .map_err(|e| format!("Ed25519 public key parse failed: {}", e))?;
    let sig_bytes = hex::decode(signature_hex).map_err(|_| "invalid signature hex")?;
    let signature = ed25519_dalek::Signature::from_slice(&sig_bytes)
        .map_err(|e| format!("Ed25519 signature parse failed: {}", e))?;
    verifying_key
        .verify_strict(msg, &signature)
        .map_err(|e| format!("Ed25519 verification failed: {}", e))
}

fn verify_ml_dsa_65(
    public_key_hex: &str,
    msg: &[u8],
    signature_hex: &str,
    context: &[u8],
) -> Result<(), String> {
    let pk_bytes = hex::decode(public_key_hex).map_err(|_| "invalid ML-DSA-65 public key hex")?;
    let pk_arr: [u8; ml_dsa_65::PK_LEN] = pk_bytes
        .as_slice()
        .try_into()
        .map_err(|_| "ML-DSA-65 public key has the wrong length")?;
    let pk = ml_dsa_65::PublicKey::try_from_bytes(pk_arr)
        .map_err(|e| format!("ML-DSA-65 public key parse failed: {}", e))?;
    let sig_bytes = hex::decode(signature_hex).map_err(|_| "invalid ML-DSA-65 signature hex")?;
    let sig: [u8; ml_dsa_65::SIG_LEN] = sig_bytes
        .as_slice()
        .try_into()
        .map_err(|_| "ML-DSA-65 signature has the wrong length")?;
    if pk.verify(msg, &sig, context) {
        Ok(())
    } else {
        Err("ML-DSA-65 verification failed".to_string())
    }
}

pub(crate) fn make_signature_entry(
    payload: &[u8],
    ed25519_key: &ed25519_dalek::SigningKey,
    pq_key: Option<&PqSigningKey>,
    pq_context: &[u8],
) -> CanvasResult<SignatureEntry> {
    let signature = ed25519_key.sign(payload);
    Ok(match pq_key {
        Some(pq_key) => SignatureEntry {
            algorithm: ALG_HYBRID.to_string(),
            public_key: hex::encode(ed25519_key.verifying_key().to_bytes()),
            signature: hex::encode(signature.to_bytes()),
            pq_public_key: Some(pq_key.public_key_hex()),
            pq_signature: Some(hex::encode(pq_key.sign(payload, pq_context)?)),
        },
        None => SignatureEntry {
            algorithm: ALG_ED25519.to_string(),
            public_key: hex::encode(ed25519_key.verifying_key().to_bytes()),
            signature: hex::encode(signature.to_bytes()),
            pq_public_key: None,
            pq_signature: None,
        },
    })
}

/// Adds a signature to `manifest`. With `pq_key` the signature is hybrid
/// (Ed25519 + ML-DSA-65); without it, Ed25519 only.
pub fn sign_manifest(
    manifest: &mut ContractManifest,
    ed25519_key: &ed25519_dalek::SigningKey,
    pq_key: Option<&PqSigningKey>,
) -> CanvasResult<SignatureEntry> {
    let payload = manifest_signing_payload(manifest)?;
    let entry = make_signature_entry(&payload, ed25519_key, pq_key, PQ_CONTEXT)?;
    manifest.signatures.push(entry.clone());
    Ok(entry)
}

/// Signs the manifest at `manifest_path` in place.
///
/// `pq_seed_hex` is the ML-DSA-65 seed; pass `None` only for an explicitly
/// classical-only signature, which never satisfies a trust policy.
pub fn sign_artifact_manifest(
    manifest_path: &Path,
    ed25519_key_hex: &str,
    pq_seed_hex: Option<&str>,
) -> CanvasResult<SignatureEntry> {
    let mut manifest = ContractManifest::read_from_path(manifest_path)?;
    let ed25519_key = decode_signing_key(ed25519_key_hex)?;
    let pq_key = pq_seed_hex.map(PqSigningKey::from_seed_hex).transpose()?;
    let entry = sign_manifest(&mut manifest, &ed25519_key, pq_key.as_ref())?;
    manifest.write_to_path(manifest_path)?;
    Ok(entry)
}

/// Signs `safety-report.json` next to `manifest_path` and writes/updates
/// `safety-report.sig.json`. The report must already match the manifest's
/// `validation.safety_report_hash`.
pub fn sign_artifact_safety_report(
    manifest_path: &Path,
    ed25519_key_hex: &str,
    pq_seed_hex: Option<&str>,
) -> CanvasResult<SignatureEntry> {
    let manifest = ContractManifest::read_from_path(manifest_path)?;
    let base_dir = manifest_path.parent().ok_or_else(|| {
        CanvasError::Validation("Manifest path must have a parent directory".to_string())
    })?;
    let report_path = base_dir.join("safety-report.json");
    let report_value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&report_path).map_err(CanvasError::Io)?)
            .map_err(CanvasError::Serialization)?;
    let report_hash = hash_value_prefixed(&canonicalize_json_value(&report_value))?;
    if report_hash != manifest.validation.safety_report_hash {
        return Err(CanvasError::Validation(format!(
            "Safety report hash does not match manifest (manifest={}, actual={}); rebuild the artifact before signing",
            manifest.validation.safety_report_hash, report_hash
        )));
    }

    let ed25519_key = decode_signing_key(ed25519_key_hex)?;
    let pq_key = pq_seed_hex.map(PqSigningKey::from_seed_hex).transpose()?;
    let payload = safety_report_signing_payload(&report_value, &manifest, &report_hash)?;
    let entry = make_signature_entry(
        &payload,
        &ed25519_key,
        pq_key.as_ref(),
        SAFETY_REPORT_PQ_CONTEXT,
    )?;

    let sig_path = base_dir.join(SAFETY_REPORT_SIG_FILE);
    let mut file = if sig_path.exists() {
        let existing: SafetyReportSignatureFile =
            serde_json::from_str(&std::fs::read_to_string(&sig_path).map_err(CanvasError::Io)?)
                .map_err(CanvasError::Serialization)?;
        if existing.schema != SAFETY_REPORT_SIG_SCHEMA
            || existing.safety_report_hash != report_hash
            || existing.graph_hash != manifest.source.graph_hash
            || existing.wasm_hash != manifest.artifact.wasm_hash
        {
            return Err(CanvasError::Validation(format!(
                "{} belongs to a different bundle; refusing to mix signatures",
                SAFETY_REPORT_SIG_FILE
            )));
        }
        existing
    } else {
        SafetyReportSignatureFile {
            schema: SAFETY_REPORT_SIG_SCHEMA.to_string(),
            safety_report_hash: report_hash,
            graph_hash: manifest.source.graph_hash.clone(),
            wasm_hash: manifest.artifact.wasm_hash.clone(),
            signatures: Vec::new(),
        }
    };
    file.signatures.push(entry.clone());
    let mut json = serde_json::to_string_pretty(&file).map_err(CanvasError::Serialization)?;
    json.push('\n');
    std::fs::write(&sig_path, json).map_err(CanvasError::Io)?;
    Ok(entry)
}

/// Signs both the manifest and its `safety-report.json` with the same keys.
/// Returns `(manifest_signature, safety_report_signature)`.
pub fn sign_artifact_bundle(
    manifest_path: &Path,
    ed25519_key_hex: &str,
    pq_seed_hex: Option<&str>,
) -> CanvasResult<(SignatureEntry, SignatureEntry)> {
    let manifest_entry = sign_artifact_manifest(manifest_path, ed25519_key_hex, pq_seed_hex)?;
    let report_entry = sign_artifact_safety_report(manifest_path, ed25519_key_hex, pq_seed_hex)?;
    Ok((manifest_entry, report_entry))
}

/// A signer whose signatures are accepted by a trust policy. Both keys are
/// required: only hybrid signatures count towards trust.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TrustedSigner {
    pub name: String,
    /// Ed25519 public key, hex.
    pub ed25519: String,
    /// ML-DSA-65 public key, hex.
    pub ml_dsa_65: String,
}

/// Trust policy file: `{"signers": [{"name", "ed25519", "ml_dsa_65"}]}`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TrustedSigners {
    pub signers: Vec<TrustedSigner>,
}

impl TrustedSigners {
    pub fn load(path: &Path) -> CanvasResult<Self> {
        let data = std::fs::read_to_string(path).map_err(CanvasError::Io)?;
        let trusted: Self = serde_json::from_str(&data).map_err(|e| {
            CanvasError::Config(format!(
                "Trusted signers file {} is not valid: {}",
                path.display(),
                e
            ))
        })?;
        if trusted.signers.is_empty() {
            return Err(CanvasError::Config(format!(
                "Trusted signers file {} lists no signers",
                path.display()
            )));
        }
        for signer in &trusted.signers {
            if signer.ed25519.trim().is_empty() || signer.ml_dsa_65.trim().is_empty() {
                return Err(CanvasError::Config(format!(
                    "Trusted signer '{}' needs both an ed25519 and an ml_dsa_65 public key",
                    signer.name
                )));
            }
        }
        Ok(trusted)
    }

    fn find(&self, entry: &SignatureEntry) -> Option<&TrustedSigner> {
        if entry.algorithm != ALG_HYBRID {
            return None;
        }
        let pq_key = entry.pq_public_key.as_deref()?;
        self.signers.iter().find(|signer| {
            signer.ed25519.eq_ignore_ascii_case(&entry.public_key)
                && signer.ml_dsa_65.eq_ignore_ascii_case(pq_key)
        })
    }
}

/// Outcome of signature verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignatureStatus {
    /// No signatures at all.
    Unsigned,
    /// Signatures are valid, but no trust policy was given, so nothing says
    /// who the signers are.
    ValidUntrusted,
    /// At least one valid hybrid signature from a trusted signer.
    Trusted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignatureCheck {
    pub status: SignatureStatus,
    pub signature_count: usize,
    pub hybrid_count: usize,
    /// Names of trusted signers whose signatures verified.
    pub trusted_signers: Vec<String>,
}

pub(crate) fn verify_signature_entries(
    payload: &[u8],
    entries: &[SignatureEntry],
    trust: Option<&TrustedSigners>,
    pq_context: &[u8],
    label: &str,
    untrusted_error: &str,
) -> CanvasResult<SignatureCheck> {
    let mut hybrid_count = 0;
    let mut trusted_signers = Vec::new();

    for (index, entry) in entries.iter().enumerate() {
        let fail =
            |reason: String| CanvasError::Validation(format!("{} {}: {}", label, index, reason));
        match entry.algorithm.as_str() {
            ALG_HYBRID => {
                let (pq_pk, pq_sig) = match (&entry.pq_public_key, &entry.pq_signature) {
                    (Some(pk), Some(sig)) => (pk, sig),
                    _ => {
                        return Err(fail(
                            "hybrid signature is missing its ML-DSA-65 half".into(),
                        ))
                    }
                };
                verify_ed25519(&entry.public_key, payload, &entry.signature).map_err(fail)?;
                verify_ml_dsa_65(pq_pk, payload, pq_sig, pq_context).map_err(fail)?;
                hybrid_count += 1;
            }
            ALG_ED25519 => {
                if entry.pq_public_key.is_some() || entry.pq_signature.is_some() {
                    return Err(fail(
                        "ed25519 signature carries unexpected ML-DSA-65 fields".into(),
                    ));
                }
                verify_ed25519(&entry.public_key, payload, &entry.signature).map_err(fail)?;
            }
            other => return Err(fail(format!("unsupported algorithm '{}'", other))),
        }

        if let Some(signer) = trust.and_then(|t| t.find(entry)) {
            if !trusted_signers.contains(&signer.name) {
                trusted_signers.push(signer.name.clone());
            }
        }
    }

    let status = if !trusted_signers.is_empty() {
        SignatureStatus::Trusted
    } else if entries.is_empty() {
        SignatureStatus::Unsigned
    } else {
        SignatureStatus::ValidUntrusted
    };

    if trust.is_some() && status != SignatureStatus::Trusted {
        return Err(CanvasError::Validation(untrusted_error.to_string()));
    }

    Ok(SignatureCheck {
        status,
        signature_count: entries.len(),
        hybrid_count,
        trusted_signers,
    })
}

/// Verifies every signature on the manifest. Any signature that is present
/// must verify in full. With `trust`, at least one valid hybrid signature
/// from a trusted signer is required.
pub fn verify_manifest_signatures(
    manifest: &ContractManifest,
    trust: Option<&TrustedSigners>,
) -> CanvasResult<SignatureCheck> {
    let payload = manifest_signing_payload(manifest)?;
    verify_signature_entries(
        &payload,
        &manifest.signatures,
        trust,
        PQ_CONTEXT,
        "Signature",
        "Manifest has no valid Ed25519 + ML-DSA-65 signature from a trusted signer",
    )
}

/// Verifies the standalone `safety-report.sig.json` sidecar when present.
///
/// A missing sidecar is `Unsigned` without a trust policy, and an error when a
/// trust policy is supplied.
pub fn verify_safety_report_signatures(
    safety_report: &serde_json::Value,
    manifest: &ContractManifest,
    base_dir: &Path,
    trust: Option<&TrustedSigners>,
) -> CanvasResult<SignatureCheck> {
    let sig_path = base_dir.join(SAFETY_REPORT_SIG_FILE);
    if !sig_path.exists() {
        if trust.is_some() {
            return Err(CanvasError::Validation(format!(
                "Safety report is not signed: missing {}; sign the bundle with `artifact sign`",
                SAFETY_REPORT_SIG_FILE
            )));
        }
        return Ok(SignatureCheck {
            status: SignatureStatus::Unsigned,
            signature_count: 0,
            hybrid_count: 0,
            trusted_signers: Vec::new(),
        });
    }

    let file: SafetyReportSignatureFile =
        serde_json::from_str(&std::fs::read_to_string(&sig_path).map_err(CanvasError::Io)?)
            .map_err(|e| {
                CanvasError::Validation(format!("Invalid {}: {}", SAFETY_REPORT_SIG_FILE, e))
            })?;
    if file.schema != SAFETY_REPORT_SIG_SCHEMA {
        return Err(CanvasError::Validation(format!(
            "Unsupported {} schema '{}', expected '{}'",
            SAFETY_REPORT_SIG_FILE, file.schema, SAFETY_REPORT_SIG_SCHEMA
        )));
    }

    let report_hash = hash_value_prefixed(&canonicalize_json_value(safety_report))?;
    if report_hash != manifest.validation.safety_report_hash
        || file.safety_report_hash != manifest.validation.safety_report_hash
    {
        return Err(CanvasError::Validation(
            "Safety report signature is for a different safety report".to_string(),
        ));
    }
    if file.graph_hash != manifest.source.graph_hash
        || file.wasm_hash != manifest.artifact.wasm_hash
    {
        return Err(CanvasError::Validation(
            "Safety report signature is bound to a different bundle".to_string(),
        ));
    }

    let payload = safety_report_signing_payload(safety_report, manifest, &report_hash)?;
    verify_signature_entries(
        &payload,
        &file.signatures,
        trust,
        SAFETY_REPORT_PQ_CONTEXT,
        "Safety report signature",
        "Safety report has no valid Ed25519 + ML-DSA-65 signature from a trusted signer",
    )
}

/// Freshly generated hybrid signing keys. Seeds are wiped on drop.
pub struct GeneratedSigner {
    pub ed25519_seed_hex: String,
    pub ml_dsa_65_seed_hex: String,
    pub trusted: TrustedSigner,
}

impl Drop for GeneratedSigner {
    fn drop(&mut self) {
        self.ed25519_seed_hex.zeroize();
        self.ml_dsa_65_seed_hex.zeroize();
    }
}

/// Generates a new Ed25519 + ML-DSA-65 signer from the OS random source.
pub fn generate_signer(name: &str) -> GeneratedSigner {
    let mut ed_seed = [0u8; 32];
    let mut pq_seed = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut ed_seed);
    rand::rngs::OsRng.fill_bytes(&mut pq_seed);

    let ed_key = ed25519_dalek::SigningKey::from_bytes(&ed_seed);
    let pq_key = PqSigningKey::from_seed(&pq_seed);
    let signer = GeneratedSigner {
        ed25519_seed_hex: hex::encode(ed_seed),
        ml_dsa_65_seed_hex: hex::encode(pq_seed),
        trusted: TrustedSigner {
            name: name.to_string(),
            ed25519: hex::encode(ed_key.verifying_key().to_bytes()),
            ml_dsa_65: pq_key.public_key_hex(),
        },
    };
    ed_seed.zeroize();
    pq_seed.zeroize();
    signer
}
