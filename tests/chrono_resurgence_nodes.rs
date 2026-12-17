//! Behaviour tests for ChronoNode and Resurgence graph nodes.

use canvas_contracts::adapter::MockChronoNodeClient;
use canvas_contracts::compiler::GraphExecutor;
use canvas_contracts::nodes::{NodeContext, NodeFactory, NodeRegistry};
use canvas_contracts::types::{
    Connection, ExecutionContext, Port, Position, ValueType, VisualGraph, VisualNode,
};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

fn context() -> NodeContext {
    NodeContext::new(ExecutionContext::new(100_000))
}

fn run(node_type: &str, inputs: Vec<(&str, serde_json::Value)>) -> NodeContext {
    let node = NodeFactory::create_node(node_type, &HashMap::new()).unwrap();
    let mut ctx = context();
    if node_type == "FetchChronoBlock" || node_type == "FetchCheckpoint" {
        ctx.chrononode_client = Some(Arc::new(MockChronoNodeClient));
    }
    for (key, value) in inputs {
        ctx.inputs.insert(key.to_string(), value);
    }
    let result = node.execute(&mut ctx).expect("node should succeed");
    for (key, value) in result.outputs {
        ctx.outputs.insert(key, value);
    }
    ctx
}

const LIVE_BLOCK_PROOF: &str = r#"{
  "proof": {
    "block_hash": "000024a132b37b93939504f73f8b3d6477f256c072254bc9379dde44321f3cfa",
    "chain_id": "luckylode",
    "checkpoint": {
      "anchored_chain_id": null,
      "anchored_tx_hash": null,
      "checkpoint_id": "luckylode-0-0",
      "end_height": 0,
      "root": "59056eb05e343c082ab7a673d6839ca8fea3e8fb68797c8302714d20e55943f6",
      "signature": null,
      "signer_pubkey": null,
      "start_height": 0
    },
    "height": 0,
    "proof": [],
    "storage_backend": "local_fs",
    "storage_pointer": "local_fs:8389db25695c114f32d2966bfa9a19cd0ffa2a7f85782eeb1f8903033f3be794",
    "version": "chrononode-proof-v1"
  }
}"#;

fn leaf_hash(chain: &str, height: u64, hash: &[u8], pointer: &str) -> [u8; 32] {
    const TAG: &[u8] = b"chrononode:v1:block";
    let mut h = Sha256::new();
    h.update((TAG.len() as u16).to_be_bytes());
    h.update(TAG);
    h.update((chain.len() as u16).to_be_bytes());
    h.update(chain.as_bytes());
    h.update(height.to_be_bytes());
    h.update(hash);
    h.update((b"local_fs".len() as u16).to_be_bytes());
    h.update(b"local_fs");
    h.update((pointer.len() as u16).to_be_bytes());
    h.update(pointer.as_bytes());
    h.finalize().into()
}

fn two_height_proofs() -> Vec<serde_json::Value> {
    let chain = "luckylode";
    let h0 = [1u8; 32];
    let h1 = [2u8; 32];
    let l0 = leaf_hash(chain, 0, &h0, "local_fs:0");
    let l1 = leaf_hash(chain, 1, &h1, "local_fs:1");
    let mut root_in = Sha256::new();
    root_in.update(l0);
    root_in.update(l1);
    let root: [u8; 32] = root_in.finalize().into();
    vec![
        serde_json::json!({
            "version": "chrononode-proof-v1",
            "chain_id": chain,
            "height": 0,
            "block_hash": hex::encode(h0),
            "storage_backend": "local_fs",
            "storage_pointer": "local_fs:0",
            "checkpoint": {
                "checkpoint_id": "luckylode-0-1",
                "start_height": 0,
                "end_height": 1,
                "root": hex::encode(root),
                "signer_pubkey": null,
                "signature": null,
                "anchored_chain_id": null,
                "anchored_tx_hash": null
            },
            "proof": [{"position": "right", "hash": hex::encode(l1)}]
        }),
        serde_json::json!({
            "version": "chrononode-proof-v1",
            "chain_id": chain,
            "height": 1,
            "block_hash": hex::encode(h1),
            "storage_backend": "local_fs",
            "storage_pointer": "local_fs:1",
            "checkpoint": {
                "checkpoint_id": "luckylode-0-1",
                "start_height": 0,
                "end_height": 1,
                "root": hex::encode(root),
                "signer_pubkey": null,
                "signature": null,
                "anchored_chain_id": null,
                "anchored_tx_hash": null
            },
            "proof": [{"position": "left", "hash": hex::encode(l0)}]
        }),
    ]
}

