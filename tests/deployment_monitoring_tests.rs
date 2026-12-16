use canvas_contracts::{
    artifact::hash::hash_bytes_prefixed, compiler::Compiler, config::Config, types::VisualGraph,
};
use std::path::PathBuf;
use std::process::Command;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("simple_arithmetic.json")
}

fn load_fixture() -> VisualGraph {
    let content = std::fs::read_to_string(fixture_path()).expect("fixture readable");
    serde_json::from_str(&content).expect("fixture parses")
}

#[test]
fn deployment_plan_json_matches_real_compile_and_writes_no_receipt() {
    let exe = env!("CARGO_BIN_EXE_canvas-contracts");
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    let fixture = fixture_path();
    let output = Command::new(exe)
        .current_dir(temp.path())
        .args([
            "--config",
            config_path.to_str().unwrap(),
            "deployment",
            "plan",
            "--input",
            fixture.to_str().unwrap(),
            "--name",
            "ci-plan",
            "--replicas",
            "2",
            "--min-replicas",
            "1",
            "--max-replicas",
            "4",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "deployment plan failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let plan: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let graph = load_fixture();
    let config = Config::default();
    let compilation = Compiler::new(&config)
        .unwrap()
        .compile_with_coreir(&graph)
        .unwrap();
    assert_eq!(
        compilation.metadata.get("backend").map(String::as_str),
        Some("coreir")
    );

    assert_eq!(plan["schema_version"], "canvas.deployment-plan.v1");
    assert_eq!(plan["name"], "ci-plan");
    assert_eq!(plan["graph_name"], graph.name);
    assert_eq!(plan["replicas"], 2);
    assert_eq!(plan["min_replicas"], 1);
    assert_eq!(plan["max_replicas"], 4);
    assert_eq!(plan["node_count"], graph.nodes.len());
    assert_eq!(plan["connection_count"], graph.connections.len());
    assert_eq!(plan["wasm_size_bytes"], compilation.wasm_bytes.len());
    assert_eq!(
        plan["wasm_hash"],
        hash_bytes_prefixed(&compilation.wasm_bytes)
    );
    assert_eq!(plan["gas_estimate"], compilation.gas_estimate);
    assert!(plan["wasm_hash"]
        .as_str()
        .is_some_and(|hash| hash.starts_with("sha256:")));
    assert!(plan["optimization_passes"].is_array());

    let entries: Vec<String> = std::fs::read_dir(temp.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        entries,
        vec!["config.toml".to_string()],
        "deployment plan must not write manifests or receipts"
    );
}

#[test]
fn deployment_plan_rejects_invalid_scaling_bounds() {
    let exe = env!("CARGO_BIN_EXE_canvas-contracts");
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    let fixture = fixture_path();
    let output = Command::new(exe)
        .current_dir(temp.path())
        .args([
            "--config",
            config_path.to_str().unwrap(),
            "deployment",
            "plan",
            "--input",
            fixture.to_str().unwrap(),
            "--replicas",
            "5",
            "--min-replicas",
            "1",
            "--max-replicas",
            "2",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success(), "invalid scaling bounds must fail");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Initial replicas 5"), "{stderr}");
    assert!(
        output.stdout.is_empty(),
        "failed plan must not emit a plan: {}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn monitor_profile_reports_real_compile_profile() {
    let exe = env!("CARGO_BIN_EXE_canvas-contracts");
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    let fixture = fixture_path();
    let output = Command::new(exe)
        .current_dir(temp.path())
        .args([
            "--config",
            config_path.to_str().unwrap(),
            "monitor",
            "profile",
            "--input",
            fixture.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "monitor profile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let profile: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let graph = load_fixture();
    let config = Config::default();
    let compilation = Compiler::new(&config)
        .unwrap()
        .compile_with_coreir(&graph)
        .unwrap();
    assert_eq!(
        compilation.metadata.get("backend").map(String::as_str),
        Some("coreir")
    );

    assert_eq!(profile["operation"], "compile_contract");
    assert!(profile["duration_ms"].as_f64().is_some_and(|ms| ms >= 0.0));
    assert_eq!(profile["gas_consumed"], compilation.gas_estimate);
    assert_eq!(
        profile["metadata"]["wasm_hash"],
        hash_bytes_prefixed(&compilation.wasm_bytes)
    );
    assert_eq!(
        profile["metadata"]["wasm_size_bytes"],
        compilation.wasm_bytes.len().to_string()
    );
    assert_eq!(profile["metadata"]["graph_name"], graph.name);
    assert_eq!(
        profile["metadata"]["gas_estimate"],
        compilation.gas_estimate.to_string()
    );
    assert_eq!(profile["metadata"]["backend"], "coreir");
    assert_eq!(
        profile["metadata"]["core_ir_hash"],
        compilation.metadata.get("core_ir_hash").unwrap().as_str()
    );
}

#[test]
fn monitor_profile_fails_for_invalid_graph_json() {
    let exe = env!("CARGO_BIN_EXE_canvas-contracts");
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    let bad_graph = temp.path().join("bad.json");
    std::fs::write(&bad_graph, "{ not valid json").unwrap();
    let output = Command::new(exe)
        .current_dir(temp.path())
        .args([
            "--config",
            config_path.to_str().unwrap(),
            "monitor",
            "profile",
            "--input",
            bad_graph.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success(), "invalid graph must fail");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.to_ascii_lowercase().contains("serial"), "{stderr}");
}
