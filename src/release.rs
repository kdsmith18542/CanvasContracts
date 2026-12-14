//! Signed release artifacts (`canvas.release.v1`).
//!
//! A release manifest lists the files of a release with their sizes and
//! SHA-256 hashes, relative to the manifest's directory, and is signed with
//! the same hybrid Ed25519 + ML-DSA-65 scheme as artifact bundles. Signing
//! covers the canonical JSON of the manifest without `signatures`, under a
//! release-specific domain and ML-DSA-65 context, so a signature cannot be
//! replayed as an artifact manifest or safety-report signature.
//!
//! `release verify` checks every listed file against its size/hash, verifies
//! every signature present, and with a trusted-signers policy requires a
//! valid hybrid signature from a listed signer.

use crate::artifact::hash::{canonicalize_json_value, hash_bytes_prefixed};
use crate::artifact::manifest::SignatureEntry;
use crate::artifact::signing::{
    decode_signing_key, make_signature_entry, verify_signature_entries, PqSigningKey,
    SignatureCheck, TrustedSigners,
};
use crate::error::{CanvasError, CanvasResult};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub const RELEASE_MANIFEST_SCHEMA: &str = "canvas.release.v1";
const RELEASE_PAYLOAD_DOMAIN: &[u8] = b"canvas.release.sig.v1\n";
const RELEASE_PQ_CONTEXT: &[u8] = b"canvas-release-v1";

/// One file covered by a release manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseFile {
    /// POSIX-style relative path from the manifest directory (e.g. `bin/canvas-contracts`).
    pub path: String,
    pub size_bytes: u64,
    /// `sha256:<64 lowercase hex>` of the file bytes.
    pub sha256: String,
}

/// A signed release manifest.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseManifest {
    pub schema: String,
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub files: Vec<ReleaseFile>,
    #[serde(default)]
    pub signatures: Vec<SignatureEntry>,
}

impl ReleaseManifest {
    pub fn read_from_path(path: &Path) -> CanvasResult<Self> {
        let content = std::fs::read_to_string(path).map_err(CanvasError::Io)?;
        serde_json::from_str(&content).map_err(CanvasError::Serialization)
    }

    pub fn write_to_path(&self, path: &Path) -> CanvasResult<()> {
        let mut content = serde_json::to_string_pretty(self).map_err(CanvasError::Serialization)?;
        content.push('\n');
        std::fs::write(path, content).map_err(CanvasError::Io)
    }
}

/// Outcome of verifying a release manifest and its files.
#[derive(Debug, Clone)]
pub struct ReleaseVerifyOutput {
    pub manifest_path: PathBuf,
    pub name: String,
    pub version: String,
    pub files_checked: usize,
    pub signatures: SignatureCheck,
}

/// Canonical bytes covered by release manifest signatures: the manifest
/// without `signatures`, canonicalized, prefixed with the release domain.
pub fn release_signing_payload(manifest: &ReleaseManifest) -> CanvasResult<Vec<u8>> {
    let mut value = serde_json::to_value(manifest).map_err(CanvasError::Serialization)?;
    if let Some(object) = value.as_object_mut() {
        object.remove("signatures");
    }
    let canonical = canonicalize_json_value(&value);
    let mut payload = RELEASE_PAYLOAD_DOMAIN.to_vec();
    payload.extend(serde_json::to_vec(&canonical).map_err(CanvasError::Serialization)?);
    Ok(payload)
}

fn validate_release_path(path: &str) -> CanvasResult<()> {
    if path.is_empty() || path.starts_with('/') || path.contains('\\') || path.contains(':') {
        return Err(CanvasError::Validation(format!(
            "Release file path `{path}` must be a relative POSIX path inside the release directory"
        )));
    }
    for component in path.split('/') {
        if component.is_empty() || component == "." || component == ".." {
            return Err(CanvasError::Validation(format!(
                "Release file path `{path}` must not contain empty, `.` or `..` components"
            )));
        }
    }
    Ok(())
}

