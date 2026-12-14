//! Hardening property tests: graph JSON and proof JSON parsers, plus WASM
//! validation/execution on arbitrary and mutated bytes.
//!
//! These tests never assert that malformed input is accepted; they assert that
//! parsing/validation/execution of adversarial input returns a `Result`
//! without panicking, that valid graph/proof values round-trip, and that a
//! module which passes the `baals-wasm-v1` profile can be simulated under a
//! fuel bound without panicking or hanging.

use canvas_contracts::artifact::hash::canonical_graph_hash;
use canvas_contracts::compiler::Compiler;
use canvas_contracts::config::Config;
use canvas_contracts::proof::{parse_dormancy_proof, DormancyProof, ProofJsonError};
use canvas_contracts::types::{Connection, Position, Size, VisualGraph, VisualNode};
use canvas_contracts::validation::{baals_wasm_v1_profile, validate_wasm_against_profile};
use canvas_contracts::wasm::WasmRuntime;
use proptest::collection::vec;
use proptest::prelude::*;
use serde_json::{json, Value};
use uuid::Uuid;

fn arbitrary_json() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|number| Value::Number(number.into())),
        any::<f64>()
            .prop_filter("finite", |number| number.is_finite())
            .prop_map(|number| Value::Number(serde_json::Number::from_f64(number).unwrap())),
        ".*".prop_map(Value::String),
    ];
    leaf.prop_recursive(3, 24, 4, |inner| {
        prop_oneof![
            vec(inner.clone(), 0..4).prop_map(Value::Array),
            vec(("[a-zA-Z0-9_]{0,8}", inner), 0..4).prop_map(|pairs| {
                let mut object = serde_json::Map::new();
                for (key, value) in pairs {
                    object.insert(key, value);
                }
                Value::Object(object)
            }),
        ]
    })
}

fn node_type_strategy() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("Start".to_string()),
        Just("End".to_string()),
        Just("Add".to_string()),
        Just("Subtract".to_string()),
        Just("WriteStorage".to_string()),
        Just("ReadStorage".to_string()),
        Just("If".to_string()),
        Just("VerifySignature".to_string()),
        "[A-Za-z][A-Za-z0-9_]{0,12}".prop_map(|name| name),
    ]
}

