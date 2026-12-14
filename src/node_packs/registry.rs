//! Official node-pack registry and validation against the compiler node catalogue.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    abi::WIT_PACKAGE_NAME,
    error::{CanvasError, CanvasResult},
    nodes::builtin_node_definitions,
    validation::baals_host_function_imports,
};

use super::manifest::{NodePackLock, NodePackManifest, NodePackSecurityMetadata};

/// Official node-pack manifests compiled into the binary so the registry works
/// regardless of the current working directory.
pub const OFFICIAL_NODE_PACKS: &[(&str, &str)] = &[
    ("core.json", include_str!("../../node-packs/core.json")),
    (
        "baals-storage.json",
        include_str!("../../node-packs/baals-storage.json"),
    ),
    (
        "crypto-ed25519.json",
        include_str!("../../node-packs/crypto-ed25519.json"),
    ),
    (
        "proof-json.json",
        include_str!("../../node-packs/proof-json.json"),
    ),
    (
        "baals-runtime.json",
        include_str!("../../node-packs/baals-runtime.json"),
    ),
    (
        "chrononode.json",
        include_str!("../../node-packs/chrononode.json"),
    ),
    (
        "resurgence-dormancy.json",
        include_str!("../../node-packs/resurgence-dormancy.json"),
    ),
    (
        "governance.json",
        include_str!("../../node-packs/governance.json"),
    ),
];

#[derive(Debug, Clone)]
pub struct RegisteredNodePack {
    pub manifest: NodePackManifest,
    pub manifest_hash: String,
    pub security: NodePackSecurityMetadata,
}

#[derive(Debug, Clone)]
pub struct NodePackRegistry {
    packs: Vec<RegisteredNodePack>,
    node_index: BTreeMap<String, usize>,
}

impl NodePackRegistry {
    /// Loads and validates the official node packs shipped with the compiler.
    pub fn official() -> CanvasResult<Self> {
        let manifests = OFFICIAL_NODE_PACKS
            .iter()
            .map(|(file, json)| {
                NodePackManifest::from_json_str(json).map_err(|err| {
                    CanvasError::Validation(format!(
                        "Invalid official node-pack manifest '{}': {}",
                        file, err
                    ))
                })
            })
            .collect::<CanvasResult<Vec<_>>>()?;
        Self::from_manifests(manifests)
    }

    /// Validates a set of manifests and builds a lookup registry from them.
    pub fn from_manifests(manifests: Vec<NodePackManifest>) -> CanvasResult<Self> {
        let available_wit = [WIT_PACKAGE_NAME.to_string()];
        let host_imports = baals_host_function_imports();
        let definitions: BTreeMap<String, _> = builtin_node_definitions()
            .into_iter()
            .map(|definition| (definition.id.clone(), definition))
            .collect();

        let mut packs: Vec<RegisteredNodePack> = Vec::new();
        let mut node_index: BTreeMap<String, usize> = BTreeMap::new();
        let mut seen_names = BTreeSet::new();

        for manifest in manifests {
            manifest
                .validate()
                .map_err(|err| with_pack_context(&manifest.name, err))?;

            if !seen_names.insert(manifest.name.clone()) {
                return Err(CanvasError::Validation(format!(
                    "Duplicate node pack name '{}'",
                    manifest.name
                )));
            }

            for dependency in &manifest.wit_dependencies {
                if !available_wit.contains(dependency) {
                    return Err(CanvasError::Validation(format!(
                        "Node pack '{}' requires unavailable WIT package '{}'",
                        manifest.name, dependency
                    )));
                }
            }

            for node in &manifest.nodes {
                let definition = definitions.get(&node.node_type).ok_or_else(|| {
                    CanvasError::Validation(format!(
                        "Node pack '{}' declares unknown node type '{}'",
                        manifest.name, node.node_type
                    ))
                })?;

                if definition.category != node.category {
                    return Err(CanvasError::Validation(format!(
                        "Node pack '{}' node '{}' has category '{}', but the compiler node has '{}'",
                        manifest.name, node.node_type, node.category, definition.category
                    )));
                }

                let compiler_gas = definition.compiler_hint.gas_cost.unwrap_or(0);
                if compiler_gas != node.gas {
                    return Err(CanvasError::Validation(format!(
                        "Node pack '{}' node '{}' declares gas {}, but the compiler uses {}",
                        manifest.name, node.node_type, node.gas, compiler_gas
                    )));
                }

                for import in &node.imports {
                    if !host_imports.contains(import) {
                        return Err(CanvasError::Validation(format!(
                            "Node pack '{}' node '{}' imports unknown host function '{}'",
                            manifest.name, node.node_type, import
                        )));
                    }
                }

                if let Some(existing) = node_index.get(&node.node_type) {
                    return Err(CanvasError::Validation(format!(
                        "Node type '{}' is declared by both '{}' and '{}'",
                        node.node_type, packs[*existing].manifest.name, manifest.name
                    )));
                }
                node_index.insert(node.node_type.clone(), packs.len());
            }

            let manifest_hash = manifest.manifest_hash()?;
            let security = manifest.security_metadata();
            packs.push(RegisteredNodePack {
                manifest,
                manifest_hash,
                security,
            });
        }

        packs.sort_by(|a, b| a.manifest.name.cmp(&b.manifest.name));
        let node_index = packs
            .iter()
            .enumerate()
            .flat_map(|(index, pack)| {
                pack.manifest
                    .nodes
                    .iter()
                    .map(move |node| (node.node_type.clone(), index))
            })
            .collect();

        Ok(Self { packs, node_index })
    }

