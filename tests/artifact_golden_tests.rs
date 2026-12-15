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

#[test]
fn dormancy_oracle_golden_artifact_hashes_match() {
    check_golden("dormancy_oracle");
}

/// DormancyOracle lowers `DecodeProof` from its constant `proof_json` property,
/// `VerifySignature` to `ExprKind::VerifySignature` (`env.baals_verify_signature`)
/// and the dynamic branch to `Stmt::If`, then compiles through the CoreIR WASM
/// back end. The module must satisfy the baals-wasm-v1 profile and run against
/// the same `env` host functions the node links.
#[test]
fn dormancy_oracle_builds_and_runs_for_baals_target() {
    let graph = load_fixture("dormancy_oracle");
    let config = Config::default();
    let tmp = tempfile::tempdir().unwrap();
    let output = build_artifact_bundle(&graph, &config, tmp.path()).unwrap();
    let verify = verify_artifact_manifest(&output.manifest_path).unwrap();
    assert_eq!(verify.status, "pass");
    assert!(verify.core_ir_hash.is_some());
    let manifest = inspect_artifact_manifest(&output.manifest_path).unwrap();
    assert_eq!(
        manifest.artifact.imports,
        vec![
            "env.baals_emit_event".to_string(),
            "env.baals_storage_read".to_string(),
            "env.baals_storage_write".to_string(),
            "env.baals_verify_signature".to_string(),
        ]
    );

    let bundle_dir = output.manifest_path.parent().unwrap();
    let wasm_bytes = std::fs::read(bundle_dir.join("contract.wasm")).unwrap();
    let runtime = canvas_contracts::wasm::WasmRuntime::new(&config).unwrap();
    let result = runtime
        .simulate(&wasm_bytes, serde_json::json!({}), 1_000_000)
        .unwrap();
    assert_eq!(result.output["result"].as_i64(), Some(1));
    // CoreIR storage keys are `<map name> 0x00 <encoded key>` and amount-map
    // values are 16-byte little-endian u128.
    let stored = result
        .env_storage
        .get(b"storage\0attestations".as_slice())
        .expect("verified oracle writes the attestation slot");
    assert_eq!(
        stored,
        &800_000u128.to_le_bytes(),
        "the decoded dormant_since_block is what gets stored"
    );
    assert_eq!(
        result.events.len(),
        1,
        "true branch emits GraphResult(true)"
    );
}