fn visual_graph_strategy() -> impl Strategy<Value = VisualGraph> {
    (
        any::<u128>(),
        ".{0,32}",
        vec(
            (
                any::<u128>(),
                node_type_strategy(),
                any::<i32>(),
                any::<i32>(),
                vec(("[a-z_]{1,10}", any::<i64>()), 0..3),
            ),
            0..6,
        ),
    )
        .prop_map(|(graph_id, name, node_specs)| {
            let mut graph = VisualGraph::new(name);
            graph.id = Uuid::from_u128(graph_id);
            let mut node_ids = Vec::new();
            for (node_id, node_type, x, y, properties) in node_specs {
                let id = Uuid::from_u128(node_id);
                let mut node = VisualNode::new(id, node_type, Position::new(x as f64, y as f64));
                node.size = Size::new(120.0, 80.0);
                for (key, value) in properties {
                    node.properties.insert(key, json!(value));
                }
                graph.add_node(node);
                node_ids.push(id);
            }
            for (index, window) in node_ids.windows(2).enumerate() {
                if index.is_multiple_of(2) {
                    graph.add_connection(Connection::new(
                        Uuid::from_u128(graph_id.wrapping_add(index as u128).wrapping_add(1)),
                        window[0],
                        "flow_out",
                        window[1],
                        "flow_in",
                    ));
                }
            }
            graph
        })
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 96,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn graph_json_roundtrip_preserves_graph_and_canonical_hash(graph in visual_graph_strategy()) {
        let text = serde_json::to_string(&graph).unwrap();
        let parsed: VisualGraph = serde_json::from_str(&text).unwrap();
        prop_assert_eq!(
            serde_json::to_value(&parsed).unwrap(),
            serde_json::to_value(&graph).unwrap()
        );
        prop_assert_eq!(
            canonical_graph_hash(&parsed).unwrap(),
            canonical_graph_hash(&graph).unwrap()
        );
    }

    #[test]
    fn arbitrary_json_value_is_safely_rejected_or_parsed_as_graph(value in arbitrary_json()) {
        let text = value.to_string();
        if let Ok(graph) = serde_json::from_str::<VisualGraph>(&text) {
            let hash = canonical_graph_hash(&graph).unwrap();
            prop_assert!(hash.starts_with("sha256:"));
            prop_assert_eq!(hash.len(), "sha256:".len() + 64);
        }
    }

    #[test]
    fn arbitrary_text_never_panics_graph_parser(text in ".*") {
        let _ = serde_json::from_str::<VisualGraph>(&text);
    }

    #[test]
    fn proof_parser_never_panics_on_arbitrary_json(value in arbitrary_json()) {
        let text = value.to_string();
        if let Ok(proof) = parse_dormancy_proof(&text) {
            // A parsed proof always reserializes and reparses identically.
            let reserialized = json!({
                "chain_id": proof.chain_id,
                "address": proof.address,
                "dormant_since_block": proof.dormant_since_block,
            })
            .to_string();
            prop_assert_eq!(parse_dormancy_proof(&reserialized).unwrap(), proof);
        }
    }

    #[test]
    fn proof_parser_never_panics_on_arbitrary_text(text in ".*") {
        let _ = parse_dormancy_proof(&text);
    }

    #[test]
    fn proof_parser_roundtrips_generated_payloads(
        chain_id in ".{0,40}",
        address in ".{0,40}",
        dormant_since_block in any::<u64>(),
        extra in any::<bool>(),
    ) {
        let payload = json!({
            "version": "chrononode:dormancy:v1",
            "chain_id": chain_id,
            "address": address,
            "dormant_since_block": dormant_since_block,
            "extra": extra,
        })
        .to_string();
        prop_assert_eq!(
            parse_dormancy_proof(&payload).unwrap(),
            DormancyProof {
                chain_id,
                address,
                dormant_since_block,
            }
        );
    }

    #[test]
    fn arbitrary_bytes_never_panic_wasm_validation(bytes in vec(any::<u8>(), 0..160)) {
        let profile = baals_wasm_v1_profile();
        if let Ok(report) = validate_wasm_against_profile(&bytes, &profile) {
            prop_assert!(report.status == "pass" || report.status == "fail");
            if report.status == "pass" {
                prop_assert!(report.errors.is_empty());
            }
        }
    }
}

