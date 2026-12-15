//! Packed artifact bundles (`*.canvasbundle.tar.zst`): `artifact pack`
//! produces one deterministic archive per bundle directory, and
//! `artifact verify` accepts the archive and verifies its contents in full.

use canvas_contracts::artifact::bundle::pack_artifact_bundle;
use canvas_contracts::config::Config;
use canvas_contracts::types::VisualGraph;
use canvas_contracts::{build_artifact_bundle, verify_artifact_manifest};
use std::process::Command;

fn build(fixture: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let data = std::fs::read_to_string(format!("tests/fixtures/{fixture}.json")).unwrap();
    let graph: VisualGraph = serde_json::from_str(&data).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let bundle_dir = tmp.path().join("bundle");
    build_artifact_bundle(&graph, &Config::default(), &bundle_dir).unwrap();
    (tmp, bundle_dir)
}

#[test]
fn packed_bundle_verifies_and_packing_is_reproducible() {
    let (tmp, bundle_dir) = build("storage_rw");
    let first = tmp.path().join("one.canvasbundle.tar.zst");
    let second = tmp.path().join("two.canvasbundle.tar.zst");
    let hash = pack_artifact_bundle(&bundle_dir, &first).unwrap();
    assert_eq!(pack_artifact_bundle(&bundle_dir, &second).unwrap(), hash);

    let verified = verify_artifact_manifest(&first).unwrap();
    assert_eq!(verified.status, "pass");
    assert_eq!(verified.manifest_path, first);
}

#[test]
fn packed_bundle_with_tampered_wasm_is_refused() {
    let (tmp, bundle_dir) = build("simple_arithmetic");
    let wasm = bundle_dir.join("contract.wasm");
    let mut bytes = std::fs::read(&wasm).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    std::fs::write(&wasm, bytes).unwrap();

    let archive = tmp.path().join("tampered.canvasbundle.tar.zst");
    pack_artifact_bundle(&bundle_dir, &archive).unwrap();
    assert!(verify_artifact_manifest(&archive).is_err());
}

#[test]
fn cli_pack_names_archive_after_directory_and_verify_accepts_it() {
    let exe = env!("CARGO_BIN_EXE_canvas-contracts");
    let (tmp, bundle_dir) = build("simple_arithmetic");

    let pack = Command::new(exe)
        .args(["artifact", "pack", "--dir", bundle_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        pack.status.success(),
        "artifact pack failed: {}",
        String::from_utf8_lossy(&pack.stderr)
    );
    let archive = tmp.path().join("bundle.canvasbundle.tar.zst");
    assert!(archive.is_file(), "expected {}", archive.display());

    let verify = Command::new(exe)
        .args([
            "artifact",
            "verify",
            "--manifest",
            archive.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        verify.status.success(),
        "artifact verify on the archive failed: {}",
        String::from_utf8_lossy(&verify.stderr)
    );
}
