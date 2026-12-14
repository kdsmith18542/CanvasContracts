//! Node-pack registry: versioned manifests, validation, resolution and lock files.
//!
//! A node pack describes a set of built-in graph nodes together with their gas
//! costs, BaaLS host imports, WIT dependencies and security metadata. Official
//! packs live under `node-packs/`; artifact bundles pin the packs they use in
//! `node-pack.lock` so a build's node catalogue is auditable.

pub mod manifest;
pub mod registry;
pub mod resolver;

pub use manifest::{
    NodePackLock, NodePackLockEntry, NodePackManifest, NodePackNode, NodePackSecurityMetadata,
    NodeSecurity, NODE_PACK_LOCK_SCHEMA, NODE_PACK_SCHEMA,
};
pub use registry::{NodePackRegistry, RegisteredNodePack, OFFICIAL_NODE_PACKS};
pub use resolver::{resolve_lock, resolve_lock_for_graph};
