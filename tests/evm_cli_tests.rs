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

fn run_evm_subcommand(subcommand: &str, args: &[&str]) -> Output {
    Command::new(cli_exe())
        .current_dir(repo_root())
        .arg("evm")
        .arg(subcommand)
        .args(args)
        .output()
        .unwrap_or_else(|error| panic!("run canvas-contracts evm {subcommand}: {error}"))
}

fn assert_failure_contains(output: &Output, needle: &str) {
    assert!(
        !output.status.success(),
        "command should fail; stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(needle),
        "stderr should contain {needle:?}; got:\n{stderr}"
    );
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

#[test]
fn evm_cli_packages_source_artifact_and_verifies_graph_and_ccl_bundles() {
    let dir = temp_dir("package");
    let bundle = dir.join("graph-bundle");
    let fixture = repo_root().join("tests/fixtures/simple_arithmetic.json");
    let report = parse_json(&run_evm_subcommand(
        "package",
        &[
            "--input",
            &path_string(&fixture),
            "--out",
            &path_string(&bundle),
            "--json",
        ],
    ));
    assert_eq!(report["schema"], "canvas.evm-package-report.v1");
    assert_eq!(report["artifact_schema"], "canvas.evm-artifact.v1");
    assert_eq!(report["input_kind"], "graph");
    assert_eq!(report["contract_name"], "CanvasSimple_Arithmetic");
    assert_eq!(report["handlers"], serde_json::json!(["main"]));
    assert_eq!(report["solidity_pragma"], "^0.8.30");
    assert_eq!(
        report["files"],
        serde_json::json!([
            "contract.sol",
            "core.json",
            "core.cbor",
            "canvas.evm-artifact.json"
        ])
    );
    let manifest_path = bundle.join("canvas.evm-artifact.json");
    assert_eq!(report["manifest_path"], path_string(&manifest_path));
    assert!(report["graph_hash"]
        .as_str()
        .unwrap()
        .starts_with("sha256:"));
    assert!(report["ccl_text_hash"].is_null());
    assert!(report["source_sha256"]
        .as_str()
        .unwrap()
        .starts_with("sha256:"));
    assert!(report["core_ir_hash"]
        .as_str()
        .unwrap()
        .starts_with("sha256:"));
    assert!(report["notes"].as_array().unwrap().len() >= 2);
    for file in [
        "contract.sol",
        "core.json",
        "core.cbor",
        "canvas.evm-artifact.json",
    ] {
        assert!(bundle.join(file).is_file(), "artifact must contain {file}");
    }
    let manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    assert_eq!(manifest["schema"], "canvas.evm-artifact.v1");
    assert_eq!(manifest["backend_schema"], "canvas.evm-solidity.v1");
    assert_eq!(manifest["input_kind"], "graph");
    assert_eq!(manifest["contract"], report["contract"]);
    assert_eq!(manifest["contract_name"], "CanvasSimple_Arithmetic");
    assert_eq!(manifest["handlers"], serde_json::json!(["main"]));
    assert_eq!(manifest["source_file"], "contract.sol");
    assert_eq!(manifest["core_json_file"], "core.json");
    assert_eq!(manifest["core_ir_file"], "core.cbor");
    assert_eq!(manifest["source_sha256"], report["source_sha256"]);
    assert_eq!(manifest["core_json_sha256"], report["core_json_sha256"]);
    assert_eq!(manifest["core_ir_sha256"], report["core_ir_sha256"]);
    assert_eq!(manifest["core_ir_hash"], report["core_ir_hash"]);
    assert_eq!(manifest["graph_hash"], report["graph_hash"]);
    assert!(manifest["ccl_text_hash"].is_null());
    assert!(manifest["notes"].as_array().unwrap().len() >= 2);
    let source = std::fs::read_to_string(bundle.join("contract.sol")).unwrap();
    assert!(source.starts_with("// SPDX-License-Identifier: MIT"));
    let core_json: Value =
        serde_json::from_str(&std::fs::read_to_string(bundle.join("core.json")).unwrap()).unwrap();
    assert_eq!(core_json["name"], report["contract"]);
    assert!(!std::fs::read(bundle.join("core.cbor")).unwrap().is_empty());

    let verified = parse_json(&run_evm_subcommand(
        "verify",
        &["--manifest", &path_string(&manifest_path), "--json"],
    ));
    assert_eq!(verified["schema"], "canvas.evm-artifact-verify.v1");
    assert_eq!(verified["verified"], true);
    assert_eq!(verified["artifact_schema"], "canvas.evm-artifact.v1");
    assert_eq!(verified["backend_schema"], "canvas.evm-solidity.v1");
    assert_eq!(verified["manifest_path"], path_string(&manifest_path));
    assert_eq!(verified["contract"], report["contract"]);
    assert_eq!(verified["contract_name"], "CanvasSimple_Arithmetic");
    assert_eq!(verified["handlers"], serde_json::json!(["main"]));
    assert_eq!(verified["input_kind"], "graph");
    assert_eq!(verified["source_sha256"], report["source_sha256"]);
    assert_eq!(verified["core_json_sha256"], report["core_json_sha256"]);
    assert_eq!(verified["core_ir_hash"], report["core_ir_hash"]);
    assert_eq!(verified["core_ir_sha256"], report["core_ir_sha256"]);
    assert_eq!(verified["graph_hash"], report["graph_hash"]);
    assert!(verified["ccl_text_hash"].is_null());
    assert_eq!(verified["checks"].as_array().unwrap().len(), 7);
    let plain_verify = run_evm_subcommand("verify", &["--manifest", &path_string(&manifest_path)]);
    assert!(
        plain_verify.status.success(),
        "plain verify failed: {}",
        String::from_utf8_lossy(&plain_verify.stderr)
    );

    let ccl_path = dir.join("packaged.ccl");
    std::fs::write(
        &ccl_path,
        r#"contract Packaged {
  asset Coin: u128
  role Minter
  storage {
    balances: Map<Address, Coin>
  }
  handler mint(to: Address, amount: u128)
    by role Minter
    uses write(balances)
  {
    balances.put(to, Coin.mint(cap, amount))
  }
}
"#,
    )
    .unwrap();
    let ccl_bundle = dir.join("ccl-bundle");
    let ccl_report = parse_json(&run_evm_subcommand(
        "package",
        &[
            "--input",
            &path_string(&ccl_path),
            "--out",
            &path_string(&ccl_bundle),
            "--ccl",
            "--json",
        ],
    ));
    assert_eq!(ccl_report["input_kind"], "ccl");
    assert_eq!(ccl_report["contract"], "Packaged");
    assert_eq!(ccl_report["contract_name"], "CanvasPackaged");
    assert!(ccl_report["graph_hash"].is_null());
    assert!(ccl_report["ccl_text_hash"]
        .as_str()
        .unwrap()
        .starts_with("sha256:"));
    let ccl_source = std::fs::read_to_string(ccl_bundle.join("contract.sol")).unwrap();
    assert!(ccl_source.contains("@openzeppelin/contracts/access/AccessControl.sol"));
    let ccl_manifest = ccl_bundle.join("canvas.evm-artifact.json");
    let ccl_verified = parse_json(&run_evm_subcommand(
        "verify",
        &["--manifest", &path_string(&ccl_manifest), "--json"],
    ));
    assert_eq!(ccl_verified["verified"], true);
    assert_eq!(ccl_verified["input_kind"], "ccl");
    assert_eq!(ccl_verified["contract_name"], "CanvasPackaged");
    assert!(ccl_verified["graph_hash"].is_null());
    assert_eq!(ccl_verified["ccl_text_hash"], ccl_report["ccl_text_hash"]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn evm_cli_package_refuses_nonempty_output_and_verify_rejects_tampering() {
    let dir = temp_dir("tamper");
    let bundle = dir.join("bundle");
    let fixture = repo_root().join("tests/fixtures/simple_arithmetic.json");
    let package = run_evm_subcommand(
        "package",
        &[
            "--input",
            &path_string(&fixture),
            "--out",
            &path_string(&bundle),
            "--json",
        ],
    );
    assert!(
        package.status.success(),
        "initial package failed: {}",
        String::from_utf8_lossy(&package.stderr)
    );
    let again = run_evm_subcommand(
        "package",
        &[
            "--input",
            &path_string(&fixture),
            "--out",
            &path_string(&bundle),
            "--json",
        ],
    );
    assert_failure_contains(&again, "not empty");

    let manifest_path = bundle.join("canvas.evm-artifact.json");
    let original_manifest = std::fs::read_to_string(&manifest_path).unwrap();
    let source_path = bundle.join("contract.sol");
    let original_source = std::fs::read(&source_path).unwrap();
    let core_json_path = bundle.join("core.json");
    let original_core_json = std::fs::read(&core_json_path).unwrap();
    let core_cbor_path = bundle.join("core.cbor");
    let original_core_cbor = std::fs::read(&core_cbor_path).unwrap();
    let verify = |manifest: &Path| {
        run_evm_subcommand("verify", &["--manifest", &path_string(manifest), "--json"])
    };

    let mut manifest: Value = serde_json::from_str(&original_manifest).unwrap();
    manifest["source_file"] = serde_json::json!("../outside.sol");
    std::fs::write(
        &manifest_path,
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();
    assert_failure_contains(&verify(&manifest_path), "manifest file names must be fixed");
    std::fs::write(&manifest_path, &original_manifest).unwrap();

    let mut tampered_source = original_source.clone();
    tampered_source.extend_from_slice(b"\n// tampered source\n");
    std::fs::write(&source_path, &tampered_source).unwrap();
    assert_failure_contains(&verify(&manifest_path), "contract.sol");
    std::fs::write(&source_path, &original_source).unwrap();
    assert!(verify(&manifest_path).status.success());

    let mut tampered_core_json = original_core_json.clone();
    tampered_core_json.extend_from_slice(b"\n");
    std::fs::write(&core_json_path, &tampered_core_json).unwrap();
    assert_failure_contains(&verify(&manifest_path), "core.json");
    std::fs::write(&core_json_path, &original_core_json).unwrap();
    assert!(verify(&manifest_path).status.success());

    let mut tampered_cbor = original_core_cbor.clone();
    let last = tampered_cbor.len() - 1;
    tampered_cbor[last] ^= 0x01;
    std::fs::write(&core_cbor_path, &tampered_cbor).unwrap();
    assert_failure_contains(&verify(&manifest_path), "core.cbor");
    std::fs::write(&core_cbor_path, &original_core_cbor).unwrap();
    assert!(verify(&manifest_path).status.success());

    let mut semantic_manifest: Value = serde_json::from_str(&original_manifest).unwrap();
    semantic_manifest["contract_name"] = serde_json::json!("CanvasTampered");
    std::fs::write(
        &manifest_path,
        serde_json::to_string_pretty(&semantic_manifest).unwrap(),
    )
    .unwrap();
    assert_failure_contains(&verify(&manifest_path), "contract_name");
    let _ = std::fs::remove_dir_all(dir);
}
