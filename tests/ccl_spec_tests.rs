use std::process::Command;

fn run_prove(source: &str, json: bool) -> std::process::Output {
    let exe = env!("CARGO_BIN_EXE_canvas-contracts");
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    let contract_path = temp.path().join("contract.ccl");
    std::fs::write(&contract_path, source).unwrap();
    let mut command = Command::new(exe);
    command.current_dir(temp.path()).args([
        "--config",
        config_path.to_str().unwrap(),
        "ccl",
        "prove",
        "--input",
        contract_path.to_str().unwrap(),
    ]);
    if json {
        command.arg("--json");
    }
    command.output().unwrap()
}

#[test]
fn ccl_prove_json_checks_linear_specs() {
    let source = r#"
contract SpecProve {
  storage {
    balances: Map<text, u128>
  }
  handler add(amount: u128)
    by anyone
    uses write(balances)
    requires amount <= 10
    ensures balances.get("total") <= old(balances.get("total")) + 10
    ensures amount <= 10
  {
    balances.put("total", amount)
  }
}
"#;
    let output = run_prove(source, true);
    assert!(
        output.status.success(),
        "ccl prove failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["schema"], "canvas.ccl-spec.v1");
    assert_eq!(report["contract"], "SpecProve");
    assert!(report["text_hash"]
        .as_str()
        .is_some_and(|hash| hash.starts_with("sha256:")));
    assert!(report["core_ir_hash"]
        .as_str()
        .is_some_and(|hash| hash.starts_with("sha256:")));
    let checks = report["checks"].as_array().unwrap();
    assert_eq!(checks.len(), 3);
    assert_eq!(checks[0]["kind"], "requires");
    assert_eq!(checks[0]["status"], "unproven");
    assert_eq!(checks[1]["kind"], "ensures");
    assert_eq!(checks[1]["status"], "proven");
    assert_eq!(checks[2]["kind"], "ensures");
    assert_eq!(checks[2]["status"], "proven");
}

#[test]
fn ccl_prove_refuted_spec_fails_nonzero() {
    let source = r#"
contract Refuted {
  handler h()
    by anyone
    uses
    ensures 1 == 2
  {
  }
}
"#;
    let output = run_prove(source, true);
    assert!(!output.status.success(), "refuted spec must fail");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let checks = report["checks"].as_array().unwrap();
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0]["kind"], "ensures");
    assert_eq!(checks[0]["status"], "refuted");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("refuted"), "{stderr}");
}

#[test]
fn ccl_prove_bmc_attaches_concrete_counterexample() {
    let source = r#"
contract Witness {
  handler h(amount: u128)
    by anyone
    uses
    ensures amount <= 10
  {
  }
}
"#;
    let output = run_prove(source, true);
    assert!(
        !output.status.success(),
        "counterexample must refute the clause"
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let check = &report["checks"][0];
    assert_eq!(check["kind"], "ensures");
    assert_eq!(check["status"], "refuted");
    assert_eq!(check["counterexample"]["handler"], "h");
    assert_eq!(check["counterexample"]["abort_reason"], "ensures failed");
    assert_eq!(check["counterexample"]["args"][0]["kind"], "uint");
    assert_eq!(check["counterexample"]["args"][0]["value"], "11");
}

#[test]
fn ccl_prove_nonlinear_unfalsified_clause_is_unproven_not_failure() {
    let source = r#"
contract Nonlinear {
    handler h(amount: u128)
    by anyone
    uses
    ensures amount * amount >= amount
  {
  }
}
"#;
    let output = run_prove(source, true);
    assert!(
        output.status.success(),
        "unproven must not fail: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let check = &report["checks"][0];
    assert_eq!(check["kind"], "ensures");
    assert_eq!(check["status"], "unproven");
    assert!(check.get("counterexample").is_none());
}

#[test]
fn ccl_prove_nonnegative_unsigned_product_succeeds() {
    let source = r#"
contract ProductSpec {
  handler h(amount: u128, other: u128)
    by anyone
    uses
    ensures amount * amount >= 0
    ensures other * amount >= 0
  {
  }
}
"#;
    let output = run_prove(source, true);
    assert!(
        output.status.success(),
        "nonnegative product proof failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    for check in report["checks"].as_array().unwrap() {
        assert_eq!(check["kind"], "ensures");
        assert_eq!(check["status"], "proven", "{check}");
    }
}

#[test]
fn ccl_prove_rejects_invalid_contract() {
    let output = run_prove("contract Bad { handler h() by anyone { } }", true);
    assert!(!output.status.success(), "invalid CCL must fail");
    let stderr = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
    assert!(stderr.contains("ccl"), "{stderr}");
}