#[test]
fn fetch_chrono_block_uses_configured_chrononode_client_and_fails_without_one() {
    let ctx = run(
        "FetchChronoBlock",
        vec![
            ("chain_id", serde_json::json!("mock")),
            ("height", serde_json::json!(5)),
        ],
    );
    assert_eq!(ctx.outputs["block_data"]["chain_id"], "mock");
    assert_eq!(ctx.outputs["block_data"]["height"], 5);
    assert_eq!(
        ctx.outputs["block_data"]["block_hash"],
        format!("0x{:064x}", 5)
    );

    let node = NodeFactory::create_node("FetchChronoBlock", &HashMap::new()).unwrap();
    let mut no_client = context();
    no_client
        .inputs
        .insert("chain_id".to_string(), serde_json::json!("mock"));
    no_client
        .inputs
        .insert("height".to_string(), serde_json::json!(5));
    let error = node.execute(&mut no_client).unwrap_err().to_string();
    assert!(error.contains("configured ChronoNode client"), "{error}");
}

#[test]
fn fetch_checkpoint_by_id_and_anchor_uses_chrononode_client() {
    let by_id = run(
        "FetchCheckpoint",
        vec![("checkpoint_id", serde_json::json!("mock-0-999"))],
    );
    assert_eq!(by_id.outputs["checkpoint"]["checkpoint_id"], "mock-0-999");

    let anchor = run(
        "FetchCheckpoint",
        vec![
            ("chain_id", serde_json::json!("bitcoin")),
            ("to_height", serde_json::json!(42)),
        ],
    );
    assert_eq!(
        anchor.outputs["checkpoint"]["arweave_tx_id"],
        "mock-anchor-42"
    );
    assert_eq!(anchor.outputs["checkpoint"]["height"], 42);
}

#[test]
fn verify_chrono_proof_verifies_real_proof_and_block_hash_data() {
    let block_hash = "000024a132b37b93939504f73f8b3d6477f256c072254bc9379dde44321f3cfa";
    let valid = run(
        "VerifyChronoProof",
        vec![
            ("proof", serde_json::json!(LIVE_BLOCK_PROOF)),
            ("data", serde_json::json!(format!("0x{block_hash}"))),
        ],
    );
    assert_eq!(valid.outputs["valid"], serde_json::json!(true));

    let bytes_data = run(
        "VerifyChronoProof",
        vec![
            ("proof", serde_json::json!(LIVE_BLOCK_PROOF)),
            ("data", serde_json::json!(hex::decode(block_hash).unwrap())),
        ],
    );
    assert_eq!(bytes_data.outputs["valid"], serde_json::json!(true));

    let wrong_data = run(
        "VerifyChronoProof",
        vec![
            ("proof", serde_json::json!(LIVE_BLOCK_PROOF)),
            ("data", serde_json::json!("00".repeat(32))),
        ],
    );
    assert_eq!(wrong_data.outputs["valid"], serde_json::json!(false));

    let malformed = run(
        "VerifyChronoProof",
        vec![
            ("proof", serde_json::json!({"root": "0xabc"})),
            ("data", serde_json::json!("0xdead")),
        ],
    );
    assert_eq!(malformed.outputs["valid"], serde_json::json!(false));
}

#[test]
fn verify_archive_range_requires_valid_contiguous_chain_proofs() {
    let proofs = two_height_proofs();
    let valid = run(
        "VerifyArchiveRange",
        vec![
            ("chain_id", serde_json::json!("luckylode")),
            ("from_height", serde_json::json!(0)),
            ("to_height", serde_json::json!(1)),
            ("proof", serde_json::json!(proofs)),
        ],
    );
    assert_eq!(valid.outputs["valid"], serde_json::json!(true));

    let missing_coverage = run(
        "VerifyArchiveRange",
        vec![
            ("chain_id", serde_json::json!("luckylode")),
            ("from_height", serde_json::json!(0)),
            ("to_height", serde_json::json!(2)),
            ("proof", serde_json::json!(proofs)),
        ],
    );
    assert_eq!(missing_coverage.outputs["valid"], serde_json::json!(false));

    let wrong_chain = run(
        "VerifyArchiveRange",
        vec![
            ("chain_id", serde_json::json!("bitcoin")),
            ("from_height", serde_json::json!(0)),
            ("to_height", serde_json::json!(1)),
            ("proof", serde_json::json!(proofs)),
        ],
    );
    assert_eq!(wrong_chain.outputs["valid"], serde_json::json!(false));

    let live = run(
        "VerifyArchiveRange",
        vec![
            ("chain_id", serde_json::json!("luckylode")),
            ("from_height", serde_json::json!(0)),
            ("to_height", serde_json::json!(0)),
            ("proof", serde_json::json!(LIVE_BLOCK_PROOF)),
        ],
    );
    assert_eq!(live.outputs["valid"], serde_json::json!(true));
}

