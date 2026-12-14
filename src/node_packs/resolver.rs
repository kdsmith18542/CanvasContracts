//! Resolves the node packs a graph depends on and produces a deterministic
//! lock file.

use std::collections::BTreeSet;

use crate::{
    error::{CanvasError, CanvasResult},
    types::VisualGraph,
};

use super::{
    manifest::{NodePackLock, NodePackLockEntry, NODE_PACK_LOCK_SCHEMA},
    registry::NodePackRegistry,
};

/// Builds the `node-pack.lock` value for `graph` using the given registry.
///
/// The lock pins every pack that provides a node type used by the graph,
/// sorted by pack name, together with the pack's version, manifest hash and
/// full node list.
pub fn resolve_lock(
    graph: &VisualGraph,
    registry: &NodePackRegistry,
) -> CanvasResult<NodePackLock> {
    let mut used_pack_names = BTreeSet::new();
    for node in &graph.nodes {
        let pack = registry.pack_for_node(&node.node_type).ok_or_else(|| {
            CanvasError::Validation(format!(
                "No node pack provides node type '{}'",
                node.node_type
            ))
        })?;
        used_pack_names.insert(pack.manifest.name.clone());
    }

    let mut packs = Vec::with_capacity(used_pack_names.len());
    for name in used_pack_names {
        let pack = registry
            .packs()
            .iter()
            .find(|pack| pack.manifest.name == name)
            .ok_or_else(|| {
                CanvasError::Internal(format!(
                    "Node pack '{}' disappeared from the registry",
                    name
                ))
            })?;

        let mut nodes: Vec<String> = pack
            .manifest
            .nodes
            .iter()
            .map(|node| node.node_type.clone())
            .collect();
        nodes.sort();

        packs.push(NodePackLockEntry {
            name: pack.manifest.name.clone(),
            version: pack.manifest.version.clone(),
            manifest_hash: pack.manifest_hash.clone(),
            nodes,
        });
    }

    Ok(NodePackLock {
        schema: NODE_PACK_LOCK_SCHEMA.to_string(),
        packs,
    })
}

/// Resolves the lock file against the official embedded node-pack registry.
pub fn resolve_lock_for_graph(graph: &VisualGraph) -> CanvasResult<NodePackLock> {
    let registry = NodePackRegistry::official()?;
    resolve_lock(graph, &registry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node_packs::manifest::NODE_PACK_LOCK_SCHEMA;
    use crate::node_packs::registry::NodePackRegistry;
    use crate::types::{Position, VisualGraph, VisualNode};
    use uuid::Uuid;

    fn graph_with_nodes(node_types: &[&str]) -> VisualGraph {
        let mut graph = VisualGraph::new("Pack Resolution Test");
        for node_type in node_types {
            graph.add_node(VisualNode::new(
                Uuid::new_v4(),
                *node_type,
                Position::new(0.0, 0.0),
            ));
        }
        graph
    }

    #[test]
    fn lock_pins_only_packs_used_by_the_graph() {
        let graph = graph_with_nodes(&["Start", "WriteStorage", "ReadStorage", "End"]);
        let lock = resolve_lock_for_graph(&graph).unwrap();
        let names: Vec<&str> = lock.packs.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, vec!["@canvas/baals-storage", "@canvas/core"]);
        assert_eq!(lock.schema, NODE_PACK_LOCK_SCHEMA);
        assert_eq!(
            lock.packs[0].nodes,
            vec!["ReadStorage".to_string(), "WriteStorage".to_string()]
        );
        let registry = NodePackRegistry::official().unwrap();
        registry.validate_lock(&lock).unwrap();
    }

    #[test]
    fn lock_is_deterministic_and_ignores_node_order() {
        let forward = graph_with_nodes(&["Start", "ReadStorage", "End"]);
        let mut reversed = forward.clone();
        reversed.nodes.reverse();
        let lock_a = resolve_lock_for_graph(&forward).unwrap();
        let lock_b = resolve_lock_for_graph(&reversed).unwrap();
        assert_eq!(lock_a, lock_b);
        assert_eq!(lock_a.hash().unwrap(), lock_b.hash().unwrap());
    }

    #[test]
    fn unknown_node_type_is_rejected() {
        let graph = graph_with_nodes(&["Start", "MysteryNode", "End"]);
        let err = resolve_lock_for_graph(&graph).unwrap_err();
        assert!(err
            .to_string()
            .contains("No node pack provides node type 'MysteryNode'"));
    }

    #[test]
    fn tampered_lock_entries_are_rejected() {
        let graph = graph_with_nodes(&["Start", "Add", "End"]);
        let registry = NodePackRegistry::official().unwrap();
        let lock = resolve_lock_for_graph(&graph).unwrap();

        let mut wrong_version = lock.clone();
        wrong_version.packs[0].version = "9.9.9".to_string();
        assert!(registry.validate_lock(&wrong_version).is_err());

        let mut wrong_hash = lock.clone();
        wrong_hash.packs[0].manifest_hash =
            "sha256:0000000000000000000000000000000000000000000000000000000000000000".to_string();
        assert!(registry.validate_lock(&wrong_hash).is_err());

        let mut wrong_nodes = lock.clone();
        wrong_nodes.packs[0].nodes = vec!["Add".to_string()];
        assert!(registry.validate_lock(&wrong_nodes).is_err());
    }
}
