//! Node-pack manifest (`canvas.nodepack.v1`) and lock file
//! (`canvas.nodepack.lock.v1`) data structures.

use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{
    artifact::hash::{canonicalize_json_value, hash_value_prefixed},
    error::{CanvasError, CanvasResult},
};

pub const NODE_PACK_SCHEMA: &str = "canvas.nodepack.v1";
pub const NODE_PACK_LOCK_SCHEMA: &str = "canvas.nodepack.lock.v1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodePackManifest {
    pub schema: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub wit_dependencies: Vec<String>,
    pub nodes: Vec<NodePackNode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodePackNode {
    #[serde(rename = "type")]
    pub node_type: String,
    pub category: String,
    pub gas: u64,
    #[serde(default)]
    pub imports: Vec<String>,
    pub security: NodeSecurity,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeSecurity {
    pub read_only: bool,
    pub requires_auth_guard: bool,
}

/// Security metadata derived from a pack's node declarations. Used by
/// `nodepack list`/`validate` output and available to consumers that need a
/// quick risk summary without walking every node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodePackSecurityMetadata {
    pub total_nodes: usize,
    pub read_only_nodes: usize,
    pub state_changing_nodes: usize,
    pub nodes_requiring_auth_guard: Vec<String>,
    pub host_imports: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodePackLock {
    pub schema: String,
    pub packs: Vec<NodePackLockEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodePackLockEntry {
    pub name: String,
    pub version: String,
    pub manifest_hash: String,
    pub nodes: Vec<String>,
}

impl NodePackManifest {
    pub fn from_json_str(json: &str) -> CanvasResult<Self> {
        serde_json::from_str(json).map_err(CanvasError::Serialization)
    }

    pub fn from_path(path: &Path) -> CanvasResult<Self> {
        let content = std::fs::read_to_string(path).map_err(CanvasError::Io)?;
        Self::from_json_str(&content)
    }

    /// Canonical JSON value (object keys sorted recursively) used for hashing.
    pub fn canonical_value(&self) -> CanvasResult<serde_json::Value> {
        let value = serde_json::to_value(self).map_err(CanvasError::Serialization)?;
        Ok(canonicalize_json_value(&value))
    }

    pub fn manifest_hash(&self) -> CanvasResult<String> {
        hash_value_prefixed(&self.canonical_value()?)
    }

    pub fn security_metadata(&self) -> NodePackSecurityMetadata {
        let mut host_imports: Vec<String> = self
            .nodes
            .iter()
            .flat_map(|node| node.imports.iter().cloned())
            .collect();
        host_imports.sort();
        host_imports.dedup();

        let mut nodes_requiring_auth_guard: Vec<String> = self
            .nodes
            .iter()
            .filter(|node| node.security.requires_auth_guard)
            .map(|node| node.node_type.clone())
            .collect();
        nodes_requiring_auth_guard.sort();

        NodePackSecurityMetadata {
            total_nodes: self.nodes.len(),
            read_only_nodes: self
                .nodes
                .iter()
                .filter(|node| node.security.read_only)
                .count(),
            state_changing_nodes: self
                .nodes
                .iter()
                .filter(|node| !node.security.read_only)
                .count(),
            nodes_requiring_auth_guard,
            host_imports,
        }
    }

    /// Structural validation that does not depend on the built-in node
    /// catalogue. Registry validation additionally checks node types,
    /// categories, gas costs, host imports and WIT availability.
    pub fn validate(&self) -> CanvasResult<()> {
        if self.schema != NODE_PACK_SCHEMA {
            return Err(CanvasError::Validation(format!(
                "Unsupported node-pack schema '{}', expected '{}'",
                self.schema, NODE_PACK_SCHEMA
            )));
        }
        validate_pack_name(&self.name)?;
        validate_version(&self.version)?;
        if self.description.trim().is_empty() {
            return Err(CanvasError::Validation(
                "Node pack description must not be empty".to_string(),
            ));
        }
        if self.wit_dependencies.is_empty() {
            return Err(CanvasError::Validation(
                "Node pack must declare at least one WIT dependency".to_string(),
            ));
        }
        for dependency in &self.wit_dependencies {
            validate_wit_dependency(dependency)?;
        }
        if self.nodes.is_empty() {
            return Err(CanvasError::Validation(
                "Node pack must declare at least one node".to_string(),
            ));
        }

        let mut seen = BTreeSet::new();
        for node in &self.nodes {
            if node.node_type.trim().is_empty() {
                return Err(CanvasError::Validation(
                    "Node pack contains a node with an empty type".to_string(),
                ));
            }
            if node.category.trim().is_empty() {
                return Err(CanvasError::Validation(format!(
                    "Node '{}' has an empty category",
                    node.node_type
                )));
            }
            if !seen.insert(node.node_type.as_str()) {
                return Err(CanvasError::Validation(format!(
                    "Node pack declares node type '{}' more than once",
                    node.node_type
                )));
            }
            for import in &node.imports {
                if !import.starts_with("env.") || import.len() <= "env.".len() {
                    return Err(CanvasError::Validation(format!(
                        "Node '{}' has invalid host import '{}'; expected env.<function>",
                        node.node_type, import
                    )));
                }
            }
            if node.security.read_only && node.security.requires_auth_guard {
                return Err(CanvasError::Validation(format!(
                    "Node '{}' is marked read-only but requires an auth guard",
                    node.node_type
                )));
            }
        }

        Ok(())
    }
}

impl NodePackLock {
    /// Canonical JSON value used for hashing and deterministic file output.
    pub fn canonical_value(&self) -> CanvasResult<serde_json::Value> {
        let value = serde_json::to_value(self).map_err(CanvasError::Serialization)?;
        Ok(canonicalize_json_value(&value))
    }

    pub fn hash(&self) -> CanvasResult<String> {
        hash_value_prefixed(&self.canonical_value()?)
    }

    /// Structural validation of a lock file. Registry validation additionally
    /// checks each entry against the pinned pack manifest and its hash.
    pub fn validate_structure(&self) -> CanvasResult<()> {
        if self.schema != NODE_PACK_LOCK_SCHEMA {
            return Err(CanvasError::Validation(format!(
                "Unsupported node-pack lock schema '{}', expected '{}'",
                self.schema, NODE_PACK_LOCK_SCHEMA
            )));
        }

        let mut seen = BTreeSet::new();
        let mut previous_name: Option<&str> = None;
        for entry in &self.packs {
            validate_pack_name(&entry.name)?;
            validate_version(&entry.version)?;
            if !is_sha256_hash(&entry.manifest_hash) {
                return Err(CanvasError::Validation(format!(
                    "Node-pack lock entry '{}' has invalid manifest hash '{}'",
                    entry.name, entry.manifest_hash
                )));
            }
            if entry.nodes.is_empty() {
                return Err(CanvasError::Validation(format!(
                    "Node-pack lock entry '{}' lists no nodes",
                    entry.name
                )));
            }
            if let Some(previous) = previous_name {
                if previous >= entry.name.as_str() {
                    return Err(CanvasError::Validation(
                        "Node-pack lock entries must be sorted by unique pack name".to_string(),
                    ));
                }
            }
            if !seen.insert(entry.name.as_str()) {
                return Err(CanvasError::Validation(format!(
                    "Node-pack lock lists '{}' more than once",
                    entry.name
                )));
            }
            previous_name = Some(entry.name.as_str());
        }

        Ok(())
    }
}

fn validate_pack_name(name: &str) -> CanvasResult<()> {
    let valid = name
        .strip_prefix('@')
        .and_then(|rest| rest.split_once('/'))
        .map(|(scope, package)| {
            let valid_part = |part: &str| {
                !part.is_empty()
                    && part
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            };
            valid_part(scope) && valid_part(package)
        })
        .unwrap_or(false);
    if valid {
        Ok(())
    } else {
        Err(CanvasError::Validation(format!(
            "Invalid node-pack name '{}'; expected @scope/name with lowercase letters, digits and hyphens",
            name
        )))
    }
}

fn validate_version(version: &str) -> CanvasResult<()> {
    let parts: Vec<&str> = version.split('.').collect();
    let valid = parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()));
    if valid {
        Ok(())
    } else {
        Err(CanvasError::Validation(format!(
            "Invalid version '{}'; expected MAJOR.MINOR.PATCH",
            version
        )))
    }
}

