use std::collections::BTreeSet;

use canvas_contracts::{
    artifact::{build_artifact_bundle, verify_artifact_manifest},
    config::Config,
    node_packs::{
        resolve_lock_for_graph, NodePackLock, NodePackManifest, NodePackRegistry,
        NODE_PACK_LOCK_SCHEMA, NODE_PACK_SCHEMA,
    },
    nodes::builtin_node_definitions,
    types::{Position, VisualGraph, VisualNode},
};
use uuid::Uuid;

fn load_fixture(name: &str) -> VisualGraph {
    let path = format!("tests/fixtures/{}.json", name);
    let data =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("Failed to read {}: {}", path, e));
    serde_json::from_str(&data)
        .unwrap_or_else(|e| panic!("Failed to parse fixture {}: {}", path, e))
}

#[test]
fn official_packs_validate_and_cover_every_builtin_node_once() {
    let registry = NodePackRegistry::official().unwrap();
    let mut covered = BTreeSet::new();

    for pack in registry.packs() {
        assert_eq!(pack.manifest.schema, NODE_PACK_SCHEMA);
        assert_eq!(
            pack.manifest_hash,
            pack.manifest.manifest_hash().unwrap(),
            "stored hash for {} is stale",
            pack.manifest.name
        );
        for node in &pack.manifest.nodes {
            assert!(
                covered.insert(node.node_type.clone()),
                "node '{}' is provided by more than one official pack",
                node.node_type
            );
        }
    }

    let builtin: BTreeSet<String> = builtin_node_definitions()
        .into_iter()
        .map(|definition| definition.id)
        .collect();
    assert_eq!(covered, builtin);
}

#[test]
fn official_packs_include_the_spec_initial_set_and_runtime_packs() {
    let registry = NodePackRegistry::official().unwrap();
    let names: BTreeSet<&str> = registry
        .packs()
        .iter()
        .map(|pack| pack.manifest.name.as_str())
        .collect();
    for expected in [
        "@canvas/core",
        "@canvas/baals-storage",
        "@canvas/crypto-ed25519",
        "@canvas/proof-json",
        "@canvas/resurgence-dormancy",
        "@canvas/governance",
        "@canvas/baals-runtime",
        "@canvas/chrononode",
    ] {
        assert!(
            names.contains(expected),
            "missing official pack {}",
            expected
        );
    }
}

#[test]
fn official_storage_pack_matches_compiler_security_metadata() {
    let registry = NodePackRegistry::official().unwrap();
    let storage = registry
        .packs()
        .iter()
        .find(|pack| pack.manifest.name == "@canvas/baals-storage")
        .unwrap();
    let write = storage
        .manifest
        .nodes
        .iter()
        .find(|node| node.node_type == "WriteStorage")
        .unwrap();
    assert!(!write.security.read_only);
    assert!(write.security.requires_auth_guard);
    assert_eq!(write.imports, vec!["env.baals_storage_write"]);

    let read = storage
        .manifest
        .nodes
        .iter()
        .find(|node| node.node_type == "ReadStorage")
        .unwrap();
    assert!(read.security.read_only);
    assert!(!read.security.requires_auth_guard);
    assert_eq!(read.imports, vec!["env.baals_storage_read"]);

    assert_eq!(
        storage.security.nodes_requiring_auth_guard,
        vec!["WriteStorage"]
    );
    assert_eq!(
        storage.security.host_imports,
        vec!["env.baals_storage_read", "env.baals_storage_write"]
    );
}

#[test]
fn fixture_graphs_resolve_to_expected_packs() {
    let storage_lock = resolve_lock_for_graph(&load_fixture("storage_rw")).unwrap();
    assert_eq!(storage_lock.schema, NODE_PACK_LOCK_SCHEMA);
    let names: Vec<&str> = storage_lock
        .packs
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(names, vec!["@canvas/baals-storage", "@canvas/core"]);

    let arithmetic_lock = resolve_lock_for_graph(&load_fixture("simple_arithmetic")).unwrap();
    let names: Vec<&str> = arithmetic_lock
        .packs
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(names, vec!["@canvas/core"]);

    let dormancy_lock = resolve_lock_for_graph(&load_fixture("dormancy_oracle")).unwrap();
    let names: Vec<&str> = dormancy_lock
        .packs
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(
        names,
        vec![
            "@canvas/baals-storage",
            "@canvas/core",
            "@canvas/crypto-ed25519",
            "@canvas/proof-json"
        ]
    );
}

