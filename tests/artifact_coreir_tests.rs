//! Artifact bundle CoreIR + Lean checker integration tests.
//!
//! Graphs that lower to CoreIR v1 emit canonical `core.cbor` and a
//! deterministic `core_ir` safety-report section; when the Lean `core_cli`
//! checker is available the build also runs it, writes `core-check.json` and
//! binds its canonical hash in `manifest.validation.core_check_hash`.
//! Unsupported graphs record `not_lowerable` plus the lowering reason. Bundle
//! verification re-derives the CoreIR from the graph and rejects tampered or
//! missing `core.cbor` / `core-check.json` files.

use canvas_contracts::artifact::hash::{
    canonicalize_json_value, hash_bytes_prefixed, hash_value_prefixed,
};
use canvas_contracts::artifact::{ArtifactBuildOutput, SafetyReport, CORE_CHECK_SCHEMA};
use canvas_contracts::config::Config;
use canvas_contracts::core::graph_lowering::lower_graph;
use canvas_contracts::core::value_flow::analyze_value_flow;
use canvas_contracts::core::CoreType;
use canvas_contracts::types::{Connection, Port, Position, ValueType, VisualGraph, VisualNode};
use canvas_contracts::{
    build_artifact_bundle, inspect_artifact_manifest, verify_artifact_manifest,
    verify_artifact_manifest_upgrade, CoreCheckReport,
};
use std::process::Command;
use uuid::Uuid;

fn load_fixture(name: &str) -> VisualGraph {
    let path = format!("tests/fixtures/{}.json", name);
    let data = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("failed to read {path}: {error}"));
    serde_json::from_str(&data).unwrap_or_else(|error| panic!("failed to parse {path}: {error}"))
}

fn build_fixture(fixture: &str) -> (tempfile::TempDir, ArtifactBuildOutput) {
    let graph = load_fixture(fixture);
    let tmp = tempfile::tempdir().unwrap();
    let output = build_artifact_bundle(&graph, &Config::default(), tmp.path()).unwrap();
    (tmp, output)
}

#[test]
fn storage_rw_artifact_emits_canonical_coreir_and_checker_report() {
    let graph = load_fixture("storage_rw");
    let lowered = lower_graph(&graph).unwrap();
    let expected_bytes = lowered.contract.canonical_bytes().unwrap();
    let expected_hash = lowered.contract.core_ir_hash().unwrap();
    let (_tmp, output) = build_fixture("storage_rw");

    let core_path = output.core_path.as_ref().expect("core.cbor path");
    assert_eq!(core_path, &output.output_dir.join("core.cbor"));
    let core_bytes = std::fs::read(core_path).unwrap();
    assert_eq!(core_bytes, expected_bytes);
    assert_eq!(hash_bytes_prefixed(&core_bytes), expected_hash);

    let report: SafetyReport =
        serde_json::from_str(&std::fs::read_to_string(&output.safety_report_path).unwrap())
            .unwrap();
    assert_eq!(report.core_ir.status, "lowered");
    assert_eq!(
        report.core_ir.contract.as_deref(),
        Some(lowered.contract.name.as_str())
    );
    assert_eq!(report.core_ir.handler.as_deref(), Some("main"));
    assert_eq!(
        report.core_ir.core_ir_hash.as_deref(),
        Some(expected_hash.as_str())
    );
    assert_eq!(report.core_ir.cbor_size_bytes, Some(expected_bytes.len()));
    let mut expected_notes = lowered.notes.clone();
    expected_notes
        .push("contract.wasm was emitted by the CoreIR WASM back end (baals-wasm-v1)".to_string());
    assert_eq!(report.core_ir.notes, expected_notes);
    assert_eq!(report.core_ir.reason, None);
    assert!(report.trust_assumptions.is_empty());
    assert_eq!(
        report.value_flow,
        Some(analyze_value_flow(&lowered.contract)),
        "safety report embeds the graph's CoreIR value-flow analysis"
    );
    let value_flow = report.value_flow.as_ref().unwrap();
    assert_eq!(value_flow.schema, "canvas.value-flow.v1");
    assert_eq!(value_flow.contract, lowered.contract.name);
    assert_eq!(value_flow.handlers.len(), 1);
    assert_eq!(value_flow.handlers[0].handler, "main");
    assert!(value_flow.handlers[0].sends.is_empty());

    let manifest = inspect_artifact_manifest(&output.manifest_path).unwrap();
    let verified = verify_artifact_manifest(&output.manifest_path).unwrap();
    assert_eq!(
        verified.core_ir_hash.as_deref(),
        Some(expected_hash.as_str())
    );

    let check_path = output
        .core_check_path
        .as_ref()
        .expect("core-check.json path");
    assert_eq!(check_path, &output.output_dir.join("core-check.json"));
    let check_value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(check_path).unwrap()).unwrap();
    let expected_check_hash = hash_value_prefixed(&canonicalize_json_value(&check_value)).unwrap();
    assert_eq!(
        manifest.validation.core_check_hash.as_deref(),
        Some(expected_check_hash.as_str())
    );
    assert_eq!(
        verified.core_check_hash.as_deref(),
        Some(expected_check_hash.as_str())
    );
    let check: CoreCheckReport = serde_json::from_value(check_value).unwrap();
    assert_eq!(check.schema, CORE_CHECK_SCHEMA);
    assert_eq!(check.core_ir_hash, expected_hash);
    assert_eq!(check.checker, "lean-core-cli");
    let checker_sha256 = check
        .checker_sha256
        .as_deref()
        .expect("checker binary hash is recorded");
    assert_eq!(checker_sha256.len(), "sha256:".len() + 64);
    assert!(checker_sha256.starts_with("sha256:"));
    assert!(check.accepted);
    assert_eq!(check.exit_code, Some(0));
    assert!(check.violations.is_empty());
    assert!(check.error.is_none());
    eprintln!(
        "artifact build lowered storage_rw to CoreIR {} and Lean checker accepted it ({})",
        expected_hash, expected_check_hash
    );
}