/// Validates schema, identity fields, file paths and uniqueness without
/// touching the filesystem.
pub fn validate_release_manifest(manifest: &ReleaseManifest) -> CanvasResult<()> {
    if manifest.schema != RELEASE_MANIFEST_SCHEMA {
        return Err(CanvasError::Validation(format!(
            "Unsupported release manifest schema '{}', expected '{}'",
            manifest.schema, RELEASE_MANIFEST_SCHEMA
        )));
    }
    if manifest.name.trim().is_empty() {
        return Err(CanvasError::Validation(
            "Release manifest name must not be empty".to_string(),
        ));
    }
    if manifest.version.trim().is_empty() {
        return Err(CanvasError::Validation(
            "Release manifest version must not be empty".to_string(),
        ));
    }
    if manifest
        .target
        .as_deref()
        .is_some_and(|target| target.trim().is_empty())
    {
        return Err(CanvasError::Validation(
            "Release manifest target must not be empty when set".to_string(),
        ));
    }
    if manifest.files.is_empty() {
        return Err(CanvasError::Validation(
            "Release manifest must list at least one file".to_string(),
        ));
    }
    let mut seen = BTreeSet::new();
    for file in &manifest.files {
        validate_release_path(&file.path)?;
        if !seen.insert(file.path.as_str()) {
            return Err(CanvasError::Validation(format!(
                "Release manifest lists file `{}` more than once",
                file.path
            )));
        }
    }
    Ok(())
}

