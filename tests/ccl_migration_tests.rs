//! Graph -> CCL text migration tests and CLI coverage.
//!
//! `graph_to_ccl` composes graph -> CoreIR lowering with CoreIR -> CCL
//! printing. These tests check that:
//! - the printed text is canonical, reparses and lowers back to the migrated
//!   CoreIR, and that the migrated contract equals direct graph lowering apart
//!   from a sanitized contract identifier;
//! - the Lean per-build checker accepts the migrated contract's canonical CBOR;
//! - unsupported fixtures are refused with the lowering reason (never silently
//!   changed);
//! - CLI `ccl migrate` and `ccl format` work end to end.

use canvas_contracts::ccl::{contract_identifier, graph_to_ccl, parse_contract};
use canvas_contracts::config::Config;
use canvas_contracts::core::graph_lowering::lower_graph;
use canvas_contracts::core::lean_checker::run_lean_checker;
use canvas_contracts::core::CoreContract;
use canvas_contracts::types::VisualGraph;
use canvas_contracts::wasm::WasmRuntime;
use std::path::PathBuf;
use std::process::Command;

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn load_fixture(name: &str) -> VisualGraph {
    let path = manifest_dir()
        .join("tests/fixtures")
        .join(format!("{name}.json"));
    let data = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()));
    serde_json::from_str(&data).unwrap_or_else(|error| panic!("failed to parse fixture: {error}"))
}

fn lean_cli() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("CANVAS_LEAN_CORE_CLI") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    let exe_name = if cfg!(windows) {
        "core_cli.exe"
    } else {
        "core_cli"
    };
    let built = manifest_dir().join("lean/.lake/build/bin").join(exe_name);
    if built.is_file() {
        return Some(built);
    }
    let lake = std::env::var("LAKE_BIN").unwrap_or_else(|_| "lake".to_string());
    let status = Command::new(&lake)
        .args(["build", "core_cli"])
        .current_dir(manifest_dir().join("lean"))
        .status()
        .ok()?;
    if status.success() && built.is_file() {
        Some(built)
    } else {
        None
    }
}

fn assert_lean_accepts(name: &str, contract: &CoreContract) {
    let Some(cli) = lean_cli() else {
        if std::env::var("CANVAS_REQUIRE_LEAN").as_deref() == Ok("1") {
            panic!("CANVAS_REQUIRE_LEAN=1 but the Lean core_cli runner is not available");
        }
        eprintln!("skipping Lean checker for migrated graph '{name}'");
        return;
    };
    let bytes = contract.canonical_bytes().unwrap();
    let run = run_lean_checker(&cli, &bytes).unwrap();
    assert!(
        run.report.accepted(),
        "Lean checker refused migrated graph '{name}': {:?}",
        run.report
    );
    assert_eq!(run.exit_code, Some(0));
    eprintln!(
        "graph -> CoreIR -> CCL -> Lean checker accepted '{name}' ({} canonical CBOR bytes)",
        bytes.len()
    );
}

