//! Entry points shared by the coverage-guided `cargo-fuzz` targets in
//! `fuzz/fuzz_targets/`.
//!
//! Keeping the bodies in the library lets normal `cargo test` compile and
//! smoke-test them even when the nightly-only cargo-fuzz tooling is not
//! installed; the fuzz crate is a thin `libfuzzer-sys` wrapper around these
//! functions.

use crate::artifact::hash::canonical_graph_hash;
use crate::ccl::{core_to_text, graph_to_ccl, parse_contract};
use crate::config::Config;
use crate::core::CoreContract;
use crate::proof::parse_dormancy_proof;
use crate::types::VisualGraph;
use crate::validation::{baals_wasm_v1_profile, validate_wasm_against_profile};
use crate::wasm::WasmRuntime;
use serde_json::json;
use std::sync::OnceLock;

/// Graph JSON parsing, canonical graph hashing and graph → CCL lowering.
pub fn fuzz_graph_json(data: &[u8]) {
    if let Ok(graph) = serde_json::from_slice::<VisualGraph>(data) {
        let _ = canonical_graph_hash(&graph);
        let _ = graph_to_ccl(&graph);
    }
}

/// Dormancy proof JSON parsing (`DecodeProof` and compiler folding share it).
pub fn fuzz_proof_json(data: &[u8]) {
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = parse_dormancy_proof(text);
    }
}

fn wasm_runtime() -> Option<&'static WasmRuntime> {
    static RUNTIME: OnceLock<Option<WasmRuntime>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| WasmRuntime::new(&Config::default()).ok())
        .as_ref()
}

/// WASM profile validation; modules accepted by `baals-wasm-v1` are also
/// simulated under a small fuel bound so execution cannot hang or leak.
pub fn fuzz_wasm(data: &[u8]) {
    let profile = baals_wasm_v1_profile();
    if let Ok(report) = validate_wasm_against_profile(data, &profile) {
        if report.status == "pass" {
            if let Some(runtime) = wasm_runtime() {
                let _ = runtime.simulate(data, json!({}), 10_000);
            }
        }
    }
}

/// CCL text parsing, canonical formatting, lowering to CoreIR and CoreIR
/// printing with its self-check.
pub fn fuzz_ccl_source(data: &[u8]) {
    if let Ok(text) = std::str::from_utf8(data) {
        if let Ok(contract) = parse_contract(text) {
            let canonical = contract.canonical_text();
            let _ = parse_contract(&canonical);
            if let Ok(core) = contract.to_core() {
                let _ = core.canonical_bytes();
                let _ = core_to_text(&core);
            }
        }
    }
}

/// CoreIR JSON decoding, canonical CBOR encoding and CoreIR → CCL printing.
pub fn fuzz_core_json(data: &[u8]) {
    if let Ok(core) = serde_json::from_slice::<CoreContract>(data) {
        if core.canonical_bytes().is_ok() {
            let _ = core_to_text(&core);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzz_entry_points_handle_valid_and_garbage_inputs() {
        let fixture = std::fs::read("tests/fixtures/storage_rw.json").unwrap();
        fuzz_graph_json(&fixture);
        fuzz_graph_json(b"not json");
        fuzz_graph_json(&fixture[..fixture.len() / 2]);

        fuzz_proof_json(br#"{"chain_id":"baals","address":"0xabc","dormant_since_block":7}"#);
        fuzz_proof_json(b"{bad");
        fuzz_proof_json(&[0xff, 0xfe]);

        fuzz_wasm(b"not wasm");
        let contract = CoreContract::new("Empty");
        let core_json = contract.to_json().unwrap();
        fuzz_core_json(core_json.as_bytes());
        fuzz_core_json(b"{}");

        let source = "contract X {\n  handler h()\n    by anyone\n    uses now\n  {\n  }\n}\n";
        fuzz_ccl_source(source.as_bytes());
        fuzz_ccl_source(b"contract {");
    }
}