#[test]
fn unknown_node_type_cannot_be_resolved() {
    let mut graph = VisualGraph::new("Unknown Node");
    graph.add_node(VisualNode::new(
        Uuid::new_v4(),
        "NotARealNode",
        Position::new(0.0, 0.0),
    ));
    let err = resolve_lock_for_graph(&graph).unwrap_err();
    assert!(err
        .to_string()
        .contains("No node pack provides node type 'NotARealNode'"));
}

#[test]
fn custom_manifest_with_mismatched_gas_is_rejected() {
    let manifest = NodePackManifest::from_json_str(
        r#"{
            "schema": "canvas.nodepack.v1",
            "name": "@canvas/bad-gas",
            "version": "1.0.0",
            "description": "Wrong gas for Add",
            "wit_dependencies": ["baals:contract@1.0.0"],
            "nodes": [{
                "type": "Add",
                "category": "Arithmetic",
                "gas": 999,
                "imports": [],
                "security": { "read_only": true, "requires_auth_guard": false }
            }]
        }"#,
    )
    .unwrap();
    let err = NodePackRegistry::from_manifests(vec![manifest]).unwrap_err();
    assert!(err.to_string().contains("declares gas 999"));
}

#[test]
fn artifact_bundle_writes_and_verifies_node_pack_lock() {
    let graph = load_fixture("storage_rw");
    let tmp = tempfile::tempdir().unwrap();
    let output = build_artifact_bundle(&graph, &Config::default(), tmp.path()).unwrap();

    let lock_text = std::fs::read_to_string(&output.node_pack_lock_path).unwrap();
    let lock: NodePackLock = serde_json::from_str(&lock_text).unwrap();
    assert_eq!(lock.schema, NODE_PACK_LOCK_SCHEMA);
    assert_eq!(lock.packs.len(), 2);
    assert_eq!(lock.packs[0].name, "@canvas/baals-storage");
    assert_eq!(lock.packs[1].name, "@canvas/core");

    let verified = verify_artifact_manifest(&output.manifest_path).unwrap();
    assert_eq!(verified.status, "pass");
    assert_eq!(verified.node_pack_lock_hash, lock.hash().unwrap());
}

#[test]
fn verify_rejects_tampered_node_pack_lock() {
    let graph = load_fixture("storage_rw");
    let tmp = tempfile::tempdir().unwrap();
    let output = build_artifact_bundle(&graph, &Config::default(), tmp.path()).unwrap();

    let lock_text = std::fs::read_to_string(&output.node_pack_lock_path).unwrap();
    let tampered = lock_text.replace("\"version\": \"1.0.0\"", "\"version\": \"9.9.9\"");
    assert_ne!(lock_text, tampered);
    std::fs::write(&output.node_pack_lock_path, tampered).unwrap();

    let err = verify_artifact_manifest(&output.manifest_path).unwrap_err();
    assert!(
        err.to_string().contains("Node-pack lock hash mismatch"),
        "unexpected error: {}",
        err
    );
}

#[test]
fn cli_nodepack_list_and_lock_work() {
    let exe = env!("CARGO_BIN_EXE_canvas-contracts");

    let list = std::process::Command::new(exe)
        .args(["nodepack", "list", "--json"])
        .output()
        .unwrap();
    assert!(
        list.status.success(),
        "nodepack list failed: {}",
        String::from_utf8_lossy(&list.stderr)
    );
    let packs: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap();
    assert!(packs
        .as_array()
        .unwrap()
        .iter()
        .any(|pack| pack["name"] == "@canvas/core"));

    let lock = std::process::Command::new(exe)
        .args([
            "nodepack",
            "lock",
            "--input",
            "tests/fixtures/storage_rw.json",
        ])
        .output()
        .unwrap();
    assert!(
        lock.status.success(),
        "nodepack lock failed: {}",
        String::from_utf8_lossy(&lock.stderr)
    );
    let stdout = String::from_utf8(lock.stdout).unwrap();
    let json_start = stdout.find('{').expect("lock JSON on stdout");
    let lock_value: NodePackLock = serde_json::from_str(&stdout[json_start..]).unwrap();
    assert_eq!(lock_value.packs.len(), 2);
}
