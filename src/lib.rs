//! Canvas Contracts - Visual Smart Contract Development Platform
//!
//! This library provides the core functionality for building, compiling, and executing
//! visual smart contracts using WebAssembly.

// ── Core modules ─────────────────────────────────────────────────────
pub mod abi;
pub mod adapter;
pub mod artifact;
pub mod baals;
pub mod ccl;
pub mod chrononode;
pub mod compiler;
pub mod config;
pub mod core;
pub mod debugger;
pub mod error;
pub mod evm;
pub mod fuzz;
pub mod node_packs;
pub mod nodes;
pub mod proof;
pub mod release;
pub mod timestamp;
pub mod tls;
pub mod types;
pub mod wasm;

// ── Ungated modules ──────────────────────────────────────────────────
pub mod ai;
pub mod community;
pub mod deployment;
pub mod marketplace;
pub mod monitoring;
pub mod optimization;
pub mod sdk;
pub mod validation;

// NOTE: Removed the separate src/validator.rs — consolidated on compiler::Validator.

pub use error::{CanvasError, CanvasResult};
pub use serde::{Deserialize, Serialize};
pub use types::*;

pub use adapter::{
    create_chrononode_client, BaaLSAdapter, ChronoNodeClient, HttpChronoNodeClient, LedgerAdapter,
    MockChronoNodeClient, RuntimeInfo,
};
pub use artifact::{
    build_artifact_bundle, inspect_artifact_manifest, sign_artifact_manifest,
    verify_artifact_manifest, verify_artifact_manifest_upgrade,
    verify_artifact_manifest_with_trust, CoreCheckReport, CoreIrReport, SignatureStatus,
    TrustedSigners, CORE_CHECK_SCHEMA,
};
pub use baals::{create_client, sign_payload, BaalsClient, MockBaalsClient};
pub use chrononode::{
    resolve_archive_chrononode_url, submit_artifact_bundle, validate_content_hash_format,
    ArchiveSubmitResult,
};
/// Re-export commonly used types
pub use compiler::Compiler;
pub use debugger::{DebugConfig, DebugSession, DebuggerUtils};
pub use node_packs::{
    resolve_lock_for_graph, NodePackLock, NodePackManifest, NodePackRegistry, RegisteredNodePack,
};
pub use nodes::{Node, NodeContext, NodeDefinition, NodeRegistry};
pub use release::{
    build_release_manifest, release_signing_payload, sign_release_manifest,
    sign_release_manifest_file, validate_release_manifest, verify_release_manifest,
    verify_release_manifest_with_trust, ReleaseFile, ReleaseManifest, ReleaseVerifyOutput,
    RELEASE_MANIFEST_SCHEMA,
};
pub use validation::{
    baals_wasm_v1_profile, inspect_wasm, print_wat, validate_wasm_against_profile, RuntimeProfile,
    WasmInspection, WasmValidationReport,
};
pub use wasm::{WasmModule, WasmRuntime};

/// Version information
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const NAME: &str = env!("CARGO_PKG_NAME");

/// Initialize the Canvas Contracts library
pub fn init() -> CanvasResult<()> {
    log::info!("Initializing Canvas Contracts v{}", VERSION);
    tls::ensure_crypto_provider();
    Ok(())
}

/// Get library information
pub fn info() -> LibraryInfo {
    LibraryInfo {
        name: NAME.to_string(),
        version: VERSION.to_string(),
        description: "Visual smart contract development platform".to_string(),
    }
}

/// Library information structure
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryInfo {
    pub name: String,
    pub version: String,
    pub description: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_init() {
        assert!(init().is_ok());
    }

    #[test]
    fn test_info() {
        let info = info();
        assert_eq!(info.name, "canvas-contracts");
        assert!(!info.version.is_empty());
        assert!(!info.description.is_empty());
    }
}
