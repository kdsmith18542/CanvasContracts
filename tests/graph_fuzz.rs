use canvas_contracts::{
    artifact::hash::{canonical_graph_hash, hash_bytes_prefixed},
    types::{Connection, Position, Size, VisualGraph, VisualNode},
};
use proptest::prelude::*;
use uuid::Uuid;

fn arb_identifier() -> impl Strategy<Value = String> {
    "[a-z][a-z0-9_]{0,15}".prop_map(|s| s)
}

fn arb_graph_name() -> impl Strategy<Value = String> {
    "[A-Za-z][A-Za-z0-9 _]{0,31}".prop_map(|s| s)
}

fn arb_visual_node() -> impl Strategy<Value = VisualNode> {
    // Use integer positions (no float precision issues across JSON round-trips)
    (arb_identifier(), -1000i32..1000, -1000i32..1000).prop_map(|(node_type, x, y)| {
        VisualNode::new(Uuid::new_v4(), node_type, Position::new(x as f64, y as f64))
    })
}

fn arb_visual_graph() -> impl Strategy<Value = VisualGraph> {
    (
        arb_graph_name(),
        prop::collection::vec(arb_visual_node(), 0..10),
    )
        .prop_map(|(name, nodes)| {
            let mut g = VisualGraph::new(name);
            for node in nodes {
                g.add_node(node);
            }
            g
        })
}

proptest! {
    /// Graph JSON serialization must round-trip: serialize → deserialize → serialize = same bytes
    #[test]
    fn prop_graph_json_roundtrip(graph in arb_visual_graph()) {
        let json1 = serde_json::to_string(&graph).unwrap();
        let graph2: VisualGraph = serde_json::from_str(&json1).unwrap();
        let json2 = serde_json::to_string(&graph2).unwrap();
        prop_assert_eq!(json1, json2);
    }

    /// canonical_graph_hash is deterministic: same graph always produces same hash
    #[test]
    fn prop_canonical_hash_deterministic(graph in arb_visual_graph()) {
        let h1 = canonical_graph_hash(&graph).unwrap();
        let h2 = canonical_graph_hash(&graph).unwrap();
        prop_assert_eq!(h1, h2);
    }

    /// canonical_graph_hash is stable across JSON round-trips: deserializing and rehashing
    /// must give the same result
    #[test]
    fn prop_canonical_hash_stable_after_roundtrip(graph in arb_visual_graph()) {
        let hash_before = canonical_graph_hash(&graph).unwrap();
        let json = serde_json::to_string(&graph).unwrap();
        let graph2: VisualGraph = serde_json::from_str(&json).unwrap();
        let hash_after = canonical_graph_hash(&graph2).unwrap();
        prop_assert_eq!(hash_before, hash_after,
            "hash changed after JSON round-trip for graph {:?}", graph.name);
    }

    /// hash_bytes_prefixed always produces a lowercase hex string prefixed with "sha256:"
    #[test]
    fn prop_hash_bytes_prefixed_format(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        let h = hash_bytes_prefixed(&bytes);
        prop_assert!(h.starts_with("sha256:"), "expected 'sha256:' prefix, got: {}", h);
        let hex_part = &h["sha256:".len()..];
        prop_assert_eq!(hex_part.len(), 64, "expected 64 hex chars, got {}", hex_part.len());
        prop_assert!(
            hex_part.chars().all(|c| c.is_ascii_hexdigit() && !c.is_uppercase()),
            "hash contains non-lowercase-hex chars: {}",
            hex_part
        );
    }

    /// hash_bytes_prefixed is deterministic
    #[test]
    fn prop_hash_bytes_prefixed_deterministic(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        let h1 = hash_bytes_prefixed(&bytes);
        let h2 = hash_bytes_prefixed(&bytes);
        prop_assert_eq!(h1, h2);
    }

    /// Two distinct non-empty byte sequences must not collide
    #[test]
    fn prop_hash_bytes_no_collision(
        a in prop::collection::vec(any::<u8>(), 1..256),
        b in prop::collection::vec(any::<u8>(), 1..256)
    ) {
        prop_assume!(a != b);
        let ha = hash_bytes_prefixed(&a);
        let hb = hash_bytes_prefixed(&b);
        prop_assert_ne!(ha, hb, "hash collision between {:?} and {:?}", a, b);
    }

    /// Graph name mutation changes the canonical hash
    #[test]
    fn prop_graph_name_change_changes_hash(graph in arb_visual_graph(), suffix in "[a-z]{1,8}") {
        let h1 = canonical_graph_hash(&graph).unwrap();
        let mut graph2 = graph.clone();
        graph2.name = format!("{}{}", graph2.name, suffix);
        let h2 = canonical_graph_hash(&graph2).unwrap();
        prop_assert_ne!(h1, h2,
            "expected hash to change when name changed from '{}' to '{}'",
            graph.name, graph2.name);
    }

    /// Node order within the graph does not affect the canonical hash (position-independent)
    #[test]
    fn prop_canonical_hash_node_order_independent(graph in arb_visual_graph()) {
        prop_assume!(graph.nodes.len() >= 2);
        let h1 = canonical_graph_hash(&graph).unwrap();
        let mut graph2 = graph.clone();
        graph2.nodes.reverse();
        let h2 = canonical_graph_hash(&graph2).unwrap();
        prop_assert_eq!(h1, h2,
            "canonical hash changed when nodes were reversed — hash must be order-independent");
    }
}

#[test]
fn graph_json_empty_graph_roundtrip() {
    let g = VisualGraph::new("Empty");
    let json = serde_json::to_string(&g).unwrap();
    let g2: VisualGraph = serde_json::from_str(&json).unwrap();
    assert_eq!(g.name, g2.name);
    assert_eq!(g.nodes.len(), 0);
}

#[test]
fn canonical_hash_empty_graph_has_sha256_prefix() {
    let g = VisualGraph::new("EmptyHash");
    let h = canonical_graph_hash(&g).unwrap();
    assert!(
        h.starts_with("sha256:"),
        "expected sha256: prefix, got: {}",
        h
    );
}

#[test]
fn connection_json_roundtrip() {
    let n1 = Uuid::new_v4();
    let n2 = Uuid::new_v4();
    let c = Connection::new(Uuid::new_v4(), n1, "out", n2, "in");
    let json = serde_json::to_string(&c).unwrap();
    let c2: Connection = serde_json::from_str(&json).unwrap();
    assert_eq!(c.id, c2.id);
    assert_eq!(c.source_node, c2.source_node);
    assert_eq!(c.target_node, c2.target_node);
}

#[test]
fn visual_node_with_properties_roundtrip() {
    let mut n = VisualNode::new(Uuid::new_v4(), "storage_write", Position::new(10.0, 20.0));
    n = n.with_property("key", serde_json::json!("counter"));
    n = n.with_property("initial_value", serde_json::json!(0));
    let json = serde_json::to_string(&n).unwrap();
    let n2: VisualNode = serde_json::from_str(&json).unwrap();
    assert_eq!(n.node_type, n2.node_type);
    assert_eq!(n.properties.get("key"), n2.properties.get("key"));
}

#[test]
fn visual_node_size_roundtrip() {
    let n = VisualNode::new(Uuid::new_v4(), "fn_call", Position::new(0.0, 0.0))
        .with_size(Size::new(200.0, 120.0));
    let json = serde_json::to_string(&n).unwrap();
    let n2: VisualNode = serde_json::from_str(&json).unwrap();
    assert!((n2.size.width - 200.0).abs() < f64::EPSILON);
    assert!((n2.size.height - 120.0).abs() < f64::EPSILON);
}