#[test]
fn supported_fixtures_migrate_to_canonical_ccl_with_fidelity() {
    for fixture in [
        "simple_arithmetic",
        "multi_arithmetic",
        "storage_rw",
        "branching_true",
        "branching_false",
        "dormancy_oracle",
    ] {
        let graph = load_fixture(fixture);
        let migrated = graph_to_ccl(&graph).unwrap_or_else(|e| panic!("{fixture}: {e}"));

        // Migrated contract equals direct lowering, except for the contract
        // name sanitized into a CCL identifier.
        let direct = lower_graph(&graph).unwrap();
        let expected_name = contract_identifier(&graph.name);
        let mut expected_contract = direct.contract.clone();
        expected_contract.name = expected_name.clone();
        assert_eq!(migrated.contract, expected_contract, "{fixture}: contract");
        assert_eq!(migrated.handler_name, direct.handler_name);
        assert_eq!(migrated.contract.name, expected_name);
        assert!(
            migrated
                .text
                .starts_with(&format!("contract {expected_name} {{")),
            "{fixture}: header\n{}",
            migrated.text
        );

        // Text is canonical and parses/lowers back to the same CoreIR.
        let tree = parse_contract(&migrated.text).unwrap();
        assert_eq!(tree.canonical_text(), migrated.text, "{fixture}: canonical");
        assert_eq!(tree.text_hash(), migrated.text_hash, "{fixture}: text hash");
        assert!(migrated.text_hash.starts_with("sha256:"));
        let lowered = tree.to_core().unwrap();
        assert_eq!(lowered, migrated.contract, "{fixture}: text lowering");
        assert_eq!(
            lowered.core_ir_hash().unwrap(),
            migrated.contract.core_ir_hash().unwrap(),
            "{fixture}: core hash"
        );

        // Lowering notes are preserved; a renamed contract adds one note.
        for note in &direct.notes {
            assert!(
                migrated.notes.contains(note),
                "{fixture}: missing lowering note {note:?}"
            );
        }
        assert!(migrated.notes.iter().any(|note| note.contains("checking")
            || note.contains("GraphResult")
            || note.contains("folded")
            || note.contains("checked u128")
            || note.contains("by anyone")));
        if graph.name != expected_name {
            assert!(
                migrated
                    .notes
                    .iter()
                    .any(|note| note.contains("not a CCL identifier")
                        && note.contains(&expected_name)),
                "{fixture}: rename note missing: {:?}",
                migrated.notes
            );
        }
        if fixture == "branching_true" || fixture == "branching_false" {
            let expected = if fixture == "branching_true" {
                "true_path"
            } else {
                "false_path"
            };
            assert!(
                migrated.text.contains("storage: Map<text, text>"),
                "{fixture}: text storage map\n{}",
                migrated.text
            );
            assert!(
                migrated
                    .text
                    .contains(&format!("storage.put(\"branch_result\", \"{expected}\")")),
                "{fixture}: put\n{}",
                migrated.text
            );
            assert!(migrated
                .notes
                .iter()
                .any(|note| note.contains("holds text values")));
        }
        if fixture == "dormancy_oracle" {
            assert!(
                migrated
                    .text
                    .contains("let v3 = verify_signature(v1, b\"f984d6ce"),
                "{fixture}: verify_signature\n{}",
                migrated.text
            );
            assert!(
                migrated
                    .text
                    .contains("if v3 {\n      storage.put(\"attestations\", v2)"),
                "{fixture}: branch\n{}",
                migrated.text
            );
            assert!(
                migrated.text.contains("emit GraphResult(v3)"),
                "{fixture}: result event\n{}",
                migrated.text
            );
        }
        assert_lean_accepts(fixture, &migrated.contract);
        eprintln!(
            "migrated {fixture}: {} CCL lines, {} note(s), {}",
            migrated.text.lines().count(),
            migrated.notes.len(),
            migrated.text_hash
        );
    }
}

#[test]
fn unsupported_graphs_are_refused_with_lowering_reasons() {
    let graph = load_fixture("mixed_storage");
    let error = graph_to_ccl(&graph)
        .expect_err("mixed storage graph should be refused")
        .to_string();
    assert!(
        error.contains("cannot migrate graph to CCL"),
        "mixed_storage: {error}"
    );
    assert!(
        error.contains("mixed-type storage is not lowered"),
        "mixed_storage: {error}"
    );
    eprintln!("refused migration mixed_storage: {error}");
}

#[test]
fn contract_identifier_sanitizes_graph_names() {
    assert_eq!(
        contract_identifier("Simple Arithmetic"),
        "Simple_Arithmetic"
    );
    assert_eq!(contract_identifier("storage_rw"), "storage_rw");
    assert_eq!(contract_identifier("My-Graph #2!"), "My_Graph__2_");
    assert_eq!(contract_identifier("2fast"), "_2fast");
    assert_eq!(contract_identifier(""), "Contract");
    assert_eq!(contract_identifier("δ-contract"), "__contract");
    for name in [
        "Simple Arithmetic",
        "My-Graph #2!",
        "2fast",
        "",
        "δ-contract",
        "a b c",
    ] {
        let ident = contract_identifier(name);
        let tree = parse_contract(&format!(
            "contract {ident} {{\n  handler main()\n    by anyone\n    uses now\n  {{\n  }}\n}}\n"
        ))
        .unwrap_or_else(|error| panic!("{name:?} -> {ident}: {error}"));
        assert_eq!(tree.name, ident);
    }
}

fn temp_path(suffix: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "canvas-ccl-migration-{}-{suffix}",
        std::process::id()
    ))
}