#[test]
fn branching_true_artifact_emits_text_storage_coreir() {
    let graph = load_fixture("branching_true");
    let lowered = lower_graph(&graph).unwrap();
    assert_eq!(
        lowered.contract.storage[0].ty,
        CoreType::Map {
            key: Box::new(CoreType::Text),
            value: Box::new(CoreType::Text),
            max_entries: None,
        }
    );
    let tmp = tempfile::tempdir().unwrap();
    let output = build_artifact_bundle(&graph, &Config::default(), tmp.path()).unwrap();
    let core_path = output.core_path.as_ref().expect("core.cbor path");
    let bytes = std::fs::read(core_path).unwrap();
    assert_eq!(bytes, lowered.contract.canonical_bytes().unwrap());
    let report: SafetyReport =
        serde_json::from_str(&std::fs::read_to_string(&output.safety_report_path).unwrap())
            .unwrap();
    assert_eq!(report.core_ir.status, "lowered");
    assert_eq!(
        report.core_ir.contract.as_deref(),
        Some(lowered.contract.name.as_str())
    );
    assert_eq!(
        report.core_ir.core_ir_hash.as_deref(),
        Some(lowered.contract.core_ir_hash().unwrap().as_str())
    );
    assert!(report
        .core_ir
        .notes
        .iter()
        .any(|note| note.contains("holds text values")));
    let verified = verify_artifact_manifest(&output.manifest_path).unwrap();
    assert_eq!(
        verified.core_ir_hash,
        Some(lowered.contract.core_ir_hash().unwrap())
    );
}

#[test]
fn dormancy_oracle_artifact_lowers_verify_signature_and_embeds_value_flow() {
    let graph = load_fixture("dormancy_oracle");
    let lowered = lower_graph(&graph).unwrap();
    let (_tmp, output) = build_fixture("dormancy_oracle");
    let core_path = output.core_path.as_ref().expect("core.cbor path");
    assert_eq!(
        std::fs::read(core_path).unwrap(),
        lowered.contract.canonical_bytes().unwrap()
    );
    let report: SafetyReport =
        serde_json::from_str(&std::fs::read_to_string(&output.safety_report_path).unwrap())
            .unwrap();
    assert_eq!(report.core_ir.status, "lowered");
    assert_eq!(
        report.core_ir.core_ir_hash.as_deref(),
        Some(lowered.contract.core_ir_hash().unwrap().as_str())
    );
    assert_eq!(
        report.trust_assumptions,
        vec!["Ed25519 signature verification (classical)".to_string()]
    );
    assert_eq!(
        report.value_flow,
        Some(analyze_value_flow(&lowered.contract))
    );
    assert!(report
        .wasm
        .imports
        .iter()
        .any(|import| import == "env.baals_verify_signature"));
    let verified = verify_artifact_manifest(&output.manifest_path).unwrap();
    assert_eq!(
        verified.core_ir_hash.as_deref(),
        Some(lowered.contract.core_ir_hash().unwrap().as_str())
    );
}

