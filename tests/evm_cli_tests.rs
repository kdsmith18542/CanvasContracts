use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn cli_exe() -> &'static str {
    env!("CARGO_BIN_EXE_canvas-contracts")
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("canvas-evm-cli-{}-{label}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_evm(args: &[&str]) -> Output {
    Command::new(cli_exe())
        .current_dir(repo_root())
        .arg("evm")
        .arg("compile")
        .args(args)
        .output()
        .expect("run canvas-contracts evm compile")
}

fn parse_json(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "command failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("requested JSON report must be valid JSON")
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[test]
fn evm_cli_compiles_graph_fixture_and_writes_json_report() {
    let dir = temp_dir("graph");
    let out = dir.join("simple_arithmetic.sol");
    let fixture = repo_root().join("tests/fixtures/simple_arithmetic.json");
    let report = parse_json(&run_evm(&[
        "--input",
        &path_string(&fixture),
        "--out",
        &path_string(&out),
        "--json",
    ]));
    assert_eq!(report["schema"], "canvas.evm-compile-report.v1");
    assert_eq!(report["backend_schema"], "canvas.evm-solidity.v1");
    assert_eq!(report["input_kind"], "graph");
    assert_eq!(report["contract_name"], "CanvasSimple_Arithmetic");
    assert_eq!(report["handlers"], serde_json::json!(["main"]));
    assert_eq!(report["solidity_pragma"], "^0.8.30");
    assert_eq!(report["solidity_path"], path_string(&out));
    assert!(report["solidity_sha256"]
        .as_str()
        .unwrap()
        .starts_with("sha256:"));
    assert!(report["graph_hash"]
        .as_str()
        .unwrap()
        .starts_with("sha256:"));
    assert!(report["ccl_text_hash"].is_null());
    assert!(report["core_ir_hash"]
        .as_str()
        .unwrap()
        .starts_with("sha256:"));
    assert!(report["lowering_notes"].is_array());

    let source = std::fs::read_to_string(&out).unwrap();
    assert_eq!(
        source.len() as u64,
        report["solidity_size_bytes"].as_u64().unwrap()
    );
    assert!(source.contains("pragma solidity ^0.8.30;"));
    assert!(source.contains("contract CanvasSimple_Arithmetic"));
    assert!(source.contains("function main() external"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn evm_cli_compiles_ccl_input_with_flag() {
    let dir = temp_dir("ccl");
    let ccl = dir.join("counter.ccl");
    std::fs::write(
        &ccl,
        r#"
contract Counter {
  asset Coin: u128

  storage {
    balances: Map<Address, Coin>
  }

  handler transfer(to: Address, amount: u128)
    by anyone
    uses write(balances)
  {
    let taken = balances.take(sender, amount)
    balances.put(to, taken)
  }
}
"#,
    )
    .unwrap();
    let out = dir.join("counter.sol");
    let report = parse_json(&run_evm(&[
        "--input",
        &path_string(&ccl),
        "--out",
        &path_string(&out),
        "--ccl",
        "--json",
    ]));
    assert_eq!(report["input_kind"], "ccl");
    assert_eq!(report["contract"], "Counter");
    assert_eq!(report["contract_name"], "CanvasCounter");
    assert_eq!(report["handlers"], serde_json::json!(["transfer"]));
    assert!(report["ccl_text_hash"]
        .as_str()
        .unwrap()
        .starts_with("sha256:"));
    assert!(report["graph_hash"].is_null());

    let source = std::fs::read_to_string(&out).unwrap();
    assert!(source.contains("mapping(address => uint128) s_balances;"));
    assert!(source.contains("function transfer(address p0, uint128 p1) external"));
    assert!(source.contains("insufficient balance"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn evm_cli_refuses_unsupported_contract_without_writing_output() {
    let dir = temp_dir("refused");
    let out = dir.join("dormancy_oracle.sol");
    let fixture = repo_root().join("tests/fixtures/dormancy_oracle.json");
    let output = run_evm(&[
        "--input",
        &path_string(&fixture),
        "--out",
        &path_string(&out),
        "--json",
    ]);
    assert!(
        !output.status.success(),
        "unsupported contract must be refused"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("EVM Solidity back end"),
        "refusal should identify the EVM back end: {stderr}"
    );
    assert!(
        stderr.to_ascii_lowercase().contains("verifysignature")
            || stderr.to_ascii_lowercase().contains("hashsha256"),
        "refusal should identify an unsupported CoreIR form: {stderr}"
    );
    assert!(
        !out.exists(),
        "refused compilation must not write an output file"
    );
    let _ = std::fs::remove_dir_all(dir);
}