#[test]
fn proof_parser_rejects_malformed_shapes_gracefully() {
    let cases: Vec<(&str, &str)> = vec![
        ("not json", r#"{not-json"#),
        ("empty", ""),
        ("array root", r#"["chain_id"]"#),
        ("null root", "null"),
        (
            "missing chain_id",
            r#"{"address":"0xabc","dormant_since_block":1}"#,
        ),
        (
            "chain_id number",
            r#"{"chain_id":7,"address":"0xabc","dormant_since_block":1}"#,
        ),
        (
            "missing address",
            r#"{"chain_id":"baals","dormant_since_block":1}"#,
        ),
        (
            "address array",
            r#"{"chain_id":"baals","address":[],"dormant_since_block":1}"#,
        ),
        ("missing block", r#"{"chain_id":"baals","address":"0xabc"}"#),
        (
            "negative block",
            r#"{"chain_id":"baals","address":"0xabc","dormant_since_block":-1}"#,
        ),
        (
            "float block",
            r#"{"chain_id":"baals","address":"0xabc","dormant_since_block":1.5}"#,
        ),
        (
            "string block",
            r#"{"chain_id":"baals","address":"0xabc","dormant_since_block":"1"}"#,
        ),
        (
            "block overflow",
            r#"{"chain_id":"baals","address":"0xabc","dormant_since_block":18446744073709551616}"#,
        ),
        (
            "trailing garbage",
            r#"{"chain_id":"baals","address":"0xabc","dormant_since_block":1} extra"#,
        ),
    ];
    for (name, payload) in cases {
        let error = match parse_dormancy_proof(payload) {
            Ok(proof) => panic!("{name} should be rejected, got {proof:?}"),
            Err(error) => error,
        };
        assert!(!error.to_string().is_empty(), "{name}");
    }

    // Boundary value u64::MAX is accepted; extra fields are ignored.
    let proof = parse_dormancy_proof(
        r#"{"chain_id":"baals","address":"0xabc","dormant_since_block":18446744073709551615,"extra":[1,2]}"#,
    )
    .unwrap();
    assert_eq!(proof.dormant_since_block, u64::MAX);
    assert!(matches!(
        parse_dormancy_proof("[]").unwrap_err(),
        ProofJsonError::NotAnObject
    ));
    assert!(matches!(
        parse_dormancy_proof("{not-json").unwrap_err(),
        ProofJsonError::InvalidJson(_)
    ));
}

#[test]
fn fixture_graph_prefixes_and_mutations_never_panic() {
    for fixture in ["simple_arithmetic", "storage_rw", "dormancy_oracle"] {
        let bytes =
            std::fs::read(format!("tests/fixtures/{fixture}.json")).expect("fixture readable");
        // Every prefix of a valid fixture must fail or parse without panicking.
        for cut in 0..bytes.len() {
            if let Ok(graph) = serde_json::from_slice::<VisualGraph>(&bytes[..cut]) {
                assert!(canonical_graph_hash(&graph).unwrap().starts_with("sha256:"));
            }
        }
        // Deterministic byte-level mutation fuzz.
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15 ^ bytes.len() as u64;
        let mut next = move || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            state >> 16
        };
        for _ in 0..250 {
            let mut mutated = bytes.clone();
            match next() % 4 {
                0 => {
                    let index = (next() as usize) % mutated.len();
                    mutated[index] ^= 1 << (next() % 8);
                }
                1 => {
                    let keep = (next() as usize) % (mutated.len() + 1);
                    mutated.truncate(keep);
                }
                2 => {
                    let index = (next() as usize) % mutated.len();
                    mutated[index] = (next() & 0xff) as u8;
                }
                _ => mutated.extend_from_slice(&[(next() & 0xff) as u8; 5]),
            }
            if let Ok(graph) = serde_json::from_slice::<VisualGraph>(&mutated) {
                let hash = canonical_graph_hash(&graph).unwrap();
                assert!(hash.starts_with("sha256:"));
            }
        }
    }
}

#[test]
fn mutated_valid_wasm_modules_never_panic_and_pass_implies_fuel_bounded_execution() {
    let graph: VisualGraph =
        serde_json::from_str(&std::fs::read_to_string("tests/fixtures/storage_rw.json").unwrap())
            .unwrap();
    let config = Config::default();
    let wasm = Compiler::new(&config)
        .unwrap()
        .compile(&graph)
        .unwrap()
        .wasm_bytes;
    let profile = baals_wasm_v1_profile();
    let baseline = validate_wasm_against_profile(&wasm, &profile).unwrap();
    assert_eq!(baseline.status, "pass", "{:?}", baseline.errors);

    let runtime = WasmRuntime::new(&config).unwrap();
    let mut state: u64 = 0x1234_5678_9abc_def0;
    let mut next = move || {
        state = state
            .wrapping_mul(2_862_933_555_777_941_757)
            .wrapping_add(3_037_000_493);
        state >> 16
    };
    let mut passed = 0usize;
    let mut refused = 0usize;
    let mut errored = 0usize;
    for _ in 0..160 {
        let mut mutated = wasm.clone();
        match next() % 5 {
            0 => {
                let index = (next() as usize) % mutated.len();
                mutated[index] ^= 1 << (next() % 8);
            }
            1 => {
                let index = (next() as usize) % mutated.len();
                mutated[index] = (next() & 0xff) as u8;
            }
            2 => {
                let keep = 1 + (next() as usize) % (mutated.len() - 1);
                mutated.truncate(keep);
            }
            3 => {
                let index = (next() as usize) % mutated.len();
                mutated.insert(index, (next() & 0xff) as u8);
            }
            _ => {
                let drop_index = (next() as usize) % mutated.len();
                mutated.remove(drop_index);
            }
        }
        match validate_wasm_against_profile(&mutated, &profile) {
            Ok(report) if report.status == "pass" => {
                passed += 1;
                // Any mutant accepted by the profile must run under bounded
                // fuel and must not panic (Ok or Err are both acceptable).
                let _ = runtime.simulate(&mutated, json!({}), 100_000);
            }
            Ok(_) => refused += 1,
            Err(_) => errored += 1,
        }
    }
    assert_eq!(passed + refused + errored, 160);
    eprintln!(
        "wasm mutation fuzz: {passed} accepted (simulated under fuel), {refused} failed profile, {errored} failed parsing"
    );
}