#[test]
fn unsupported_graph_reports_not_lowerable_without_coreir_files() {
    let (_tmp, output) = build_fixture("mixed_storage");
    assert!(output.core_path.is_none());
    assert!(output.core_check_path.is_none());
    assert!(!output.output_dir.join("core.cbor").exists());
    assert!(!output.output_dir.join("core-check.json").exists());

    let report: SafetyReport =
        serde_json::from_str(&std::fs::read_to_string(&output.safety_report_path).unwrap())
            .unwrap();
    assert_eq!(report.core_ir.status, "not_lowerable");
    assert!(report.core_ir.core_ir_hash.is_none());
    assert!(report.core_ir.contract.is_none());
    assert!(report.core_ir.notes.is_empty());
    let reason = report.core_ir.reason.as_deref().unwrap_or_default();
    assert!(
        reason.contains("mixed-type storage is not lowered"),
        "reason: {reason}"
    );
    assert!(report.trust_assumptions.is_empty());
    assert!(report.value_flow.is_none());

    let manifest = inspect_artifact_manifest(&output.manifest_path).unwrap();
    assert!(manifest.validation.core_check_hash.is_none());
    let verified = verify_artifact_manifest(&output.manifest_path).unwrap();
    assert!(verified.core_ir_hash.is_none());
    assert!(verified.core_check_hash.is_none());
}

#[test]
fn verify_rejects_tampered_or_missing_coreir_file() {
    let (_tmp, output) = build_fixture("storage_rw");
    let core_path = output.core_path.clone().unwrap();
    let original = std::fs::read(&core_path).unwrap();

    std::fs::write(&core_path, b"not canonical coreir").unwrap();
    let error = verify_artifact_manifest(&output.manifest_path)
        .unwrap_err()
        .to_string();
    assert!(error.contains("CoreIR hash mismatch"), "{error}");

    std::fs::remove_file(&core_path).unwrap();
    let error = verify_artifact_manifest(&output.manifest_path)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("CoreIR file") && error.contains("missing or unreadable"),
        "{error}"
    );

    std::fs::write(&core_path, original).unwrap();
    verify_artifact_manifest(&output.manifest_path).unwrap();
}

#[test]
fn verify_rejects_tampered_or_missing_core_checker_report() {
    let (_tmp, output) = build_fixture("storage_rw");
    let check_path = output
        .core_check_path
        .clone()
        .expect("lowerable builds require the Lean checker");
    let original = std::fs::read_to_string(&check_path).unwrap();

    let mut value: serde_json::Value = serde_json::from_str(&original).unwrap();
    value["accepted"] = serde_json::json!(false);
    std::fs::write(&check_path, serde_json::to_string_pretty(&value).unwrap()).unwrap();
    let error = verify_artifact_manifest(&output.manifest_path)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("CoreIR checker report hash mismatch"),
        "{error}"
    );

    std::fs::remove_file(&check_path).unwrap();
    let error = verify_artifact_manifest(&output.manifest_path)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("CoreIR checker report") && error.contains("missing or unreadable"),
        "{error}"
    );

    std::fs::write(&check_path, original).unwrap();
    verify_artifact_manifest(&output.manifest_path).unwrap();
}

#[test]
fn verify_rejects_checker_report_for_a_different_coreir_hash() {
    let (_tmp, output) = build_fixture("storage_rw");
    let check_path = output
        .core_check_path
        .clone()
        .expect("lowerable builds require the Lean checker");
    let original = std::fs::read_to_string(&check_path).unwrap();
    let mut value: serde_json::Value = serde_json::from_str(&original).unwrap();
    value["core_ir_hash"] = serde_json::json!(format!("sha256:{}", "0".repeat(64)));
    std::fs::write(&check_path, serde_json::to_string_pretty(&value).unwrap()).unwrap();

    // Update the manifest binding so the checker report hash itself matches;
    // verification must still reject because it belongs to another CoreIR.
    let mut manifest = inspect_artifact_manifest(&output.manifest_path).unwrap();
    manifest.validation.core_check_hash =
        Some(hash_value_prefixed(&canonicalize_json_value(&value)).unwrap());
    manifest.write_to_path(&output.manifest_path).unwrap();
    let error = verify_artifact_manifest(&output.manifest_path)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("different CoreIR hash"),
        "unexpected error: {error}"
    );

    std::fs::write(&check_path, original).unwrap();
}

