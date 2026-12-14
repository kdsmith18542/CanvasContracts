//! Signed release manifest tests (`canvas.release.v1`) and CLI coverage.

use canvas_contracts::artifact::hash::hash_bytes_prefixed;
use canvas_contracts::artifact::signing::{
    decode_signing_key, PqSigningKey, SignatureStatus, TrustedSigner, TrustedSigners, ALG_HYBRID,
};
use canvas_contracts::release::{
    build_release_manifest, release_signing_payload, sign_release_manifest_file,
    validate_release_manifest, verify_release_manifest, verify_release_manifest_with_trust,
    ReleaseFile, ReleaseManifest, RELEASE_MANIFEST_SCHEMA,
};
use std::path::Path;
use std::process::Command;

const ED_SEED: &str = "0303030303030303030303030303030303030303030303030303030303030303";
const PQ_SEED: &str = "0404040404040404040404040404040404040404040404040404040404040404";
const OTHER_ED_SEED: &str = "0505050505050505050505050505050505050505050505050505050505050505";
const OTHER_PQ_SEED: &str = "0606060606060606060606060606060606060606060606060606060606060606";

fn trust_for(ed_seed: &str, pq_seed: &str) -> TrustedSigners {
    let ed = decode_signing_key(ed_seed).unwrap();
    let pq = PqSigningKey::from_seed_hex(pq_seed).unwrap();
    TrustedSigners {
        signers: vec![TrustedSigner {
            name: "release".to_string(),
            ed25519: hex::encode(ed.verifying_key().to_bytes()),
            ml_dsa_65: pq.public_key_hex(),
        }],
    }
}

fn write_release_manifest(root: &Path, manifest: &ReleaseManifest) -> std::path::PathBuf {
    let path = root.join("release.json");
    manifest.write_to_path(&path).unwrap();
    path
}

fn manifest_with_path(path: &str) -> ReleaseManifest {
    ReleaseManifest {
        schema: RELEASE_MANIFEST_SCHEMA.to_string(),
        name: "canvas-contracts".to_string(),
        version: "0.1.0".to_string(),
        target: None,
        files: vec![ReleaseFile {
            path: path.to_string(),
            size_bytes: 1,
            sha256: hash_bytes_prefixed(b"x"),
        }],
        signatures: Vec::new(),
    }
}

#[test]
fn release_manifest_hashes_sorts_and_roundtrips_files() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("bin")).unwrap();
    std::fs::create_dir_all(root.join("docs")).unwrap();
    let binary = root.join("bin").join("canvas-contracts");
    let readme = root.join("docs").join("README.md");
    std::fs::write(&binary, b"binary-bytes").unwrap();
    std::fs::write(&readme, b"readme").unwrap();
    let manifest_path = root.join("release.json");

    let manifest = build_release_manifest(
        &manifest_path,
        "canvas-contracts",
        "0.1.0",
        Some("x86_64-unknown-linux-gnu".to_string()),
        &[readme.clone(), binary.clone()],
    )
    .unwrap();
    assert_eq!(manifest.schema, RELEASE_MANIFEST_SCHEMA);
    assert_eq!(manifest.name, "canvas-contracts");
    assert_eq!(manifest.version, "0.1.0");
    assert_eq!(manifest.target.as_deref(), Some("x86_64-unknown-linux-gnu"));
    assert!(manifest.signatures.is_empty());
    assert_eq!(manifest.files.len(), 2);
    assert_eq!(manifest.files[0].path, "bin/canvas-contracts");
    assert_eq!(manifest.files[0].size_bytes, 12);
    assert_eq!(
        manifest.files[0].sha256,
        hash_bytes_prefixed(b"binary-bytes")
    );
    assert_eq!(manifest.files[1].path, "docs/README.md");
    assert_eq!(manifest.files[1].size_bytes, 6);
    assert_eq!(manifest.files[1].sha256, hash_bytes_prefixed(b"readme"));

    // Input order does not change the manifest file list.
    let reversed = build_release_manifest(
        &manifest_path,
        "canvas-contracts",
        "0.1.0",
        Some("x86_64-unknown-linux-gnu".to_string()),
        &[binary.clone(), readme.clone()],
    )
    .unwrap();
    assert_eq!(reversed.files, manifest.files);

    manifest.write_to_path(&manifest_path).unwrap();
    let loaded = ReleaseManifest::read_from_path(&manifest_path).unwrap();
    assert_eq!(loaded.schema, RELEASE_MANIFEST_SCHEMA);
    assert_eq!(loaded.files, manifest.files);
    let verified = verify_release_manifest(&manifest_path).unwrap();
    assert_eq!(verified.name, "canvas-contracts");
    assert_eq!(verified.version, "0.1.0");
    assert_eq!(verified.files_checked, 2);
    assert_eq!(verified.signatures.status, SignatureStatus::Unsigned);
    assert_eq!(verified.signatures.signature_count, 0);

    // Input validation errors.
    let error = build_release_manifest(
        &manifest_path,
        "canvas-contracts",
        "0.1.0",
        None,
        &[binary.clone(), binary.clone()],
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("more than once"), "{error}");
    let error = build_release_manifest(
        &manifest_path,
        "canvas-contracts",
        "0.1.0",
        None,
        &[root.join("missing.bin")],
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("missing or unreadable"), "{error}");
    let error = build_release_manifest(&manifest_path, "canvas-contracts", "", None, &[binary])
        .unwrap_err()
        .to_string();
    assert!(error.contains("must not be empty"), "{error}");
    let error = build_release_manifest(&manifest_path, "canvas-contracts", "0.1.0", None, &[])
        .unwrap_err()
        .to_string();
    assert!(error.contains("at least one --file"), "{error}");

    // Files outside the manifest directory are refused.
    let outside = tempfile::tempdir().unwrap();
    let outside_file = outside.path().join("outside.bin");
    std::fs::write(&outside_file, b"outside").unwrap();
    let error = build_release_manifest(
        &manifest_path,
        "canvas-contracts",
        "0.1.0",
        None,
        &[outside_file],
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("must be inside the release directory"),
        "{error}"
    );
}

