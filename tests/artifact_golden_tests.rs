use canvas_contracts::{
    build_artifact_bundle, config::Config, inspect_artifact_manifest, types::VisualGraph,
    verify_artifact_manifest,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize, Serialize)]
struct ExpectedGolden {
    status: String,
    graph_hash: String,
    node_pack_lock_hash: String,
    wasm_hash: String,
    wit_hash: String,
    json_abi_hash: String,
    safety_report_hash: String,
    wasm_size_bytes: usize,
    imports: Vec<String>,
    exports: Vec<String>,
}

fn load_fixture(name: &str) -> VisualGraph {
    let path = format!("tests/fixtures/{}.json", name);
    let data = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("Failed to read fixture {}: {}", path, e));
    serde_json::from_str(&data)
        .unwrap_or_else(|e| panic!("Failed to parse fixture {}: {}", path, e))
}

/// Builds `fixture` and compares the artifact hashes with
/// `tests/golden/<fixture>/expected_hashes.json`.
///
/// After an intended compiler change, regenerate with
/// `CANVAS_UPDATE_GOLDEN=1 cargo test --test artifact_golden_tests`
/// and review the diff.
fn check_golden(fixture: &str) {
    let golden_path = format!("tests/golden/{}/expected_hashes.json", fixture);

    let graph = load_fixture(fixture);
    let config = Config::default();
    let tmp = tempfile::tempdir().unwrap();

    let output = build_artifact_bundle(&graph, &config, tmp.path()).unwrap();
    let verify = verify_artifact_manifest(&output.manifest_path).unwrap();
    let manifest = inspect_artifact_manifest(&output.manifest_path).unwrap();

    let actual = ExpectedGolden {
        status: verify.status.clone(),
        graph_hash: verify.graph_hash.clone(),
        node_pack_lock_hash: verify.node_pack_lock_hash.clone(),
        wasm_hash: verify.wasm_hash.clone(),
        wit_hash: verify.wit_hash.clone(),
        json_abi_hash: verify.json_abi_hash.clone(),
        safety_report_hash: verify.safety_report_hash.clone(),
        wasm_size_bytes: manifest.artifact.wasm_size_bytes,
        imports: manifest.artifact.imports.clone(),
        exports: manifest.artifact.exports.clone(),
    };

    if std::env::var("CANVAS_UPDATE_GOLDEN").as_deref() == Ok("1") {
        std::fs::create_dir_all(format!("tests/golden/{}", fixture)).unwrap();
        let mut json = serde_json::to_string_pretty(&actual).unwrap();
        json.push('\n');
        std::fs::write(&golden_path, json).unwrap();
        return;
    }

    let data = std::fs::read_to_string(&golden_path)
        .unwrap_or_else(|e| panic!("Failed to read {}: {}", golden_path, e));
    let expected: ExpectedGolden = serde_json::from_str(&data).unwrap();

    assert_eq!(actual.status, expected.status);
    assert_eq!(actual.graph_hash, expected.graph_hash);
    assert_eq!(actual.node_pack_lock_hash, expected.node_pack_lock_hash);
    assert_eq!(actual.wasm_hash, expected.wasm_hash);
    assert_eq!(actual.wit_hash, expected.wit_hash);
    assert_eq!(actual.json_abi_hash, expected.json_abi_hash);
    assert_eq!(actual.safety_report_hash, expected.safety_report_hash);
    assert_eq!(actual.wasm_size_bytes, expected.wasm_size_bytes);
    assert_eq!(actual.imports, expected.imports);
    assert_eq!(actual.exports, expected.exports);
}

#[test]
fn storage_rw_golden_artifact_hashes_match() {
    check_golden("storage_rw");
}

/// DormancyOracle uses proof decoding and signature checks, which have no
/// BaaLS host function the compiler can target yet. Building it must fail
/// loudly instead of producing a module the node would refuse to load.
#[test]
fn dormancy_oracle_is_refused_for_baals_target() {
    let graph = load_fixture("dormancy_oracle");
    let tmp = tempfile::tempdir().unwrap();
    let err = match build_artifact_bundle(&graph, &Config::default(), tmp.path()) {
        Ok(_) => panic!("dormancy oracle should not build for baals-wasm-v1 yet"),
        Err(err) => err.to_string(),
    };
    assert!(err.contains("no BaaLS host function"), "{}", err);
}