#[test]
fn verify_rejects_missing_or_malformed_checker_binary_hash() {
    let (_tmp, output) = build_fixture("storage_rw");
    let check_path = output
        .core_check_path
        .clone()
        .expect("core-check.json path");
    let original = std::fs::read_to_string(&check_path).unwrap();

    for replacement in [None, Some(serde_json::json!("sha256:not-a-digest"))] {
        let mut value: serde_json::Value = serde_json::from_str(&original).unwrap();
        match &replacement {
            Some(new_hash) => value["checker_sha256"] = new_hash.clone(),
            None => {
                value.as_object_mut().unwrap().remove("checker_sha256");
            }
        }
        std::fs::write(&check_path, serde_json::to_string_pretty(&value).unwrap()).unwrap();
        let mut manifest = inspect_artifact_manifest(&output.manifest_path).unwrap();
        manifest.validation.core_check_hash =
            Some(hash_value_prefixed(&canonicalize_json_value(&value)).unwrap());
        manifest.write_to_path(&output.manifest_path).unwrap();
        let error = verify_artifact_manifest(&output.manifest_path)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("checker_sha256"),
            "unexpected error: {error}"
        );
    }

    std::fs::write(&check_path, &original).unwrap();
    let mut manifest = inspect_artifact_manifest(&output.manifest_path).unwrap();
    manifest.validation.core_check_hash = Some(
        hash_value_prefixed(&canonicalize_json_value(
            &serde_json::from_str::<serde_json::Value>(&original).unwrap(),
        ))
        .unwrap(),
    );
    manifest.write_to_path(&output.manifest_path).unwrap();
    verify_artifact_manifest(&output.manifest_path).unwrap();
}

#[test]
fn built_wasm_runs_with_coreir_storage_semantics() {
    use canvas_contracts::wasm::WasmRuntime;

    let runtime = WasmRuntime::new(&Config::default()).unwrap();

    let (_tmp, output) = build_fixture("storage_rw");
    let wasm = std::fs::read(&output.wasm_path).unwrap();
    let result = runtime
        .simulate(&wasm, serde_json::json!({}), 1_000_000)
        .unwrap();
    assert_eq!(result.output["result"].as_i64(), Some(42));
    let stored = result
        .env_storage
        .get(b"storage\0stored_value".as_slice())
        .expect("CoreIR storage key");
    assert_eq!(stored.len(), 16);
    assert_eq!(
        u128::from_le_bytes(stored.as_slice().try_into().unwrap()),
        42
    );

    let (_tmp, branching) = build_fixture("branching_true");
    let wasm = std::fs::read(&branching.wasm_path).unwrap();
    let result = runtime
        .simulate(&wasm, serde_json::json!({}), 1_000_000)
        .unwrap();
    assert_eq!(result.output["result"].as_i64(), Some(0));
    assert_eq!(
        result
            .env_storage
            .get(b"storage\0branch_result".as_slice())
            .map(Vec::as_slice),
        Some(b"true_path".as_slice())
    );

    let (_tmp, arithmetic) = build_fixture("simple_arithmetic");
    let wasm = std::fs::read(&arithmetic.wasm_path).unwrap();
    let result = runtime
        .simulate(&wasm, serde_json::json!({}), 1_000_000)
        .unwrap();
    assert_eq!(result.output["result"].as_i64(), Some(30));
    assert!(result.env_storage.is_empty());
    assert_eq!(result.events.len(), 1);
    assert_eq!(
        result.events[0].name,
        "0x4772617068526573756c74" // hex("GraphResult")
    );
}

#[test]
fn verify_rejects_core_check_hash_bound_to_non_lowerable_graph() {
    let (_tmp, output) = build_fixture("mixed_storage");
    let mut manifest = inspect_artifact_manifest(&output.manifest_path).unwrap();
    manifest.validation.core_check_hash = Some(format!("sha256:{}", "0".repeat(64)));
    manifest.write_to_path(&output.manifest_path).unwrap();
    let error = verify_artifact_manifest(&output.manifest_path)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("no lowered CoreIR"),
        "unexpected error: {error}"
    );
}

#[test]
fn verify_rejects_lowerable_graph_relabelled_not_lowerable() {
    let (_tmp, output) = build_fixture("storage_rw");
    let report_path = &output.safety_report_path;
    let mut report: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(report_path).unwrap()).unwrap();
    report["core_ir"] = serde_json::json!({
        "status": "not_lowerable",
        "reason": "pretend this graph cannot lower",
        "notes": []
    });
    std::fs::write(report_path, serde_json::to_string_pretty(&report).unwrap()).unwrap();

    let mut manifest = inspect_artifact_manifest(&output.manifest_path).unwrap();
    manifest.validation.safety_report_hash =
        hash_value_prefixed(&canonicalize_json_value(&report)).unwrap();
    manifest.validation.core_check_hash = None;
    manifest.write_to_path(&output.manifest_path).unwrap();

    std::fs::remove_file(output.core_path.as_ref().unwrap()).unwrap();
    std::fs::remove_file(output.core_check_path.as_ref().unwrap()).unwrap();

    let error = verify_artifact_manifest(&output.manifest_path)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("not_lowerable") && error.contains("lowers to CoreIR"),
        "unexpected error: {error}"
    );
}