#[test]
fn release_manifest_rejects_unsafe_or_invalid_fields_and_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for path in [
        "",
        "../escape",
        "/absolute",
        "a/../b",
        "a//b",
        "./a",
        "a\\b",
        "C:/drive",
    ] {
        let manifest = manifest_with_path(path);
        let error = validate_release_manifest(&manifest)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("Release file path"),
            "path {path:?}: {error}"
        );
        let manifest_path = write_release_manifest(root, &manifest);
        let error = verify_release_manifest(&manifest_path)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("Release file path"),
            "path {path:?}: {error}"
        );
    }

    let mut duplicate = manifest_with_path("a.bin");
    duplicate.files.push(duplicate.files[0].clone());
    let error = validate_release_manifest(&duplicate)
        .unwrap_err()
        .to_string();
    assert!(error.contains("more than once"), "{error}");

    let mut empty_files = manifest_with_path("a.bin");
    empty_files.files.clear();
    let error = validate_release_manifest(&empty_files)
        .unwrap_err()
        .to_string();
    assert!(error.contains("at least one file"), "{error}");

    let mut wrong_schema = manifest_with_path("a.bin");
    wrong_schema.schema = "canvas.release.v0".to_string();
    let error = validate_release_manifest(&wrong_schema)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("Unsupported release manifest schema"),
        "{error}"
    );

    let mut empty_name = manifest_with_path("a.bin");
    empty_name.name = "  ".to_string();
    let error = validate_release_manifest(&empty_name)
        .unwrap_err()
        .to_string();
    assert!(error.contains("name must not be empty"), "{error}");

    let mut empty_version = manifest_with_path("a.bin");
    empty_version.version.clear();
    let error = validate_release_manifest(&empty_version)
        .unwrap_err()
        .to_string();
    assert!(error.contains("version must not be empty"), "{error}");

    let mut empty_target = manifest_with_path("a.bin");
    empty_target.target = Some(" ".to_string());
    let error = validate_release_manifest(&empty_target)
        .unwrap_err()
        .to_string();
    assert!(error.contains("target must not be empty"), "{error}");

    // A manifest naming a missing file fails verification with the file name.
    let manifest_path = write_release_manifest(root, &manifest_with_path("missing.bin"));
    let error = verify_release_manifest(&manifest_path)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("Release file `missing.bin` is missing or unreadable"),
        "{error}"
    );
}