#[test]
fn graph_executor_passes_chrononode_client_to_nodes() {
    let mut registry = NodeRegistry::new();
    for def in canvas_contracts::nodes::builtin_node_definitions() {
        registry.register_node(def);
    }
    let executor =
        GraphExecutor::new(registry).with_chrononode_client(Arc::new(MockChronoNodeClient));

    let mut graph = VisualGraph::new("Fetch Chrono Block");
    let start_id = Uuid::new_v4();
    let fetch_id = Uuid::new_v4();
    let end_id = Uuid::new_v4();
    graph.add_node(
        VisualNode::new(start_id, "Start", Position::new(0.0, 0.0)).with_outputs(vec![Port::new(
            "flow_out",
            "Flow Out",
            ValueType::Flow,
        )]),
    );
    graph.add_node(
        VisualNode::new(fetch_id, "FetchChronoBlock", Position::new(100.0, 0.0))
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("chain_id", "Chain ID", ValueType::String),
                Port::new("height", "Height", ValueType::Integer),
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("block_data", "Block Data", ValueType::Any),
            ])
            .with_property("chain_id", serde_json::json!("mock"))
            .with_property("height", serde_json::json!(7)),
    );
    graph.add_node(
        VisualNode::new(end_id, "End", Position::new(200.0, 0.0)).with_inputs(vec![Port::new(
            "flow_in",
            "Flow In",
            ValueType::Flow,
        )
        .required()]),
    );
    graph.add_connection(Connection::new(
        Uuid::new_v4(),
        start_id,
        "flow_out",
        fetch_id,
        "flow_in",
    ));
    graph.add_connection(Connection::new(
        Uuid::new_v4(),
        fetch_id,
        "flow_out",
        end_id,
        "flow_in",
    ));
    let (trace, _) = executor
        .execute(&graph, ExecutionContext::new(100_000))
        .unwrap();
    assert!(trace.success, "{:?}", trace.error);
    let step = trace
        .steps
        .iter()
        .find(|step| step.node_id == fetch_id)
        .unwrap();
    assert_eq!(step.outputs["block_data"]["height"], 7);
    assert_eq!(
        step.outputs["block_data"]["block_hash"],
        format!("0x{:064x}", 7)
    );
}