fn validate_wit_dependency(dependency: &str) -> CanvasResult<()> {
    let (package, version) = dependency.split_once('@').ok_or_else(|| {
        CanvasError::Validation(format!(
            "Invalid WIT dependency '{}'; expected namespace:name@version",
            dependency
        ))
    })?;
    let (namespace, name) = package.split_once(':').ok_or_else(|| {
        CanvasError::Validation(format!(
            "Invalid WIT dependency '{}'; expected namespace:name@version",
            dependency
        ))
    })?;
    let valid_part = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    };
    if !valid_part(namespace) || !valid_part(name) {
        return Err(CanvasError::Validation(format!(
            "Invalid WIT dependency '{}'; expected namespace:name@version",
            dependency
        )));
    }
    validate_version(version)
}

fn is_sha256_hash(value: &str) -> bool {
    value
        .strip_prefix("sha256:")
        .map(|hex_part| hex_part.len() == 64 && hex_part.chars().all(|c| c.is_ascii_hexdigit()))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_manifest() -> NodePackManifest {
        NodePackManifest {
            schema: NODE_PACK_SCHEMA.to_string(),
            name: "@canvas/sample".to_string(),
            version: "1.2.3".to_string(),
            description: "Sample pack".to_string(),
            wit_dependencies: vec!["baals:contract@1.0.0".to_string()],
            nodes: vec![NodePackNode {
                node_type: "Add".to_string(),
                category: "Arithmetic".to_string(),
                gas: 3,
                imports: vec![],
                security: NodeSecurity {
                    read_only: true,
                    requires_auth_guard: false,
                },
            }],
        }
    }

    #[test]
    fn manifest_roundtrips_through_json() {
        let manifest = sample_manifest();
        manifest.validate().unwrap();
        let json = serde_json::to_string(&manifest).unwrap();
        assert!(json.contains("\"type\":\"Add\""));
        let parsed = NodePackManifest::from_json_str(&json).unwrap();
        assert_eq!(parsed, manifest);
    }

    #[test]
    fn manifest_hash_ignores_input_key_order() {
        let manifest = sample_manifest();
        let reordered = NodePackManifest::from_json_str(
            r#"{
                "nodes": [{
                    "security": { "requires_auth_guard": false, "read_only": true },
                    "imports": [],
                    "gas": 3,
                    "category": "Arithmetic",
                    "type": "Add"
                }],
                "wit_dependencies": ["baals:contract@1.0.0"],
                "description": "Sample pack",
                "version": "1.2.3",
                "name": "@canvas/sample",
                "schema": "canvas.nodepack.v1"
            }"#,
        )
        .unwrap();
        assert_eq!(
            manifest.manifest_hash().unwrap(),
            reordered.manifest_hash().unwrap()
        );
    }

    #[test]
    fn manifest_validation_rejects_structural_errors() {
        let mut bad_schema = sample_manifest();
        bad_schema.schema = "canvas.nodepack.v0".to_string();
        assert!(bad_schema.validate().is_err());

        let mut bad_name = sample_manifest();
        bad_name.name = "core".to_string();
        assert!(bad_name.validate().is_err());

        let mut bad_version = sample_manifest();
        bad_version.version = "1.0".to_string();
        assert!(bad_version.validate().is_err());

        let mut no_wit = sample_manifest();
        no_wit.wit_dependencies.clear();
        assert!(no_wit.validate().is_err());

        let mut bad_wit = sample_manifest();
        bad_wit.wit_dependencies = vec!["baals-contract".to_string()];
        assert!(bad_wit.validate().is_err());

        let mut duplicate = sample_manifest();
        let node = duplicate.nodes[0].clone();
        duplicate.nodes.push(node);
        assert!(duplicate.validate().is_err());

        let mut bad_import = sample_manifest();
        bad_import.nodes[0].imports = vec!["baals_storage_read".to_string()];
        assert!(bad_import.validate().is_err());

        let mut contradictory_security = sample_manifest();
        contradictory_security.nodes[0].security.requires_auth_guard = true;
        assert!(contradictory_security.validate().is_err());
    }

    #[test]
    fn security_metadata_summarises_nodes() {
        let mut manifest = sample_manifest();
        manifest.nodes.push(NodePackNode {
            node_type: "WriteStorage".to_string(),
            category: "State".to_string(),
            gas: 200,
            imports: vec!["env.baals_storage_write".to_string()],
            security: NodeSecurity {
                read_only: false,
                requires_auth_guard: true,
            },
        });
        let metadata = manifest.security_metadata();
        assert_eq!(metadata.total_nodes, 2);
        assert_eq!(metadata.read_only_nodes, 1);
        assert_eq!(metadata.state_changing_nodes, 1);
        assert_eq!(metadata.nodes_requiring_auth_guard, vec!["WriteStorage"]);
        assert_eq!(metadata.host_imports, vec!["env.baals_storage_write"]);
    }
}