fn manifest_parent_dir(manifest_path: &Path) -> &Path {
    manifest_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

/// Builds a release manifest for `files` under `manifest_path`'s directory.
///
/// Every file must exist as a regular file inside that directory (nested
/// relative paths are allowed); it is stored with its size and SHA-256 hash,
/// sorted by path. The manifest is not written and has no signatures yet.
pub fn build_release_manifest(
    manifest_path: &Path,
    name: &str,
    version: &str,
    target: Option<String>,
    files: &[PathBuf],
) -> CanvasResult<ReleaseManifest> {
    if name.trim().is_empty() || version.trim().is_empty() {
        return Err(CanvasError::Config(
            "Release name and version must not be empty".to_string(),
        ));
    }
    if files.is_empty() {
        return Err(CanvasError::Config(
            "Provide at least one --file for the release manifest".to_string(),
        ));
    }
    let parent = manifest_parent_dir(manifest_path);
    std::fs::create_dir_all(parent).map_err(CanvasError::Io)?;
    let parent_abs = std::fs::canonicalize(parent).map_err(CanvasError::Io)?;
    let mut entries = Vec::with_capacity(files.len());
    for file in files {
        let absolute = std::fs::canonicalize(file).map_err(|error| {
            CanvasError::Validation(format!(
                "Release file `{}` is missing or unreadable: {error}",
                file.display()
            ))
        })?;
        let metadata = std::fs::metadata(&absolute).map_err(CanvasError::Io)?;
        if !metadata.is_file() {
            return Err(CanvasError::Validation(format!(
                "Release file `{}` is not a regular file",
                file.display()
            )));
        }
        let relative = absolute.strip_prefix(&parent_abs).map_err(|_| {
            CanvasError::Validation(format!(
                "Release file `{}` must be inside the release directory `{}`",
                file.display(),
                parent.display()
            ))
        })?;
        let mut components = Vec::new();
        for component in relative.components() {
            let text = component.as_os_str().to_str().ok_or_else(|| {
                CanvasError::Validation(format!(
                    "Release file `{}` has a non-UTF-8 path",
                    file.display()
                ))
            })?;
            components.push(text.to_string());
        }
        let path = components.join("/");
        validate_release_path(&path)?;
        let bytes = std::fs::read(&absolute).map_err(CanvasError::Io)?;
        entries.push(ReleaseFile {
            path,
            size_bytes: bytes.len() as u64,
            sha256: hash_bytes_prefixed(&bytes),
        });
    }
    entries.sort_by(|left, right| left.path.cmp(&right.path));
    let manifest = ReleaseManifest {
        schema: RELEASE_MANIFEST_SCHEMA.to_string(),
        name: name.to_string(),
        version: version.to_string(),
        target,
        files: entries,
        signatures: Vec::new(),
    };
    validate_release_manifest(&manifest)?;
    Ok(manifest)
}

/// Adds a signature to `manifest`. With `pq_key` the signature is hybrid
/// (Ed25519 + ML-DSA-65); without it, Ed25519 only.
pub fn sign_release_manifest(
    manifest: &mut ReleaseManifest,
    ed25519_key: &ed25519_dalek::SigningKey,
    pq_key: Option<&PqSigningKey>,
) -> CanvasResult<SignatureEntry> {
    validate_release_manifest(manifest)?;
    let payload = release_signing_payload(manifest)?;
    let entry = make_signature_entry(&payload, ed25519_key, pq_key, RELEASE_PQ_CONTEXT)?;
    manifest.signatures.push(entry.clone());
    Ok(entry)
}

/// Signs the release manifest at `manifest_path` in place.
///
/// `pq_seed_hex` is the ML-DSA-65 seed; pass `None` only for an explicitly
/// classical-only signature, which never satisfies a trust policy.
pub fn sign_release_manifest_file(
    manifest_path: &Path,
    ed25519_key_hex: &str,
    pq_seed_hex: Option<&str>,
) -> CanvasResult<SignatureEntry> {
    let mut manifest = ReleaseManifest::read_from_path(manifest_path)?;
    validate_release_manifest(&manifest)?;
    let ed25519_key = decode_signing_key(ed25519_key_hex)?;
    let pq_key = pq_seed_hex.map(PqSigningKey::from_seed_hex).transpose()?;
    let entry = sign_release_manifest(&mut manifest, &ed25519_key, pq_key.as_ref())?;
    manifest.write_to_path(manifest_path)?;
    Ok(entry)
}

/// Verifies every file listed in the release manifest and every signature.
pub fn verify_release_manifest_with_trust(
    manifest_path: &Path,
    trust: Option<&TrustedSigners>,
) -> CanvasResult<ReleaseVerifyOutput> {
    let manifest = ReleaseManifest::read_from_path(manifest_path)?;
    validate_release_manifest(&manifest)?;
    let base_dir = manifest_parent_dir(manifest_path);
    for file in &manifest.files {
        let path = base_dir.join(&file.path);
        let bytes = std::fs::read(&path).map_err(|error| {
            CanvasError::Validation(format!(
                "Release file `{}` is missing or unreadable: {error}",
                file.path
            ))
        })?;
        if bytes.len() as u64 != file.size_bytes {
            return Err(CanvasError::Validation(format!(
                "Release file `{}` size mismatch: manifest={}, actual={}",
                file.path,
                file.size_bytes,
                bytes.len()
            )));
        }
        let actual_hash = hash_bytes_prefixed(&bytes);
        if actual_hash != file.sha256 {
            return Err(CanvasError::Validation(format!(
                "Release file `{}` hash mismatch: manifest={}, actual={}",
                file.path, file.sha256, actual_hash
            )));
        }
    }
    let payload = release_signing_payload(&manifest)?;
    let signatures = verify_signature_entries(
        &payload,
        &manifest.signatures,
        trust,
        RELEASE_PQ_CONTEXT,
        "Release signature",
        "Release manifest has no valid Ed25519 + ML-DSA-65 signature from a trusted signer",
    )?;
    Ok(ReleaseVerifyOutput {
        manifest_path: manifest_path.to_path_buf(),
        name: manifest.name,
        version: manifest.version,
        files_checked: manifest.files.len(),
        signatures,
    })
}

/// Verifies a release manifest without a trust policy. Any signature present
/// must verify; `signatures.status` reports whether it is trusted.
pub fn verify_release_manifest(manifest_path: &Path) -> CanvasResult<ReleaseVerifyOutput> {
    verify_release_manifest_with_trust(manifest_path, None)
}