#[test]
fn verify_requires_lean_checker_binding_for_lowered_coreir() {
    let (_tmp, output) = build_fixture("storage_rw");
    let mut manifest = inspect_artifact_manifest(&output.manifest_path).unwrap();
    assert!(manifest.validation.core_check_hash.is_some());
    manifest.validation.core_check_hash = None;
    manifest.write_to_path(&output.manifest_path).unwrap();

    let error = verify_artifact_manifest(&output.manifest_path)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("core_check_hash") && error.contains("Lean checker"),
        "unexpected error: {error}"
    );
}

#[test]
fn verify_rejects_tampered_not_lowerable_reason() {
    let (_tmp, output) = build_fixture("mixed_storage");
    let report_path = &output.safety_report_path;
    let mut report: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(report_path).unwrap()).unwrap();
    report["core_ir"]["reason"] = serde_json::json!("tampered reason");
    std::fs::write(report_path, serde_json::to_string_pretty(&report).unwrap()).unwrap();

    let mut manifest = inspect_artifact_manifest(&output.manifest_path).unwrap();
    manifest.validation.safety_report_hash =
        hash_value_prefixed(&canonicalize_json_value(&report)).unwrap();
    manifest.write_to_path(&output.manifest_path).unwrap();

    let error = verify_artifact_manifest(&output.manifest_path)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("reason does not match"),
        "unexpected error: {error}"
    );

    // A not_lowerable bundle must not ship a stray core.cbor either.
    let report: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(report_path).unwrap()).unwrap();
    let lowered = lower_graph(&load_fixture("mixed_storage"));
    assert!(lowered.is_err());
    let mut restored_report = report.clone();
    restored_report["core_ir"]["reason"] = serde_json::json!(
        canvas_contracts::core::graph_lowering::lower_graph(&load_fixture("mixed_storage"))
            .unwrap_err()
            .to_string()
    );
    std::fs::write(
        report_path,
        serde_json::to_string_pretty(&restored_report).unwrap(),
    )
    .unwrap();
    let mut manifest = inspect_artifact_manifest(&output.manifest_path).unwrap();
    manifest.validation.safety_report_hash =
        hash_value_prefixed(&canonicalize_json_value(&restored_report)).unwrap();
    manifest.write_to_path(&output.manifest_path).unwrap();
    std::fs::write(output.output_dir.join("core.cbor"), b"stray").unwrap();
    let error = verify_artifact_manifest(&output.manifest_path)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("core.cbor is present"),
        "unexpected error: {error}"
    );
}

#[test]
fn verify_rejects_wasm_not_matching_reproducible_rebuild() {
    let (_tmp, output) = build_fixture("storage_rw");
    let mut wasm = std::fs::read(&output.wasm_path).unwrap();
    let needle = b"stored_value";
    let pos = wasm
        .windows(needle.len())
        .position(|window| window == needle)
        .expect("storage_rw wasm contains the storage key literal");
    wasm[pos + needle.len() - 1] ^= 1;
    std::fs::write(&output.wasm_path, &wasm).unwrap();

    let mut manifest = inspect_artifact_manifest(&output.manifest_path).unwrap();
    manifest.artifact.wasm_hash = hash_bytes_prefixed(&wasm);
    manifest.write_to_path(&output.manifest_path).unwrap();

    let error = verify_artifact_manifest(&output.manifest_path)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("deterministic rebuild"),
        "unexpected error: {error}"
    );
}

#[test]
fn verify_rejects_abi_not_matching_reproducible_rebuild() {
    let (_tmp, output) = build_fixture("storage_rw");
    let mut abi: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&output.abi_path).unwrap()).unwrap();
    abi["functions"][0]["name"] = serde_json::json!("Tampered");
    std::fs::write(
        &output.abi_path,
        serde_json::to_string_pretty(&abi).unwrap(),
    )
    .unwrap();

    let mut manifest = inspect_artifact_manifest(&output.manifest_path).unwrap();
    manifest.abi.json_abi_hash = hash_value_prefixed(&canonicalize_json_value(&abi)).unwrap();
    manifest.write_to_path(&output.manifest_path).unwrap();

    let error = verify_artifact_manifest(&output.manifest_path)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("ABI does not match the deterministic rebuild"),
        "unexpected error: {error}"
    );
}

#[test]
fn verify_rejects_graph_json_that_disagrees_with_canonical_graph() {
    let (_tmp, output) = build_fixture("storage_rw");
    let graph_path = output.output_dir.join("graph.json");
    let mut graph: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&graph_path).unwrap()).unwrap();
    graph["name"] = serde_json::json!("Different Graph");
    std::fs::write(&graph_path, serde_json::to_string_pretty(&graph).unwrap()).unwrap();

    let error = verify_artifact_manifest(&output.manifest_path)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("graph.canonical.json does not match"),
        "unexpected error: {error}"
    );
}