#[test]
fn chrono_extractors_filter_real_arrays() {
    let events = serde_json::json!([
        {"event_type": "transfer", "payload": "aa"},
        {"event_type": "approval", "payload": "bb"}
    ]);
    let extracted = run(
        "ExtractChronoEvent",
        vec![
            ("block_data", events),
            ("event_type", serde_json::json!("approval")),
        ],
    );
    assert_eq!(extracted.outputs["event_data"]["payload"], "bb");

    let txs = serde_json::json!({
        "transactions": [
            {"hash": "0x1", "sender": "0xAA", "recipient": "0xBB", "value": 5},
            {"hash": "0x2", "sender": "0xCC", "recipient": "0xAA", "value": 7}
        ]
    });
    let by_sender = run(
        "ExtractTxBySender",
        vec![
            ("block_data", txs.clone()),
            ("sender", serde_json::json!("0xaa")),
        ],
    );
    assert_eq!(
        by_sender.outputs["transactions"].as_array().unwrap().len(),
        1
    );
    assert_eq!(by_sender.outputs["transactions"][0]["hash"], "0x1");

    let by_recipient = run(
        "ExtractTxByRecipient",
        vec![
            ("block_data", txs),
            ("recipient", serde_json::json!("0xaa")),
        ],
    );
    assert_eq!(
        by_recipient.outputs["transactions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(by_recipient.outputs["transactions"][0]["hash"], "0x2");
}

#[test]
fn resurgence_dormancy_nodes_are_input_driven() {
    let age = run(
        "CheckTokenAge",
        vec![
            ("token_address", serde_json::json!("1abc")),
            ("current_block", serde_json::json!(1000)),
            ("last_activity_block", serde_json::json!(880)),
        ],
    );
    assert_eq!(age.outputs["age_blocks"], serde_json::json!(120));

    let window_active = run(
        "CheckTokenActivityWindow",
        vec![
            ("token_address", serde_json::json!("1abc")),
            ("window_start", serde_json::json!(500)),
            ("window_end", serde_json::json!(600)),
            ("last_activity_block", serde_json::json!(550)),
        ],
    );
    assert_eq!(window_active.outputs["active"], serde_json::json!(true));
    let window_inactive = run(
        "CheckTokenActivityWindow",
        vec![
            ("token_address", serde_json::json!("1abc")),
            ("window_start", serde_json::json!(500)),
            ("window_end", serde_json::json!(600)),
            ("last_activity_block", serde_json::json!(450)),
        ],
    );
    assert_eq!(window_inactive.outputs["active"], serde_json::json!(false));

    let liquidity = run(
        "CheckLiquidityDormancy",
        vec![
            ("pool_address", serde_json::json!("0xpool")),
            ("liquidity", serde_json::json!(200)),
            ("liquidity_threshold", serde_json::json!(1000)),
        ],
    );
    assert_eq!(liquidity.outputs["dormant"], serde_json::json!(true));
    assert_eq!(liquidity.outputs["liquidity_score"], serde_json::json!(80));

    let governance = run(
        "CheckGovernanceDormancy",
        vec![
            ("token_address", serde_json::json!("1abc")),
            ("activity_window", serde_json::json!(100)),
            ("current_block", serde_json::json!(1000)),
            ("last_governance_block", serde_json::json!(850)),
        ],
    );
    assert_eq!(governance.outputs["dormant"], serde_json::json!(true));
    assert_eq!(
        governance.outputs["governance_score"],
        serde_json::json!(100)
    );
}

#[test]
fn resurgence_scoring_and_manifest_nodes_are_deterministic() {
    let default_score = run(
        "CalculateDormancyScore",
        vec![
            ("age_score", serde_json::json!(80)),
            ("liquidity_score", serde_json::json!(70)),
            ("governance_score", serde_json::json!(60)),
        ],
    );
    assert_eq!(
        default_score.outputs["dormancy_score"],
        serde_json::json!(71)
    );
    let default_missing = run("CalculateDormancyScore", vec![]);
    assert_eq!(
        default_missing.outputs["dormancy_score"],
        serde_json::json!(71)
    );
    let connected = run(
        "CalculateDormancyScore",
        vec![
            ("age_score", serde_json::json!(80)),
            ("liquidity_score", serde_json::json!(20)),
            ("governance_score", serde_json::json!(10)),
        ],
    );
    assert_eq!(connected.outputs["dormancy_score"], serde_json::json!(41));

    let abandoned = run(
        "NormalizeDeadCoinRisk",
        vec![("raw_score", serde_json::json!(87))],
    );
    assert_eq!(abandoned.outputs["risk_label"], "Abandoned");
    assert_eq!(abandoned.outputs["normalized_score"], serde_json::json!(87));
    let clamped = run(
        "NormalizeDeadCoinRisk",
        vec![("raw_score", serde_json::json!(150))],
    );
    assert_eq!(clamped.outputs["normalized_score"], serde_json::json!(100));

    let manifest_a = run(
        "GenerateDormancyProof",
        vec![
            ("chain_id", serde_json::json!("bitcoin")),
            ("token_address", serde_json::json!("1abc")),
            ("dormancy_score", serde_json::json!(87)),
            (
                "evidence_sources",
                serde_json::json!(["subgraph-snapshot", "chrononode-proof", "chrononode-proof"]),
            ),
        ],
    );
    let manifest_b = run(
        "GenerateDormancyProof",
        vec![
            ("chain_id", serde_json::json!("bitcoin")),
            ("token_address", serde_json::json!("1abc")),
            ("dormancy_score", serde_json::json!(87)),
            (
                "evidence_sources",
                serde_json::json!(["chrononode-proof", "subgraph-snapshot"]),
            ),
        ],
    );
    assert_eq!(
        manifest_a.outputs["proof_hash"],
        manifest_b.outputs["proof_hash"]
    );
    assert_eq!(
        manifest_a.outputs["manifest"],
        manifest_b.outputs["manifest"]
    );
    let manifest = manifest_a.outputs["manifest"].as_object().unwrap();
    assert_eq!(manifest["schema"], "resurgence.dormancy_oracle.v1");
    assert_eq!(
        manifest["evidence_sources"],
        serde_json::json!(["chrononode-proof", "subgraph-snapshot"])
    );
    assert_eq!(
        manifest["evidence_hash"],
        serde_json::json!(format!(
            "0x{}",
            manifest_a.outputs["proof_hash"].as_str().unwrap()
        ))
    );

    let emit = run(
        "EmitDormancyOracleResult",
        vec![
            ("token_address", serde_json::json!("1abc")),
            ("dormancy_score", serde_json::json!(87)),
            ("risk_label", serde_json::json!("Abandoned")),
            ("proof_hash", serde_json::json!("abc123")),
        ],
    );
    let event = emit.execution_context.events.last().unwrap();
    assert_eq!(event.name, "DormancyOracleResult");
    // Legacy lowering and GraphExecutor use an empty payload and a `token`
    // output that mirrors `token_address` (default 0x0).
    assert!(event.data.is_empty());
    assert_eq!(emit.outputs["token"], "1abc");

    let emit_default = run("EmitDormancyOracleResult", vec![]);
    assert_eq!(emit_default.outputs["token"], "0x0");
}
