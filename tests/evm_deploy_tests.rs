use canvas_contracts::evm::{
    evm_build_manifest_sha256, evm_deployment_receipt_sha256, EvmDeploymentReceipt,
};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

const DEPLOYER: &str = "0x19e7e376e7c213b7e7e7e46cc70a5dd086daff2a";
const CONTRACT_ADDRESS: &str = "0xae519fc2ba8e6ffe6473195c092bf1bae986ff90";
const TEST_PRIVATE_KEY: &str = "0x1111111111111111111111111111111111111111111111111111111111111111";

/// Writes a key file with owner-only permissions; the CLI refuses key files
/// that others can read.
fn write_key_file(
    path: impl AsRef<std::path::Path>,
    contents: impl AsRef<[u8]>,
) -> std::io::Result<()> {
    std::fs::write(path.as_ref(), contents)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path.as_ref(), std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn cli_exe() -> &'static str {
    env!("CARGO_BIN_EXE_canvas-contracts")
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn temp_dir(label: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("canvas-evm-deploy-{}-{label}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn toolchain_ready() -> bool {
    let frontend = repo_root().join("frontend");
    for script in ["evm_solc.cjs", "evm_tx.cjs", "evm_mock_rpc.cjs"] {
        if !frontend.join("scripts").join(script).is_file() {
            return false;
        }
    }
    if !frontend.join("node_modules/solc").exists() {
        return false;
    }
    Command::new("node")
        .arg("-e")
        .arg(
            "require.resolve('solc'); require.resolve('@ethereumjs/tx'); require.resolve('@ethereumjs/common'); require.resolve('@ethereumjs/util')",
        )
        .current_dir(&frontend)
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn run_evm(subcommand: &str, args: &[&str]) -> Output {
    Command::new(cli_exe())
        .current_dir(repo_root())
        .arg("evm")
        .arg(subcommand)
        .args(args)
        .output()
        .unwrap_or_else(|error| panic!("run canvas-contracts evm {subcommand}: {error}"))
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

fn read_trimmed(path: &Path) -> String {
    std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
        .trim()
        .to_string()
}

fn build_simple_fixture(root: &Path) -> PathBuf {
    let bundle = root.join("build");
    let fixture = repo_root().join("tests/fixtures/simple_arithmetic.json");
    let output = run_evm(
        "build",
        &[
            "--input",
            &path_string(&fixture),
            "--out",
            &path_string(&bundle),
            "--json",
        ],
    );
    let _ = parse_json(&output);
    bundle
}

fn write_mock_config(
    root: &Path,
    name: &str,
    capture_path: &Path,
    runtime_code: &str,
    overrides: Value,
) -> PathBuf {
    let mut config = json!({
        "chainId": 31337,
        "nonce": 0,
        "maxPriorityFeePerGas": "1000000000",
        "baseFeePerGas": "1000000000",
        "gasEstimate": 250000,
        "gasUsed": 210000,
        "runtimeCode": runtime_code,
        "captureFile": path_string(capture_path),
    });
    if let Some(overrides) = overrides.as_object() {
        let object = config.as_object_mut().expect("mock config object");
        for (key, value) in overrides {
            object.insert(key.clone(), value.clone());
        }
    }
    let path = root.join(name);
    std::fs::write(&path, serde_json::to_string_pretty(&config).unwrap()).unwrap();
    path
}

struct MockRpc {
    child: Child,
    url: String,
}

impl MockRpc {
    fn start(config_path: &Path) -> Self {
        let mut child = Command::new("node")
            .arg(repo_root().join("frontend/scripts/evm_mock_rpc.cjs"))
            .arg(config_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn mock JSON-RPC server");
        let stdout = child.stdout.take().expect("mock stdout");
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let read = reader.read_line(&mut line).expect("read mock URL");
        if read == 0 || line.trim().is_empty() {
            let mut stderr = String::new();
            if let Some(mut pipe) = child.stderr.take() {
                let _ = pipe.read_to_string(&mut stderr);
            }
            let _ = child.kill();
            panic!("mock JSON-RPC server did not start: {stderr}");
        }
        let value: Value = serde_json::from_str(line.trim())
            .unwrap_or_else(|error| panic!("mock URL line is not JSON: {error}: {line}"));
        let url = value["url"]
            .as_str()
            .expect("mock startup JSON must contain url")
            .to_string();
        Self { child, url }
    }
}

impl Drop for MockRpc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read_capture(path: &Path) -> Value {
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("read capture {}: {error}", path.display()));
    serde_json::from_str(&text).expect("capture file must be valid JSON")
}

#[allow(clippy::too_many_arguments)]
fn run_deploy_against_mock(
    root: &Path,
    label: &str,
    manifest: &Path,
    key_path: &Path,
    runtime_code: &str,
    overrides: Value,
    chain_id: Option<&str>,
    extra_args: &[&str],
) -> (Output, Value) {
    let capture_path = root.join(format!("capture-{label}.json"));
    let config_path = write_mock_config(
        root,
        &format!("mock-{label}.json"),
        &capture_path,
        runtime_code,
        overrides,
    );
    let mock = MockRpc::start(&config_path);
    let mut args: Vec<String> = vec![
        "--manifest".to_string(),
        path_string(manifest),
        "--rpc-url".to_string(),
        mock.url.clone(),
        "--private-key-file".to_string(),
        path_string(key_path),
        "--receipt-timeout-seconds".to_string(),
        "5".to_string(),
        "--json".to_string(),
    ];
    if let Some(chain_id) = chain_id {
        args.push("--chain-id".to_string());
        args.push(chain_id.to_string());
    }
    for extra in extra_args {
        args.push((*extra).to_string());
    }
    let output = Command::new(cli_exe())
        .current_dir(repo_root())
        .arg("evm")
        .arg("deploy")
        .args(&args)
        .output()
        .expect("run canvas-contracts evm deploy");
    let capture = read_capture(&capture_path);
    (output, capture)
}

fn calls(capture: &Value) -> Vec<String> {
    capture["calls"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|item| item.as_str().unwrap_or_default().to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn run_verify(receipt: &Path, extra_args: &[&str]) -> Output {
    let mut args: Vec<String> = vec![
        "evm".to_string(),
        "verify-receipt".to_string(),
        "--receipt".to_string(),
        path_string(receipt),
    ];
    for extra in extra_args {
        args.push((*extra).to_string());
    }
    Command::new(cli_exe())
        .current_dir(repo_root())
        .args(&args)
        .output()
        .expect("run canvas-contracts evm verify-receipt")
}

#[test]
fn evm_cli_deploy_broadcasts_eip1559_verifies_receipt_and_writes_receipt() {
    if !toolchain_ready() {
        eprintln!("skipping EVM deploy test: Node/solc/@ethereumjs dependencies unavailable");
        return;
    }
    let root = temp_dir("ok");
    let bundle = build_simple_fixture(&root);
    let manifest_path = bundle.join("canvas.evm-build.json");
    let manifest_arg = path_string(&manifest_path);
    let manifest = canvas_contracts::evm::read_evm_build_manifest(&manifest_path).unwrap();
    let manifest_value: Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    let bytecode = read_trimmed(&bundle.join("contract.bytecode.hex"));
    let runtime_code = read_trimmed(&bundle.join("contract.runtime.hex"));

    // Sign the build and require that trusted signature during deployment.
    let signer = canvas_contracts::artifact::generate_signer("deploy-signer");
    let ed_file = root.join("deploy-signer.ed25519.key");
    let pq_file = root.join("deploy-signer.ml-dsa-65.key");
    let trust_file = root.join("trusted-signers.json");
    write_key_file(&ed_file, &signer.ed25519_seed_hex).unwrap();
    write_key_file(&pq_file, &signer.ml_dsa_65_seed_hex).unwrap();
    std::fs::write(
        &trust_file,
        serde_json::to_string_pretty(&json!({ "signers": [signer.trusted] })).unwrap(),
    )
    .unwrap();
    let signed = run_evm(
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

    let key_path = root.join("deploy.key");
    write_key_file(&key_path, TEST_PRIVATE_KEY).unwrap();
    let capture_path = root.join("capture.json");
    let config_path = write_mock_config(
        &root,
        "mock-ok.json",
        &capture_path,
        &runtime_code,
        json!({ "pendingReceiptCalls": 1 }),
    );
    let mock = MockRpc::start(&config_path);
    let trust_arg = path_string(&trust_file);
    let output = Command::new(cli_exe())
        .current_dir(repo_root())
        .args([
            "evm",
            "deploy",
            "--manifest",
            &manifest_arg,
            "--rpc-url",
            &mock.url,
            "--chain-id",
            "31337",
            "--private-key-file",
            &path_string(&key_path),
            "--trusted-signers",
            &trust_arg,
            "--receipt-timeout-seconds",
            "10",
            "--json",
        ])
        .output()
        .expect("run canvas-contracts evm deploy");
    let report = parse_json(&output);
    let capture = read_capture(&capture_path);
    let url = mock.url.clone();
    drop(mock);

    assert_eq!(report["schema"], "canvas.evm-deploy-report.v1");
    let expected_receipt_path = bundle.join("canvas.evm-deployment-receipt.json");
    assert_eq!(report["receipt_path"], path_string(&expected_receipt_path));
    assert!(expected_receipt_path.is_file());
    let receipt_text = std::fs::read_to_string(&expected_receipt_path).unwrap();
    let receipt_file: Value = serde_json::from_str(&receipt_text).unwrap();
    assert_eq!(receipt_file, report["receipt"]);
    let receipt = &report["receipt"];
    assert_eq!(receipt["schema"], "canvas.evm-deployment-receipt.v1");
    assert_eq!(receipt["backend_schema"], "canvas.evm-solidity.v1");
    assert_eq!(receipt["build_schema"], "canvas.evm-build.v1");
    assert_eq!(receipt["contract_name"], "CanvasSimple_Arithmetic");
    assert_eq!(receipt["chain_id"], 31337);
    assert_eq!(receipt["transaction_type"], "eip-1559");
    assert_eq!(receipt["deployer"], DEPLOYER);
    assert_eq!(receipt["nonce"], 0);
    assert_eq!(receipt["contract_address"], CONTRACT_ADDRESS);
    let tx_hash = receipt["transaction_hash"].as_str().unwrap();
    assert_eq!(tx_hash.len(), 66);
    assert!(tx_hash.starts_with("0x"));
    assert_eq!(receipt["block_number"], 17);
    assert_eq!(receipt["block_hash"], format!("0x{}", "ab".repeat(32)));
    assert_eq!(receipt["confirmations"], 1);
    assert_eq!(receipt["required_confirmations"], 1);
    assert_eq!(receipt["finalized"], false);
    assert!(receipt.get("finalized_block_number").is_none());
    assert!(receipt.get("finalized_block_hash").is_none());
    assert_eq!(receipt["gas_used"], 210000);
    assert_eq!(receipt["gas_limit"], 250000);
    assert_eq!(receipt["effective_gas_price_wei"], "2000000000");
    assert_eq!(receipt["max_fee_per_gas_wei"], "3000000000");
    assert_eq!(receipt["max_priority_fee_per_gas_wei"], "1000000000");
    assert_eq!(receipt["value_wei"], "0");
    assert_eq!(receipt["confirmed"], true);
    assert_eq!(receipt["on_chain_code_verified"], true);
    assert_eq!(receipt["source_sha256"], manifest_value["source_sha256"]);
    assert_eq!(
        receipt["bytecode_sha256"],
        manifest_value["bytecode_sha256"]
    );
    assert_eq!(receipt["bytecode_bytes"], manifest_value["bytecode_bytes"]);
    assert_eq!(
        receipt["runtime_bytecode_sha256"],
        manifest_value["runtime_bytecode_sha256"]
    );
    assert_eq!(
        receipt["deployed_runtime_bytes"],
        manifest_value["runtime_bytecode_bytes"]
    );
    assert_eq!(
        receipt["deployed_runtime_sha256"],
        manifest_value["runtime_bytecode_sha256"]
    );
    assert_eq!(receipt["runtime_matches_build"], true);
    assert_eq!(
        receipt["build_manifest_sha256"],
        evm_build_manifest_sha256(&manifest).unwrap()
    );
    assert_eq!(receipt["notes"].as_array().map(Vec::len), Some(5));
    assert!(receipt_text.contains("written only after"));
    assert!(receipt["notes"][4]
        .as_str()
        .unwrap()
        .contains("Confirmation and finalized-block checks"));
    // Older receipts without finality fields remain deserializable with defaults.
    let mut legacy_receipt = receipt.clone();
    let legacy_obj = legacy_receipt.as_object_mut().unwrap();
    for key in [
        "confirmations",
        "required_confirmations",
        "finalized",
        "finalized_block_number",
        "finalized_block_hash",
    ] {
        legacy_obj.remove(key);
    }
    let legacy: canvas_contracts::evm::EvmDeploymentReceipt =
        serde_json::from_value(legacy_receipt).unwrap();
    assert_eq!(legacy.confirmations, 1);
    assert_eq!(legacy.required_confirmations, 1);
    assert!(!legacy.finalized);
    assert_eq!(legacy.finalized_block_number, None);
    assert_eq!(legacy.finalized_block_hash, None);
    // Secrets/endpoints/raw transactions are not persisted.
    assert!(!receipt_text.contains(TEST_PRIVATE_KEY));
    assert!(!receipt_text.contains(&format!("0x{}", "11".repeat(32))));
    assert!(!receipt_text.contains("127.0.0.1"));
    assert!(!receipt_text.contains(&url));
    assert!(!receipt_text.contains("rawTransaction"));

    assert_eq!(
        calls(&capture),
        vec![
            "eth_chainId",
            "eth_getTransactionCount",
            "eth_maxPriorityFeePerGas",
            "eth_getBlockByNumber",
            "eth_estimateGas",
            "eth_sendRawTransaction",
            "eth_getTransactionReceipt",
            "eth_getTransactionReceipt",
            "eth_getCode",
        ]
    );
    assert_eq!(capture["receiptPolls"], 2);
    assert_eq!(capture["headPolls"], 0);
    assert_eq!(capture["finalizedPolls"], 0);
    assert_eq!(capture["receiptBlockLookups"], 0);
    assert_eq!(capture["codeFor"], CONTRACT_ADDRESS);
    let tx = &capture["tx"];
    assert_eq!(tx["sender"], DEPLOYER);
    assert_eq!(tx["chainId"], "31337");
    assert_eq!(tx["nonce"], "0");
    assert_eq!(tx["gasLimit"], "250000");
    assert_eq!(tx["maxFeePerGas"], "3000000000");
    assert_eq!(tx["maxPriorityFeePerGas"], "1000000000");
    assert_eq!(tx["value"], "0");
    assert_eq!(tx["data"], bytecode.to_ascii_lowercase());
    assert_eq!(tx["computedContractAddress"], CONTRACT_ADDRESS);
    assert_eq!(tx["computedHash"], tx_hash);
    assert!(tx["raw"].as_str().unwrap().starts_with("0x02"));
    assert!(!receipt_text.contains(tx["raw"].as_str().unwrap()));
    assert_eq!(capture["sent"]["transactionHash"], tx_hash);
    assert_eq!(capture["sent"]["contractAddress"], CONTRACT_ADDRESS);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn evm_cli_deploy_refuses_wrong_chain_reverted_code_mismatch_and_existing_receipt() {
    if !toolchain_ready() {
        eprintln!(
            "skipping EVM deploy failure test: Node/solc/@ethereumjs dependencies unavailable"
        );
        return;
    }
    let root = temp_dir("fail");
    let bundle = build_simple_fixture(&root);
    let manifest_path = bundle.join("canvas.evm-build.json");
    let manifest_arg = path_string(&manifest_path);
    let runtime_code = read_trimmed(&bundle.join("contract.runtime.hex"));
    let key_path = root.join("deploy.key");
    write_key_file(&key_path, TEST_PRIVATE_KEY).unwrap();
    let expected_receipt = bundle.join("canvas.evm-deployment-receipt.json");

    // Wrong --chain-id: fail before signing/broadcasting and write no receipt.
    let (output, capture) = run_deploy_against_mock(
        &root,
        "chain-mismatch",
        &manifest_path,
        &key_path,
        &runtime_code,
        json!({}),
        Some("1"),
        &[],
    );
    assert_failure_contains(&output, "chain id mismatch");
    assert_failure_contains(&output, "RPC reports 31337");
    assert!(!expected_receipt.exists());
    assert_eq!(calls(&capture), vec!["eth_chainId"]);
    assert!(capture["tx"].is_null());

    // Reverted receipt: no receipt file, and the error identifies the revert.
    let (output, capture) = run_deploy_against_mock(
        &root,
        "reverted",
        &manifest_path,
        &key_path,
        &runtime_code,
        json!({ "receiptStatus": "0x0" }),
        Some("31337"),
        &[],
    );
    assert_failure_contains(&output, "was reverted");
    assert_failure_contains(&output, "receipt status 0");
    assert!(!expected_receipt.exists());
    assert!(calls(&capture).contains(&"eth_sendRawTransaction".to_string()));
    assert!(calls(&capture).contains(&"eth_getTransactionReceipt".to_string()));

    // On-chain code mismatch: fail closed and write no receipt.
    let (output, capture) = run_deploy_against_mock(
        &root,
        "code-mismatch",
        &manifest_path,
        &key_path,
        &runtime_code,
        json!({ "codeOverride": "0x60006000" }),
        Some("31337"),
        &[],
    );
    assert_failure_contains(
        &output,
        "on-chain runtime code does not match contract.runtime.hex",
    );
    assert!(!expected_receipt.exists());
    assert_eq!(capture["codeFor"], CONTRACT_ADDRESS);
    assert!(calls(&capture).contains(&"eth_sendRawTransaction".to_string()));

    // An existing receipt path is refused before any RPC call is made.
    std::fs::write(&expected_receipt, "{}\n").unwrap();
    let (output, capture) = run_deploy_against_mock(
        &root,
        "existing-receipt",
        &manifest_path,
        &key_path,
        &runtime_code,
        json!({}),
        Some("31337"),
        &[],
    );
    assert_failure_contains(&output, "deployment receipt already exists");
    assert_failure_contains(&output, "refusing to overwrite");
    assert!(calls(&capture).is_empty());
    assert_eq!(std::fs::read_to_string(&expected_receipt).unwrap(), "{}\n");
    std::fs::remove_file(&expected_receipt).unwrap();

    // A trust policy on an unsigned build fails before any broadcast.
    let signer = canvas_contracts::artifact::generate_signer("missing-signer");
    let trust_file = root.join("trusted-signers.json");
    std::fs::write(
        &trust_file,
        serde_json::to_string_pretty(&json!({ "signers": [signer.trusted] })).unwrap(),
    )
    .unwrap();
    let trust_arg = path_string(&trust_file);
    let (output, capture) = run_deploy_against_mock(
        &root,
        "unsigned-trust",
        &manifest_path,
        &key_path,
        &runtime_code,
        json!({}),
        Some("31337"),
        &["--trusted-signers", trust_arg.as_str()],
    );
    assert_failure_contains(&output, "not signed");
    assert!(calls(&capture).is_empty());
    assert!(!expected_receipt.exists());

    // Invalid fee flag text is rejected before any RPC call; values are not deployable.
    let bad_fee = Command::new(cli_exe())
        .current_dir(repo_root())
        .args([
            "evm",
            "deploy",
            "--manifest",
            &manifest_arg,
            "--private-key-file",
            &path_string(&key_path),
            "--max-fee-per-gas",
            "not-a-number",
        ])
        .output()
        .expect("run invalid-fee deploy");
    assert_failure_contains(&bad_fee, "invalid wei amount");

    // Zero confirmations is rejected locally before any RPC interaction.
    let bad_confirmations = Command::new(cli_exe())
        .current_dir(repo_root())
        .args([
            "evm",
            "deploy",
            "--manifest",
            &manifest_arg,
            "--private-key-file",
            &path_string(&key_path),
            "--confirmations",
            "0",
        ])
        .output()
        .expect("run zero-confirmations deploy");
    assert_failure_contains(&bad_confirmations, "confirmations must be at least 1");
    assert!(!expected_receipt.exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn evm_cli_deploy_waits_for_confirmations_and_finalized_block() {
    if !toolchain_ready() {
        eprintln!(
            "skipping EVM deploy finality test: Node/solc/@ethereumjs dependencies unavailable"
        );
        return;
    }
    let root = temp_dir("finality-ok");
    let bundle = build_simple_fixture(&root);
    let manifest_path = bundle.join("canvas.evm-build.json");
    let manifest_arg = path_string(&manifest_path);
    let runtime_code = read_trimmed(&bundle.join("contract.runtime.hex"));
    let expected_receipt = bundle.join("canvas.evm-deployment-receipt.json");
    let key_path = root.join("deploy.key");
    write_key_file(&key_path, TEST_PRIVATE_KEY).unwrap();
    let finalized_hash = format!("0x{}", "cd".repeat(32));
    let capture_path = root.join("capture-finality.json");
    let config_path = write_mock_config(
        &root,
        "mock-finality.json",
        &capture_path,
        &runtime_code,
        json!({
            "receiptBlockNumber": 17,
            "headBlockNumber": 17,
            "headBlockIncrement": 2,
            "finalizedBlockNumber": 16,
            "finalizedBlockIncrement": 2,
            "finalizedBlockHash": finalized_hash.clone(),
        }),
    );
    let mock = MockRpc::start(&config_path);
    let mock_url = mock.url.clone();
    let output = Command::new(cli_exe())
        .current_dir(repo_root())
        .args([
            "evm",
            "deploy",
            "--manifest",
            &manifest_arg,
            "--rpc-url",
            &mock_url,
            "--chain-id",
            "31337",
            "--private-key-file",
            &path_string(&key_path),
            "--receipt-timeout-seconds",
            "10",
            "--confirmations",
            "3",
            "--finalized",
            "--finality-timeout-seconds",
            "10",
            "--json",
        ])
        .output()
        .expect("run finality deploy");
    let report = parse_json(&output);
    let capture = read_capture(&capture_path);
    drop(mock);

    assert_eq!(report["schema"], "canvas.evm-deploy-report.v1");
    assert_eq!(report["receipt_path"], path_string(&expected_receipt));
    assert!(expected_receipt.is_file());
    let receipt_value = report["receipt"].clone();
    let receipt = &receipt_value;
    assert_eq!(receipt["schema"], "canvas.evm-deployment-receipt.v1");
    assert_eq!(receipt["contract_address"], CONTRACT_ADDRESS);
    assert_eq!(receipt["block_number"], 17);
    assert_eq!(receipt["block_hash"], format!("0x{}", "ab".repeat(32)));
    assert_eq!(receipt["confirmations"], 3);
    assert_eq!(receipt["required_confirmations"], 3);
    assert_eq!(receipt["finalized"], true);
    assert_eq!(receipt["finalized_block_number"], 18);
    assert_eq!(receipt["finalized_block_hash"], finalized_hash);
    assert_eq!(receipt["confirmed"], true);
    assert_eq!(receipt["on_chain_code_verified"], true);
    assert_eq!(receipt["runtime_matches_build"], true);
    assert_eq!(receipt["notes"].as_array().map(Vec::len), Some(5));
    assert!(receipt["notes"][4]
        .as_str()
        .unwrap()
        .contains("canonical-block hash check"));
    let receipt_file: Value =
        serde_json::from_str(&std::fs::read_to_string(&expected_receipt).unwrap()).unwrap();
    assert_eq!(receipt_file, receipt_value);
    let receipt_text = std::fs::read_to_string(&expected_receipt).unwrap();
    assert!(!receipt_text.contains(TEST_PRIVATE_KEY));
    assert!(!receipt_text.contains(&mock_url));
    assert!(!receipt_text.contains("rawTransaction"));

    assert_eq!(
        calls(&capture),
        vec![
            "eth_chainId",
            "eth_getTransactionCount",
            "eth_maxPriorityFeePerGas",
            "eth_getBlockByNumber",
            "eth_estimateGas",
            "eth_sendRawTransaction",
            "eth_getTransactionReceipt",
            "eth_blockNumber",
            "eth_getBlockByNumber",
            "eth_blockNumber",
            "eth_getBlockByNumber",
            "eth_getBlockByNumber",
            "eth_getCode",
        ]
    );
    assert_eq!(capture["receiptPolls"], 1);
    assert_eq!(capture["headPolls"], 2);
    assert_eq!(capture["finalizedPolls"], 2);
    assert_eq!(capture["receiptBlockLookups"], 1);
    assert_eq!(capture["codeFor"], CONTRACT_ADDRESS);
    assert_eq!(capture["tx"]["computedContractAddress"], CONTRACT_ADDRESS);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn evm_cli_deploy_finality_failures_write_no_receipt() {
    if !toolchain_ready() {
        eprintln!("skipping EVM deploy finality failure test: Node/solc/@ethereumjs dependencies unavailable");
        return;
    }
    let root = temp_dir("finality-fail");
    let bundle = build_simple_fixture(&root);
    let manifest_path = bundle.join("canvas.evm-build.json");
    let runtime_code = read_trimmed(&bundle.join("contract.runtime.hex"));
    let expected_receipt = bundle.join("canvas.evm-deployment-receipt.json");
    let key_path = root.join("deploy.key");
    write_key_file(&key_path, TEST_PRIVATE_KEY).unwrap();

    // Insufficient confirmations with a zero timeout: one head poll, no receipt.
    let (output, capture) = run_deploy_against_mock(
        &root,
        "finality-timeout",
        &manifest_path,
        &key_path,
        &runtime_code,
        json!({ "headBlockNumber": 17, "headBlockIncrement": 0 }),
        Some("31337"),
        &["--confirmations", "3", "--finality-timeout-seconds", "0"],
    );
    assert_failure_contains(
        &output,
        "timed out after 0s waiting for deployment finality",
    );
    assert_failure_contains(&output, "needed 3 confirmations at head 17, observed 1");
    assert!(!expected_receipt.exists());
    assert_eq!(capture["headPolls"], 1);
    assert_eq!(capture["finalizedPolls"], 0);
    assert!(calls(&capture).contains(&"eth_sendRawTransaction".to_string()));
    assert!(!calls(&capture).contains(&"eth_getCode".to_string()));

    // A node that returns null for the finalized tag is refused without a receipt.
    let (output, capture) = run_deploy_against_mock(
        &root,
        "finality-unsupported",
        &manifest_path,
        &key_path,
        &runtime_code,
        json!({ "headBlockNumber": 17 }),
        Some("31337"),
        &["--finalized", "--finality-timeout-seconds", "5"],
    );
    assert_failure_contains(&output, "returned no finalized block");
    assert_failure_contains(&output, "may not support finality");
    assert!(!expected_receipt.exists());
    assert_eq!(capture["headPolls"], 1);
    assert_eq!(capture["finalizedPolls"], 1);
    assert!(!calls(&capture).contains(&"eth_getCode".to_string()));

    // A canonical block hash different from the receipt block hash means a reorg:
    // fail closed even though both confirmation and finalized thresholds are met.
    let (output, capture) = run_deploy_against_mock(
        &root,
        "finality-reorg",
        &manifest_path,
        &key_path,
        &runtime_code,
        json!({
            "headBlockNumber": 20,
            "finalizedBlockNumber": 100,
            "finalizedBlockHash": format!("0x{}", "cd".repeat(32)),
            "canonicalBlockHash": format!("0x{}", "ef".repeat(32)),
        }),
        Some("31337"),
        &[
            "--confirmations",
            "2",
            "--finalized",
            "--finality-timeout-seconds",
            "5",
        ],
    );
    assert_failure_contains(&output, "is no longer canonical");
    assert_failure_contains(&output, &format!("0x{}", "ef".repeat(32)));
    assert!(!expected_receipt.exists());
    assert_eq!(capture["headPolls"], 1);
    assert_eq!(capture["finalizedPolls"], 1);
    assert_eq!(capture["receiptBlockLookups"], 1);
    assert!(!calls(&capture).contains(&"eth_getCode".to_string()));

    // Finalized block below the receipt height: timeout without writing a receipt.
    let (output, capture) = run_deploy_against_mock(
        &root,
        "finalized-timeout",
        &manifest_path,
        &key_path,
        &runtime_code,
        json!({
            "headBlockNumber": 17,
            "finalizedBlockNumber": 16,
            "finalizedBlockIncrement": 0,
        }),
        Some("31337"),
        &["--finalized", "--finality-timeout-seconds", "0"],
    );
    assert_failure_contains(
        &output,
        "timed out after 0s waiting for deployment finality",
    );
    assert_failure_contains(
        &output,
        "latest finalized block 16 is behind receipt block 17",
    );
    assert!(!expected_receipt.exists());
    assert_eq!(capture["headPolls"], 1);
    assert_eq!(capture["finalizedPolls"], 1);
    assert_eq!(capture["receiptBlockLookups"], 0);
    assert!(!calls(&capture).contains(&"eth_getCode".to_string()));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn evm_cli_verify_receipt_offline_binds_verified_build_and_rejects_tampering() {
    if !toolchain_ready() {
        eprintln!(
            "skipping EVM verify-receipt test: Node/solc/@ethereumjs dependencies unavailable"
        );
        return;
    }
    let root = temp_dir("verify-offline");
    let bundle = build_simple_fixture(&root);
    let manifest_path = bundle.join("canvas.evm-build.json");
    let manifest_arg = path_string(&manifest_path);
    let runtime_code = read_trimmed(&bundle.join("contract.runtime.hex"));
    let key_path = root.join("deploy.key");
    write_key_file(&key_path, TEST_PRIVATE_KEY).unwrap();
    let receipt_path = bundle.join("canvas.evm-deployment-receipt.json");
    let receipt_arg = path_string(&receipt_path);
    let (deploy_output, _) = run_deploy_against_mock(
        &root,
        "verify-offline-deploy",
        &manifest_path,
        &key_path,
        &runtime_code,
        json!({}),
        Some("31337"),
        &[],
    );
    let deploy_report = parse_json(&deploy_output);
    assert!(receipt_path.is_file());

    let verify_out = run_verify(&receipt_path, &["--chain-id", "31337", "--json"]);
    let report = parse_json(&verify_out);
    assert_eq!(report["schema"], "canvas.evm-receipt-verify.v1");
    assert_eq!(report["verified"], true);
    assert_eq!(report["mode"], "offline");
    assert_eq!(report["receipt_path"], receipt_arg);
    assert_eq!(report["manifest_path"], manifest_arg);
    assert!(report.get("rpc").is_none());
    assert_eq!(report["receipt"], deploy_report["receipt"]);
    assert_eq!(report["notes"].as_array().map(Vec::len), Some(3));
    assert!(report["notes"][0]
        .as_str()
        .unwrap()
        .contains("signed raw transaction is intentionally not persisted"));
    let checks = report["checks"].as_array().unwrap();
    assert_eq!(checks.len(), 4);
    assert!(checks.iter().any(|check| check
        .as_str()
        .unwrap()
        .contains("contract address equals the sender+nonce")));
    assert!(checks.iter().any(|check| check
        .as_str()
        .unwrap()
        .contains("build verified with pinned-solc")));
    assert!(checks
        .iter()
        .any(|check| check.as_str().unwrap().contains("match the verified build")));

    // Invalid options fail before verification work.
    let bad_confirmations = run_verify(&receipt_path, &["--confirmations", "0"]);
    assert_failure_contains(&bad_confirmations, "confirmations must be at least 1");
    let bad_chain = run_verify(&receipt_path, &["--chain-id", "1"]);
    assert_failure_contains(&bad_chain, "chain id mismatch");

    let original: Value =
        serde_json::from_str(&std::fs::read_to_string(&receipt_path).unwrap()).unwrap();
    let write_copy = |name: &str, value: &Value| -> PathBuf {
        let path = root.join(name);
        std::fs::write(&path, serde_json::to_string_pretty(value).unwrap()).unwrap();
        path
    };

    let mut changed = original.clone();
    changed["contract_address"] = json!(format!("0x{}", "22".repeat(20)));
    let path = write_copy("tampered-address.json", &changed);
    let out = run_verify(&path, &["--manifest", manifest_arg.as_str(), "--json"]);
    assert_failure_contains(&out, "does not match the sender+nonce derived address");

    let mut changed = original.clone();
    changed["source_sha256"] = json!(format!("sha256:{}", "00".repeat(32)));
    let path = write_copy("tampered-source-hash.json", &changed);
    let out = run_verify(&path, &["--manifest", manifest_arg.as_str(), "--json"]);
    assert_failure_contains(&out, "source_sha256 mismatch");

    let mut changed = original.clone();
    changed["build_manifest_sha256"] = json!(format!("sha256:{}", "00".repeat(32)));
    let path = write_copy("tampered-manifest-hash.json", &changed);
    let out = run_verify(&path, &["--manifest", manifest_arg.as_str(), "--json"]);
    assert_failure_contains(&out, "build_manifest_sha256 mismatch");

    let mut changed = original.clone();
    changed["finalized"] = json!(false);
    changed["finalized_block_number"] = json!(17);
    changed["finalized_block_hash"] = json!(format!("0x{}", "ab".repeat(32)));
    let path = write_copy("tampered-finality-flags.json", &changed);
    let out = run_verify(&path, &["--manifest", manifest_arg.as_str(), "--json"]);
    assert_failure_contains(
        &out,
        "finalized is false but finalized block fields are present",
    );

    // Without a manifest next to the receipt, auto-discovery fails closed and
    // points at --manifest.
    let moved_dir = root.join("moved");
    std::fs::create_dir_all(&moved_dir).unwrap();
    let moved = moved_dir.join("receipt.json");
    std::fs::write(&moved, original_text(&receipt_path)).unwrap();
    let out = run_verify(&moved, &["--json"]);
    assert_failure_contains(&out, "build manifest not found at");
    assert_failure_contains(&out, "pass --manifest <FILE>");
    let _ = std::fs::remove_dir_all(root);
}

fn original_text(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

#[test]
fn evm_cli_verify_receipt_rpc_rechecks_receipt_and_canonicality() {
    if !toolchain_ready() {
        eprintln!(
            "skipping EVM verify-receipt RPC test: Node/solc/@ethereumjs dependencies unavailable"
        );
        return;
    }
    let root = temp_dir("verify-rpc");
    let bundle = build_simple_fixture(&root);
    let manifest_path = bundle.join("canvas.evm-build.json");
    let manifest_arg = path_string(&manifest_path);
    let manifest_value: Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    let runtime_code = read_trimmed(&bundle.join("contract.runtime.hex"));
    let key_path = root.join("deploy.key");
    write_key_file(&key_path, TEST_PRIVATE_KEY).unwrap();
    let receipt_path = bundle.join("canvas.evm-deployment-receipt.json");
    let finalized_hash = format!("0x{}", "cd".repeat(32));
    let capture_path = root.join("capture-rpc-verify.json");
    let config_path = write_mock_config(
        &root,
        "mock-rpc-verify.json",
        &capture_path,
        &runtime_code,
        json!({
            "headBlockNumber": 17,
            "headBlockIncrement": 2,
            "finalizedBlockNumber": 16,
            "finalizedBlockIncrement": 2,
            "finalizedBlockHash": finalized_hash.clone(),
        }),
    );
    let mock = MockRpc::start(&config_path);
    let mock_url = mock.url.clone();
    let deploy_out = Command::new(cli_exe())
        .current_dir(repo_root())
        .args([
            "evm",
            "deploy",
            "--manifest",
            &manifest_arg,
            "--rpc-url",
            &mock_url,
            "--chain-id",
            "31337",
            "--private-key-file",
            &path_string(&key_path),
            "--receipt-timeout-seconds",
            "10",
            "--confirmations",
            "3",
            "--finalized",
            "--finality-timeout-seconds",
            "10",
            "--json",
        ])
        .output()
        .expect("deploy for RPC verification");
    let deploy_report = parse_json(&deploy_out);
    assert_eq!(deploy_report["receipt"]["confirmations"], 3);
    assert_eq!(deploy_report["receipt"]["finalized"], true);

    let verify_out = run_verify(
        &receipt_path,
        &[
            "--manifest",
            manifest_arg.as_str(),
            "--rpc-url",
            mock_url.as_str(),
            "--chain-id",
            "31337",
            "--json",
        ],
    );
    let report = parse_json(&verify_out);
    assert_eq!(report["schema"], "canvas.evm-receipt-verify.v1");
    assert_eq!(report["verified"], true);
    assert_eq!(report["mode"], "json-rpc");
    assert_eq!(report["receipt"], deploy_report["receipt"]);
    assert_eq!(report["notes"].as_array().map(Vec::len), Some(3));
    assert_eq!(report["checks"].as_array().map(Vec::len), Some(11));
    let rpc = &report["rpc"];
    assert_eq!(rpc["chain_id"], 31337);
    assert_eq!(
        rpc["transaction_hash"],
        deploy_report["receipt"]["transaction_hash"]
    );
    assert_eq!(rpc["transaction_status"], 1);
    assert_eq!(rpc["block_number"], 17);
    assert_eq!(rpc["block_hash"], format!("0x{}", "ab".repeat(32)));
    assert_eq!(rpc["from"], DEPLOYER);
    assert_eq!(rpc["contract_address"], CONTRACT_ADDRESS);
    assert_eq!(rpc["gas_used"], 210000);
    assert_eq!(rpc["effective_gas_price_wei"], "2000000000");
    assert_eq!(rpc["code_block_tag"], "0x11");
    assert_eq!(rpc["code_bytes"], manifest_value["runtime_bytecode_bytes"]);
    assert_eq!(
        rpc["code_sha256"],
        manifest_value["runtime_bytecode_sha256"]
    );
    assert_eq!(rpc["canonical_block_number"], 17);
    assert_eq!(
        rpc["canonical_block_hash"],
        format!("0x{}", "ab".repeat(32))
    );
    assert_eq!(rpc["confirmations"], 5);
    assert_eq!(rpc["required_confirmations"], 3);
    assert_eq!(rpc["finality_verified"], true);
    assert_eq!(rpc["finalized_block_number"], 20);
    assert_eq!(rpc["finalized_block_hash"], finalized_hash);
    assert_eq!(rpc["checks"].as_array().map(Vec::len), Some(7));

    let capture = read_capture(&capture_path);
    assert_eq!(capture["receiptPolls"], 2);
    assert_eq!(capture["headPolls"], 3);
    assert_eq!(capture["finalizedPolls"], 3);
    assert_eq!(capture["receiptBlockLookups"], 2);
    assert_eq!(capture["codeCalls"], 2);
    assert_eq!(capture["codeFor"], CONTRACT_ADDRESS);
    let all_calls = calls(&capture);
    assert_eq!(all_calls.len(), 20);
    assert_eq!(
        &all_calls[13..],
        &[
            "eth_chainId",
            "eth_getTransactionReceipt",
            "eth_blockNumber",
            "eth_getBlockByNumber",
            "eth_getBlockByNumber",
            "eth_getBlockByNumber",
            "eth_getCode",
        ]
    );

    // A receipt that passes offline checks but disagrees with the RPC receipt.
    let original: Value =
        serde_json::from_str(&std::fs::read_to_string(&receipt_path).unwrap()).unwrap();
    let mut changed = original.clone();
    changed["block_hash"] = json!(format!("0x{}", "12".repeat(32)));
    let tampered_hash = root.join("tampered-rpc-blockhash.json");
    std::fs::write(
        &tampered_hash,
        serde_json::to_string_pretty(&changed).unwrap(),
    )
    .unwrap();
    let out = run_verify(
        &tampered_hash,
        &[
            "--manifest",
            manifest_arg.as_str(),
            "--rpc-url",
            mock_url.as_str(),
            "--json",
        ],
    );
    assert_failure_contains(&out, "RPC receipt blockHash");
    assert_failure_contains(&out, "does not match receipt block_hash");

    let mut changed = original.clone();
    changed["gas_used"] = json!(210001);
    let tampered_gas = root.join("tampered-rpc-gas.json");
    std::fs::write(
        &tampered_gas,
        serde_json::to_string_pretty(&changed).unwrap(),
    )
    .unwrap();
    let out = run_verify(
        &tampered_gas,
        &[
            "--manifest",
            manifest_arg.as_str(),
            "--rpc-url",
            mock_url.as_str(),
            "--json",
        ],
    );
    assert_failure_contains(
        &out,
        "RPC receipt gasUsed 210000 does not match receipt gas_used 210001",
    );
    drop(mock);

    // Deploy with a receipt block hash that is not the canonical block at that
    // height. Offline verification accepts the internal structure, but online
    // verification detects the canonicality mismatch.
    let reorg_receipt = root.join("reorg-receipt.json");
    let reorg_receipt_arg = path_string(&reorg_receipt);
    let reorg_capture = root.join("capture-reorg-verify.json");
    let reorg_config = write_mock_config(
        &root,
        "mock-reorg-verify.json",
        &reorg_capture,
        &runtime_code,
        json!({
            "receiptBlockHash": format!("0x{}", "ef".repeat(32)),
            "canonicalBlockHash": format!("0x{}", "ab".repeat(32)),
            "headBlockNumber": 17,
        }),
    );
    let mock2 = MockRpc::start(&reorg_config);
    let mock2_url = mock2.url.clone();
    let deploy_reorg = Command::new(cli_exe())
        .current_dir(repo_root())
        .args([
            "evm",
            "deploy",
            "--manifest",
            &manifest_arg,
            "--rpc-url",
            &mock2_url,
            "--chain-id",
            "31337",
            "--private-key-file",
            &path_string(&key_path),
            "--receipt-timeout-seconds",
            "5",
            "--receipt-out",
            &reorg_receipt_arg,
            "--json",
        ])
        .output()
        .expect("reorg deploy");
    let reorg_deploy_report = parse_json(&deploy_reorg);
    assert_eq!(
        reorg_deploy_report["receipt"]["block_hash"],
        format!("0x{}", "ef".repeat(32))
    );
    assert!(reorg_receipt.is_file());
    let out = run_verify(
        &reorg_receipt,
        &[
            "--manifest",
            manifest_arg.as_str(),
            "--rpc-url",
            mock2_url.as_str(),
            "--json",
        ],
    );
    assert_failure_contains(&out, "is no longer canonical");
    assert_failure_contains(&out, &format!("0x{}", "ab".repeat(32)));
    drop(mock2);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn evm_cli_sign_receipt_hybrid_sidecar_trust_policy_and_tamper_rejection() {
    if !toolchain_ready() {
        eprintln!("skipping EVM sign-receipt test: Node/solc/@ethereumjs dependencies unavailable");
        return;
    }
    let root = temp_dir("sign-receipt");
    let bundle = build_simple_fixture(&root);
    let manifest_path = bundle.join("canvas.evm-build.json");
    let manifest_arg = path_string(&manifest_path);
    let runtime_code = read_trimmed(&bundle.join("contract.runtime.hex"));
    let deploy_key = root.join("deploy.key");
    write_key_file(&deploy_key, TEST_PRIVATE_KEY).unwrap();
    let receipt_path = bundle.join("canvas.evm-deployment-receipt.json");
    let receipt_arg = path_string(&receipt_path);
    let sidecar_path = bundle.join("canvas.evm-deployment-receipt.sig.json");
    let (deploy_output, _) = run_deploy_against_mock(
        &root,
        "sign-receipt-deploy",
        &manifest_path,
        &deploy_key,
        &runtime_code,
        json!({}),
        Some("31337"),
        &[],
    );
    let deploy_report = parse_json(&deploy_output);
    assert!(receipt_path.is_file());
    assert!(!sidecar_path.exists());

    let receipt_text = original_text(&receipt_path);
    let receipt_value: Value = serde_json::from_str(&receipt_text).unwrap();
    let receipt: EvmDeploymentReceipt = serde_json::from_value(receipt_value.clone()).unwrap();
    let expected_receipt_hash = evm_deployment_receipt_sha256(&receipt).unwrap();
    assert_eq!(receipt_value, deploy_report["receipt"]);

    let publisher = canvas_contracts::artifact::generate_signer("release-publisher");
    let ed_key_path = root.join("publisher-ed.key");
    let pq_key_path = root.join("publisher-pq.key");
    write_key_file(&ed_key_path, format!("{}\n", publisher.ed25519_seed_hex)).unwrap();
    write_key_file(&pq_key_path, format!("{}\n", publisher.ml_dsa_65_seed_hex)).unwrap();
    let policy_path = root.join("publisher-policy.json");
    let policy = json!({
        "signers": [{
            "name": &publisher.trusted.name,
            "ed25519": &publisher.trusted.ed25519,
            "ml_dsa_65": &publisher.trusted.ml_dsa_65,
        }]
    });
    std::fs::write(&policy_path, serde_json::to_string_pretty(&policy).unwrap()).unwrap();
    let policy_arg = path_string(&policy_path);

    let other = canvas_contracts::artifact::generate_signer("other-publisher");
    let other_policy_path = root.join("other-policy.json");
    let other_policy = json!({
        "signers": [{
            "name": &other.trusted.name,
            "ed25519": &other.trusted.ed25519,
            "ml_dsa_65": &other.trusted.ml_dsa_65,
        }]
    });
    std::fs::write(
        &other_policy_path,
        serde_json::to_string_pretty(&other_policy).unwrap(),
    )
    .unwrap();
    let other_policy_arg = path_string(&other_policy_path);

    // The policy requires a signature that does not exist yet.
    let unsigned = run_verify(
        &receipt_path,
        &["--trusted-signers", policy_arg.as_str(), "--json"],
    );
    assert_failure_contains(
        &unsigned,
        "EVM deployment receipt is not signed: missing canvas.evm-deployment-receipt.sig.json",
    );
    assert_failure_contains(&unsigned, "sign the receipt with `evm sign-receipt`");
    assert!(!sidecar_path.exists());

    // A classical-only signature never satisfies a trust policy and cannot be
    // silently combined with an ML-DSA-65 key.
    let conflict = run_evm(
        "sign-receipt",
        &[
            "--receipt",
            receipt_arg.as_str(),
            "--key-file",
            &path_string(&ed_key_path),
            "--pq-key-file",
            &path_string(&pq_key_path),
            "--classical-only",
        ],
    );
    assert_failure_contains(&conflict, "cannot be combined with an ML-DSA-65 key");
    assert!(!sidecar_path.exists());

    let classical = run_evm(
        "sign-receipt",
        &[
            "--receipt",
            receipt_arg.as_str(),
            "--key-file",
            &path_string(&ed_key_path),
            "--classical-only",
        ],
    );
    assert!(
        classical.status.success(),
        "classical sign failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&classical.stdout),
        String::from_utf8_lossy(&classical.stderr)
    );
    let classical_stderr = String::from_utf8_lossy(&classical.stderr);
    assert!(
        classical_stderr.contains("Algorithm: ed25519"),
        "{classical_stderr}"
    );
    assert!(
        classical_stderr.contains(
            "Signed deployment receipt sidecar -> canvas.evm-deployment-receipt.sig.json"
        ),
        "{classical_stderr}"
    );
    let sidecar: Value = serde_json::from_str(&original_text(&sidecar_path)).unwrap();
    assert_eq!(sidecar["signatures"].as_array().unwrap().len(), 1);
    assert_eq!(sidecar["signatures"][0]["algorithm"], "ed25519");
    assert!(sidecar["signatures"][0].get("pq_public_key").is_none());
    let classical_untrusted = parse_json(&run_verify(&receipt_path, &["--json"]));
    assert_eq!(
        classical_untrusted["signature"]["status"],
        "valid_untrusted"
    );
    assert_eq!(classical_untrusted["signature"]["signature_count"], 1);
    assert_eq!(classical_untrusted["signature"]["hybrid_count"], 0);
    assert_eq!(
        classical_untrusted["signature"]["trusted_signers"],
        json!([])
    );
    let classical_rejected = run_verify(
        &receipt_path,
        &["--trusted-signers", policy_arg.as_str(), "--json"],
    );
    assert_failure_contains(
        &classical_rejected,
        "EVM deployment receipt has no valid Ed25519 + ML-DSA-65 signature from a trusted signer",
    );

    // Appending a hybrid signature keeps both valid signatures and satisfies trust.
    let hybrid = run_evm(
        "sign-receipt",
        &[
            "--receipt",
            receipt_arg.as_str(),
            "--key-file",
            &path_string(&ed_key_path),
            "--pq-key-file",
            &path_string(&pq_key_path),
        ],
    );
    assert!(
        hybrid.status.success(),
        "hybrid sign failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&hybrid.stdout),
        String::from_utf8_lossy(&hybrid.stderr)
    );
    let hybrid_stderr = String::from_utf8_lossy(&hybrid.stderr);
    assert!(
        hybrid_stderr.contains("Algorithm: ed25519+ml-dsa-65"),
        "{hybrid_stderr}"
    );
    assert!(
        hybrid_stderr.contains("Signing does not verify build or chain state"),
        "{hybrid_stderr}"
    );
    let sidecar_text = original_text(&sidecar_path);
    let sidecar: Value = serde_json::from_str(&sidecar_text).unwrap();
    assert_eq!(sidecar["schema"], "canvas.evm-receipt.sig.v1");
    assert_eq!(sidecar["receipt_sha256"], expected_receipt_hash.as_str());
    assert_eq!(sidecar["chain_id"], 31337);
    assert_eq!(sidecar["contract_name"], receipt.contract_name.as_str());
    assert_eq!(
        sidecar["contract_address"],
        receipt.contract_address.as_str()
    );
    assert_eq!(
        sidecar["transaction_hash"],
        receipt.transaction_hash.as_str()
    );
    assert_eq!(sidecar["block_hash"], receipt.block_hash.as_str());
    assert_eq!(
        sidecar["build_manifest_sha256"],
        receipt.build_manifest_sha256.as_str()
    );
    let signatures = sidecar["signatures"].as_array().unwrap();
    assert_eq!(signatures.len(), 2);
    assert_eq!(signatures[0]["algorithm"], "ed25519");
    assert_eq!(signatures[1]["algorithm"], "ed25519+ml-dsa-65");
    assert_eq!(
        signatures[1]["public_key"],
        publisher.trusted.ed25519.as_str()
    );
    assert_eq!(
        signatures[1]["pq_public_key"],
        publisher.trusted.ml_dsa_65.as_str()
    );
    assert!(!sidecar_text.contains(&publisher.ed25519_seed_hex));
    assert!(!sidecar_text.contains(&publisher.ml_dsa_65_seed_hex));
    assert!(!sidecar_text.contains(TEST_PRIVATE_KEY.trim_start_matches("0x")));
    assert!(!sidecar_text.contains("rawTransaction"));
    assert!(!sidecar_text.contains("http://"));

    let untrusted_output = run_verify(&receipt_path, &["--json"]);
    let untrusted_text = String::from_utf8_lossy(&untrusted_output.stdout).into_owned();
    let untrusted = parse_json(&untrusted_output);
    assert_eq!(untrusted["schema"], "canvas.evm-receipt-verify.v1");
    assert_eq!(untrusted["verified"], true);
    assert_eq!(untrusted["mode"], "offline");
    assert_eq!(untrusted["checks"].as_array().unwrap().len(), 4);
    assert_eq!(untrusted["notes"].as_array().unwrap().len(), 3);
    assert_eq!(untrusted["signature"]["status"], "valid_untrusted");
    assert_eq!(untrusted["signature"]["signature_count"], 2);
    assert_eq!(untrusted["signature"]["hybrid_count"], 1);
    assert_eq!(untrusted["signature"]["trusted_signers"], json!([]));
    assert!(!untrusted_text.contains(&publisher.ed25519_seed_hex));
    assert!(!untrusted_text.contains(&publisher.ml_dsa_65_seed_hex));

    let trusted_output = run_verify(
        &receipt_path,
        &["--trusted-signers", policy_arg.as_str(), "--json"],
    );
    let trusted_text = String::from_utf8_lossy(&trusted_output.stdout).into_owned();
    let trusted = parse_json(&trusted_output);
    assert_eq!(trusted["verified"], true);
    assert_eq!(trusted["mode"], "offline");
    assert_eq!(trusted["checks"].as_array().unwrap().len(), 4);
    assert_eq!(trusted["signature"]["status"], "trusted");
    assert_eq!(trusted["signature"]["signature_count"], 2);
    assert_eq!(trusted["signature"]["hybrid_count"], 1);
    assert_eq!(
        trusted["signature"]["trusted_signers"],
        json!(["release-publisher"])
    );
    assert!(!trusted_text.contains(&publisher.ed25519_seed_hex));
    assert!(!trusted_text.contains(&publisher.ml_dsa_65_seed_hex));
    let trusted_plain = run_verify(&receipt_path, &["--trusted-signers", policy_arg.as_str()]);
    assert!(trusted_plain.status.success());
    let trusted_plain_log = String::from_utf8_lossy(&trusted_plain.stderr);
    assert!(
        trusted_plain_log
            .contains("Receipt signatures: trusted (Ed25519 + ML-DSA-65) from release-publisher"),
        "{trusted_plain_log}"
    );

    // Valid signatures from another signer do not satisfy the policy.
    let wrong_policy = run_verify(
        &receipt_path,
        &["--trusted-signers", other_policy_arg.as_str(), "--json"],
    );
    assert_failure_contains(
        &wrong_policy,
        "EVM deployment receipt has no valid Ed25519 + ML-DSA-65 signature from a trusted signer",
    );

    // A receipt copied away from its sidecar is unsigned under trust.
    let moved_dir = root.join("moved-without-sidecar");
    std::fs::create_dir_all(&moved_dir).unwrap();
    let moved = moved_dir.join("receipt.json");
    std::fs::write(&moved, &receipt_text).unwrap();
    let moved_out = run_verify(
        &moved,
        &[
            "--manifest",
            manifest_arg.as_str(),
            "--trusted-signers",
            policy_arg.as_str(),
            "--json",
        ],
    );
    assert_failure_contains(
        &moved_out,
        "is not signed: missing canvas.evm-deployment-receipt.sig.json",
    );

    // Any present signature must verify even without a trust policy.
    let mut tampered = sidecar.clone();
    let original_signature = tampered["signatures"][1]["signature"]
        .as_str()
        .unwrap()
        .to_string();
    let mut bad_signature = original_signature.clone();
    let last = bad_signature.pop().unwrap();
    bad_signature.push(if last == '0' { '1' } else { '0' });
    tampered["signatures"][1]["signature"] = json!(bad_signature);
    std::fs::write(
        &sidecar_path,
        serde_json::to_string_pretty(&tampered).unwrap(),
    )
    .unwrap();
    let bad_sig_out = run_verify(&receipt_path, &["--json"]);
    assert_failure_contains(&bad_sig_out, "EVM deployment receipt signature 1");
    assert_failure_contains(&bad_sig_out, "Ed25519 verification failed");
    std::fs::write(&sidecar_path, &sidecar_text).unwrap();

    let mut wrong_binding = sidecar.clone();
    wrong_binding["receipt_sha256"] = json!(format!("sha256:{}", "00".repeat(32)));
    std::fs::write(
        &sidecar_path,
        serde_json::to_string_pretty(&wrong_binding).unwrap(),
    )
    .unwrap();
    let wrong_binding_out = run_verify(&receipt_path, &["--json"]);
    assert_failure_contains(
        &wrong_binding_out,
        "belongs to a different deployment receipt",
    );
    std::fs::write(&sidecar_path, &sidecar_text).unwrap();

    // Signing a different receipt in the same directory refuses to mix
    // signatures; verification detects the tampered receipt as well.
    let mut changed_receipt = receipt_value.clone();
    changed_receipt["notes"]
        .as_array_mut()
        .unwrap()
        .push(json!("tampered note"));
    let changed_text = serde_json::to_string_pretty(&changed_receipt).unwrap();
    std::fs::write(&receipt_path, &changed_text).unwrap();
    let mix = run_evm(
        "sign-receipt",
        &[
            "--receipt",
            receipt_arg.as_str(),
            "--key-file",
            &path_string(&ed_key_path),
            "--pq-key-file",
            &path_string(&pq_key_path),
        ],
    );
    assert_failure_contains(
        &mix,
        "belongs to a different deployment receipt; refusing to mix signatures",
    );
    assert_eq!(original_text(&sidecar_path), sidecar_text);
    let tampered_out = run_verify(&receipt_path, &["--json"]);
    assert_failure_contains(&tampered_out, "belongs to a different deployment receipt");
    let tampered_trusted = run_verify(
        &receipt_path,
        &["--trusted-signers", policy_arg.as_str(), "--json"],
    );
    assert_failure_contains(
        &tampered_trusted,
        "belongs to a different deployment receipt",
    );
    std::fs::write(&receipt_path, &receipt_text).unwrap();

    // With the restored receipt the signatures and trust policy pass again.
    let restored = parse_json(&run_verify(
        &receipt_path,
        &["--trusted-signers", policy_arg.as_str(), "--json"],
    ));
    assert_eq!(restored["signature"]["status"], "trusted");
    assert_eq!(
        restored["signature"]["trusted_signers"],
        json!(["release-publisher"])
    );

    let _ = std::fs::remove_dir_all(root);
}