#[test]
fn verify_rejects_failing_safety_report_with_updated_hash() {
    let (_tmp, output) = build_fixture("storage_rw");
    let report_path = &output.safety_report_path;
    let mut report: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(report_path).unwrap()).unwrap();
    report["status"] = serde_json::json!("fail");
    std::fs::write(report_path, serde_json::to_string_pretty(&report).unwrap()).unwrap();
    let mut manifest = inspect_artifact_manifest(&output.manifest_path).unwrap();
    manifest.validation.safety_report_hash =
        hash_value_prefixed(&canonicalize_json_value(&report)).unwrap();
    manifest.write_to_path(&output.manifest_path).unwrap();

    let error = verify_artifact_manifest(&output.manifest_path)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("Safety report status is 'fail'"),
        "unexpected error: {error}"
    );
}

#[test]
fn cli_artifact_build_and_verify_report_coreir() {
    let exe = env!("CARGO_BIN_EXE_canvas-contracts");
    let tmp = tempfile::tempdir().unwrap();
    let out_dir = tmp.path().join("bundle");

    let build = Command::new(exe)
        .args([
            "artifact",
            "build",
            "--input",
            "tests/fixtures/simple_arithmetic.json",
            "--out",
            out_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "artifact build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let core_path = out_dir.join("core.cbor");
    assert!(core_path.is_file(), "core.cbor should be written");
    let expected = lower_graph(&load_fixture("simple_arithmetic"))
        .unwrap()
        .contract
        .canonical_bytes()
        .unwrap();
    assert_eq!(std::fs::read(&core_path).unwrap(), expected);
    assert!(out_dir.join("core-check.json").is_file());

    let verify = Command::new(exe)
        .args([
            "artifact",
            "verify",
            "--manifest",
            out_dir.join("canvas.contract.json").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        verify.status.success(),
        "artifact verify failed: {}",
        String::from_utf8_lossy(&verify.stderr)
    );
    let output = format!(
        "{}{}",
        String::from_utf8_lossy(&verify.stdout),
        String::from_utf8_lossy(&verify.stderr)
    );
    assert!(output.contains("CoreIR hash: sha256:"), "{output}");
}

fn hash_sha256_graph() -> VisualGraph {
    // Start -> HashSha256(input="abc") -> WriteStorage(digest=hash) -> End
    let mut graph = VisualGraph::new("Hash");
    let start = Uuid::new_v4();
    let hash_node = Uuid::new_v4();
    let write = Uuid::new_v4();
    let end = Uuid::new_v4();
    graph.add_node(
        VisualNode::new(start, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    graph.add_node(
        VisualNode::new(hash_node, "HashSha256", Position::new(200.0, 0.0))
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("input", "Input", ValueType::Bytes).required(),
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("hash", "Hash", ValueType::Bytes),
            ])
            .with_property("input", serde_json::json!("abc")),
    );
    graph.add_node(
        VisualNode::new(write, "WriteStorage", Position::new(400.0, 0.0))
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
                Port::new("value", "Value", ValueType::Any).required(),
            ])
            .with_outputs(vec![Port::new("flow_out", "Flow Out", ValueType::Flow)])
            .with_property("key", serde_json::json!("digest")),
    );
    graph.add_node(
        VisualNode::new(end, "End", Position::new(600.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );
    for (source, source_port, target, target_port) in [
        (start, "flow_out", hash_node, "flow_in"),
        (hash_node, "flow_out", write, "flow_in"),
        (hash_node, "hash", write, "value"),
        (write, "flow_out", end, "flow_in"),
    ] {
        graph.add_connection(Connection::new(
            Uuid::new_v4(),
            source,
            source_port,
            target,
            target_port,
        ));
    }
    graph
}

#[test]
fn hash_sha256_artifact_lists_and_verifies_trust_assumption() {
    let graph = hash_sha256_graph();
    let tmp = tempfile::tempdir().unwrap();
    let output = build_artifact_bundle(&graph, &Config::default(), tmp.path()).unwrap();
    let report: SafetyReport =
        serde_json::from_str(&std::fs::read_to_string(&output.safety_report_path).unwrap())
            .unwrap();
    assert_eq!(
        report.trust_assumptions,
        vec!["SHA-256 hashing".to_string()]
    );
    assert_eq!(report.core_ir.status, "lowered");
    let verified = verify_artifact_manifest(&output.manifest_path).unwrap();
    assert_eq!(verified.status, "pass");
}

#[test]
fn verify_rejects_tampered_or_missing_trust_assumptions() {
    let (_tmp, output) = build_fixture("storage_rw");
    let report_path = &output.safety_report_path;
    let original = std::fs::read_to_string(report_path).unwrap();

    let mut report: serde_json::Value = serde_json::from_str(&original).unwrap();
    report["trust_assumptions"] = serde_json::json!(["SHA-256 hashing"]);
    std::fs::write(report_path, serde_json::to_string_pretty(&report).unwrap()).unwrap();
    let mut manifest = inspect_artifact_manifest(&output.manifest_path).unwrap();
    manifest.validation.safety_report_hash =
        hash_value_prefixed(&canonicalize_json_value(&report)).unwrap();
    manifest.write_to_path(&output.manifest_path).unwrap();
    let error = verify_artifact_manifest(&output.manifest_path)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("trust assumptions"),
        "unexpected error: {error}"
    );

    let mut report: serde_json::Value = serde_json::from_str(&original).unwrap();
    report.as_object_mut().unwrap().remove("trust_assumptions");
    std::fs::write(report_path, serde_json::to_string_pretty(&report).unwrap()).unwrap();
    let mut manifest = inspect_artifact_manifest(&output.manifest_path).unwrap();
    manifest.validation.safety_report_hash =
        hash_value_prefixed(&canonicalize_json_value(&report)).unwrap();
    manifest.write_to_path(&output.manifest_path).unwrap();
    let error = verify_artifact_manifest(&output.manifest_path)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("missing the trust_assumptions array"),
        "unexpected error: {error}"
    );

    // Tampering DormancyOracle's assumption list is rejected too.
    let (_tmp, oracle) = build_fixture("dormancy_oracle");
    let oracle_report_path = &oracle.safety_report_path;
    let mut oracle_report: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(oracle_report_path).unwrap()).unwrap();
    oracle_report["trust_assumptions"] = serde_json::json!([]);
    std::fs::write(
        oracle_report_path,
        serde_json::to_string_pretty(&oracle_report).unwrap(),
    )
    .unwrap();
    let mut oracle_manifest = inspect_artifact_manifest(&oracle.manifest_path).unwrap();
    oracle_manifest.validation.safety_report_hash =
        hash_value_prefixed(&canonicalize_json_value(&oracle_report)).unwrap();
    oracle_manifest
        .write_to_path(&oracle.manifest_path)
        .unwrap();
    let error = verify_artifact_manifest(&oracle.manifest_path)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("trust assumptions") && error.contains("Ed25519"),
        "unexpected error: {error}"
    );
}