#[test]
fn cli_ccl_migrate_and_format_work_end_to_end() {
    let exe = env!("CARGO_BIN_EXE_canvas-contracts");
    let graph_path = "tests/fixtures/simple_arithmetic.json";

    let expected = graph_to_ccl(&load_fixture("simple_arithmetic")).unwrap();

    // Default output: canonical CCL text on stdout, notes on stderr.
    let run = Command::new(exe)
        .args(["ccl", "migrate", "--input", graph_path])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "ccl migrate failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8(run.stdout).unwrap();
    assert_eq!(stdout, expected.text);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(stderr.contains("note:"), "notes on stderr: {stderr}");
    assert!(stderr.contains("not a CCL identifier"), "{stderr}");
    let tree = parse_contract(&stdout).unwrap();
    assert_eq!(tree.to_core().unwrap(), expected.contract);

    // JSON report and --out file.
    let out_path = temp_path("out.ccl");
    let json_run = Command::new(exe)
        .args([
            "ccl",
            "migrate",
            "--input",
            graph_path,
            "--out",
            out_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        json_run.status.success(),
        "ccl migrate --json failed: {}",
        String::from_utf8_lossy(&json_run.stderr)
    );
    let json_stdout = String::from_utf8(json_run.stdout).unwrap();
    let json_start = json_stdout.find('{').expect("JSON report on stdout");
    let report: serde_json::Value = serde_json::from_str(&json_stdout[json_start..]).unwrap();
    assert_eq!(report["contract"], "Simple_Arithmetic");
    assert_eq!(report["handler"], "main");
    assert_eq!(report["text"], expected.text);
    assert_eq!(report["text_hash"], expected.text_hash);
    assert_eq!(
        report["core_ir_hash"],
        expected.contract.core_ir_hash().unwrap()
    );
    assert!(report["notes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|note| note.as_str().unwrap().contains("checked u128")));
    assert_eq!(std::fs::read_to_string(&out_path).unwrap(), expected.text);
    let _ = std::fs::remove_file(&out_path);

    // ccl format normalizes comments/whitespace to canonical text.
    let messy = format!(
        "// leading comment\ncontract {name}\n{{\n  handler main() by anyone uses now {{ }}\n}}\n",
        name = "Messy"
    );
    let messy_path = temp_path("messy.ccl");
    std::fs::write(&messy_path, &messy).unwrap();
    let format_run = Command::new(exe)
        .args(["ccl", "format", "--input", messy_path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        format_run.status.success(),
        "ccl format failed: {}",
        String::from_utf8_lossy(&format_run.stderr)
    );
    let canonical = String::from_utf8(format_run.stdout).unwrap();
    assert_eq!(canonical, parse_contract(&messy).unwrap().canonical_text());
    assert_eq!(
        parse_contract(&canonical).unwrap().canonical_text(),
        canonical
    );
    let _ = std::fs::remove_file(&messy_path);
}

#[test]
fn cli_ccl_check_upgrade_reports_compatibility_and_violations() {
    let exe = env!("CARGO_BIN_EXE_canvas-contracts");
    let old_source = r#"contract Vault {
  states Open | Closed
  initial Open

  storage {
    balances: Map<text, u128>
  }

  handler ping()
    by anyone
    uses
  {
  }
}
"#;
    let new_source = r#"contract Vault {
  states Open | Closed | Frozen
  initial Open

  storage {
    balances: Map<text, u128>
    fees: Map<text, u128>
  }

  handler ping()
    by anyone
    uses
  {
  }
}
"#;
    let old_path = temp_path("upgrade-old.ccl");
    let new_path = temp_path("upgrade-new.ccl");
    std::fs::write(&old_path, old_source).unwrap();
    std::fs::write(&new_path, new_source).unwrap();

    let json_run = Command::new(exe)
        .args([
            "ccl",
            "check-upgrade",
            "--old",
            old_path.to_str().unwrap(),
            "--new",
            new_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        json_run.status.success(),
        "ccl check-upgrade failed: {}",
        String::from_utf8_lossy(&json_run.stderr)
    );
    let json_stdout = String::from_utf8(json_run.stdout).unwrap();
    let json_start = json_stdout.find('{').expect("JSON report on stdout");
    let report: serde_json::Value = serde_json::from_str(&json_stdout[json_start..]).unwrap();
    assert_eq!(report["schema"], "canvas.schema-compat.v1");
    assert_eq!(report["compatible"], true);
    assert_eq!(report["old_contract"], "Vault");
    assert_eq!(report["new_contract"], "Vault");
    assert_eq!(report["storage_fields_before"], 1);
    assert_eq!(report["storage_fields_after"], 2);
    assert_eq!(report["added_fields"], serde_json::json!(["fees"]));
    assert_eq!(report["added_states"], serde_json::json!(["Frozen"]));
    assert_eq!(report["violations"], serde_json::json!([]));
    assert!(report["old_core_ir_hash"]
        .as_str()
        .unwrap()
        .starts_with("sha256:"));
    assert!(report["new_core_ir_hash"]
        .as_str()
        .unwrap()
        .starts_with("sha256:"));

    let text_run = Command::new(exe)
        .args([
            "ccl",
            "check-upgrade",
            "--old",
            old_path.to_str().unwrap(),
            "--new",
            new_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        text_run.status.success(),
        "ccl check-upgrade (text) failed: {}",
        String::from_utf8_lossy(&text_run.stderr)
    );
    let text = String::from_utf8(text_run.stdout).unwrap();
    assert!(
        text.contains("compatible: Vault -> Vault (1 -> 2 storage field(s))"),
        "{text}"
    );
    assert!(text.contains("added storage field: fees"), "{text}");
    assert!(text.contains("added state: Frozen"), "{text}");

    let bad_source = new_source.replace("balances: Map<text, u128>", "balances: Map<text, text>");
    let bad_path = temp_path("upgrade-bad.ccl");
    std::fs::write(&bad_path, bad_source).unwrap();
    let bad_run = Command::new(exe)
        .args([
            "ccl",
            "check-upgrade",
            "--old",
            old_path.to_str().unwrap(),
            "--new",
            bad_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!bad_run.status.success(), "incompatible schema must fail");
    let bad_stdout = String::from_utf8(bad_run.stdout).unwrap();
    let bad_start = bad_stdout.find('{').expect("JSON report on stdout");
    let bad_report: serde_json::Value = serde_json::from_str(&bad_stdout[bad_start..]).unwrap();
    assert_eq!(bad_report["compatible"], false);
    assert!(
        bad_report["violations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|violation| violation.as_str().unwrap().contains(
                "storage field `balances` changed type from Map<text, u128> to Map<text, text>"
            )),
        "{bad_report}"
    );
    let bad_stderr = String::from_utf8_lossy(&bad_run.stderr);
    assert!(
        bad_stderr.contains("storage schema is not upgrade-compatible"),
        "{bad_stderr}"
    );

    let bad_text_run = Command::new(exe)
        .args([
            "ccl",
            "check-upgrade",
            "--old",
            old_path.to_str().unwrap(),
            "--new",
            bad_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!bad_text_run.status.success());
    let bad_text_stderr = String::from_utf8_lossy(&bad_text_run.stderr);
    assert!(
        bad_text_stderr.contains("incompatible: storage field `balances` changed type"),
        "{bad_text_stderr}"
    );

    let _ = std::fs::remove_file(&old_path);
    let _ = std::fs::remove_file(&new_path);
    let _ = std::fs::remove_file(&bad_path);
}

#[test]
fn cli_ccl_analyze_reports_value_flow_bounds_and_limit_comparisons() {
    let exe = env!("CARGO_BIN_EXE_canvas-contracts");
    let source = r#"contract FlowCli {
  asset Native: u128

  handler within(to: Address)
    by anyone
    uses send(native)
    limit 5 <= 10 per call
  {
    send native to to asset Native(5)
  }

  handler exceeds(to: Address)
    by anyone
    uses send(native)
    limit 5 <= 10 per call
  {
    send native to to asset Native(15)
  }

  handler unproven(to: Address, amount: u128)
    by anyone
    uses send(native)
    limit amount <= 100 per call
  {
    send native to to asset Native(amount)
  }
}
"#;
    let path = temp_path("analyze.ccl");
    std::fs::write(&path, source).unwrap();

    let json_run = Command::new(exe)
        .args([
            "ccl",
            "analyze",
            "--input",
            path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        json_run.status.success(),
        "ccl analyze --json failed: {}",
        String::from_utf8_lossy(&json_run.stderr)
    );
    let json_stdout = String::from_utf8(json_run.stdout).unwrap();
    let json_start = json_stdout.find('{').expect("JSON report on stdout");
    let report: serde_json::Value = serde_json::from_str(&json_stdout[json_start..]).unwrap();
    assert_eq!(report["schema"], "canvas.ccl-value-flow.v1");
    assert_eq!(report["contract"], "FlowCli");
    assert_eq!(report["handlers"][0]["handler"], "within");
    assert_eq!(report["handlers"][0]["sends"][0]["max"], "5");
    assert_eq!(report["handlers"][0]["totals"][0]["asset"], "Native");
    assert_eq!(report["handlers"][0]["limits"][0]["bound"], "10");
    assert_eq!(report["handlers"][0]["limits"][0]["status"], "within_limit");
    assert_eq!(
        report["handlers"][1]["limits"][0]["status"],
        "exceeds_limit"
    );
    assert_eq!(report["handlers"][2]["limits"][0]["status"], "unproven");
    assert_eq!(
        report["handlers"][2]["sends"][0]["max"],
        u128::MAX.to_string()
    );

    let text_run = Command::new(exe)
        .args(["ccl", "analyze", "--input", path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        text_run.status.success(),
        "ccl analyze failed: {}",
        String::from_utf8_lossy(&text_run.stderr)
    );
    let text = String::from_utf8(text_run.stdout).unwrap();
    assert!(
        text.contains("contract FlowCli (3 handlers, sha256:")
            || text.contains("contract FlowCli (3 handlers, "),
        "{text}"
    );
    assert!(text.contains("handler within:"), "{text}");
    assert!(
        text.contains("send native asset Native amount 5..=5"),
        "{text}"
    );
    assert!(
        text.contains("limit per call bound 10: within_limit"),
        "{text}"
    );
    assert!(
        text.contains("limit per call bound 10: exceeds_limit"),
        "{text}"
    );
    assert!(
        text.contains("limit per call bound 100: unproven"),
        "{text}"
    );

    let bad_source = temp_path("analyze-bad.ccl");
    std::fs::write(&bad_source, "contract Broken { handler h( }\n").unwrap();
    let bad_run = Command::new(exe)
        .args(["ccl", "analyze", "--input", bad_source.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!bad_run.status.success());
    let bad_stderr = String::from_utf8_lossy(&bad_run.stderr);
    assert!(bad_stderr.contains("CCL parse failed"), "{bad_stderr}");

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&bad_source);
}

#[test]
fn cli_simulate_calls_named_handlers_with_typed_args_storage_and_json() {
    let exe = env!("CARGO_BIN_EXE_canvas-contracts");
    let source = r#"contract Counter {
  states Open | Closed

  storage {
    counts: Map<text, u128>
  }

  handler bump(amount: u128, label: text) in Open -> Closed
    by anyone
    uses read(counts), write(counts)
  {
    let current = counts.get(label)
    let total = current + amount
    counts.put(label, total)
  }

  handler peek(label: text) in Closed
    by anyone
    uses read(counts), emit(GraphResult)
  {
    let current = counts.get(label)
    emit GraphResult(current)
  }
}
"#;
    let ccl_path = temp_path("simulate.ccl");
    let wasm_path = temp_path("simulate.wasm");
    let storage_path = temp_path("simulate-storage.json");
    std::fs::write(&ccl_path, source).unwrap();
    let compile = Command::new(exe)
        .args([
            "ccl",
            "compile",
            "--input",
            ccl_path.to_str().unwrap(),
            "--out",
            wasm_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        compile.status.success(),
        "ccl compile failed: {}",
        String::from_utf8_lossy(&compile.stderr)
    );

    let bump = Command::new(exe)
        .args([
            "simulate",
            "--contract",
            wasm_path.to_str().unwrap(),
            "--method",
            "bump",
            "--arg",
            "{\"type\":\"uint\",\"value\":\"5\"}",
            "--arg",
            "\"alice\"",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        bump.status.success(),
        "simulate bump failed: {}",
        String::from_utf8_lossy(&bump.stderr)
    );
    let bump_report: serde_json::Value =
        serde_json::from_slice(&bump.stdout).expect("simulate --json reports JSON");
    assert_eq!(bump_report["method"], "bump");
    assert!(bump_report["gas_used"].as_u64().unwrap() > 0);
    let bump_storage = bump_report["storage"].as_object().unwrap();
    assert_eq!(
        bump_storage.get("636f756e747300616c696365").unwrap(),
        "05000000000000000000000000000000"
    );
    assert_eq!(
        bump_storage
            .get("0063616e7661732e747970657374617465")
            .unwrap(),
        "436c6f736564"
    );

    std::fs::write(
        &storage_path,
        serde_json::to_string(&bump_report["storage"]).unwrap(),
    )
    .unwrap();
    let peek = Command::new(exe)
        .args([
            "simulate",
            "--contract",
            wasm_path.to_str().unwrap(),
            "--method",
            "peek",
            "--arg",
            "\"alice\"",
            "--storage",
            storage_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        peek.status.success(),
        "simulate peek failed: {}",
        String::from_utf8_lossy(&peek.stderr)
    );
    let peek_report: serde_json::Value =
        serde_json::from_slice(&peek.stdout).expect("simulate --json reports JSON");
    assert_eq!(peek_report["method"], "peek");
    assert_eq!(peek_report["output"]["result"].as_i64(), Some(5));
    assert_eq!(
        peek_report["storage"]
            .as_object()
            .unwrap()
            .get("636f756e747300616c696365"),
        Some(&serde_json::Value::String(
            "05000000000000000000000000000000".to_string()
        ))
    );

    // Wrong parameter width traps in the handler decoder and exits non-zero.
    let bad = Command::new(exe)
        .args([
            "simulate",
            "--contract",
            wasm_path.to_str().unwrap(),
            "--method",
            "bump",
            "--arg",
            "\"not-a-uint\"",
            "--arg",
            "\"alice\"",
        ])
        .output()
        .unwrap();
    assert!(!bad.status.success());
    assert!(!bad.stderr.is_empty());

    // Graph simulation rejects contract-only options instead of ignoring them.
    let graph_bad = Command::new(exe)
        .args([
            "simulate",
            "--graph",
            "tests/fixtures/simple_arithmetic.json",
            "--method",
            "other",
        ])
        .output()
        .unwrap();
    assert!(!graph_bad.status.success());
    let graph_stderr = String::from_utf8_lossy(&graph_bad.stderr);
    assert!(graph_stderr.contains("--method"), "{graph_stderr}");

    let _ = std::fs::remove_file(&ccl_path);
    let _ = std::fs::remove_file(&wasm_path);
    let _ = std::fs::remove_file(&storage_path);
}

#[test]
fn cli_ccl_compile_emits_runnable_wasm_for_handlers_params_and_typestate() {
    let exe = env!("CARGO_BIN_EXE_canvas-contracts");
    let source = r#"contract Counter {
  states Open | Closed

  storage {
    counts: Map<text, u128>
  }

  handler bump(amount: u128, label: text) in Open -> Closed
    by anyone
    uses read(counts), write(counts)
  {
    let current = counts.get(label)
    let total = current + amount
    counts.put(label, total)
  }

  handler peek(label: text) in Closed
    by anyone
    uses read(counts), emit(GraphResult)
  {
    let current = counts.get(label)
    emit GraphResult(current)
  }
}
"#;
    let ccl_path = temp_path("compile.ccl");
    let wasm_path = temp_path("compile.wasm");
    std::fs::write(&ccl_path, source).unwrap();

    let run = Command::new(exe)
        .args([
            "ccl",
            "compile",
            "--input",
            ccl_path.to_str().unwrap(),
            "--out",
            wasm_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "ccl compile failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8(run.stdout).unwrap();
    let json_start = stdout.find('{').expect("JSON report on stdout");
    let report: serde_json::Value = serde_json::from_str(&stdout[json_start..]).unwrap();
    assert_eq!(report["contract"], "Counter");
    assert_eq!(report["handlers"], serde_json::json!(["bump", "peek"]));
    assert_eq!(
        report["exports"],
        serde_json::json!(["bump", "main", "memory", "peek"])
    );
    assert_eq!(report["lean_checked"], false);
    let wasm = std::fs::read(&wasm_path).unwrap();
    assert_eq!(report["wasm_size_bytes"], wasm.len());

    let runtime = WasmRuntime::new(&Config::default()).unwrap();
    let bump = runtime
        .call(
            &wasm,
            "bump",
            &[5u128.to_le_bytes().to_vec(), b"alice".to_vec()],
            1_000_000,
        )
        .unwrap();
    let stored = bump
        .env_storage
        .get(b"counts\0alice".as_slice())
        .expect("amount stored under parameterised key");
    assert_eq!(stored.len(), 16);
    assert_eq!(
        u128::from_le_bytes(stored.as_slice().try_into().unwrap()),
        5
    );
    assert_eq!(
        bump.env_storage
            .get(b"\0canvas.typestate".as_slice())
            .map(Vec::as_slice),
        Some(b"Closed".as_slice())
    );
    let peek = runtime
        .call_with_storage(
            &wasm,
            "peek",
            &[b"alice".to_vec()],
            serde_json::json!({}),
            1_000_000,
            &bump.env_storage,
        )
        .unwrap();
    assert_eq!(peek.output["result"].as_i64(), Some(5));
    // Unknown methods fall back to the fail-closed main export and trap.
    assert!(runtime.call(&wasm, "missing", &[], 1_000_000).is_err());

    if lean_cli().is_some() {
        let checked_path = temp_path("compile-checked.wasm");
        let run = Command::new(exe)
            .args([
                "ccl",
                "compile",
                "--input",
                ccl_path.to_str().unwrap(),
                "--out",
                checked_path.to_str().unwrap(),
                "--check",
                "--json",
            ])
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "ccl compile --check failed: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        let stdout = String::from_utf8(run.stdout).unwrap();
        let json_start = stdout.find('{').expect("JSON report on stdout");
        let report: serde_json::Value = serde_json::from_str(&stdout[json_start..]).unwrap();
        assert_eq!(report["lean_checked"], true);
        assert_eq!(std::fs::read(&checked_path).unwrap(), wasm);
        let _ = std::fs::remove_file(&checked_path);
    }

    // CCL that lowers but hits an unsupported WASM back-end feature fails
    // with the back-end reason instead of emitting partial WASM.
    let refused_source = r#"contract Refused {
  role Owner

  handler main()
    by role Owner
    uses
  {
  }
}
"#;
    let refused_path = temp_path("compile-refused.ccl");
    let refused_wasm = temp_path("compile-refused.wasm");
    std::fs::write(&refused_path, refused_source).unwrap();
    let refused_run = Command::new(exe)
        .args([
            "ccl",
            "compile",
            "--input",
            refused_path.to_str().unwrap(),
            "--out",
            refused_wasm.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!refused_run.status.success());
    let stderr = String::from_utf8_lossy(&refused_run.stderr);
    assert!(
        stderr.contains("CoreIR WASM back end failed")
            && stderr.contains("only supports handler guards"),
        "unexpected stderr: {stderr}"
    );
    assert!(!refused_wasm.exists());

    let _ = std::fs::remove_file(&ccl_path);
    let _ = std::fs::remove_file(&wasm_path);
    let _ = std::fs::remove_file(&refused_path);
}

#[test]
fn cli_ccl_migrate_reports_unsupported_graphs_and_invalid_text() {
    let exe = env!("CARGO_BIN_EXE_canvas-contracts");

    let refused = Command::new(exe)
        .args([
            "ccl",
            "migrate",
            "--input",
            "tests/fixtures/mixed_storage.json",
        ])
        .output()
        .unwrap();
    assert!(!refused.status.success(), "unsupported graph must fail");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("mixed-type storage is not lowered"),
        "{stderr}"
    );

    // DormancyOracle now migrates end to end through VerifySignature.
    let migrated = Command::new(exe)
        .args([
            "ccl",
            "migrate",
            "--input",
            "tests/fixtures/dormancy_oracle.json",
        ])
        .output()
        .unwrap();
    assert!(
        migrated.status.success(),
        "dormancy migration failed: {}",
        String::from_utf8_lossy(&migrated.stderr)
    );
    let stdout = String::from_utf8_lossy(&migrated.stdout);
    assert!(stdout.contains("verify_signature("), "{stdout}");

    let bad_source = temp_path("bad.ccl");
    std::fs::write(&bad_source, "contract Broken { handler h( }\n").unwrap();
    let invalid = Command::new(exe)
        .args(["ccl", "format", "--input", bad_source.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!invalid.status.success(), "invalid CCL must fail");
    let stderr = String::from_utf8_lossy(&invalid.stderr);
    assert!(stderr.contains("CCL parse failed"), "{stderr}");
    let _ = std::fs::remove_file(&bad_source);
}