#[test]
fn release_manifest_sign_verify_trust_and_tamper_rejection() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let payload_path = root.join("payload.bin");
    std::fs::write(&payload_path, b"release payload").unwrap();
    let manifest_path = root.join("release.json");
    let manifest = build_release_manifest(
        &manifest_path,
        "canvas-contracts",
        "0.2.0",
        None,
        std::slice::from_ref(&payload_path),
    )
    .unwrap();
    manifest.write_to_path(&manifest_path).unwrap();

    // Signing payload ignores signatures and changes with manifest fields.
    let before = release_signing_payload(&manifest).unwrap();
    let entry = sign_release_manifest_file(&manifest_path, ED_SEED, Some(PQ_SEED)).unwrap();
    assert_eq!(entry.algorithm, ALG_HYBRID);
    assert!(entry.pq_public_key.is_some());
    assert!(entry.pq_signature.is_some());
    let signed = ReleaseManifest::read_from_path(&manifest_path).unwrap();
    assert_eq!(signed.signatures.len(), 1);
    assert_eq!(release_signing_payload(&signed).unwrap(), before);
    let mut changed = signed.clone();
    changed.version = "9.9.9".to_string();
    assert_ne!(release_signing_payload(&changed).unwrap(), before);

    // Untrusted and trusted verification.
    let verified = verify_release_manifest(&manifest_path).unwrap();
    assert_eq!(verified.signatures.status, SignatureStatus::ValidUntrusted);
    assert_eq!(verified.signatures.signature_count, 1);
    assert_eq!(verified.signatures.hybrid_count, 1);
    let trust = trust_for(ED_SEED, PQ_SEED);
    let trusted = verify_release_manifest_with_trust(&manifest_path, Some(&trust)).unwrap();
    assert_eq!(trusted.signatures.status, SignatureStatus::Trusted);
    assert_eq!(
        trusted.signatures.trusted_signers,
        vec!["release".to_string()]
    );
    let wrong_trust = trust_for(OTHER_ED_SEED, OTHER_PQ_SEED);
    let error = verify_release_manifest_with_trust(&manifest_path, Some(&wrong_trust))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("no valid Ed25519 + ML-DSA-65 signature from a trusted signer"),
        "{error}"
    );

    // Tampered file content (same length -> hash mismatch, different length ->
    // size mismatch).
    std::fs::write(&payload_path, b"release paYload").unwrap();
    let error = verify_release_manifest(&manifest_path)
        .unwrap_err()
        .to_string();
    assert!(error.contains("hash mismatch"), "{error}");
    std::fs::write(&payload_path, b"release payload plus").unwrap();
    let error = verify_release_manifest(&manifest_path)
        .unwrap_err()
        .to_string();
    assert!(error.contains("size mismatch"), "{error}");
    std::fs::write(&payload_path, b"release payload").unwrap();
    verify_release_manifest_with_trust(&manifest_path, Some(&trust)).unwrap();

    // Tampering the signed manifest fields breaks the signature.
    let mut tampered = signed.clone();
    tampered.version = "9.9.9".to_string();
    tampered.write_to_path(&manifest_path).unwrap();
    let error = verify_release_manifest(&manifest_path)
        .unwrap_err()
        .to_string();
    assert!(error.contains("Release signature 0"), "{error}");

    // Missing ML-DSA-65 half of a hybrid signature is rejected.
    let mut stripped = signed.clone();
    stripped.signatures[0].pq_signature = None;
    stripped.write_to_path(&manifest_path).unwrap();
    let error = verify_release_manifest(&manifest_path)
        .unwrap_err()
        .to_string();
    assert!(error.contains("missing its ML-DSA-65 half"), "{error}");

    // Classical-only signature verifies without a policy but never satisfies
    // a trust policy.
    std::fs::create_dir_all(root.join("classical")).unwrap();
    std::fs::write(
        root.join("classical").join("payload.bin"),
        b"release payload",
    )
    .unwrap();
    let unsigned_path = root.join("classical").join("release.json");
    let mut classical_manifest = signed.clone();
    classical_manifest.signatures.clear();
    classical_manifest.write_to_path(&unsigned_path).unwrap();
    sign_release_manifest_file(&unsigned_path, ED_SEED, None).unwrap();
    let classical_signed = ReleaseManifest::read_from_path(&unsigned_path).unwrap();
    assert_eq!(classical_signed.signatures.len(), 1);
    let verified = verify_release_manifest(&unsigned_path).unwrap();
    assert_eq!(verified.signatures.status, SignatureStatus::ValidUntrusted);
    assert_eq!(verified.signatures.hybrid_count, 0);
    let error = verify_release_manifest_with_trust(&unsigned_path, Some(&trust))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("no valid Ed25519 + ML-DSA-65 signature from a trusted signer"),
        "{error}"
    );

    // Unsigned manifest fails a trust policy.
    let unsigned_only = root.join("unsigned").join("release.json");
    std::fs::create_dir_all(root.join("unsigned")).unwrap();
    std::fs::write(root.join("unsigned").join("payload.bin"), b"x").unwrap();
    let unsigned_manifest = build_release_manifest(
        &unsigned_only,
        "canvas-contracts",
        "0.2.0",
        None,
        &[root.join("unsigned").join("payload.bin")],
    )
    .unwrap();
    unsigned_manifest.write_to_path(&unsigned_only).unwrap();
    let error = verify_release_manifest_with_trust(&unsigned_only, Some(&trust))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("no valid Ed25519 + ML-DSA-65 signature from a trusted signer"),
        "{error}"
    );
}