#[test]
fn verify_rejects_missing_or_tampered_value_flow_section() {
    let (_tmp, output) = build_fixture("storage_rw");
    let report_path = &output.safety_report_path;
    let original = std::fs::read_to_string(report_path).unwrap();

    let mut report: serde_json::Value = serde_json::from_str(&original).unwrap();
    report.as_object_mut().unwrap().remove("value_flow");
    std::fs::write(report_path, serde_json::to_string_pretty(&report).unwrap()).unwrap();
    let mut manifest = inspect_artifact_manifest(&output.manifest_path).unwrap();
    manifest.validation.safety_report_hash =
        hash_value_prefixed(&canonicalize_json_value(&report)).unwrap();
    manifest.write_to_path(&output.manifest_path).unwrap();
    let error = verify_artifact_manifest(&output.manifest_path)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("missing the value_flow section"),
        "unexpected error: {error}"
    );

    let mut report: serde_json::Value = serde_json::from_str(&original).unwrap();
    report["value_flow"]["handlers"][0]["handler"] = serde_json::json!("tampered");
    std::fs::write(report_path, serde_json::to_string_pretty(&report).unwrap()).unwrap();
    let mut manifest = inspect_artifact_manifest(&output.manifest_path).unwrap();
    manifest.validation.safety_report_hash =
        hash_value_prefixed(&canonicalize_json_value(&report)).unwrap();
    manifest.write_to_path(&output.manifest_path).unwrap();
    let error = verify_artifact_manifest(&output.manifest_path)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("value_flow does not match"),
        "unexpected error: {error}"
    );
}