    pub fn packs(&self) -> &[RegisteredNodePack] {
        &self.packs
    }

    pub fn pack_for_node(&self, node_type: &str) -> Option<&RegisteredNodePack> {
        self.node_index
            .get(node_type)
            .map(|index| &self.packs[*index])
    }

    /// Validates a lock file against this registry: every entry must match a
    /// registered pack's name, version, manifest hash and node list exactly.
    pub fn validate_lock(&self, lock: &NodePackLock) -> CanvasResult<()> {
        lock.validate_structure()?;
        for entry in &lock.packs {
            let pack = self
                .packs
                .iter()
                .find(|pack| pack.manifest.name == entry.name)
                .ok_or_else(|| {
                    CanvasError::Validation(format!(
                        "Node-pack lock references unknown pack '{}'",
                        entry.name
                    ))
                })?;

            if pack.manifest.version != entry.version {
                return Err(CanvasError::Validation(format!(
                    "Node-pack lock pins '{}' at version {}, but the registered pack is {}",
                    entry.name, entry.version, pack.manifest.version
                )));
            }
            if pack.manifest_hash != entry.manifest_hash {
                return Err(CanvasError::Validation(format!(
                    "Node-pack lock manifest hash mismatch for '{}': lock={}, registered={}",
                    entry.name, entry.manifest_hash, pack.manifest_hash
                )));
            }

            let mut expected_nodes: Vec<String> = pack
                .manifest
                .nodes
                .iter()
                .map(|node| node.node_type.clone())
                .collect();
            expected_nodes.sort();
            if expected_nodes != entry.nodes {
                return Err(CanvasError::Validation(format!(
                    "Node-pack lock node list mismatch for '{}'",
                    entry.name
                )));
            }
        }
        Ok(())
    }
}

fn with_pack_context(name: &str, err: CanvasError) -> CanvasError {
    match err {
        CanvasError::Validation(message) => {
            CanvasError::Validation(format!("Node pack '{}': {}", name, message))
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node_packs::manifest::{NodePackNode, NodeSecurity, NODE_PACK_SCHEMA};

    fn single_node_manifest(node_type: &str, category: &str, gas: u64) -> NodePackManifest {
        NodePackManifest {
            schema: NODE_PACK_SCHEMA.to_string(),
            name: "@canvas/test".to_string(),
            version: "1.0.0".to_string(),
            description: "Test pack".to_string(),
            wit_dependencies: vec!["baals:contract@1.0.0".to_string()],
            nodes: vec![NodePackNode {
                node_type: node_type.to_string(),
                category: category.to_string(),
                gas,
                imports: vec![],
                security: NodeSecurity {
                    read_only: true,
                    requires_auth_guard: false,
                },
            }],
        }
    }

    #[test]
    fn official_registry_covers_every_builtin_node_once() {
        let registry = NodePackRegistry::official().unwrap();
        let mut covered = BTreeSet::new();
        for pack in registry.packs() {
            for node in &pack.manifest.nodes {
                assert!(
                    covered.insert(node.node_type.clone()),
                    "node '{}' is provided by more than one pack",
                    node.node_type
                );
                assert!(registry.pack_for_node(&node.node_type).is_some());
            }
        }
        let builtin: BTreeSet<String> = builtin_node_definitions()
            .into_iter()
            .map(|definition| definition.id)
            .collect();
        assert_eq!(covered, builtin);
    }

    #[test]
    fn registry_rejects_unknown_node_type() {
        let manifest = single_node_manifest("MysteryNode", "Logic", 1);
        let err = NodePackRegistry::from_manifests(vec![manifest]).unwrap_err();
        assert!(err.to_string().contains("unknown node type 'MysteryNode'"));
    }

    #[test]
    fn registry_rejects_category_and_gas_mismatch() {
        let wrong_category = single_node_manifest("Add", "Logic", 3);
        let err = NodePackRegistry::from_manifests(vec![wrong_category]).unwrap_err();
        assert!(err.to_string().contains("has category 'Logic'"));

        let wrong_gas = single_node_manifest("Add", "Arithmetic", 999);
        let err = NodePackRegistry::from_manifests(vec![wrong_gas]).unwrap_err();
        assert!(err.to_string().contains("declares gas 999"));
    }

    #[test]
    fn registry_rejects_unavailable_wit_dependency_and_unknown_import() {
        let mut missing_wit = single_node_manifest("Add", "Arithmetic", 3);
        missing_wit.wit_dependencies = vec!["other:contract@1.0.0".to_string()];
        let err = NodePackRegistry::from_manifests(vec![missing_wit]).unwrap_err();
        assert!(err.to_string().contains("unavailable WIT package"));

        let mut unknown_import = single_node_manifest("Add", "Arithmetic", 3);
        unknown_import.nodes[0].imports = vec!["env.baals_not_a_host_fn".to_string()];
        let err = NodePackRegistry::from_manifests(vec![unknown_import]).unwrap_err();
        assert!(err.to_string().contains("unknown host function"));
    }

    #[test]
    fn registry_rejects_duplicate_node_across_packs() {
        let mut first = single_node_manifest("Add", "Arithmetic", 3);
        first.name = "@canvas/one".to_string();
        let mut second = single_node_manifest("Add", "Arithmetic", 3);
        second.name = "@canvas/two".to_string();
        let err = NodePackRegistry::from_manifests(vec![first, second]).unwrap_err();
        assert!(err.to_string().contains("declared by both"));
    }
}
