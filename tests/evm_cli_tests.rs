use canvas_contracts::artifact::hash::hash_bytes_prefixed;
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

fn evm_solc_ready() -> bool {
    let frontend = repo_root().join("frontend");
    if !frontend.join("node_modules/solc").exists()
        || !frontend.join("scripts/evm_solc.cjs").is_file()
    {
        return false;
    }
    Command::new("node")
        .arg("-e")
        .arg("require.resolve('solc')")
        .current_dir(&frontend)
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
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

#[test]
fn evm_cli_builds_bytecode_abi_bundle_and_verifies_with_solc() {
    if !evm_solc_ready() {
        eprintln!("skipping EVM build CLI test: pinned solc/Node are unavailable");
        return;
    }
    let dir = temp_dir("build-graph");
    let bundle = dir.join("build-bundle");
    let fixture = repo_root().join("tests/fixtures/simple_arithmetic.json");
    let report = parse_json(&run_evm_subcommand(
        "build",
        &[
            "--input",
            &path_string(&fixture),
            "--out",
            &path_string(&bundle),
            "--json",
        ],
    ));
    assert_eq!(report["schema"], "canvas.evm-build-report.v1");
    assert_eq!(report["build_schema"], "canvas.evm-build.v1");
    assert_eq!(report["artifact_schema"], "canvas.evm-artifact.v1");
    assert_eq!(report["backend_schema"], "canvas.evm-solidity.v1");
    assert_eq!(report["input_kind"], "graph");
    assert_eq!(report["contract_name"], "CanvasSimple_Arithmetic");
    assert_eq!(report["handlers"], serde_json::json!(["main"]));
    assert_eq!(report["compiler"]["name"], "solc");
    let compiler_version = report["compiler"]["version"].as_str().unwrap();
    assert!(
        compiler_version.starts_with("0.8.30+"),
        "build must use pinned solc 0.8.30: {compiler_version}"
    );
    assert_eq!(report["compiler"]["optimizer_enabled"], false);
    assert_eq!(report["compiler"]["optimizer_runs"], 200);
    assert_eq!(report["compiler"]["evm_version"], "cancun");
    assert_eq!(
        report["files"],
        serde_json::json!([
            "contract.sol",
            "core.json",
            "core.cbor",
            "canvas.evm-artifact.json",
            "contract.abi.json",
            "contract.bytecode.hex",
            "contract.runtime.hex",
            "canvas.evm-build.json"
        ])
    );
    for file in report["files"].as_array().unwrap() {
        assert!(
            bundle.join(file.as_str().unwrap()).is_file(),
            "build artifact must contain {file}"
        );
    }
    let manifest_path = bundle.join("canvas.evm-build.json");
    assert_eq!(report["manifest_path"], path_string(&manifest_path));
    let artifact_manifest_bytes = std::fs::read(bundle.join("canvas.evm-artifact.json")).unwrap();
    assert_eq!(
        report["artifact_manifest_sha256"],
        hash_bytes_prefixed(&artifact_manifest_bytes)
    );
    let abi_bytes = std::fs::read(bundle.join("contract.abi.json")).unwrap();
    assert_eq!(
        abi_bytes.len() as u64,
        report["abi_size_bytes"].as_u64().unwrap()
    );
    assert_eq!(report["abi_sha256"], hash_bytes_prefixed(&abi_bytes));
    let abi: Value = serde_json::from_slice(&abi_bytes).unwrap();
    assert!(
        abi.as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["type"] == "function" && entry["name"] == "main"),
        "ABI must expose the main handler: {abi}"
    );
    let bytecode = std::fs::read_to_string(bundle.join("contract.bytecode.hex")).unwrap();
    assert!(bytecode.starts_with("0x"));
    assert!(bytecode.len() > 2);
    assert_eq!((bytecode.len() - 2) % 2, 0);
    assert_eq!(
        bytecode.len() as u64,
        report["bytecode_size_bytes"].as_u64().unwrap()
    );
    assert_eq!(
        ((bytecode.len() - 2) / 2) as u64,
        report["bytecode_bytes"].as_u64().unwrap()
    );
    assert_eq!(
        report["bytecode_sha256"],
        hash_bytes_prefixed(bytecode.as_bytes())
    );
    let runtime = std::fs::read_to_string(bundle.join("contract.runtime.hex")).unwrap();
    assert!(runtime.starts_with("0x"));
    assert!(
        runtime.len() > 2 && runtime.len() < bytecode.len(),
        "runtime bytecode ({}) should be non-empty and shorter than creation bytecode ({})",
        runtime.len(),
        bytecode.len()
    );
    assert_eq!(
        runtime.len() as u64,
        report["runtime_bytecode_size_bytes"].as_u64().unwrap()
    );
    assert_eq!(
        report["runtime_bytecode_sha256"],
        hash_bytes_prefixed(runtime.as_bytes())
    );
    let manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    assert_eq!(manifest["schema"], "canvas.evm-build.v1");
    assert_eq!(manifest["artifact_schema"], "canvas.evm-artifact.v1");
    assert_eq!(manifest["backend_schema"], "canvas.evm-solidity.v1");
    assert_eq!(manifest["contract_name"], "CanvasSimple_Arithmetic");
    assert_eq!(manifest["handlers"], serde_json::json!(["main"]));
    assert_eq!(manifest["compiler"]["version"], compiler_version);
    assert_eq!(manifest["source_sha256"], report["source_sha256"]);
    assert_eq!(
        manifest["artifact_manifest_sha256"],
        report["artifact_manifest_sha256"]
    );
    assert_eq!(manifest["abi_sha256"], report["abi_sha256"]);
    assert_eq!(manifest["bytecode_sha256"], report["bytecode_sha256"]);
    assert_eq!(
        manifest["runtime_bytecode_sha256"],
        report["runtime_bytecode_sha256"]
    );
    assert!(manifest["notes"].as_array().unwrap().len() >= 3);
    assert_eq!(manifest["source_file"], "contract.sol");
    assert_eq!(
        manifest["artifact_manifest_file"],
        "canvas.evm-artifact.json"
    );
    assert_eq!(manifest["abi_file"], "contract.abi.json");
    assert_eq!(manifest["bytecode_file"], "contract.bytecode.hex");
    assert_eq!(manifest["runtime_bytecode_file"], "contract.runtime.hex");

    let verified = parse_json(&run_evm_subcommand(
        "verify-build",
        &["--manifest", &path_string(&manifest_path), "--json"],
    ));
    assert_eq!(verified["schema"], "canvas.evm-build-verify.v1");
    assert_eq!(verified["verified"], true);
    assert_eq!(verified["checks"].as_array().unwrap().len(), 10);
    assert_eq!(verified["manifest_path"], path_string(&manifest_path));
    assert_eq!(
        verified["artifact_manifest_path"],
        path_string(&bundle.join("canvas.evm-artifact.json"))
    );
    assert_eq!(verified["contract_name"], "CanvasSimple_Arithmetic");
    assert_eq!(verified["handlers"], serde_json::json!(["main"]));
    assert_eq!(verified["compiler_version"], compiler_version);
    assert_eq!(verified["optimizer_enabled"], false);
    assert_eq!(verified["optimizer_runs"], 200);
    assert_eq!(verified["evm_version"], "cancun");
    assert_eq!(verified["source_sha256"], report["source_sha256"]);
    assert_eq!(verified["abi_sha256"], report["abi_sha256"]);
    assert_eq!(verified["bytecode_sha256"], report["bytecode_sha256"]);
    assert_eq!(
        verified["runtime_bytecode_sha256"],
        report["runtime_bytecode_sha256"]
    );
    assert_eq!(verified["bytecode_bytes"], report["bytecode_bytes"]);
    assert_eq!(
        verified["runtime_bytecode_bytes"],
        report["runtime_bytecode_bytes"]
    );
    let plain_verify = run_evm_subcommand(
        "verify-build",
        &["--manifest", &path_string(&manifest_path)],
    );
    assert!(
        plain_verify.status.success(),
        "plain verify-build failed: {}",
        String::from_utf8_lossy(&plain_verify.stderr)
    );
    let sentinel = bundle.join("keep-me.txt");
    std::fs::write(&sentinel, "do not delete").unwrap();
    let abi_before = std::fs::read(bundle.join("contract.abi.json")).unwrap();
    let again = run_evm_subcommand(
        "build",
        &[
            "--input",
            &path_string(&fixture),
            "--out",
            &path_string(&bundle),
            "--json",
        ],
    );
    assert_failure_contains(&again, "not empty");
    assert_eq!(
        std::fs::read_to_string(&sentinel).unwrap(),
        "do not delete",
        "non-empty output refusal must not remove existing files"
    );
    assert_eq!(
        std::fs::read(bundle.join("contract.abi.json")).unwrap(),
        abi_before
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn evm_cli_build_supports_openzeppelin_imports_and_rejects_tampering() {
    if !evm_solc_ready() {
        eprintln!("skipping EVM build tamper CLI test: pinned solc/Node are unavailable");
        return;
    }
    let dir = temp_dir("build-tamper");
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
    let missing_script = dir.join("missing-solc-helper.cjs");
    let missing_out = dir.join("missing-helper-bundle");
    let missing = run_evm_subcommand(
        "build",
        &[
            "--input",
            &path_string(&ccl_path),
            "--ccl",
            "--out",
            &path_string(&missing_out),
            "--solc-script",
            &path_string(&missing_script),
            "--json",
        ],
    );
    assert_failure_contains(&missing, "solc helper script not found");
    assert!(
        !missing_out.exists(),
        "a missing solc helper must not create an output directory"
    );
    let bundle = dir.join("build-bundle");
    let report = parse_json(&run_evm_subcommand(
        "build",
        &[
            "--input",
            &path_string(&ccl_path),
            "--ccl",
            "--out",
            &path_string(&bundle),
            "--json",
        ],
    ));
    assert_eq!(report["input_kind"], "ccl");
    assert_eq!(report["contract_name"], "CanvasPackaged");
    assert!(report["bytecode_bytes"].as_u64().unwrap() > 1000);
    let abi: Value =
        serde_json::from_str(&std::fs::read_to_string(bundle.join("contract.abi.json")).unwrap())
            .unwrap();
    let abi_names: Vec<&str> = abi
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| entry["name"].as_str())
        .collect();
    assert!(
        abi_names.contains(&"grantRole") && abi_names.contains(&"hasRole"),
        "AccessControl ABI entries must be present for a role-guarded CCL contract: {abi_names:?}"
    );
    let build_manifest_path = bundle.join("canvas.evm-build.json");
    let verify = || {
        run_evm_subcommand(
            "verify-build",
            &["--manifest", &path_string(&build_manifest_path), "--json"],
        )
    };
    assert!(
        verify().status.success(),
        "OpenZeppelin-importing build must verify: {}",
        String::from_utf8_lossy(&verify().stderr)
    );

    let source_path = bundle.join("contract.sol");
    let original_source = std::fs::read(&source_path).unwrap();
    let mut tampered_source = original_source.clone();
    tampered_source.extend_from_slice(b"\n// tampered\n");
    std::fs::write(&source_path, &tampered_source).unwrap();
    assert_failure_contains(&verify(), "contract.sol");
    std::fs::write(&source_path, &original_source).unwrap();

    let artifact_manifest_path = bundle.join("canvas.evm-artifact.json");
    let original_artifact_manifest = std::fs::read(&artifact_manifest_path).unwrap();
    let mut tampered_artifact_manifest = original_artifact_manifest.clone();
    tampered_artifact_manifest.extend_from_slice(b"\n");
    std::fs::write(&artifact_manifest_path, &tampered_artifact_manifest).unwrap();
    assert_failure_contains(&verify(), "canvas.evm-artifact.json sha256 mismatch");
    std::fs::write(&artifact_manifest_path, &original_artifact_manifest).unwrap();

    let original_build_manifest = std::fs::read_to_string(&build_manifest_path).unwrap();
    let mut manifest: Value = serde_json::from_str(&original_build_manifest).unwrap();
    manifest["source_file"] = serde_json::json!("../contract.sol");
    std::fs::write(
        &build_manifest_path,
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();
    assert_failure_contains(&verify(), "fixed EVM build artifact names");
    manifest = serde_json::from_str(&original_build_manifest).unwrap();
    manifest["compiler"]["version"] = serde_json::json!("0.8.29+commit.00000000");
    std::fs::write(
        &build_manifest_path,
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();
    assert_failure_contains(&verify(), "not pinned solc 0.8.30");
    std::fs::write(&build_manifest_path, &original_build_manifest).unwrap();

    let abi_path = bundle.join("contract.abi.json");
    let original_abi = std::fs::read(&abi_path).unwrap();
    let mut tampered_abi = original_abi.clone();
    tampered_abi.extend_from_slice(b"\n");
    std::fs::write(&abi_path, &tampered_abi).unwrap();
    assert_failure_contains(&verify(), "contract.abi.json size mismatch");
    std::fs::write(&abi_path, &original_abi).unwrap();

    let bytecode_path = bundle.join("contract.bytecode.hex");
    let original_bytecode = std::fs::read_to_string(&bytecode_path).unwrap();
    let mut tampered_chars: Vec<char> = original_bytecode.chars().collect();
    let last = tampered_chars.len() - 1;
    tampered_chars[last] = if tampered_chars[last] == '0' {
        '1'
    } else {
        '0'
    };
    let tampered_bytecode: String = tampered_chars.into_iter().collect();
    std::fs::write(&bytecode_path, &tampered_bytecode).unwrap();
    assert_failure_contains(&verify(), "contract.bytecode.hex sha256 mismatch");
    std::fs::write(&bytecode_path, &original_bytecode).unwrap();

    let runtime_path = bundle.join("contract.runtime.hex");
    let original_runtime = std::fs::read_to_string(&runtime_path).unwrap();
    std::fs::write(&runtime_path, format!("{original_runtime}00")).unwrap();
    assert_failure_contains(&verify(), "contract.runtime.hex size mismatch");
    std::fs::write(&runtime_path, &original_runtime).unwrap();

    let mut abi_value: Value = serde_json::from_slice(&original_abi).unwrap();
    let mut changed = false;
    for entry in abi_value.as_array_mut().unwrap() {
        if entry["type"] == "function" && entry["name"] == "mint" {
            entry["name"] = serde_json::json!("mni");
            changed = true;
            break;
        }
    }
    assert!(changed, "mint handler must be present in generated ABI");
    let tampered_abi = format!("{}\n", serde_json::to_string_pretty(&abi_value).unwrap());
    std::fs::write(&abi_path, tampered_abi.as_bytes()).unwrap();
    let mut manifest: Value = serde_json::from_str(&original_build_manifest).unwrap();
    manifest["abi_sha256"] = serde_json::json!(hash_bytes_prefixed(tampered_abi.as_bytes()));
    manifest["abi_size_bytes"] = serde_json::json!(tampered_abi.len());
    std::fs::write(
        &build_manifest_path,
        format!("{}\n", serde_json::to_string_pretty(&manifest).unwrap()),
    )
    .unwrap();
    assert_failure_contains(&verify(), "recompiled ABI differs from contract.abi.json");
    std::fs::write(&abi_path, &original_abi).unwrap();
    std::fs::write(&build_manifest_path, &original_build_manifest).unwrap();

    let mut manifest: Value = serde_json::from_str(&original_build_manifest).unwrap();
    manifest["bytecode_sha256"] =
        serde_json::json!(hash_bytes_prefixed(tampered_bytecode.as_bytes()));
    std::fs::write(
        &build_manifest_path,
        format!("{}\n", serde_json::to_string_pretty(&manifest).unwrap()),
    )
    .unwrap();
    std::fs::write(&bytecode_path, &tampered_bytecode).unwrap();
    assert_failure_contains(
        &verify(),
        "recompiled bytecode differs from contract.bytecode.hex or contract.runtime.hex",
    );
    std::fs::write(&bytecode_path, &original_bytecode).unwrap();
    std::fs::write(&build_manifest_path, &original_build_manifest).unwrap();
    let final_verify = verify();
    assert!(
        final_verify.status.success(),
        "restored build must verify: {}",
        String::from_utf8_lossy(&final_verify.stderr)
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn evm_cli_plan_runs_local_deployment_dry_run_without_broadcast() {
    if !evm_solc_ready() {
        eprintln!("skipping EVM deployment-plan CLI test: pinned solc/Node are unavailable");
        return;
    }
    let dir = temp_dir("plan");
    let bundle = dir.join("build");
    let fixture = repo_root().join("tests/fixtures/simple_arithmetic.json");
    let build = parse_json(&run_evm_subcommand(
        "build",
        &[
            "--input",
            &path_string(&fixture),
            "--out",
            &path_string(&bundle),
            "--json",
        ],
    ));
    let manifest = bundle.join("canvas.evm-build.json");
    let manifest_arg = path_string(&manifest);
    let plan = parse_json(&run_evm_subcommand(
        "plan",
        &["--manifest", &manifest_arg, "--json"],
    ));
    assert_eq!(plan["schema"], "canvas.evm-deployment-plan.v1");
    assert_eq!(plan["backend_schema"], "canvas.evm-solidity.v1");
    assert_eq!(plan["build_schema"], "canvas.evm-build.v1");
    assert_eq!(plan["contract_name"], "CanvasSimple_Arithmetic");
    assert_eq!(plan["handlers"], serde_json::json!(["main"]));
    assert_eq!(plan["compiler_version"], build["compiler"]["version"]);
    assert_eq!(plan["network"], "local-ethereumjs");
    assert_eq!(plan["hardfork"], "cancun");
    assert_eq!(plan["broadcast"], false);
    assert_eq!(
        plan["deployer"],
        "0x00000000000000000000000000000000000000ee"
    );
    let address = plan["local_contract_address"].as_str().unwrap();
    assert_eq!(address.len(), 42);
    assert!(address.starts_with("0x"));
    assert_ne!(address, plan["deployer"].as_str().unwrap());
    let gas = plan["gas_used"].as_u64().unwrap();
    assert!(
        gas > 21_000 && gas < 30_000_000,
        "unexpected local deployment gas used: {gas}"
    );
    assert_eq!(plan["bytecode_sha256"], build["bytecode_sha256"]);
    assert_eq!(plan["bytecode_bytes"], build["bytecode_bytes"]);
    assert_eq!(
        plan["runtime_bytecode_sha256"],
        build["runtime_bytecode_sha256"]
    );
    assert_eq!(
        plan["runtime_bytecode_bytes"],
        build["runtime_bytecode_bytes"]
    );
    assert_eq!(
        plan["deployed_runtime_bytes"],
        build["runtime_bytecode_bytes"]
    );
    assert_eq!(
        plan["deployed_runtime_sha256"],
        build["runtime_bytecode_sha256"]
    );
    assert_eq!(plan["runtime_matches_build"], true);
    let notes = plan["notes"].as_array().unwrap();
    assert!(!notes.is_empty());
    assert!(
        notes
            .iter()
            .any(|note| note.as_str().unwrap().contains("no transaction is signed")),
        "plan notes must state that nothing is signed/broadcast: {notes:?}"
    );
    let plain = run_evm_subcommand("plan", &["--manifest", &manifest_arg]);
    assert!(
        plain.status.success(),
        "plain evm plan failed: {}",
        String::from_utf8_lossy(&plain.stderr)
    );
    assert!(String::from_utf8_lossy(&plain.stderr).contains("Dry-run only"));

    let custom = parse_json(&run_evm_subcommand(
        "plan",
        &[
            "--manifest",
            &manifest_arg,
            "--deployer",
            "0x0000000000000000000000000000000000001234",
            "--json",
        ],
    ));
    assert_eq!(
        custom["deployer"],
        "0x0000000000000000000000000000000000001234"
    );
    assert_ne!(
        custom["local_contract_address"],
        plan["local_contract_address"]
    );
    assert_eq!(custom["broadcast"], false);

    let invalid = run_evm_subcommand(
        "plan",
        &[
            "--manifest",
            &manifest_arg,
            "--deployer",
            "not-an-address",
            "--json",
        ],
    );
    assert_failure_contains(
        &invalid,
        "deployer must be a 0x-prefixed 20-byte hex address",
    );

    let abi_path = bundle.join("contract.abi.json");
    let mut abi_bytes = std::fs::read(&abi_path).unwrap();
    abi_bytes.extend_from_slice(b"\n");
    std::fs::write(&abi_path, abi_bytes).unwrap();
    let tampered = run_evm_subcommand("plan", &["--manifest", &manifest_arg, "--json"]);
    assert_failure_contains(&tampered, "contract.abi.json");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn evm_cli_sign_build_and_verify_with_trusted_hybrid_signature() {
    if !evm_solc_ready() {
        eprintln!("skipping EVM build-signing CLI test: pinned solc/Node are unavailable");
        return;
    }
    let dir = temp_dir("sign-build");
    let bundle = dir.join("build");
    let fixture = repo_root().join("tests/fixtures/simple_arithmetic.json");
    let _ = parse_json(&run_evm_subcommand(
        "build",
        &[
            "--input",
            &path_string(&fixture),
            "--out",
            &path_string(&bundle),
            "--json",
        ],
    ));
    let manifest_path = bundle.join("canvas.evm-build.json");
    let manifest_arg = path_string(&manifest_path);
    let manifest_before = std::fs::read_to_string(&manifest_path).unwrap();
    let signer = canvas_contracts::artifact::generate_signer("builder");
    let ed_file = dir.join("builder.ed25519.key");
    let pq_file = dir.join("builder.ml-dsa-65.key");
    let trust_file = dir.join("trusted-signers.json");
    std::fs::write(&ed_file, &signer.ed25519_seed_hex).unwrap();
    std::fs::write(&pq_file, &signer.ml_dsa_65_seed_hex).unwrap();
    // The CLI refuses key files that others can read.
    #[cfg(unix)]
    for key in [&ed_file, &pq_file] {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(key, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    std::fs::write(
        &trust_file,
        serde_json::to_string_pretty(&serde_json::json!({ "signers": [signer.trusted] })).unwrap(),
    )
    .unwrap();
    let signature_path = bundle.join("canvas.evm-build.sig.json");

    let signed = run_evm_subcommand(
        "sign-build",
        &[
            "--manifest",
            &manifest_arg,
            "--key-file",
            &path_string(&ed_file),
            "--pq-key-file",
            &path_string(&pq_file),
        ],
    );
    assert!(
        signed.status.success(),
        "evm sign-build failed: {}",
        String::from_utf8_lossy(&signed.stderr)
    );
    let signed_stderr = String::from_utf8_lossy(&signed.stderr);
    assert!(signed_stderr.contains("EVM build manifest signed successfully"));
    assert!(signed_stderr.contains("ed25519+ml-dsa-65"));
    assert!(
        signature_path.is_file(),
        "missing detached signature sidecar"
    );
    let sidecar: Value =
        serde_json::from_str(&std::fs::read_to_string(&signature_path).unwrap()).unwrap();
    assert_eq!(sidecar["schema"], "canvas.evm-build.sig.v1");
    let signed_manifest = canvas_contracts::evm::read_evm_build_manifest(&manifest_path).unwrap();
    assert_eq!(
        sidecar["build_manifest_sha256"],
        canvas_contracts::evm::evm_build_manifest_sha256(&signed_manifest).unwrap()
    );
    assert_eq!(
        sidecar["signatures"].as_array().unwrap().len(),
        1,
        "one hybrid signature expected"
    );
    assert_eq!(sidecar["signatures"][0]["algorithm"], "ed25519+ml-dsa-65");
    assert_eq!(
        sidecar["signatures"][0]["public_key"],
        signer.trusted.ed25519
    );
    assert_eq!(
        sidecar["signatures"][0]["pq_public_key"],
        signer.trusted.ml_dsa_65
    );

    let untrusted = parse_json(&run_evm_subcommand(
        "verify-build",
        &["--manifest", &manifest_arg, "--json"],
    ));
    assert_eq!(untrusted["verified"], true);
    assert_eq!(untrusted["checks"].as_array().unwrap().len(), 10);
    assert_eq!(untrusted["signature"]["status"], "valid_untrusted");
    assert_eq!(untrusted["signature"]["signature_count"], 1);
    assert_eq!(untrusted["signature"]["hybrid_count"], 1);
    assert_eq!(
        untrusted["signature"]["trusted_signers"],
        serde_json::json!([])
    );

    let trust_arg = path_string(&trust_file);
    let trusted = parse_json(&run_evm_subcommand(
        "verify-build",
        &[
            "--manifest",
            &manifest_arg,
            "--trusted-signers",
            &trust_arg,
            "--json",
        ],
    ));
    assert_eq!(trusted["signature"]["status"], "trusted");
    assert_eq!(
        trusted["signature"]["trusted_signers"],
        serde_json::json!(["builder"])
    );
    assert_eq!(trusted["signature"]["hybrid_count"], 1);
    let trusted_plain = run_evm_subcommand(
        "verify-build",
        &["--manifest", &manifest_arg, "--trusted-signers", &trust_arg],
    );
    assert!(
        trusted_plain.status.success(),
        "plain trusted verify failed: {}",
        String::from_utf8_lossy(&trusted_plain.stderr)
    );
    assert!(String::from_utf8_lossy(&trusted_plain.stderr)
        .contains("Signatures: trusted (Ed25519 + ML-DSA-65) from builder"));

    let mut changed: Value = serde_json::from_str(&manifest_before).unwrap();
    changed["notes"]
        .as_array_mut()
        .unwrap()
        .push(Value::String("tampered after signing".to_string()));
    std::fs::write(
        &manifest_path,
        serde_json::to_string_pretty(&changed).unwrap(),
    )
    .unwrap();
    let tampered = run_evm_subcommand(
        "verify-build",
        &[
            "--manifest",
            &manifest_arg,
            "--trusted-signers",
            &trust_arg,
            "--json",
        ],
    );
    assert_failure_contains(&tampered, "belongs to a different build manifest");
    std::fs::write(&manifest_path, &manifest_before).unwrap();

    std::fs::remove_file(&signature_path).unwrap();
    let classical = run_evm_subcommand(
        "sign-build",
        &[
            "--manifest",
            &manifest_arg,
            "--key-file",
            &path_string(&ed_file),
            "--classical-only",
        ],
    );
    assert!(
        classical.status.success(),
        "classical sign-build failed: {}",
        String::from_utf8_lossy(&classical.stderr)
    );
    assert!(String::from_utf8_lossy(&classical.stderr).contains("Algorithm: ed25519"));
    let sidecar: Value =
        serde_json::from_str(&std::fs::read_to_string(&signature_path).unwrap()).unwrap();
    assert_eq!(sidecar["signatures"][0]["algorithm"], "ed25519");
    assert!(sidecar["signatures"][0]["pq_signature"].is_null());
    let classical_report = parse_json(&run_evm_subcommand(
        "verify-build",
        &["--manifest", &manifest_arg, "--json"],
    ));
    assert_eq!(classical_report["signature"]["status"], "valid_untrusted");
    assert_eq!(classical_report["signature"]["hybrid_count"], 0);
    let classical_trusted = run_evm_subcommand(
        "verify-build",
        &[
            "--manifest",
            &manifest_arg,
            "--trusted-signers",
            &trust_arg,
            "--json",
        ],
    );
    assert_failure_contains(
        &classical_trusted,
        "no valid Ed25519 + ML-DSA-65 signature from a trusted signer",
    );
    let _ = std::fs::remove_dir_all(dir);
}