#[test]
fn verify_checks_storage_upgrade_compatibility_against_previous_artifact() {
    let (_old_tmp, old) = build_fixture("storage_rw");
    let (_same_tmp, same) = build_fixture("storage_rw");
    let verified =
        verify_artifact_manifest_upgrade(&same.manifest_path, &old.manifest_path, None).unwrap();
    let compatibility = verified
        .schema_compatibility
        .expect("upgrade compatibility report");
    assert!(compatibility.compatible);
    assert_eq!(compatibility.storage_fields_before, 1);
    assert_eq!(compatibility.storage_fields_after, 1);
    assert!(compatibility.added_fields.is_empty());
    assert!(compatibility.added_states.is_empty());
    assert!(compatibility.violations.is_empty());

    let exe = env!("CARGO_BIN_EXE_canvas-contracts");
    let accepted = Command::new(exe)
        .args([
            "artifact",
            "verify",
            "--manifest",
            same.manifest_path.to_str().unwrap(),
            "--upgrade-from",
            old.manifest_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        accepted.status.success(),
        "artifact verify --upgrade-from failed: {}",
        String::from_utf8_lossy(&accepted.stderr)
    );
    let accepted_text = format!(
        "{}{}",
        String::from_utf8_lossy(&accepted.stdout),
        String::from_utf8_lossy(&accepted.stderr)
    );
    assert!(
        accepted_text.contains("Upgrade compatibility: compatible (1 -> 1 storage field(s))"),
        "{accepted_text}"
    );

    // A previous packed bundle is accepted as the comparison artifact.
    let archive_tmp = tempfile::tempdir().unwrap();
    let archive = archive_tmp.path().join("old.canvasbundle.tar.zst");
    canvas_contracts::artifact::bundle::pack_artifact_bundle(&old.output_dir, &archive).unwrap();
    let verified = verify_artifact_manifest_upgrade(&same.manifest_path, &archive, None).unwrap();
    assert!(verified
        .schema_compatibility
        .as_ref()
        .is_some_and(|report| report.compatible));

    // branching_true stores `Map<text, text>` while storage_rw stores
    // `Map<text, u128>` under the same field name: incompatible retype.
    let (_branch_tmp, branch) = build_fixture("branching_true");
    let error = verify_artifact_manifest_upgrade(&branch.manifest_path, &old.manifest_path, None)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("Storage schema is not backward-compatible with the previous artifact"),
        "unexpected error: {error}"
    );
    assert!(
        error.contains(
            "storage field `storage` changed type from Map<text, u128> to Map<text, text>"
        ),
        "unexpected error: {error}"
    );

    let refused = Command::new(exe)
        .args([
            "artifact",
            "verify",
            "--manifest",
            branch.manifest_path.to_str().unwrap(),
            "--upgrade-from",
            old.manifest_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        !refused.status.success(),
        "incompatible upgrade must fail verification"
    );
    let refused_text = format!(
        "{}{}",
        String::from_utf8_lossy(&refused.stdout),
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(
        refused_text
            .contains("Storage schema is not backward-compatible with the previous artifact"),
        "{refused_text}"
    );

    // A legacy bundle without lowered CoreIR cannot be used as an upgrade base.
    let (_unsupported_tmp, unsupported) = build_fixture("mixed_storage");
    let error =
        verify_artifact_manifest_upgrade(&same.manifest_path, &unsupported.manifest_path, None)
            .unwrap_err()
            .to_string();
    assert!(
        error.contains("has no lowered CoreIR") && error.contains("not_lowerable"),
        "unexpected error: {error}"
    );
    let error =
        verify_artifact_manifest_upgrade(&unsupported.manifest_path, &old.manifest_path, None)
            .unwrap_err()
            .to_string();
    assert!(
        error.contains("has no lowered CoreIR") && error.contains("not_lowerable"),
        "unexpected error: {error}"
    );
}

/// `artifact verify` must re-run the Lean checker instead of trusting the
/// bundle's own `core-check.json`: a stored "accepted" report is only the
/// builder's claim. The bundle is built with the real checker, then verified
/// with a stand-in checker that refuses; verify has to fail.
#[cfg(unix)]
#[test]
fn verify_reruns_checker_instead_of_trusting_stored_report() {
    use std::os::unix::fs::PermissionsExt;

    let exe = env!("CARGO_BIN_EXE_canvas-contracts");
    let (tmp, output) = build_fixture("storage_rw");

    let refusing = tmp.path().join("refusing_core_cli");
    std::fs::write(
        &refusing,
        "#!/bin/sh\n\
         echo '{\"ok\":false,\"violations\":[{\"code\":\"forged\",\"handler\":null,\"detail\":\"refused\"}],\"error\":null}'\n\
         exit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&refusing, std::fs::Permissions::from_mode(0o755)).unwrap();

    let verify = |checker: Option<&std::path::Path>| {
        let mut command = Command::new(exe);
        command.args([
            "artifact",
            "verify",
            "--manifest",
            output.manifest_path.to_str().unwrap(),
        ]);
        if let Some(checker) = checker {
            command.env("CANVAS_LEAN_CORE_CLI", checker);
        }
        command.output().unwrap()
    };

    let accepted = verify(None);
    assert!(
        accepted.status.success(),
        "verify with the real checker failed: {}",
        String::from_utf8_lossy(&accepted.stderr)
    );

    let refused = verify(Some(&refusing));
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&refused.stdout),
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(
        !refused.status.success(),
        "verify trusted the stored report: {text}"
    );
    assert!(text.contains("re-ran the Lean CoreIR checker"), "{text}");
}