#[test]
fn cli_release_manifest_sign_verify_and_inspect_roundtrip() {
    let exe = env!("CARGO_BIN_EXE_canvas-contracts");
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dist = root.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    let tool = dist.join("canvas-contracts.exe");
    let readme = dist.join("README.txt");
    std::fs::write(&tool, b"pretend binary").unwrap();
    std::fs::write(&readme, b"notes").unwrap();
    let manifest_path = root.join("release.json");

    let create = Command::new(exe)
        .args([
            "release",
            "manifest",
            "--version",
            "0.1.0",
            "--target",
            "x86_64-pc-windows-msvc",
            "--out",
            manifest_path.to_str().unwrap(),
            "--file",
            tool.to_str().unwrap(),
            "--file",
            readme.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        create.status.success(),
        "release manifest failed: {}",
        String::from_utf8_lossy(&create.stderr)
    );
    let created = ReleaseManifest::read_from_path(&manifest_path).unwrap();
    assert_eq!(created.version, "0.1.0");
    assert_eq!(created.target.as_deref(), Some("x86_64-pc-windows-msvc"));
    assert_eq!(created.files.len(), 2);
    assert_eq!(created.files[0].path, "dist/README.txt");
    assert_eq!(created.files[1].path, "dist/canvas-contracts.exe");
    assert!(created.signatures.is_empty());

    let sign = Command::new(exe)
        .args([
            "release",
            "sign",
            "--manifest",
            manifest_path.to_str().unwrap(),
            "--key-env",
            "CANVAS_TEST_ED",
            "--pq-key-env",
            "CANVAS_TEST_PQ",
        ])
        .env("CANVAS_TEST_ED", ED_SEED)
        .env("CANVAS_TEST_PQ", PQ_SEED)
        .output()
        .unwrap();
    assert!(
        sign.status.success(),
        "release sign failed: {}",
        String::from_utf8_lossy(&sign.stderr)
    );
    let signed = ReleaseManifest::read_from_path(&manifest_path).unwrap();
    assert_eq!(signed.signatures.len(), 1);
    assert_eq!(signed.signatures[0].algorithm, ALG_HYBRID);

    let trust = trust_for(ED_SEED, PQ_SEED);
    let signer_path = root.join("signer.json");
    let mut signer_json = serde_json::to_string_pretty(&trust).unwrap();
    signer_json.push('\n');
    std::fs::write(&signer_path, signer_json).unwrap();

    let verify = Command::new(exe)
        .args([
            "release",
            "verify",
            "--manifest",
            manifest_path.to_str().unwrap(),
            "--trusted-signers",
            signer_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        verify.status.success(),
        "release verify failed: {}",
        String::from_utf8_lossy(&verify.stderr)
    );
    let verify_output = format!(
        "{}{}",
        String::from_utf8_lossy(&verify.stdout),
        String::from_utf8_lossy(&verify.stderr)
    );
    assert!(
        verify_output.contains("Files checked: 2"),
        "{verify_output}"
    );
    assert!(verify_output.contains("trusted"), "{verify_output}");

    let inspect = Command::new(exe)
        .args([
            "release",
            "inspect",
            "--manifest",
            manifest_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(inspect.status.success());
    let inspect_stdout = String::from_utf8(inspect.stdout).unwrap();
    let json_start = inspect_stdout.find('{').expect("manifest JSON on stdout");
    let inspected: serde_json::Value = serde_json::from_str(&inspect_stdout[json_start..]).unwrap();
    assert_eq!(inspected["schema"], RELEASE_MANIFEST_SCHEMA);
    assert_eq!(inspected["files"].as_array().unwrap().len(), 2);
    assert_eq!(inspected["signatures"].as_array().unwrap().len(), 1);

    // Tampering with a release file breaks CLI verification.
    std::fs::write(&tool, b"tampered binary").unwrap();
    let failed = Command::new(exe)
        .args([
            "release",
            "verify",
            "--manifest",
            manifest_path.to_str().unwrap(),
            "--trusted-signers",
            signer_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!failed.status.success(), "tampered release must fail");
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(stderr.contains("mismatch"), "{stderr}");
}
