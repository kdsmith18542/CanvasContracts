//! `Compiler::compile_with_coreir` and CLI `compile` backend selection tests.
//!
//! Graphs that lower to CoreIR are compiled through the CoreIR WASM back end;
//! graphs outside the lowering subset keep the legacy graph -> AST -> WASM
//! pipeline.

use canvas_contracts::compiler::Compiler;
use canvas_contracts::config::Config;
use canvas_contracts::core::graph_lowering::lower_graph;
use canvas_contracts::core::wasm_backend::compile_core_contract;
use canvas_contracts::types::VisualGraph;
use std::process::Command;

fn load_fixture(name: &str) -> VisualGraph {
    let path = format!("tests/fixtures/{name}.json");
    let data = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("failed to read {path}: {error}"));
    serde_json::from_str(&data).unwrap_or_else(|error| panic!("failed to parse {path}: {error}"))
}

#[test]
fn compile_with_coreir_uses_backend_for_lowerable_fixtures_and_falls_back_for_unsupported_nodes() {
    let config = Config::default();
    let compiler = Compiler::new(&config).unwrap();

    for fixture in ["storage_rw", "dormancy_oracle"] {
        let graph = load_fixture(fixture);
        let lowered = lower_graph(&graph).unwrap();
        let expected_hash = lowered.contract.core_ir_hash().unwrap();
        let expected_wasm = compile_core_contract(&lowered.contract).unwrap().wasm_bytes;
        let result = compiler.compile_with_coreir(&graph).unwrap();
        assert_eq!(
            result.metadata.get("backend").map(String::as_str),
            Some("coreir"),
            "{fixture}"
        );
        assert_eq!(result.metadata.get("core_ir_hash"), Some(&expected_hash));
        assert_eq!(result.wasm_bytes, expected_wasm, "{fixture}");
    }

    let unsupported = load_fixture("mixed_storage");
    assert!(
        lower_graph(&unsupported).is_err(),
        "mixed_storage graph stays outside the lowering subset"
    );
    let legacy = compiler.compile(&unsupported).unwrap();
    let fallback = compiler.compile_with_coreir(&unsupported).unwrap();
    assert_eq!(
        fallback.metadata.get("backend").map(String::as_str),
        Some("legacy")
    );
    assert!(!fallback.metadata.contains_key("core_ir_hash"));
    assert_eq!(fallback.wasm_bytes, legacy.wasm_bytes);
    assert_eq!(fallback.gas_estimate, legacy.gas_estimate);
}

#[test]
fn cli_compile_uses_coreir_backend_for_lowerable_graphs_and_legacy_fallback() {
    let exe = env!("CARGO_BIN_EXE_canvas-contracts");
    let tmp = tempfile::tempdir().unwrap();

    let storage_out = tmp.path().join("storage_rw.wasm");
    let compile = Command::new(exe)
        .args([
            "compile",
            "--input",
            "tests/fixtures/storage_rw.json",
            "--output",
        ])
        .arg(&storage_out)
        .output()
        .unwrap();
    assert!(
        compile.status.success(),
        "compile failed: {}{}",
        String::from_utf8_lossy(&compile.stdout),
        String::from_utf8_lossy(&compile.stderr)
    );
    let storage_graph = load_fixture("storage_rw");
    let expected_wasm = compile_core_contract(&lower_graph(&storage_graph).unwrap().contract)
        .unwrap()
        .wasm_bytes;
    assert_eq!(std::fs::read(&storage_out).unwrap(), expected_wasm);

    let oracle_out = tmp.path().join("dormancy_oracle.wasm");
    let compile = Command::new(exe)
        .args([
            "compile",
            "--input",
            "tests/fixtures/dormancy_oracle.json",
            "--output",
        ])
        .arg(&oracle_out)
        .output()
        .unwrap();
    assert!(
        compile.status.success(),
        "dormancy compile failed: {}{}",
        String::from_utf8_lossy(&compile.stdout),
        String::from_utf8_lossy(&compile.stderr)
    );
    let oracle_expected = compile_core_contract(
        &lower_graph(&load_fixture("dormancy_oracle"))
            .unwrap()
            .contract,
    )
    .unwrap()
    .wasm_bytes;
    assert_eq!(std::fs::read(&oracle_out).unwrap(), oracle_expected);

    let unsupported = load_fixture("mixed_storage");
    let unsupported_out = tmp.path().join("mixed_storage.wasm");
    let compile = Command::new(exe)
        .args([
            "compile",
            "--input",
            "tests/fixtures/mixed_storage.json",
            "--output",
        ])
        .arg(&unsupported_out)
        .output()
        .unwrap();
    assert!(
        compile.status.success(),
        "compile fallback failed: {}{}",
        String::from_utf8_lossy(&compile.stdout),
        String::from_utf8_lossy(&compile.stderr)
    );
    let legacy = Compiler::new(&Config::default())
        .unwrap()
        .compile(&unsupported)
        .unwrap();
    assert_eq!(std::fs::read(&unsupported_out).unwrap(), legacy.wasm_bytes);
}
