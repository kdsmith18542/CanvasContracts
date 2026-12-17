//! Canvas Contracts - Main Application Entry Point

use clap::{CommandFactory, Parser, Subcommand};
use log::{error, info, warn};
use std::path::Path;

use canvas_contracts::{
    abi::{
        generate_wit_package, generate_wit_package_from_graph, hash_wit_package,
        validate_wit_package,
    },
    artifact::{
        build_artifact_bundle, generate_signer,
        hash::{canonical_graph_hash, hash_bytes_prefixed, GRAPH_CANONICALIZATION},
        inspect_artifact_manifest,
        manifest::ContractManifest,
        sign_artifact_bundle, verify_artifact_manifest_upgrade,
        verify_artifact_manifest_with_trust, SignatureCheck, SignatureStatus, TrustedSigners,
    },
    ccl::{
        analyze_specs as analyze_ccl_specs, analyze_value_flow as analyze_ccl_value_flow,
        graph_to_ccl, parse_contract, value_flow::LimitStatus, SpecStatus,
    },
    chrononode::{
        resolve_archive_chrononode_url, submit_artifact_bundle, validate_content_hash_format,
    },
    compiler::{Compiler, GraphExecutor},
    config::{Config, ConfigManager},
    core::{
        lean_checker::{locate_core_cli, run_lean_checker},
        schema::check_schema_compatibility,
        wasm_backend::compile_core_contract,
        CoreContract,
    },
    deployment::{
        build_deployment_plan, DeploymentConfig, DeploymentPlan, RolloutManager, RolloutMode,
        RolloutReceipt, RolloutSlot, RolloutState, StagedRollout,
    },
    error::{CanvasError, CanvasResult},
    evm::{
        build_evm_artifact, compile_core_to_solidity, compile_graph_to_solidity,
        deploy_evm_artifact, package_evm_artifact, parse_wei_amount, plan_evm_deployment,
        sign_evm_build, sign_evm_deployment_receipt, verify_evm_artifact,
        verify_evm_build_with_trust, verify_evm_deployment_receipt, EvmArtifactInput,
        EvmCompilation, EvmDeployOptions, EvmReceiptVerifyOptions, EvmSolcCompiler,
        EVM_ARTIFACT_CORE_CBOR_FILE, EVM_ARTIFACT_CORE_JSON_FILE, EVM_ARTIFACT_MANIFEST_FILE,
        EVM_ARTIFACT_SCHEMA, EVM_BACKEND_SCHEMA, EVM_BUILD_MANIFEST_FILE, EVM_BUILD_REPORT_SCHEMA,
        EVM_BUILD_SCHEMA, EVM_BUILD_SIG_FILE, EVM_RECEIPT_SIG_FILE, SOLIDITY_PRAGMA,
    },
    info as lib_info, init,
    monitoring::{PerformanceProfiler, ProfileSummary},
    node_packs::{resolve_lock_for_graph, NodePackManifest, NodePackRegistry},
    nodes::{builtin_node_definitions, NodeRegistry},
    release::{
        build_release_manifest, sign_release_manifest_file, verify_release_manifest_with_trust,
        ReleaseManifest,
    },
    types::{ExecutionContext, VisualGraph},
    validation::{baals_wasm_v1_profile, inspect_wasm, print_wat, validate_wasm_against_profile},
};

#[derive(Parser)]
#[command(name = "canvas-contracts")]
#[command(about = "Visual Smart Contract Development Platform")]
#[command(version = env!("CARGO_PKG_VERSION"))]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,

    /// Configuration file path
    #[arg(short, long, default_value = "config.toml")]
    config: String,

    /// Enable debug logging
    #[arg(short, long)]
    debug: bool,

    /// Log level
    #[arg(short, long, default_value = "info")]
    log_level: String,
}

#[derive(Subcommand)]
enum Commands {
    /// Compile a visual contract to WASM
    Compile {
        /// Input graph file
        #[arg(short, long)]
        input: String,

        /// Output WASM file
        #[arg(short, long)]
        output: String,

        /// Enable optimization
        #[arg(short = 'O', long)]
        optimize: bool,
    },

    /// Run a contract simulation
    Simulate {
        /// Contract WASM file
        #[arg(short, long)]
        contract: Option<String>,

        /// Graph JSON file (compile + simulate in one step)
        #[arg(long)]
        graph: Option<String>,

        /// Input data file (JSON)
        #[arg(short = 'd', long)]
        input: Option<String>,

        /// Gas limit
        #[arg(short, long, default_value = "1000000")]
        gas_limit: u64,

        /// Handler/method name to invoke on the contract (default main)
        #[arg(long, default_value = "main")]
        method: String,

        /// Handler argument as JSON (repeatable): string -> text bytes, bool,
        /// non-negative integer -> u128 LE, negative integer -> i128 LE, or an
        /// object {"type":"uint"|"int"|"bool"|"text"|"address"|"bytes","value":...}
        #[arg(long = "arg")]
        args: Vec<String>,

        /// Storage JSON file mapping hex keys to hex values (seeds storage)
        #[arg(long)]
        storage: Option<String>,

        /// Emit the simulation result as JSON on stdout
        #[arg(long, default_value_t = false)]
        json: bool,
    },

    /// Deploy a contract to BaaLS
    Deploy {
        /// Contract WASM file (legacy path; prefer --manifest)
        #[arg(short, long)]
        contract: Option<String>,

        /// Path to artifact manifest (canvas.contract.json)
        #[arg(long)]
        manifest: Option<String>,

        /// Constructor arguments (JSON)
        #[arg(short, long)]
        args: Option<String>,

        /// Private key file (must be mode 600). Key sources, in order:
        /// --key, --key-env, CANVAS_PRIVATE_KEY, then a no-echo prompt when
        /// run from a terminal
        #[arg(short, long)]
        key: Option<String>,

        /// Name of an environment variable holding the private key
        #[arg(long = "key-env")]
        key_env: Option<String>,

        /// Trusted signers file; when given (or CANVAS_TRUSTED_SIGNERS is set),
        /// the bundle must carry a valid Ed25519 + ML-DSA-65 signature from one
        /// of them
        #[arg(long)]
        trusted_signers: Option<String>,
    },

    /// Not available in the CLI: prints how to start the desktop editor and exits with an error
    Editor {
        /// Port for the editor server
        #[arg(short, long, default_value = "3000")]
        port: u16,

        /// Host address
        #[arg(long, default_value = "localhost")]
        host: String,
    },

    /// Show application information
    Info,

    /// Validate a visual graph
    Validate {
        /// Input graph file
        #[arg(short, long)]
        input: String,
    },

    /// Build and verify contract artifacts
    Artifact {
        #[command(subcommand)]
        action: ArtifactCommands,
    },

    /// Validate and inspect WASM modules
    Wasm {
        #[command(subcommand)]
        action: WasmCommands,
    },

    /// Generate and validate WIT ABI packages
    Wit {
        #[command(subcommand)]
        action: WitCommands,
    },

    /// Submit and verify archived bundles with ChronoNode
    Archive {
        #[command(subcommand)]
        action: ArchiveCommands,
    },

    /// Inspect, validate and resolve node packs
    Nodepack {
        #[command(subcommand)]
        action: NodepackCommands,
    },

    /// Format CCL text contracts and migrate legacy graphs to CCL text
    Ccl {
        #[command(subcommand)]
        action: CclCommands,
    },

    /// Compile a graph or CCL contract to prototype EVM Solidity source
    Evm {
        #[command(subcommand)]
        action: EvmCommands,
    },

    /// Create, sign, verify and inspect signed release manifests
    Release {
        #[command(subcommand)]
        action: ReleaseCommands,
    },

    /// Validate deployment configuration and emit a local deployment plan
    Deployment {
        #[command(subcommand)]
        action: DeploymentCommands,
    },

    /// Profile real local operations with the monitoring module
    Monitor {
        #[command(subcommand)]
        action: MonitorCommands,
    },
}

// Clap subcommands keep typed flag fields; boxing them would complicate the
// generated parser. The deploy variant intentionally holds the most options.
#[allow(clippy::large_enum_variant)]
#[derive(Subcommand)]
enum EvmCommands {
    /// Lower a graph or CCL contract and write prototype Solidity source
    Compile {
        /// Input file: canvas graph JSON by default, or CCL text with --ccl
        #[arg(short, long)]
        input: String,
        /// Output Solidity source file
        #[arg(short, long)]
        out: String,
        /// Interpret the input as CCL text instead of a graph JSON file
        #[arg(long, default_value_t = false)]
        ccl: bool,
        /// Emit a JSON report (hashes, contract name, source size) on stdout
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Package Solidity source and canonical CoreIR into a verifiable artifact directory
    Package {
        /// Input file: canvas graph JSON by default, or CCL text with --ccl
        #[arg(short, long)]
        input: String,
        /// Output artifact directory (must not exist or be empty)
        #[arg(short, long)]
        out: String,
        /// Interpret the input as CCL text instead of a graph JSON file
        #[arg(long, default_value_t = false)]
        ccl: bool,
        /// Emit a JSON packaging report on stdout
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Verify an EVM artifact manifest by recomputing files, CoreIR bytes and Solidity source
    Verify {
        /// Path to canvas.evm-artifact.json inside the artifact directory
        #[arg(short, long)]
        manifest: String,
        /// Emit a `canvas.evm-artifact-verify.v1` JSON report on stdout
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Package source plus pinned-solc ABI and creation/runtime bytecode
    Build {
        /// Input file: canvas graph JSON by default, or CCL text with --ccl
        #[arg(short, long)]
        input: String,
        /// Output build directory (must not exist or be empty)
        #[arg(short, long)]
        out: String,
        /// Interpret the input as CCL text instead of a graph JSON file
        #[arg(long, default_value_t = false)]
        ccl: bool,
        /// Node solc helper script (defaults to CANVAS_EVM_SOLC_SCRIPT or frontend/scripts/evm_solc.cjs)
        #[arg(long)]
        solc_script: Option<String>,
        /// Emit a `canvas.evm-build-report.v1` JSON report on stdout
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Verify solc ABI/bytecode outputs by source verification and recompilation
    VerifyBuild {
        /// Path to canvas.evm-build.json inside the build directory
        #[arg(short, long)]
        manifest: String,
        /// Node solc helper script (defaults to CANVAS_EVM_SOLC_SCRIPT or frontend/scripts/evm_solc.cjs)
        #[arg(long)]
        solc_script: Option<String>,
        /// Trusted signers policy JSON; require a valid hybrid signature from a listed signer
        #[arg(long)]
        trusted_signers: Option<String>,
        /// Emit a `canvas.evm-build-verify.v1` JSON report on stdout
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Sign a built EVM artifact manifest with Ed25519 + ML-DSA-65 (detached sidecar)
    SignBuild {
        /// Path to canvas.evm-build.json inside the build directory
        #[arg(short, long)]
        manifest: String,
        /// Ed25519 signing key file (32-byte seed or 64-byte keypair hex)
        #[arg(long)]
        key_file: Option<String>,
        /// Environment variable holding the Ed25519 signing key
        #[arg(long)]
        key_env: Option<String>,
        /// ML-DSA-65 signing key file (32-byte seed hex)
        #[arg(long)]
        pq_key_file: Option<String>,
        /// Environment variable holding the ML-DSA-65 seed
        #[arg(long)]
        pq_key_env: Option<String>,
        /// Ed25519-only signature (never satisfies --trusted-signers)
        #[arg(long, default_value_t = false)]
        classical_only: bool,
    },
    /// Deploy a built EVM artifact over JSON-RPC (EIP-1559), verify its receipt and write a receipt
    Deploy {
        /// Path to canvas.evm-build.json inside the build directory
        #[arg(short, long)]
        manifest: String,
        /// JSON-RPC endpoint URL (defaults to CANVAS_EVM_RPC_URL)
        #[arg(long)]
        rpc_url: Option<String>,
        /// Expected chain id; if set, it must match eth_chainId before signing or broadcasting
        #[arg(long)]
        chain_id: Option<u64>,
        /// Environment variable holding the secp256k1 private key (avoid passing keys in argv)
        #[arg(long)]
        private_key_env: Option<String>,
        /// File holding the secp256k1 private key (0x-prefixed 32-byte hex)
        #[arg(long)]
        private_key_file: Option<String>,
        /// Nonce override (default: eth_getTransactionCount at "pending")
        #[arg(long)]
        nonce: Option<u64>,
        /// Gas limit override (default: eth_estimateGas for the creation bytecode)
        #[arg(long)]
        gas_limit: Option<u64>,
        /// EIP-1559 max fee per gas in decimal wei or 0x hex (give with --max-priority-fee-per-gas)
        #[arg(long)]
        max_fee_per_gas: Option<String>,
        /// EIP-1559 max priority fee per gas in decimal wei or 0x hex
        #[arg(long)]
        max_priority_fee_per_gas: Option<String>,
        /// Seconds to wait for a transaction receipt (default: 120)
        #[arg(long = "receipt-timeout-seconds")]
        receipt_timeout_secs: Option<u64>,
        /// Required confirmations including the receipt block (default: 1; 1 skips extra confirmation RPC calls)
        #[arg(long)]
        confirmations: Option<u64>,
        /// Wait until the receipt block is finalized and still canonical before writing the receipt
        #[arg(long, default_value_t = false)]
        finalized: bool,
        /// Seconds to wait for confirmations/finalized-block checks (default: 120)
        #[arg(long = "finality-timeout-seconds")]
        finality_timeout_secs: Option<u64>,
        /// Receipt file path (default: canvas.evm-deployment-receipt.json in the build directory)
        #[arg(long)]
        receipt_out: Option<String>,
        /// Trusted signers policy JSON; require a valid hybrid build signature before deploying
        #[arg(long)]
        trusted_signers: Option<String>,
        /// Node solc helper script (defaults to CANVAS_EVM_SOLC_SCRIPT or frontend/scripts/evm_solc.cjs)
        #[arg(long)]
        solc_script: Option<String>,
        /// Node EIP-1559 transaction helper (defaults to CANVAS_EVM_TX_SCRIPT or frontend/scripts/evm_tx.cjs)
        #[arg(long)]
        tx_script: Option<String>,
        /// Emit a `canvas.evm-deploy-report.v1` JSON report on stdout
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Verify a deployment receipt against a freshly verified build and optional live JSON-RPC state
    VerifyReceipt {
        /// Deployment receipt file (canvas.evm-deployment-receipt.json)
        #[arg(short, long)]
        receipt: String,
        /// Build manifest (default: canvas.evm-build.json next to the receipt)
        #[arg(short, long)]
        manifest: Option<String>,
        /// JSON-RPC endpoint for online re-verification (omit for offline checks only; no env fallback)
        #[arg(long)]
        rpc_url: Option<String>,
        /// Expected chain id; must match the receipt (and RPC when online)
        #[arg(long)]
        chain_id: Option<u64>,
        /// Require at least this many confirmations online (recorded observed/required confirmations are also enforced)
        #[arg(long)]
        confirmations: Option<u64>,
        /// Require a finalized block at/above the receipt (and any recorded finalized block) online
        #[arg(long, default_value_t = false)]
        finalized: bool,
        /// Seconds to wait for online confirmation/finality checks (default: 120)
        #[arg(long = "finality-timeout-seconds")]
        finality_timeout_secs: Option<u64>,
        /// Node solc helper script for build verification (defaults to CANVAS_EVM_SOLC_SCRIPT or frontend/scripts/evm_solc.cjs)
        #[arg(long)]
        solc_script: Option<String>,
        /// Node transaction helper for offline contract-address derivation (defaults to CANVAS_EVM_TX_SCRIPT or frontend/scripts/evm_tx.cjs)
        #[arg(long)]
        tx_script: Option<String>,
        /// Trusted signers policy JSON; require a valid hybrid receipt signature from a listed signer
        #[arg(long)]
        trusted_signers: Option<String>,
        /// Emit a `canvas.evm-receipt-verify.v1` JSON report on stdout
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Sign a deployment receipt with Ed25519 + ML-DSA-65 (detached sidecar)
    SignReceipt {
        /// Deployment receipt file (canvas.evm-deployment-receipt.json)
        #[arg(short, long)]
        receipt: String,
        /// Ed25519 signing key file (32-byte seed or 64-byte keypair hex)
        #[arg(long)]
        key_file: Option<String>,
        /// Environment variable holding the Ed25519 signing key
        #[arg(long)]
        key_env: Option<String>,
        /// ML-DSA-65 signing key file (32-byte seed hex)
        #[arg(long)]
        pq_key_file: Option<String>,
        /// Environment variable holding the ML-DSA-65 seed
        #[arg(long)]
        pq_key_env: Option<String>,
        /// Ed25519-only signature (never satisfies --trusted-signers)
        #[arg(long, default_value_t = false)]
        classical_only: bool,
    },
    /// Dry-run deploying a built EVM artifact on the local ethereumjs EVM (no broadcast)
    Plan {
        /// Path to canvas.evm-build.json inside the build directory
        #[arg(short, long)]
        manifest: String,
        /// Local deployer address (defaults to the harness deployer 0x...00ee)
        #[arg(long)]
        deployer: Option<String>,
        /// Node solc helper script (defaults to CANVAS_EVM_SOLC_SCRIPT or frontend/scripts/evm_solc.cjs)
        #[arg(long)]
        solc_script: Option<String>,
        /// Node local EVM harness script (defaults to CANVAS_EVM_HARNESS_SCRIPT or frontend/scripts/evm_harness.cjs)
        #[arg(long)]
        harness_script: Option<String>,
        /// Emit a `canvas.evm-deployment-plan.v1` JSON plan on stdout
        #[arg(long, default_value_t = false)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum ReleaseCommands {
    /// Hash release files and write a `canvas.release.v1` manifest
    Manifest {
        /// Release version (for example 0.1.0)
        #[arg(long)]
        version: String,
        /// Release name
        #[arg(long, default_value = "canvas-contracts")]
        name: String,
        /// Optional target label (for example x86_64-unknown-linux-gnu)
        #[arg(long)]
        target: Option<String>,
        /// Output manifest file path; release files must be inside its directory
        #[arg(short, long)]
        out: String,
        /// Release file to include (repeatable, must be inside the manifest directory)
        #[arg(long = "file", required = true)]
        files: Vec<String>,
    },
    /// Sign a release manifest with Ed25519 + ML-DSA-65 (hybrid)
    Sign {
        /// Path to the release manifest JSON
        #[arg(short, long)]
        manifest: String,
        /// Environment variable name containing a hex Ed25519 signing key
        #[arg(long)]
        key_env: Option<String>,
        /// File (mode 600) containing a hex Ed25519 signing key
        #[arg(long)]
        key_file: Option<String>,
        /// Environment variable name containing a hex ML-DSA-65 seed (32 bytes)
        #[arg(long)]
        pq_key_env: Option<String>,
        /// File (mode 600) containing a hex ML-DSA-65 seed (32 bytes)
        #[arg(long)]
        pq_key_file: Option<String>,
        /// Sign with Ed25519 only. Such signatures never satisfy a trust policy.
        #[arg(long, default_value_t = false)]
        classical_only: bool,
    },
    /// Verify release file hashes and manifest signatures
    Verify {
        /// Path to the release manifest JSON
        #[arg(short, long)]
        manifest: String,
        /// Trusted signers file; when given (or CANVAS_TRUSTED_SIGNERS is set),
        /// a valid Ed25519 + ML-DSA-65 signature from one of them is required
        #[arg(long)]
        trusted_signers: Option<String>,
    },
    /// Print release manifest details
    Inspect {
        /// Path to the release manifest JSON
        #[arg(short, long)]
        manifest: String,
        /// Emit machine-readable JSON
        #[arg(long, default_value_t = false)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum CclCommands {
    /// Parse a CCL file and print its canonical text
    Format {
        /// Input CCL file
        #[arg(short, long)]
        input: String,
    },
    /// Compile a CCL file to a baals-wasm-v1 WASM module
    Compile {
        /// Input CCL file
        #[arg(short, long)]
        input: String,
        /// Output WASM file
        #[arg(short, long)]
        out: String,
        /// Require the Lean CoreIR checker to accept the canonical CoreIR
        #[arg(long, default_value_t = false)]
        check: bool,
        /// Emit a JSON report (hashes, size, imports, exports) on stdout
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Convert a legacy canvas graph JSON file to canonical CCL text
    Migrate {
        /// Input graph JSON file
        #[arg(short, long)]
        input: String,
        /// Also write the CCL text to this file
        #[arg(short, long)]
        out: Option<String>,
        /// Emit a JSON report (contract, hashes, text, notes) instead of text only
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Check that a new CCL contract is a storage-compatible upgrade of an older one
    CheckUpgrade {
        /// Previous (old) CCL contract file
        #[arg(long)]
        old: String,
        /// New CCL contract file
        #[arg(long)]
        new: String,
        /// Emit a machine-readable JSON report on stdout
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Run conservative static value-flow analysis on a CCL contract
    Analyze {
        /// Input CCL file
        #[arg(short, long)]
        input: String,
        /// Emit a machine-readable JSON report on stdout
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Check requires/ensures/invariant clauses with the linear-arithmetic spec checker
    Prove {
        /// Input CCL file
        #[arg(short, long)]
        input: String,
        /// Emit a machine-readable JSON report on stdout
        #[arg(long, default_value_t = false)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum ArtifactCommands {
    /// Build a verifiable artifact bundle from a graph
    Build {
        /// Input graph file
        #[arg(short, long)]
        input: String,

        /// Output directory for bundle files
        #[arg(short, long)]
        out: String,
    },
    /// Verify artifact manifest hashes and signatures against local files
    Verify {
        /// Path to canvas.contract.json (or packed .canvasbundle.tar.zst)
        #[arg(short, long)]
        manifest: String,
        /// Trusted signers file; when given (or CANVAS_TRUSTED_SIGNERS is set),
        /// a valid Ed25519 + ML-DSA-65 signature from one of them is required
        #[arg(long)]
        trusted_signers: Option<String>,
        /// Previous artifact manifest (or packed bundle) to check storage-schema
        /// upgrade compatibility against
        #[arg(long)]
        upgrade_from: Option<String>,
    },
    /// Sign artifact manifest with Ed25519 + ML-DSA-65 (hybrid)
    Sign {
        /// Path to canvas.contract.json
        #[arg(short, long)]
        manifest: String,
        /// Environment variable name containing a hex Ed25519 signing key
        #[arg(long)]
        key_env: Option<String>,
        /// File (mode 600) containing a hex Ed25519 signing key
        #[arg(long)]
        key_file: Option<String>,
        /// Environment variable name containing a hex ML-DSA-65 seed (32 bytes)
        #[arg(long)]
        pq_key_env: Option<String>,
        /// File (mode 600) containing a hex ML-DSA-65 seed (32 bytes)
        #[arg(long)]
        pq_key_file: Option<String>,
        /// Sign with Ed25519 only. Such signatures never satisfy a trust policy.
        #[arg(long, default_value_t = false)]
        classical_only: bool,
    },
    /// Generate an Ed25519 + ML-DSA-65 signing key pair and its trust entry
    Keygen {
        /// Signer name recorded in the trust entry
        #[arg(long)]
        name: String,
        /// Directory for ed25519.key, ml-dsa-65.key (mode 600) and signer.json
        #[arg(long)]
        out_dir: String,
    },
    /// Pack a bundle directory into one deterministic .canvasbundle.tar.zst
    Pack {
        /// Bundle directory (holds canvas.contract.json)
        #[arg(short, long)]
        dir: String,
        /// Output file; defaults to <dir>.canvasbundle.tar.zst next to the directory
        #[arg(short, long)]
        out: Option<String>,
    },
    /// Print artifact manifest details
    Inspect {
        /// Path to canvas.contract.json
        #[arg(short, long)]
        manifest: String,
        /// Emit machine-readable JSON
        #[arg(long, default_value_t = false)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum WasmCommands {
    /// Validate a WASM module against a runtime profile
    Validate {
        /// WASM file to validate
        #[arg(short, long)]
        wasm: String,
        /// Runtime profile name
        #[arg(short, long, default_value = "baals-wasm-v1")]
        profile: String,
        /// Optional JSON output report path
        #[arg(short, long)]
        out: Option<String>,
    },
    /// Inspect a WASM module
    Inspect {
        /// WASM file to inspect
        #[arg(short, long)]
        wasm: String,
        /// Emit machine-readable JSON report
        #[arg(long, default_value_t = false)]
        json: bool,
        /// Optional file path to write WAT disassembly
        #[arg(long)]
        wat_out: Option<String>,
    },
}

#[derive(Subcommand)]
enum WitCommands {
    /// Generate WIT package files in an output directory
    Generate {
        /// Optional source graph file for graph-driven WIT generation
        #[arg(short, long)]
        input: Option<String>,
        /// Output directory for WIT files
        #[arg(short, long)]
        out: String,
    },
    /// Validate a WIT package directory
    Validate {
        /// WIT directory to validate
        #[arg(short, long)]
        wit: String,
    },
}

#[derive(Subcommand)]
enum NodepackCommands {
    /// List the official node packs
    List {
        /// Emit machine-readable JSON
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Validate a node-pack manifest file
    Validate {
        /// Node-pack manifest JSON file
        #[arg(short, long)]
        manifest: String,
    },
    /// Resolve node packs for a graph and emit its lock file
    Lock {
        /// Input graph file
        #[arg(short, long)]
        input: String,
        /// Optional path to write node-pack.lock; prints to stdout when omitted
        #[arg(short, long)]
        out: Option<String>,
    },
}

#[derive(Subcommand)]
enum ArchiveCommands {
    /// Submit an artifact bundle file to ChronoNode
    Submit {
        /// Bundle file path (e.g. .canvasbundle.tar.zst)
        #[arg(short, long)]
        bundle: String,
        /// ChronoNode base URL (defaults to CANVAS_CHRONONODE_URL or chrononode.api_url)
        #[arg(short = 'u', long)]
        chrononode_url: Option<String>,
        /// Optional manifest to update with archive pointer fields
        #[arg(short, long)]
        manifest: Option<String>,
    },
    /// Check an archive content hash; with --fetch, download it from
    /// ChronoNode, check its bytes against the hash and verify the bundle
    Verify {
        /// Content hash in sha256:<hex> format
        #[arg(short, long)]
        content_hash: String,
        /// Download the artifact from ChronoNode and verify it
        #[arg(long, default_value_t = false)]
        fetch: bool,
        /// ChronoNode base URL for --fetch (defaults to CANVAS_CHRONONODE_URL or chrononode.api_url)
        #[arg(short = 'u', long, requires = "fetch")]
        chrononode_url: Option<String>,
        /// Local .canvasbundle.tar.zst that must be byte-identical to the archived copy
        #[arg(short, long, requires = "fetch")]
        bundle: Option<String>,
    },
}

#[derive(Subcommand)]
enum DeploymentCommands {
    /// Compile a graph and validate scaling bounds; writes no manifest or receipt
    Plan {
        /// Input graph JSON file
        #[arg(short, long)]
        input: String,
        /// Deployment name (defaults to the graph name)
        #[arg(long)]
        name: Option<String>,
        /// Initial replica count
        #[arg(long, default_value = "1")]
        replicas: u32,
        /// Minimum replica count
        #[arg(long = "min-replicas", default_value = "1")]
        min_replicas: u32,
        /// Maximum replica count
        #[arg(long = "max-replicas", default_value = "10")]
        max_replicas: u32,
        /// Emit machine-readable JSON
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Create, deploy, inspect and switch a persistent staged BaaLS rollout
    Rollout {
        #[command(subcommand)]
        action: RolloutCommands,
    },
}

#[derive(Subcommand)]
enum RolloutCommands {
    /// Register a blue/green or canary rollout without deploying anything
    Create {
        /// Rollout id used by later commands
        #[arg(long)]
        id: String,
        /// Human-readable rollout name
        #[arg(long)]
        name: String,
        /// Rollout strategy
        #[arg(long, value_enum)]
        mode: RolloutModeArg,
        /// Initial replica count
        #[arg(long, default_value = "1")]
        replicas: u32,
        /// Minimum replica count
        #[arg(long = "min-replicas", default_value = "1")]
        min_replicas: u32,
        /// Maximum replica count
        #[arg(long = "max-replicas", default_value = "10")]
        max_replicas: u32,
        /// Persistent rollout state JSON file
        #[arg(long, default_value = "rollout-state.json")]
        state: String,
        /// Emit machine-readable JSON
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Compile a graph and deploy it to a rollout slot through the real BaaLS backend
    Deploy {
        /// Rollout id
        #[arg(long)]
        id: String,
        /// Slot to deploy (`blue`/`green` for blue-green, `stable`/`canary` for canary)
        #[arg(long, value_enum)]
        slot: RolloutSlotArg,
        /// Input graph JSON file
        #[arg(short, long)]
        input: String,
        /// Constructor arguments (JSON; default null)
        #[arg(short, long)]
        args: Option<String>,
        /// Private key file (mode 600); falls back to --key-env, CANVAS_PRIVATE_KEY, or a TTY prompt
        #[arg(short, long)]
        key: Option<String>,
        /// Name of an environment variable holding the private key
        #[arg(long = "key-env")]
        key_env: Option<String>,
        /// Persistent rollout state JSON file
        #[arg(long, default_value = "rollout-state.json")]
        state: String,
        /// Emit machine-readable JSON
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// List persisted rollouts and deployed slots
    List {
        /// Persistent rollout state JSON file
        #[arg(long, default_value = "rollout-state.json")]
        state: String,
        /// Emit machine-readable JSON
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Show one rollout, its traffic split and deployment receipts
    Show {
        /// Rollout id
        #[arg(long)]
        id: String,
        /// Persistent rollout state JSON file
        #[arg(long, default_value = "rollout-state.json")]
        state: String,
        /// Emit machine-readable JSON
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Point active traffic at a deployed slot (records routing metadata only)
    Activate {
        /// Rollout id
        #[arg(long)]
        id: String,
        /// Deployed slot to make active
        #[arg(long, value_enum)]
        slot: RolloutSlotArg,
        /// Persistent rollout state JSON file
        #[arg(long, default_value = "rollout-state.json")]
        state: String,
        /// Emit machine-readable JSON
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Roll back to the other deployed blue/green slot or the stable canary slot
    Rollback {
        /// Rollout id
        #[arg(long)]
        id: String,
        /// Persistent rollout state JSON file
        #[arg(long, default_value = "rollout-state.json")]
        state: String,
        /// Emit machine-readable JSON
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Record a canary traffic split after both slots are deployed (metadata only)
    Split {
        /// Rollout id
        #[arg(long)]
        id: String,
        /// Percentage routed to `stable` (must total 100 with --canary)
        #[arg(long)]
        stable: f64,
        /// Percentage routed to `canary` (must total 100 with --stable)
        #[arg(long)]
        canary: f64,
        /// Persistent rollout state JSON file
        #[arg(long, default_value = "rollout-state.json")]
        state: String,
        /// Emit machine-readable JSON
        #[arg(long, default_value_t = false)]
        json: bool,
    },
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
enum RolloutModeArg {
    #[value(name = "blue-green", alias = "blue_green", alias = "bluegreen")]
    BlueGreen,
    Canary,
}

impl From<RolloutModeArg> for RolloutMode {
    fn from(value: RolloutModeArg) -> Self {
        match value {
            RolloutModeArg::BlueGreen => RolloutMode::BlueGreen,
            RolloutModeArg::Canary => RolloutMode::Canary,
        }
    }
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
enum RolloutSlotArg {
    Blue,
    Green,
    Stable,
    Canary,
}

impl From<RolloutSlotArg> for RolloutSlot {
    fn from(value: RolloutSlotArg) -> Self {
        match value {
            RolloutSlotArg::Blue => RolloutSlot::Blue,
            RolloutSlotArg::Green => RolloutSlot::Green,
            RolloutSlotArg::Stable => RolloutSlot::Stable,
            RolloutSlotArg::Canary => RolloutSlot::Canary,
        }
    }
}

#[derive(Subcommand)]
enum MonitorCommands {
    /// Compile a graph under PerformanceProfiler and report real measured metrics
    Profile {
        /// Input graph JSON file
        #[arg(short, long)]
        input: String,
        /// Emit machine-readable JSON
        #[arg(long, default_value_t = false)]
        json: bool,
    },
}

fn main() -> CanvasResult<()> {
    let cli = Cli::parse();

    // Set up logging first, before anything that might log
    let log_level = if cli.debug { "debug" } else { &cli.log_level };
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(log_level)).init();

    // Initialize the library (no longer calls env_logger::init)
    init()?;

    info!("Starting Canvas Contracts v{}", env!("CARGO_PKG_VERSION"));

    // Load configuration
    let config_path = std::path::PathBuf::from(&cli.config);
    let config_manager = ConfigManager::new(config_path)?;

    match &cli.command {
        Some(Commands::Compile {
            input,
            output,
            optimize,
        }) => compile_contract(input, output, *optimize, &config_manager)?,

        Some(Commands::Simulate {
            contract,
            graph,
            input,
            gas_limit,
            method,
            args,
            storage,
            json,
        }) => {
            if let Some(graph_path) = graph {
                if method != "main" || !args.is_empty() || storage.is_some() || *json {
                    return Err(CanvasError::Config(
                        "--method, --arg, --storage and --json apply to --contract simulation, not --graph"
                            .to_string(),
                    ));
                }
                simulate_graph(graph_path, input.as_deref(), *gas_limit, &config_manager)?
            } else if let Some(contract_path) = contract {
                simulate_contract(
                    contract_path,
                    input.as_deref(),
                    method,
                    args,
                    storage.as_deref(),
                    *gas_limit,
                    *json,
                    &config_manager,
                )?
            } else {
                return Err(CanvasError::Config(
                    "Either --contract or --graph must be provided".to_string(),
                ));
            }
        }

        Some(Commands::Deploy {
            contract,
            manifest,
            args,
            key,
            key_env,
            trusted_signers,
        }) => deploy_contract(
            contract.as_deref(),
            manifest.as_deref(),
            args.as_deref(),
            key.as_deref(),
            key_env.as_deref(),
            trusted_signers.as_deref(),
            &config_manager,
        )?,

        Some(Commands::Editor { port, host }) => start_editor(*port, host)?,

        Some(Commands::Info) => show_info()?,

        Some(Commands::Validate { input }) => validate_graph(input, &config_manager)?,

        Some(Commands::Artifact { action }) => match action {
            ArtifactCommands::Build { input, out } => {
                build_artifact(input, out, &config_manager)?;
            }
            ArtifactCommands::Verify {
                manifest,
                trusted_signers,
                upgrade_from,
            } => {
                verify_artifact(
                    manifest,
                    trusted_signers.as_deref(),
                    upgrade_from.as_deref(),
                )?;
            }
            ArtifactCommands::Sign {
                manifest,
                key_env,
                key_file,
                pq_key_env,
                pq_key_file,
                classical_only,
            } => {
                sign_artifact(
                    manifest,
                    SigningKeySource {
                        env: key_env.as_deref(),
                        file: key_file.as_deref(),
                    },
                    SigningKeySource {
                        env: pq_key_env.as_deref(),
                        file: pq_key_file.as_deref(),
                    },
                    *classical_only,
                )?;
            }
            ArtifactCommands::Keygen { name, out_dir } => {
                keygen_artifact(name, out_dir)?;
            }
            ArtifactCommands::Pack { dir, out } => {
                artifact_pack(dir, out.as_deref())?;
            }
            ArtifactCommands::Inspect { manifest, json } => {
                inspect_artifact(manifest, *json)?;
            }
        },

        Some(Commands::Wasm { action }) => match action {
            WasmCommands::Validate { wasm, profile, out } => {
                wasm_validate(wasm, profile, out.as_deref())?;
            }
            WasmCommands::Inspect {
                wasm,
                json,
                wat_out,
            } => {
                wasm_inspect(wasm, *json, wat_out.as_deref())?;
            }
        },

        Some(Commands::Wit { action }) => match action {
            WitCommands::Generate { input, out } => {
                wit_generate(input.as_deref(), out)?;
            }
            WitCommands::Validate { wit } => {
                wit_validate(wit)?;
            }
        },

        Some(Commands::Archive { action }) => match action {
            ArchiveCommands::Submit {
                bundle,
                chrononode_url,
                manifest,
            } => {
                archive_submit(
                    bundle,
                    chrononode_url.as_deref(),
                    manifest.as_deref(),
                    config_manager.config(),
                )?;
            }
            ArchiveCommands::Verify {
                content_hash,
                fetch,
                chrononode_url,
                bundle,
            } => {
                archive_verify(
                    content_hash,
                    *fetch,
                    chrononode_url.as_deref(),
                    bundle.as_deref(),
                    config_manager.config(),
                )?;
            }
        },

        Some(Commands::Nodepack { action }) => match action {
            NodepackCommands::List { json } => nodepack_list(*json)?,
            NodepackCommands::Validate { manifest } => nodepack_validate(manifest)?,
            NodepackCommands::Lock { input, out } => {
                nodepack_lock(input, out.as_deref())?;
            }
        },

        Some(Commands::Ccl { action }) => match action {
            CclCommands::Format { input } => ccl_format(input)?,
            CclCommands::Compile {
                input,
                out,
                check,
                json,
            } => ccl_compile(input, out, *check, *json, &config_manager)?,
            CclCommands::Migrate { input, out, json } => {
                ccl_migrate(input, out.as_deref(), *json)?;
            }
            CclCommands::CheckUpgrade { old, new, json } => {
                ccl_check_upgrade(old, new, *json)?;
            }
            CclCommands::Analyze { input, json } => {
                ccl_analyze(input, *json)?;
            }
            CclCommands::Prove { input, json } => {
                ccl_prove(input, *json)?;
            }
        },

        Some(Commands::Evm { action }) => match action {
            EvmCommands::Compile {
                input,
                out,
                ccl,
                json,
            } => evm_compile(input, out, *ccl, *json, &config_manager)?,
            EvmCommands::Package {
                input,
                out,
                ccl,
                json,
            } => evm_package(input, out, *ccl, *json, &config_manager)?,
            EvmCommands::Verify { manifest, json } => evm_verify(manifest, *json)?,
            EvmCommands::Build {
                input,
                out,
                ccl,
                solc_script,
                json,
            } => evm_build(
                input,
                out,
                *ccl,
                solc_script.as_deref(),
                *json,
                &config_manager,
            )?,
            EvmCommands::VerifyBuild {
                manifest,
                solc_script,
                trusted_signers,
                json,
            } => evm_verify_build(
                manifest,
                solc_script.as_deref(),
                trusted_signers.as_deref(),
                *json,
            )?,
            EvmCommands::SignBuild {
                manifest,
                key_file,
                key_env,
                pq_key_file,
                pq_key_env,
                classical_only,
            } => evm_sign_build(
                manifest,
                SigningKeySource {
                    env: key_env.as_deref(),
                    file: key_file.as_deref(),
                },
                SigningKeySource {
                    env: pq_key_env.as_deref(),
                    file: pq_key_file.as_deref(),
                },
                *classical_only,
            )?,
            EvmCommands::Deploy {
                manifest,
                rpc_url,
                chain_id,
                private_key_env,
                private_key_file,
                nonce,
                gas_limit,
                max_fee_per_gas,
                max_priority_fee_per_gas,
                receipt_timeout_secs,
                confirmations,
                finalized,
                finality_timeout_secs,
                receipt_out,
                trusted_signers,
                solc_script,
                tx_script,
                json,
            } => {
                let max_fee_per_gas = max_fee_per_gas
                    .as_deref()
                    .map(parse_wei_amount)
                    .transpose()?;
                let max_priority_fee_per_gas = max_priority_fee_per_gas
                    .as_deref()
                    .map(parse_wei_amount)
                    .transpose()?;
                evm_deploy(
                    manifest,
                    EvmDeployOptions {
                        rpc_url: rpc_url.clone(),
                        chain_id: *chain_id,
                        private_key_env: private_key_env.clone(),
                        private_key_file: private_key_file.clone(),
                        nonce: *nonce,
                        gas_limit: *gas_limit,
                        max_fee_per_gas,
                        max_priority_fee_per_gas,
                        receipt_timeout_secs: *receipt_timeout_secs,
                        confirmations: *confirmations,
                        finalized: *finalized,
                        finality_timeout_secs: *finality_timeout_secs,
                        receipt_out: receipt_out.as_deref().map(std::path::PathBuf::from),
                        solc_script: solc_script.clone(),
                        tx_script: tx_script.clone(),
                    },
                    trusted_signers.as_deref(),
                    *json,
                )?
            }
            EvmCommands::VerifyReceipt {
                receipt,
                manifest,
                rpc_url,
                chain_id,
                confirmations,
                finalized,
                finality_timeout_secs,
                solc_script,
                tx_script,
                trusted_signers,
                json,
            } => {
                let trusted_signers = load_trusted_signers(trusted_signers.as_deref())?;
                evm_verify_receipt(
                    receipt,
                    EvmReceiptVerifyOptions {
                        manifest: manifest.clone(),
                        rpc_url: rpc_url.clone(),
                        chain_id: *chain_id,
                        confirmations: *confirmations,
                        finalized: *finalized,
                        finality_timeout_secs: *finality_timeout_secs,
                        solc_script: solc_script.clone(),
                        tx_script: tx_script.clone(),
                        trusted_signers,
                    },
                    *json,
                )?
            }
            EvmCommands::SignReceipt {
                receipt,
                key_file,
                key_env,
                pq_key_file,
                pq_key_env,
                classical_only,
            } => evm_sign_receipt(
                receipt,
                SigningKeySource {
                    env: key_env.as_deref(),
                    file: key_file.as_deref(),
                },
                SigningKeySource {
                    env: pq_key_env.as_deref(),
                    file: pq_key_file.as_deref(),
                },
                *classical_only,
            )?,
            EvmCommands::Plan {
                manifest,
                deployer,
                solc_script,
                harness_script,
                json,
            } => evm_plan(
                manifest,
                deployer.as_deref(),
                solc_script.as_deref(),
                harness_script.as_deref(),
                *json,
            )?,
        },

        Some(Commands::Release { action }) => match action {
            ReleaseCommands::Manifest {
                version,
                name,
                target,
                out,
                files,
            } => release_manifest(version, name, target.as_deref(), out, files)?,
            ReleaseCommands::Sign {
                manifest,
                key_env,
                key_file,
                pq_key_env,
                pq_key_file,
                classical_only,
            } => release_sign(
                manifest,
                SigningKeySource {
                    env: key_env.as_deref(),
                    file: key_file.as_deref(),
                },
                SigningKeySource {
                    env: pq_key_env.as_deref(),
                    file: pq_key_file.as_deref(),
                },
                *classical_only,
            )?,
            ReleaseCommands::Verify {
                manifest,
                trusted_signers,
            } => release_verify(manifest, trusted_signers.as_deref())?,
            ReleaseCommands::Inspect { manifest, json } => release_inspect(manifest, *json)?,
        },

        Some(Commands::Deployment { action }) => match action {
            DeploymentCommands::Plan {
                input,
                name,
                replicas,
                min_replicas,
                max_replicas,
                json,
            } => deployment_plan(
                input,
                name.as_deref(),
                *replicas,
                *min_replicas,
                *max_replicas,
                *json,
                &config_manager,
            )?,
            DeploymentCommands::Rollout { action } => rollout_command(action, &config_manager)?,
        },

        Some(Commands::Monitor { action }) => match action {
            MonitorCommands::Profile { input, json } => {
                monitor_profile(input, *json, &config_manager)?
            }
        },

        None => {
            // No subcommand: show usage rather than pretending to start an
            // editor server.
            Cli::command().print_help()?;
            println!();
        }
    }

    Ok(())
}

fn nodepack_list(json: bool) -> CanvasResult<()> {
    let registry = NodePackRegistry::official()?;
    if json {
        let packs: Vec<serde_json::Value> = registry
            .packs()
            .iter()
            .map(|pack| {
                serde_json::json!({
                    "name": pack.manifest.name,
                    "version": pack.manifest.version,
                    "description": pack.manifest.description,
                    "manifest_hash": pack.manifest_hash,
                    "nodes": pack.manifest.nodes.iter().map(|node| node.node_type.clone()).collect::<Vec<_>>(),
                    "security": pack.security,
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&packs)?);
        return Ok(());
    }

    for pack in registry.packs() {
        info!(
            "{} v{} - {}",
            pack.manifest.name, pack.manifest.version, pack.manifest.description
        );
        info!("  manifest hash: {}", pack.manifest_hash);
        info!(
            "  nodes ({}): {}",
            pack.manifest.nodes.len(),
            pack.manifest
                .nodes
                .iter()
                .map(|node| node.node_type.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
        info!(
            "  security: {} read-only, {} state-changing, auth guard required for: {}",
            pack.security.read_only_nodes,
            pack.security.state_changing_nodes,
            pack.security.nodes_requiring_auth_guard.join(", ")
        );
    }
    Ok(())
}

fn nodepack_validate(manifest_path: &str) -> CanvasResult<()> {
    let manifest = NodePackManifest::from_path(std::path::Path::new(manifest_path))?;
    let registry = NodePackRegistry::from_manifests(vec![manifest])?;
    let pack = &registry.packs()[0];
    info!(
        "Node pack '{}' v{} is valid",
        pack.manifest.name, pack.manifest.version
    );
    info!("Manifest hash: {}", pack.manifest_hash);
    info!(
        "Nodes: {} ({} read-only, {} state-changing)",
        pack.security.total_nodes,
        pack.security.read_only_nodes,
        pack.security.state_changing_nodes
    );
    info!("Host imports: {}", pack.security.host_imports.join(", "));
    Ok(())
}

fn nodepack_lock(input: &str, out: Option<&str>) -> CanvasResult<()> {
    let graph_content = std::fs::read_to_string(input).map_err(CanvasError::Io)?;
    let graph: VisualGraph =
        serde_json::from_str(&graph_content).map_err(CanvasError::Serialization)?;
    let lock = resolve_lock_for_graph(&graph)?;
    let json = serde_json::to_string_pretty(&lock.canonical_value()?)?;

    if let Some(out_path) = out {
        std::fs::write(out_path, format!("{}\n", json)).map_err(CanvasError::Io)?;
        info!("Wrote node-pack lock to {}", out_path);
    } else {
        println!("{}", json);
    }

    info!("Node-pack lock hash: {}", lock.hash()?);
    for entry in &lock.packs {
        info!(
            "  {} v{} ({})",
            entry.name, entry.version, entry.manifest_hash
        );
    }
    Ok(())
}

fn ccl_format(input: &str) -> CanvasResult<()> {
    let source = std::fs::read_to_string(input).map_err(CanvasError::Io)?;
    let contract = parse_contract(&source)
        .map_err(|error| CanvasError::Validation(format!("CCL parse failed: {error}")))?;
    print!("{}", contract.canonical_text());
    Ok(())
}

fn ccl_compile(
    input: &str,
    out: &str,
    check: bool,
    json: bool,
    _config_manager: &ConfigManager,
) -> CanvasResult<()> {
    let source = std::fs::read_to_string(input).map_err(CanvasError::Io)?;
    let contract = parse_contract(&source)
        .map_err(|error| CanvasError::Validation(format!("CCL parse failed: {error}")))?;
    let text_hash = contract.text_hash();
    let core = contract
        .to_core()
        .map_err(|error| CanvasError::Validation(format!("CCL lowering failed: {error}")))?;
    let core_bytes = core.canonical_bytes().map_err(|error| {
        CanvasError::Validation(format!("CoreIR CBOR encoding failed: {error}"))
    })?;
    let core_ir_hash = core
        .core_ir_hash()
        .map_err(|error| CanvasError::Validation(format!("CoreIR hashing failed: {error}")))?;
    let lean_checked = if check {
        let cli = locate_core_cli().ok_or_else(|| {
            CanvasError::Validation(
                "Lean CoreIR checker (core_cli) is required for --check; \
                 run `cd lean && lake build` or set CANVAS_LEAN_CORE_CLI"
                    .to_string(),
            )
        })?;
        let run = run_lean_checker(&cli, &core_bytes).map_err(|error| {
            CanvasError::Validation(format!("CoreIR checker failed to run: {error}"))
        })?;
        if !run.report.accepted() {
            return Err(CanvasError::Validation(format!(
                "CoreIR checker refused the contract: {}",
                serde_json::to_string(&run.report).unwrap_or_else(|_| format!("{:?}", run.report))
            )));
        }
        true
    } else {
        false
    };
    let module = compile_core_contract(&core).map_err(|error| {
        CanvasError::Compilation(format!("CoreIR WASM back end failed: {error}"))
    })?;
    let validation = validate_wasm_against_profile(&module.wasm_bytes, &baals_wasm_v1_profile())?;
    if validation.status != "pass" {
        return Err(CanvasError::Validation(format!(
            "compiled WASM failed baals-wasm-v1 profile validation: {}",
            validation.errors.join("; ")
        )));
    }
    std::fs::write(out, &module.wasm_bytes).map_err(CanvasError::Io)?;
    let wasm_hash = hash_bytes_prefixed(&module.wasm_bytes);
    if json {
        let handlers: Vec<&str> = core
            .handlers
            .iter()
            .map(|handler| handler.name.as_str())
            .collect();
        let report = serde_json::json!({
            "contract": core.name,
            "handlers": handlers,
            "text_hash": text_hash,
            "core_ir_hash": core_ir_hash,
            "core_size_bytes": core_bytes.len(),
            "wasm_hash": wasm_hash,
            "wasm_size_bytes": module.wasm_bytes.len(),
            "wasm_path": out,
            "imports": module.imports,
            "exports": module.exports,
            "lean_checked": lean_checked,
        });
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        info!("Compiled CCL contract '{}' to {}", core.name, out);
        info!("CoreIR hash: {}", core_ir_hash);
        info!("WASM hash: {}", wasm_hash);
        info!("WASM size: {} bytes", module.wasm_bytes.len());
        if lean_checked {
            info!("Lean CoreIR checker: accepted");
        }
    }
    Ok(())
}

struct ResolvedEvmInput {
    core: CoreContract,
    compiled: EvmCompilation,
    input_kind: &'static str,
    graph_hash: Option<String>,
    ccl_text_hash: Option<String>,
    notes: Vec<String>,
}

fn resolve_evm_input(
    input: &str,
    ccl: bool,
    config_manager: &ConfigManager,
) -> CanvasResult<ResolvedEvmInput> {
    let content = std::fs::read_to_string(input).map_err(CanvasError::Io)?;
    let mut graph_hash: Option<String> = None;
    let mut notes: Vec<String> = Vec::new();
    let mut ccl_text_hash: Option<String> = None;
    let core = if ccl {
        let contract = parse_contract(&content)
            .map_err(|error| CanvasError::Validation(format!("CCL parse failed: {error}")))?;
        ccl_text_hash = Some(contract.text_hash());
        contract
            .to_core()
            .map_err(|error| CanvasError::Validation(format!("CCL lowering failed: {error}")))?
    } else {
        let graph: VisualGraph =
            serde_json::from_str(&content).map_err(CanvasError::Serialization)?;
        let helper = compile_graph_to_solidity(&graph, config_manager.config())?;
        graph_hash = Some(helper.graph_hash);
        notes = helper.lowering_notes;
        helper.core
    };
    let compiled = compile_core_to_solidity(&core)?;
    Ok(ResolvedEvmInput {
        core,
        compiled,
        input_kind: if ccl { "ccl" } else { "graph" },
        graph_hash,
        ccl_text_hash,
        notes,
    })
}

fn evm_compile(
    input: &str,
    out: &str,
    ccl: bool,
    json: bool,
    config_manager: &ConfigManager,
) -> CanvasResult<()> {
    let resolved = resolve_evm_input(input, ccl, config_manager)?;
    let core = resolved.core;
    let compiled = resolved.compiled;
    let core_ir_hash = core
        .core_ir_hash()
        .map_err(|error| CanvasError::Validation(format!("CoreIR hashing failed: {error}")))?;
    let solidity_hash = hash_bytes_prefixed(compiled.source.as_bytes());
    std::fs::write(out, &compiled.source).map_err(CanvasError::Io)?;
    if json {
        let handlers: Vec<&str> = core
            .handlers
            .iter()
            .map(|handler| handler.name.as_str())
            .collect();
        let report = serde_json::json!({
            "schema": "canvas.evm-compile-report.v1",
            "backend_schema": EVM_BACKEND_SCHEMA,
            "input_kind": if ccl { "ccl" } else { "graph" },
            "contract": core.name,
            "contract_name": compiled.contract_name,
            "handlers": handlers,
            "solidity_pragma": SOLIDITY_PRAGMA,
            "solidity_path": out,
            "solidity_size_bytes": compiled.source.len(),
            "solidity_sha256": solidity_hash,
            "core_ir_hash": core_ir_hash,
            "graph_hash": resolved.graph_hash,
            "ccl_text_hash": resolved.ccl_text_hash,
            "lowering_notes": resolved.notes,
        });
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        info!(
            "Compiled EVM Solidity contract '{}' to {}",
            compiled.contract_name, out
        );
        info!("CoreIR hash: {}", core_ir_hash);
        info!("Solidity hash: {}", solidity_hash);
        info!("Solidity size: {} bytes", compiled.source.len());
    }
    Ok(())
}

fn evm_package(
    input: &str,
    out: &str,
    ccl: bool,
    json: bool,
    config_manager: &ConfigManager,
) -> CanvasResult<()> {
    let resolved = resolve_evm_input(input, ccl, config_manager)?;
    let artifact_input = EvmArtifactInput {
        input_kind: resolved.input_kind.to_string(),
        core: resolved.core,
        compiled: resolved.compiled,
        graph_hash: resolved.graph_hash,
        ccl_text_hash: resolved.ccl_text_hash,
        lowering_notes: resolved.notes,
    };
    let (manifest, manifest_path) = package_evm_artifact(Path::new(out), &artifact_input)?;
    if json {
        let report = serde_json::json!({
            "schema": "canvas.evm-package-report.v1",
            "artifact_schema": EVM_ARTIFACT_SCHEMA,
            "input_kind": manifest.input_kind,
            "contract": manifest.contract,
            "contract_name": manifest.contract_name,
            "handlers": manifest.handlers,
            "solidity_pragma": manifest.solidity_pragma,
            "artifact_dir": out,
            "manifest_path": manifest_path.display().to_string(),
            "files": [
                manifest.source_file,
                manifest.core_json_file,
                manifest.core_ir_file,
                EVM_ARTIFACT_MANIFEST_FILE,
            ],
            "source_size_bytes": manifest.source_size_bytes,
            "source_sha256": manifest.source_sha256,
            "core_json_size_bytes": manifest.core_json_size_bytes,
            "core_json_sha256": manifest.core_json_sha256,
            "core_ir_size_bytes": manifest.core_ir_size_bytes,
            "core_ir_sha256": manifest.core_ir_sha256,
            "core_ir_hash": manifest.core_ir_hash,
            "graph_hash": manifest.graph_hash,
            "ccl_text_hash": manifest.ccl_text_hash,
            "lowering_notes": manifest.lowering_notes,
            "notes": manifest.notes,
        });
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        info!(
            "Packaged EVM artifact '{}' into {} ({})",
            manifest.contract_name,
            out,
            manifest_path.display()
        );
        info!("CoreIR hash: {}", manifest.core_ir_hash);
        info!("Solidity hash: {}", manifest.source_sha256);
        info!(
            "Files: {} ({} bytes), {} ({} bytes), {} ({} bytes), {}",
            manifest.source_file,
            manifest.source_size_bytes,
            manifest.core_json_file,
            manifest.core_json_size_bytes,
            manifest.core_ir_file,
            manifest.core_ir_size_bytes,
            EVM_ARTIFACT_MANIFEST_FILE
        );
    }
    Ok(())
}

fn evm_verify(manifest: &str, json: bool) -> CanvasResult<()> {
    let report = verify_evm_artifact(Path::new(manifest))?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        info!(
            "Verified EVM artifact '{}' ({})",
            report.contract_name, report.contract
        );
        info!("CoreIR hash: {}", report.core_ir_hash);
        info!("Solidity hash: {}", report.source_sha256);
        info!(
            "Source file: {} ({} bytes)",
            report.source_file, report.source_size_bytes
        );
    }
    Ok(())
}

fn evm_build(
    input: &str,
    out: &str,
    ccl: bool,
    solc_script: Option<&str>,
    json: bool,
    config_manager: &ConfigManager,
) -> CanvasResult<()> {
    let resolved = resolve_evm_input(input, ccl, config_manager)?;
    let input_kind = resolved.input_kind.to_string();
    let artifact_input = EvmArtifactInput {
        input_kind: resolved.input_kind.to_string(),
        core: resolved.core,
        compiled: resolved.compiled,
        graph_hash: resolved.graph_hash,
        ccl_text_hash: resolved.ccl_text_hash,
        lowering_notes: resolved.notes,
    };
    let compiler = EvmSolcCompiler::resolve(solc_script)?;
    let (manifest, manifest_path) = build_evm_artifact(Path::new(out), &artifact_input, &compiler)?;
    if json {
        let report = serde_json::json!({
            "schema": EVM_BUILD_REPORT_SCHEMA,
            "build_schema": EVM_BUILD_SCHEMA,
            "artifact_schema": &manifest.artifact_schema,
            "backend_schema": &manifest.backend_schema,
            "input_kind": input_kind,
            "contract": &manifest.contract,
            "contract_name": &manifest.contract_name,
            "handlers": &manifest.handlers,
            "solidity_pragma": &manifest.solidity_pragma,
            "compiler": {
                "name": &manifest.compiler.name,
                "version": &manifest.compiler.version,
                "optimizer_enabled": manifest.compiler.optimizer_enabled,
                "optimizer_runs": manifest.compiler.optimizer_runs,
                "evm_version": &manifest.compiler.evm_version,
            },
            "artifact_dir": out,
            "manifest_path": manifest_path.display().to_string(),
            "files": [
                &manifest.source_file,
                EVM_ARTIFACT_CORE_JSON_FILE,
                EVM_ARTIFACT_CORE_CBOR_FILE,
                &manifest.artifact_manifest_file,
                &manifest.abi_file,
                &manifest.bytecode_file,
                &manifest.runtime_bytecode_file,
                EVM_BUILD_MANIFEST_FILE,
            ],
            "source_size_bytes": manifest.source_size_bytes,
            "source_sha256": &manifest.source_sha256,
            "artifact_manifest_sha256": &manifest.artifact_manifest_sha256,
            "abi_size_bytes": manifest.abi_size_bytes,
            "abi_sha256": &manifest.abi_sha256,
            "bytecode_size_bytes": manifest.bytecode_size_bytes,
            "bytecode_sha256": &manifest.bytecode_sha256,
            "bytecode_bytes": manifest.bytecode_bytes,
            "runtime_bytecode_size_bytes": manifest.runtime_bytecode_size_bytes,
            "runtime_bytecode_sha256": &manifest.runtime_bytecode_sha256,
            "runtime_bytecode_bytes": manifest.runtime_bytecode_bytes,
            "notes": &manifest.notes,
        });
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        info!(
            "Built EVM artifact '{}' into {} ({})",
            manifest.contract_name,
            out,
            manifest_path.display()
        );
        info!(
            "Compiler: {} {} (optimizer {}, runs {}, evmVersion {})",
            manifest.compiler.name,
            manifest.compiler.version,
            if manifest.compiler.optimizer_enabled {
                "enabled"
            } else {
                "disabled"
            },
            manifest.compiler.optimizer_runs,
            manifest.compiler.evm_version
        );
        info!(
            "ABI: {} ({} bytes); creation bytecode: {} ({} bytes); runtime bytecode: {} ({} bytes)",
            manifest.abi_file,
            manifest.abi_size_bytes,
            manifest.bytecode_file,
            manifest.bytecode_bytes,
            manifest.runtime_bytecode_file,
            manifest.runtime_bytecode_bytes
        );
        info!("Build manifest: {}", manifest_path.display());
    }
    Ok(())
}

fn evm_verify_build(
    manifest: &str,
    solc_script: Option<&str>,
    trusted_signers: Option<&str>,
    json: bool,
) -> CanvasResult<()> {
    let compiler = EvmSolcCompiler::resolve(solc_script)?;
    let trust = load_trusted_signers(trusted_signers)?;
    let report = verify_evm_build_with_trust(Path::new(manifest), &compiler, trust.as_ref())?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        info!(
            "Verified EVM build '{}' ({}) with {} checks",
            report.contract_name,
            report.contract,
            report.checks.len()
        );
        info!("Compiler: {}", report.compiler_version);
        info!("ABI hash: {}", report.abi_sha256);
        info!(
            "Creation bytecode: {} bytes; runtime bytecode: {} bytes",
            report.bytecode_bytes, report.runtime_bytecode_bytes
        );
        if let Some(check) = &report.signature {
            report_signature_check(check);
        } else {
            info!(
                "Signatures: none (build is unsigned; use `evm sign-build` for a detached hybrid signature)"
            );
        }
    }
    Ok(())
}

fn evm_sign_build(
    manifest: &str,
    ed25519: SigningKeySource<'_>,
    ml_dsa_65: SigningKeySource<'_>,
    classical_only: bool,
) -> CanvasResult<()> {
    let (ed25519_hex, pq_hex) = resolve_signing_keys(ed25519, ml_dsa_65, classical_only)?;
    let entry = sign_evm_build(Path::new(manifest), &ed25519_hex, pq_hex.as_deref())?;
    info!("EVM build manifest signed successfully");
    info!("Algorithm: {}", entry.algorithm);
    info!("Ed25519 public key: {}", entry.public_key);
    if let Some(pq_public_key) = &entry.pq_public_key {
        info!(
            "ML-DSA-65 public key: {}...",
            &pq_public_key[..32.min(pq_public_key.len())]
        );
    }
    info!(
        "Signed build manifest -> {} ({})",
        EVM_BUILD_SIG_FILE, entry.algorithm
    );
    Ok(())
}

fn evm_sign_receipt(
    receipt: &str,
    ed25519: SigningKeySource<'_>,
    ml_dsa_65: SigningKeySource<'_>,
    classical_only: bool,
) -> CanvasResult<()> {
    let (ed25519_hex, pq_hex) = resolve_signing_keys(ed25519, ml_dsa_65, classical_only)?;
    let entry = sign_evm_deployment_receipt(Path::new(receipt), &ed25519_hex, pq_hex.as_deref())?;
    info!("EVM deployment receipt signed successfully: {receipt}");
    info!("Algorithm: {}", entry.algorithm);
    info!("Ed25519 public key: {}", entry.public_key);
    if let Some(pq_public_key) = &entry.pq_public_key {
        info!(
            "ML-DSA-65 public key: {}...",
            &pq_public_key[..32.min(pq_public_key.len())]
        );
    }
    info!(
        "Signed deployment receipt sidecar -> {} ({})",
        EVM_RECEIPT_SIG_FILE, entry.algorithm
    );
    info!("Signing does not verify build or chain state; run `evm verify-receipt --trusted-signers` to verify both.");
    Ok(())
}

fn evm_deploy(
    manifest: &str,
    options: EvmDeployOptions,
    trusted_signers: Option<&str>,
    json: bool,
) -> CanvasResult<()> {
    let trust = load_trusted_signers(trusted_signers)?;
    let report = deploy_evm_artifact(Path::new(manifest), &options, trust.as_ref())?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        let receipt = &report.receipt;
        info!(
            "Deployed '{}' ({}) on chain {}",
            receipt.contract_name, receipt.contract, receipt.chain_id
        );
        info!("Deployer: {} | nonce: {}", receipt.deployer, receipt.nonce);
        info!("Contract address: {}", receipt.contract_address);
        info!("Transaction: {} (EIP-1559)", receipt.transaction_hash);
        info!("Block: {} ({})", receipt.block_number, receipt.block_hash);
        info!(
            "Gas used: {} / limit {}",
            receipt.gas_used, receipt.gas_limit
        );
        if let Some(price) = &receipt.effective_gas_price_wei {
            info!("Effective gas price: {price} wei");
        }
        info!(
            "Confirmations: {} (required {}) | finalized: {}",
            receipt.confirmations, receipt.required_confirmations, receipt.finalized
        );
        if let (Some(number), Some(hash)) = (
            receipt.finalized_block_number,
            receipt.finalized_block_hash.as_deref(),
        ) {
            info!("Finalized block: {number} ({hash})");
        }
        info!(
            "On-chain runtime code: {} bytes, matches contract.runtime.hex ({})",
            receipt.deployed_runtime_bytes, receipt.deployed_runtime_sha256
        );
        info!("Deployment receipt written: {}", report.receipt_path);
    }
    Ok(())
}

fn evm_verify_receipt(
    receipt: &str,
    options: EvmReceiptVerifyOptions,
    json: bool,
) -> CanvasResult<()> {
    let report = verify_evm_deployment_receipt(Path::new(receipt), &options)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        info!("Verified deployment receipt: {}", report.receipt_path);
        info!(
            "Mode: {} | checks passed: {}",
            report.mode,
            report.checks.len()
        );
        info!(
            "Contract: {} | transaction: {}",
            report.receipt.contract_address, report.receipt.transaction_hash
        );
        info!(
            "Build manifest: {} ({})",
            report.manifest_path, report.receipt.build_manifest_sha256
        );
        if let Some(rpc) = &report.rpc {
            info!(
                "RPC chain id {} | status {} at block {} ({})",
                rpc.chain_id, rpc.transaction_status, rpc.block_number, rpc.block_hash
            );
            info!(
                "Confirmations: {} (required {}) | finality verified: {}",
                rpc.confirmations, rpc.required_confirmations, rpc.finality_verified
            );
            if let (Some(number), Some(hash)) = (
                rpc.finalized_block_number,
                rpc.finalized_block_hash.as_deref(),
            ) {
                info!("RPC finalized block: {number} ({hash})");
            }
            info!(
                "On-chain code at {}: {} bytes, matches contract.runtime.hex ({})",
                rpc.code_block_tag, rpc.code_bytes, rpc.code_sha256
            );
        } else {
            info!("No RPC endpoint supplied: offline build/invariant verification only.");
        }
        report_receipt_signature_check(report.signature.as_ref());
    }
    Ok(())
}

fn evm_plan(
    manifest: &str,
    deployer: Option<&str>,
    solc_script: Option<&str>,
    harness_script: Option<&str>,
    json: bool,
) -> CanvasResult<()> {
    let plan = plan_evm_deployment(Path::new(manifest), deployer, solc_script, harness_script)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&plan)?);
    } else {
        info!(
            "Local EVM deployment dry-run: '{}' ({})",
            plan.contract_name, plan.contract
        );
        info!(
            "Network: {} ({}, broadcast: {})",
            plan.network, plan.hardfork, plan.broadcast
        );
        info!("Deployer: {}", plan.deployer);
        info!("Local contract address: {}", plan.local_contract_address);
        info!("Execution gas used: {}", plan.gas_used);
        info!(
            "Runtime code: {} bytes, matches contract.runtime.hex ({})",
            plan.deployed_runtime_bytes, plan.deployed_runtime_sha256
        );
        info!("Dry-run only: no transaction was signed or broadcast and no receipt was written.");
    }
    Ok(())
}

fn ccl_check_upgrade(old_path: &str, new_path: &str, json: bool) -> CanvasResult<()> {
    let load = |path: &str, label: &str| -> CanvasResult<CoreContract> {
        let source = std::fs::read_to_string(path).map_err(CanvasError::Io)?;
        let tree = parse_contract(&source).map_err(|error| {
            CanvasError::Validation(format!("{label} CCL parse failed ({path}): {error}"))
        })?;
        tree.to_core().map_err(|error| {
            CanvasError::Validation(format!("{label} CCL lowering failed ({path}): {error}"))
        })
    };
    let old = load(old_path, "old")?;
    let new = load(new_path, "new")?;
    let compatibility = check_schema_compatibility(&old, &new);
    let old_core_ir_hash = old
        .core_ir_hash()
        .map_err(|error| CanvasError::Validation(format!("old CoreIR hash failed: {error}")))?;
    let new_core_ir_hash = new
        .core_ir_hash()
        .map_err(|error| CanvasError::Validation(format!("new CoreIR hash failed: {error}")))?;
    let report = serde_json::json!({
        "schema": "canvas.schema-compat.v1",
        "old_contract": old.name,
        "new_contract": new.name,
        "old_core_ir_hash": old_core_ir_hash,
        "new_core_ir_hash": new_core_ir_hash,
        "compatible": compatibility.compatible,
        "storage_fields_before": compatibility.storage_fields_before,
        "storage_fields_after": compatibility.storage_fields_after,
        "added_fields": compatibility.added_fields,
        "added_states": compatibility.added_states,
        "violations": compatibility.violations,
    });
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else if compatibility.compatible {
        println!(
            "compatible: {} -> {} ({} -> {} storage field(s))",
            old.name,
            new.name,
            compatibility.storage_fields_before,
            compatibility.storage_fields_after
        );
        for field in &compatibility.added_fields {
            println!("added storage field: {field}");
        }
        for state in &compatibility.added_states {
            println!("added state: {state}");
        }
    } else {
        for violation in &compatibility.violations {
            eprintln!("incompatible: {violation}");
        }
    }
    if compatibility.compatible {
        Ok(())
    } else {
        Err(CanvasError::Validation(format!(
            "storage schema is not upgrade-compatible: {} violation(s)",
            compatibility.violations.len()
        )))
    }
}

fn ccl_prove(input: &str, json: bool) -> CanvasResult<()> {
    let source = std::fs::read_to_string(input).map_err(CanvasError::Io)?;
    let contract = parse_contract(&source)
        .map_err(|error| CanvasError::Validation(format!("CCL parse failed: {error}")))?;
    let report = analyze_ccl_specs(&contract)
        .map_err(|error| CanvasError::Validation(format!("CCL spec analysis failed: {error}")))?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "contract {} ({} checks, {})",
            report.contract,
            report.checks.len(),
            report.core_ir_hash
        );
        for check in &report.checks {
            let handler = check.handler.as_deref().unwrap_or("contract");
            let status = match check.status {
                SpecStatus::Proven => "proven",
                SpecStatus::Refuted => "refuted",
                SpecStatus::Unproven => "unproven",
            };
            println!(
                "  {} {}[{}] ({}) {}",
                check.kind, handler, check.index, status, check.expression
            );
            if let Some(witness) = &check.counterexample {
                let args = serde_json::to_string(&witness.args).unwrap_or_default();
                println!(
                    "    counterexample: handler={} args={} caller_roles={:?} abort={}",
                    witness.handler, args, witness.caller_roles, witness.abort_reason
                );
            }
        }
    }
    if report
        .checks
        .iter()
        .any(|check| check.status == SpecStatus::Refuted)
    {
        return Err(CanvasError::Validation(
            "One or more CCL spec clauses are refuted".to_string(),
        ));
    }
    Ok(())
}

fn ccl_analyze(input: &str, json: bool) -> CanvasResult<()> {
    let source = std::fs::read_to_string(input).map_err(CanvasError::Io)?;
    let contract = parse_contract(&source)
        .map_err(|error| CanvasError::Validation(format!("CCL parse failed: {error}")))?;
    let report = analyze_ccl_value_flow(&contract)
        .map_err(|error| CanvasError::Validation(format!("CCL lowering failed: {error}")))?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    println!(
        "contract {} ({} handlers, {})",
        report.contract,
        report.handlers.len(),
        report.core_ir_hash
    );
    for handler in &report.handlers {
        println!("handler {}:", handler.handler);
        if handler.sends.is_empty() {
            println!("  sends: none");
        }
        for send in &handler.sends {
            let asset = send.asset.as_deref().unwrap_or("(value-less)");
            println!(
                "  send {} asset {} amount {}..={}",
                send.route, asset, send.min, send.max
            );
        }
        for total in &handler.totals {
            match total.max {
                Some(max) => println!("  total asset {}: {}..={}", total.asset, total.min, max),
                None => println!(
                    "  total asset {}: >= {} (unbounded)",
                    total.asset, total.min
                ),
            }
        }
        for limit in &handler.limits {
            let bound = match limit.bound {
                Some(bound) => bound.to_string(),
                None => "non-constant".to_string(),
            };
            let status = match limit.status {
                LimitStatus::WithinLimit => "within_limit",
                LimitStatus::ExceedsLimit => "exceeds_limit",
                LimitStatus::Unproven => "unproven",
            };
            println!("  limit per {} bound {}: {}", limit.period, bound, status);
        }
    }
    Ok(())
}

fn deployment_plan(
    input: &str,
    name: Option<&str>,
    replicas: u32,
    min_replicas: u32,
    max_replicas: u32,
    json: bool,
    config_manager: &ConfigManager,
) -> CanvasResult<()> {
    let graph_content = std::fs::read_to_string(input).map_err(CanvasError::Io)?;
    let graph: VisualGraph =
        serde_json::from_str(&graph_content).map_err(CanvasError::Serialization)?;
    let deployment_config = DeploymentConfig::for_replicas(replicas, min_replicas, max_replicas);
    let plan_name = name.unwrap_or(&graph.name);
    let plan: DeploymentPlan = build_deployment_plan(
        config_manager.config(),
        plan_name,
        &graph,
        &deployment_config,
    )?;
    if json {
        println!("{}", serde_json::to_string_pretty(&plan)?);
        return Ok(());
    }
    println!("Deployment plan (local; no manifest/receipt written)");
    println!("  name: {}", plan.name);
    println!("  graph: {}", plan.graph_name);
    println!(
        "  replicas: {} ({}..={})",
        plan.replicas, plan.min_replicas, plan.max_replicas
    );
    println!(
        "  graph nodes/connections: {} / {}",
        plan.node_count, plan.connection_count
    );
    println!(
        "  wasm: {} bytes, hash {}, gas estimate {}",
        plan.wasm_size_bytes, plan.wasm_hash, plan.gas_estimate
    );
    if plan.optimization_passes.is_empty() {
        println!("  optimization passes: none applicable");
    } else {
        println!(
            "  optimization passes: {}",
            plan.optimization_passes.join(", ")
        );
    }
    Ok(())
}

fn monitor_profile(input: &str, json: bool, config_manager: &ConfigManager) -> CanvasResult<()> {
    let graph_content = std::fs::read_to_string(input).map_err(CanvasError::Io)?;
    let graph: VisualGraph =
        serde_json::from_str(&graph_content).map_err(CanvasError::Serialization)?;
    let config = config_manager.config();
    let compiler = Compiler::new(config)?;
    let profiler = PerformanceProfiler::new(config);
    let handle = profiler.start_profile("compile_contract");
    let compilation = compiler.compile_with_coreir(&graph)?;
    let wasm_hash = hash_bytes_prefixed(&compilation.wasm_bytes);
    let mut metadata = std::collections::HashMap::new();
    metadata.insert("graph_name".to_string(), graph.name.clone());
    metadata.insert(
        "wasm_size_bytes".to_string(),
        compilation.wasm_bytes.len().to_string(),
    );
    metadata.insert("wasm_hash".to_string(), wasm_hash.clone());
    metadata.insert(
        "gas_estimate".to_string(),
        compilation.gas_estimate.to_string(),
    );
    if let Some(backend) = compilation.metadata.get("backend") {
        metadata.insert("backend".to_string(), backend.clone());
    }
    if let Some(core_ir_hash) = compilation.metadata.get("core_ir_hash") {
        metadata.insert("core_ir_hash".to_string(), core_ir_hash.clone());
    }
    handle.finish(compilation.gas_estimate, metadata)?;
    let profiles = profiler.get_profiles();
    let profile = profiles
        .get("compile_contract")
        .ok_or_else(|| CanvasError::Internal("compile profile was not recorded".to_string()))?;
    let summary: ProfileSummary = profile.summary();
    if json {
        println!("{}", serde_json::to_string_pretty(&summary)?);
        return Ok(());
    }
    println!("Monitoring profile: {}", summary.operation);
    println!("  duration_ms: {:.3}", summary.duration_ms);
    println!("  memory_delta_bytes: {}", summary.memory_usage);
    println!("  cpu_delta: {:.3}", summary.cpu_usage);
    println!("  gas_consumed: {}", summary.gas_consumed);
    println!(
        "  wasm: {} bytes, hash {}",
        compilation.wasm_bytes.len(),
        wasm_hash
    );
    Ok(())
}

fn load_rollout_manager(
    config_manager: &ConfigManager,
    state_path: &str,
) -> CanvasResult<RolloutManager> {
    let manager = RolloutManager::from_config(config_manager.config())?;
    let path = std::path::Path::new(state_path);
    if path.exists() {
        let content = std::fs::read_to_string(path).map_err(CanvasError::Io)?;
        let state: RolloutState =
            serde_json::from_str(&content).map_err(CanvasError::Serialization)?;
        manager.load_state(&state)?;
    }
    Ok(manager)
}

/// Exclusive advisory lock for one rollout state file. The adjacent `.lock`
/// file is retained after release (the OS lock is released when this guard
/// drops) so lock-file creation races are avoided.
struct RolloutStateLock {
    _file: std::fs::File,
}

fn acquire_rollout_state_lock(state_path: &str) -> CanvasResult<RolloutStateLock> {
    let path = std::path::Path::new(state_path);
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent).map_err(CanvasError::Io)?;
    }
    let file_name = path.file_name().ok_or_else(|| {
        CanvasError::Validation("Rollout state path has no file name".to_string())
    })?;
    let lock_path = path.with_file_name(format!("{}.lock", file_name.to_string_lossy()));
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(CanvasError::Io)?;
    file.lock().map_err(CanvasError::Io)?;
    Ok(RolloutStateLock { _file: file })
}

fn save_rollout_state(state_path: &str, manager: &RolloutManager) -> CanvasResult<()> {
    let path = std::path::Path::new(state_path);
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent).map_err(CanvasError::Io)?;
    }
    let bytes =
        serde_json::to_vec_pretty(&manager.export_state()).map_err(CanvasError::Serialization)?;
    let file_name = path.file_name().ok_or_else(|| {
        CanvasError::Validation("Rollout state path has no file name".to_string())
    })?;
    let temp_path = path.with_file_name(format!(
        ".{}.tmp-{}",
        file_name.to_string_lossy(),
        std::process::id()
    ));
    std::fs::write(&temp_path, bytes).map_err(CanvasError::Io)?;
    let first_error = match std::fs::rename(&temp_path, path) {
        Ok(()) => return Ok(()),
        Err(error) => error,
    };
    // Windows may refuse to rename over an existing file. Replace it only
    // after a successful temp write; clean the temp file on failure.
    if path.exists() {
        if let Err(error) = std::fs::remove_file(path) {
            let _ = std::fs::remove_file(&temp_path);
            return Err(CanvasError::Io(error));
        }
        if let Err(error) = std::fs::rename(&temp_path, path) {
            let _ = std::fs::remove_file(&temp_path);
            return Err(CanvasError::Io(error));
        }
        return Ok(());
    }
    let _ = std::fs::remove_file(&temp_path);
    Err(CanvasError::Io(first_error))
}

fn sorted_receipts(rollout: &StagedRollout) -> Vec<&RolloutReceipt> {
    let mut receipts: Vec<&RolloutReceipt> = rollout.slots.values().collect();
    receipts.sort_by_key(|receipt| match receipt.slot {
        RolloutSlot::Blue => 0,
        RolloutSlot::Green => 1,
        RolloutSlot::Stable => 2,
        RolloutSlot::Canary => 3,
    });
    receipts
}

fn print_rollout_receipt(receipt: &RolloutReceipt, json: bool) -> CanvasResult<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(receipt)?);
        return Ok(());
    }
    println!(
        "Deployed rollout `{}` slot `{}` through backend `{}`",
        receipt.rollout_id, receipt.slot, receipt.backend
    );
    println!("  contract id: {}", receipt.contract_id);
    println!(
        "  wasm: {} bytes, hash {}",
        receipt.wasm_size_bytes, receipt.wasm_hash
    );
    if let Some(backend) = &receipt.compiler_backend {
        println!("  compiler backend: {backend}");
    }
    if let Some(hash) = &receipt.core_ir_hash {
        println!("  core ir hash: {hash}");
    }
    if receipt.compiler_backend.is_none() {
        println!("  compiler backend: not recorded by this receipt");
    }
    println!("  gas used: {}", receipt.gas_used);
    if let Some(hash) = &receipt.transaction_hash {
        println!("  transaction hash: {hash}");
    }
    if let Some(height) = receipt.block_height {
        println!("  block height: {height}");
    }
    println!("  deployed at: {}", receipt.deployed_at);
    Ok(())
}

fn print_rollout_summary(rollout: &StagedRollout, json: bool) -> CanvasResult<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(rollout)?);
        return Ok(());
    }
    println!("Rollout {} ({})", rollout.id, rollout.name);
    println!("  mode: {}", rollout.mode.as_str());
    println!("  active slot: {}", rollout.active_slot);
    println!(
        "  replicas: {} ({}..={})",
        rollout.config.replicas,
        rollout.config.scaling.min_replicas,
        rollout.config.scaling.max_replicas
    );
    if let Some(split) = &rollout.traffic_split {
        println!(
            "  canary split: stable {:.3}% / canary {:.3}% (routing metadata only)",
            split.stable_percentage, split.canary_percentage
        );
    }
    let receipts = sorted_receipts(rollout);
    if receipts.is_empty() {
        println!("  deployed slots: none");
    } else {
        println!("  deployed slots: {}", receipts.len());
        for receipt in receipts {
            println!(
                "    {}: contract {}, wasm {} ({} bytes), gas {}, compiler {}",
                receipt.slot,
                receipt.contract_id,
                receipt.wasm_hash,
                receipt.wasm_size_bytes,
                receipt.gas_used,
                receipt.compiler_backend.as_deref().unwrap_or("unknown")
            );
            if let Some(hash) = &receipt.core_ir_hash {
                println!("      core ir hash: {hash}");
            }
            if let Some(hash) = &receipt.transaction_hash {
                println!("      transaction: {hash}");
            }
            if let Some(height) = receipt.block_height {
                println!("      block: {height}");
            }
        }
    }
    Ok(())
}

fn rollout_command(action: &RolloutCommands, config_manager: &ConfigManager) -> CanvasResult<()> {
    match action {
        RolloutCommands::Create {
            id,
            name,
            mode,
            replicas,
            min_replicas,
            max_replicas,
            state,
            json,
        } => {
            let _lock = acquire_rollout_state_lock(state)?;
            let manager = load_rollout_manager(config_manager, state)?;
            let rollout = manager.create_rollout(
                id,
                name,
                (*mode).into(),
                DeploymentConfig::for_replicas(*replicas, *min_replicas, *max_replicas),
            )?;
            save_rollout_state(state, &manager)?;
            print_rollout_summary(&rollout, *json)
        }
        RolloutCommands::Deploy {
            id,
            slot,
            input,
            args,
            key,
            key_env,
            state,
            json,
        } => {
            let _lock = acquire_rollout_state_lock(state)?;
            let graph_content = std::fs::read_to_string(input).map_err(CanvasError::Io)?;
            let graph: VisualGraph =
                serde_json::from_str(&graph_content).map_err(CanvasError::Serialization)?;
            let constructor_args = match args {
                Some(args) => serde_json::from_str(args).map_err(CanvasError::Serialization)?,
                None => serde_json::Value::Null,
            };
            let manager = load_rollout_manager(config_manager, state)?;
            let private_key = resolve_deploy_private_key(key.as_deref(), key_env.as_deref())?;
            let receipt =
                manager.deploy_slot(id, (*slot).into(), &graph, &private_key, &constructor_args)?;
            save_rollout_state(state, &manager)?;
            print_rollout_receipt(&receipt, *json)
        }
        RolloutCommands::List { state, json } => {
            let manager = load_rollout_manager(config_manager, state)?;
            let rollouts = manager.list_rollouts();
            if *json {
                println!("{}", serde_json::to_string_pretty(&rollouts)?);
            } else if rollouts.is_empty() {
                println!("No staged rollouts in {state}");
            } else {
                for rollout in &rollouts {
                    let slot_names: Vec<String> = sorted_receipts(rollout)
                        .iter()
                        .map(|receipt| receipt.slot.to_string())
                        .collect();
                    println!(
                        "{} ({}) mode={} active={} deployed=[{}]",
                        rollout.id,
                        rollout.name,
                        rollout.mode.as_str(),
                        rollout.active_slot,
                        slot_names.join(", ")
                    );
                }
            }
            Ok(())
        }
        RolloutCommands::Show { id, state, json } => {
            let manager = load_rollout_manager(config_manager, state)?;
            let rollout = manager
                .get_rollout(id)
                .ok_or_else(|| CanvasError::NotFound(format!("Rollout '{id}' not found")))?;
            print_rollout_summary(&rollout, *json)
        }
        RolloutCommands::Activate {
            id,
            slot,
            state,
            json,
        } => {
            let _lock = acquire_rollout_state_lock(state)?;
            let manager = load_rollout_manager(config_manager, state)?;
            manager.activate_slot(id, (*slot).into())?;
            save_rollout_state(state, &manager)?;
            let rollout = manager
                .get_rollout(id)
                .ok_or_else(|| CanvasError::NotFound(format!("Rollout '{id}' not found")))?;
            print_rollout_summary(&rollout, *json)
        }
        RolloutCommands::Rollback { id, state, json } => {
            let _lock = acquire_rollout_state_lock(state)?;
            let manager = load_rollout_manager(config_manager, state)?;
            manager.rollback(id)?;
            save_rollout_state(state, &manager)?;
            let rollout = manager
                .get_rollout(id)
                .ok_or_else(|| CanvasError::NotFound(format!("Rollout '{id}' not found")))?;
            print_rollout_summary(&rollout, *json)
        }
        RolloutCommands::Split {
            id,
            stable,
            canary,
            state,
            json,
        } => {
            let _lock = acquire_rollout_state_lock(state)?;
            let manager = load_rollout_manager(config_manager, state)?;
            manager.update_canary_split(id, *stable, *canary)?;
            save_rollout_state(state, &manager)?;
            let rollout = manager
                .get_rollout(id)
                .ok_or_else(|| CanvasError::NotFound(format!("Rollout '{id}' not found")))?;
            print_rollout_summary(&rollout, *json)
        }
    }
}

fn ccl_migrate(input: &str, out: Option<&str>, json: bool) -> CanvasResult<()> {
    let graph_content = std::fs::read_to_string(input).map_err(CanvasError::Io)?;
    let graph: VisualGraph =
        serde_json::from_str(&graph_content).map_err(CanvasError::Serialization)?;
    let migrated =
        graph_to_ccl(&graph).map_err(|error| CanvasError::Validation(error.to_string()))?;
    if let Some(out_path) = out {
        std::fs::write(out_path, &migrated.text).map_err(CanvasError::Io)?;
    }
    if json {
        let core_ir_hash = migrated
            .contract
            .core_ir_hash()
            .map_err(|error| CanvasError::Validation(error.to_string()))?;
        let report = serde_json::json!({
            "contract": migrated.contract.name,
            "handler": migrated.handler_name,
            "text": migrated.text,
            "text_hash": migrated.text_hash,
            "core_ir_hash": core_ir_hash,
            "notes": migrated.notes,
        });
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{}", migrated.text);
        for note in &migrated.notes {
            eprintln!("note: {note}");
        }
    }
    Ok(())
}

fn build_artifact(input: &str, out: &str, config_manager: &ConfigManager) -> CanvasResult<()> {
    info!("Building artifact bundle from {} into {}", input, out);

    let graph_content = std::fs::read_to_string(input).map_err(CanvasError::Io)?;
    let graph: VisualGraph =
        serde_json::from_str(&graph_content).map_err(CanvasError::Serialization)?;

    let output = build_artifact_bundle(&graph, config_manager.config(), std::path::Path::new(out))?;

    info!("Artifact bundle built successfully");
    info!("Graph file: {}", output.graph_path.display());
    info!(
        "Canonical graph file: {}",
        output.canonical_graph_path.display()
    );
    info!(
        "Node-pack lock file: {}",
        output.node_pack_lock_path.display()
    );
    info!("WASM file: {}", output.wasm_path.display());
    info!("ABI file: {}", output.abi_path.display());
    info!("WIT directory: {}", output.wit_dir.display());
    if let Some(core_path) = &output.core_path {
        info!("CoreIR file: {}", core_path.display());
    }
    if let Some(core_check_path) = &output.core_check_path {
        info!("CoreIR check file: {}", core_check_path.display());
    }
    info!(
        "Safety report file: {}",
        output.safety_report_path.display()
    );
    info!("Manifest file: {}", output.manifest_path.display());
    Ok(())
}

/// Loads the trust policy from `--trusted-signers`, or from the file named by
/// `CANVAS_TRUSTED_SIGNERS` when the flag is absent.
fn load_trusted_signers(path: Option<&str>) -> CanvasResult<Option<TrustedSigners>> {
    let path = match path {
        Some(path) => Some(path.to_string()),
        None => std::env::var("CANVAS_TRUSTED_SIGNERS")
            .ok()
            .filter(|p| !p.trim().is_empty()),
    };
    path.map(|p| TrustedSigners::load(std::path::Path::new(&p)))
        .transpose()
}

fn report_signature_check(check: &SignatureCheck) {
    match check.status {
        SignatureStatus::Trusted => info!(
            "Signatures: trusted (Ed25519 + ML-DSA-65) from {}",
            check.trusted_signers.join(", ")
        ),
        SignatureStatus::ValidUntrusted => warn!(
            "Signatures: {} valid ({} hybrid), but no --trusted-signers policy was given, \
             so nothing confirms who signed this bundle",
            check.signature_count, check.hybrid_count
        ),
        SignatureStatus::Unsigned => warn!("Signatures: none. This bundle is unsigned."),
    }
}

fn report_safety_report_signature_check(check: &SignatureCheck) {
    match check.status {
        SignatureStatus::Trusted => info!(
            "Safety report signatures: trusted (Ed25519 + ML-DSA-65) from {}",
            check.trusted_signers.join(", ")
        ),
        SignatureStatus::ValidUntrusted => warn!(
            "Safety report signatures: {} valid ({} hybrid), but no --trusted-signers policy was given, \
             so nothing confirms who signed the report",
            check.signature_count, check.hybrid_count
        ),
        SignatureStatus::Unsigned => warn!(
            "Safety report signatures: none. The safety report is not independently signed."
        ),
    }
}

fn report_receipt_signature_check(check: Option<&SignatureCheck>) {
    match check.map(|check| (&check.status, check)) {
        Some((SignatureStatus::Trusted, check)) => info!(
            "Receipt signatures: trusted (Ed25519 + ML-DSA-65) from {}",
            check.trusted_signers.join(", ")
        ),
        Some((SignatureStatus::ValidUntrusted, check)) => warn!(
            "Receipt signatures: {} valid ({} hybrid), but no --trusted-signers policy was given, \
             so nothing confirms who signed this receipt",
            check.signature_count, check.hybrid_count
        ),
        Some((SignatureStatus::Unsigned, _)) | None => {
            info!("Receipt signatures: none. This receipt is unsigned.");
        }
    }
}

fn verify_artifact(
    manifest: &str,
    trusted_signers: Option<&str>,
    upgrade_from: Option<&str>,
) -> CanvasResult<()> {
    info!("Verifying artifact manifest {}", manifest);
    let trust = load_trusted_signers(trusted_signers)?;
    let result = match upgrade_from {
        Some(previous) => {
            info!(
                "Checking storage-schema upgrade compatibility against {}",
                previous
            );
            verify_artifact_manifest_upgrade(
                std::path::Path::new(manifest),
                std::path::Path::new(previous),
                trust.as_ref(),
            )?
        }
        None => {
            verify_artifact_manifest_with_trust(std::path::Path::new(manifest), trust.as_ref())?
        }
    };
    info!("Artifact verification status: {}", result.status);
    info!("Graph hash: {}", result.graph_hash);
    info!("Node-pack lock hash: {}", result.node_pack_lock_hash);
    info!("WASM hash: {}", result.wasm_hash);
    info!("WIT hash: {}", result.wit_hash);
    info!("ABI hash: {}", result.json_abi_hash);
    info!("Safety report hash: {}", result.safety_report_hash);
    if let Some(core_ir_hash) = &result.core_ir_hash {
        info!("CoreIR hash: {}", core_ir_hash);
    }
    if let Some(core_check_hash) = &result.core_check_hash {
        info!("CoreIR check hash: {}", core_check_hash);
    }
    if let Some(compatibility) = &result.schema_compatibility {
        info!(
            "Upgrade compatibility: compatible ({} -> {} storage field(s))",
            compatibility.storage_fields_before, compatibility.storage_fields_after
        );
        for field in &compatibility.added_fields {
            info!("Added storage field: {field}");
        }
        for state in &compatibility.added_states {
            info!("Added state: {state}");
        }
    }
    report_signature_check(&result.signatures);
    report_safety_report_signature_check(&result.safety_report_signatures);
    Ok(())
}

struct SigningKeySource<'a> {
    env: Option<&'a str>,
    file: Option<&'a str>,
}

fn sign_artifact(
    manifest: &str,
    ed25519: SigningKeySource<'_>,
    ml_dsa_65: SigningKeySource<'_>,
    classical_only: bool,
) -> CanvasResult<()> {
    let (ed25519_hex, pq_hex) = resolve_signing_keys(ed25519, ml_dsa_65, classical_only)?;
    let (sig, report_sig) = sign_artifact_bundle(
        std::path::Path::new(manifest),
        &ed25519_hex,
        pq_hex.as_deref(),
    )?;
    info!("Artifact manifest signed successfully");
    info!("Algorithm: {}", sig.algorithm);
    info!("Ed25519 public key: {}", sig.public_key);
    if let Some(pq_public_key) = &sig.pq_public_key {
        info!(
            "ML-DSA-65 public key: {}...",
            &pq_public_key[..32.min(pq_public_key.len())]
        );
    }
    info!(
        "Signed safety-report.json -> {} ({})",
        canvas_contracts::artifact::SAFETY_REPORT_SIG_FILE,
        report_sig.algorithm
    );
    Ok(())
}

fn resolve_signing_keys(
    ed25519: SigningKeySource<'_>,
    ml_dsa_65: SigningKeySource<'_>,
    classical_only: bool,
) -> CanvasResult<(String, Option<String>)> {
    let ed25519_hex =
        resolve_signing_key_hex(&ed25519, "--key-env or --key-file")?.ok_or_else(|| {
            CanvasError::Config("Provide --key-env or --key-file to sign".to_string())
        })?;
    let pq_hex = resolve_signing_key_hex(&ml_dsa_65, "--pq-key-env or --pq-key-file")?;
    let pq_hex =
        match (pq_hex, classical_only) {
            (Some(_), true) => {
                return Err(CanvasError::Config(
                    "--classical-only cannot be combined with an ML-DSA-65 key".to_string(),
                ))
            }
            (Some(pq_hex), false) => Some(pq_hex),
            (None, true) => {
                warn!("Signing with Ed25519 only; this signature will not satisfy a trust policy");
                None
            }
            (None, false) => return Err(CanvasError::Config(
                "Provide --pq-key-env or --pq-key-file for the ML-DSA-65 half of the signature \
                 (or --classical-only to sign with Ed25519 alone). \
                 `artifact keygen` creates both keys."
                    .to_string(),
            )),
        };
    Ok((ed25519_hex, pq_hex))
}

fn release_manifest(
    version: &str,
    name: &str,
    target: Option<&str>,
    out: &str,
    files: &[String],
) -> CanvasResult<()> {
    let out_path = std::path::PathBuf::from(out);
    let file_paths: Vec<std::path::PathBuf> = files.iter().map(std::path::PathBuf::from).collect();
    let manifest = build_release_manifest(
        &out_path,
        name,
        version,
        target.map(str::to_string),
        &file_paths,
    )?;
    manifest.write_to_path(&out_path)?;
    info!("Release manifest written to {}", out_path.display());
    info!("Release: {} {}", manifest.name, manifest.version);
    for file in &manifest.files {
        info!(
            "  {} ({} bytes, {})",
            file.path, file.size_bytes, file.sha256
        );
    }
    Ok(())
}

fn release_sign(
    manifest: &str,
    ed25519: SigningKeySource<'_>,
    ml_dsa_65: SigningKeySource<'_>,
    classical_only: bool,
) -> CanvasResult<()> {
    let (ed25519_hex, pq_hex) = resolve_signing_keys(ed25519, ml_dsa_65, classical_only)?;
    let sig = sign_release_manifest_file(
        std::path::Path::new(manifest),
        &ed25519_hex,
        pq_hex.as_deref(),
    )?;
    info!("Release manifest signed successfully: {}", manifest);
    info!("Algorithm: {}", sig.algorithm);
    info!("Ed25519 public key: {}", sig.public_key);
    if let Some(pq_public_key) = &sig.pq_public_key {
        info!(
            "ML-DSA-65 public key: {}...",
            &pq_public_key[..32.min(pq_public_key.len())]
        );
    }
    Ok(())
}

fn release_verify(manifest: &str, trusted_signers: Option<&str>) -> CanvasResult<()> {
    info!("Verifying release manifest {}", manifest);
    let trust = load_trusted_signers(trusted_signers)?;
    let result =
        verify_release_manifest_with_trust(std::path::Path::new(manifest), trust.as_ref())?;
    info!("Release: {} {}", result.name, result.version);
    info!("Files checked: {}", result.files_checked);
    report_signature_check(&result.signatures);
    Ok(())
}

fn release_inspect(manifest: &str, as_json: bool) -> CanvasResult<()> {
    let parsed = ReleaseManifest::read_from_path(std::path::Path::new(manifest))?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&parsed)?);
        return Ok(());
    }
    info!("Release manifest schema: {}", parsed.schema);
    info!("Release: {} {}", parsed.name, parsed.version);
    if let Some(target) = &parsed.target {
        info!("Target: {}", target);
    }
    for file in &parsed.files {
        info!(
            "  {} ({} bytes, {})",
            file.path, file.size_bytes, file.sha256
        );
    }
    info!("Signatures: {}", parsed.signatures.len());
    Ok(())
}

fn keygen_artifact(name: &str, out_dir: &str) -> CanvasResult<()> {
    let dir = std::path::Path::new(out_dir);
    std::fs::create_dir_all(dir).map_err(CanvasError::Io)?;
    let ed_path = dir.join("ed25519.key");
    let pq_path = dir.join("ml-dsa-65.key");
    let signer_path = dir.join("signer.json");
    for path in [&ed_path, &pq_path, &signer_path] {
        if path.exists() {
            return Err(CanvasError::Config(format!(
                "{} already exists; refusing to overwrite a key",
                path.display()
            )));
        }
    }

    let signer = generate_signer(name);
    write_secret_file(&ed_path, &signer.ed25519_seed_hex)?;
    write_secret_file(&pq_path, &signer.ml_dsa_65_seed_hex)?;
    let trust = TrustedSigners {
        signers: vec![signer.trusted.clone()],
    };
    let mut json = serde_json::to_string_pretty(&trust)?;
    json.push('\n');
    std::fs::write(&signer_path, json).map_err(CanvasError::Io)?;

    info!("Wrote Ed25519 key to {}", ed_path.display());
    info!("Wrote ML-DSA-65 seed to {}", pq_path.display());
    info!(
        "Wrote trust entry to {} (public keys only; share it with verifiers)",
        signer_path.display()
    );
    Ok(())
}

/// Creates a new file readable only by its owner and writes `contents`.
fn write_secret_file(path: &std::path::Path, contents: &str) -> CanvasResult<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(CanvasError::Io)?;
    file.write_all(contents.as_bytes())
        .map_err(CanvasError::Io)?;
    file.write_all(b"\n").map_err(CanvasError::Io)?;
    Ok(())
}

fn inspect_artifact(manifest: &str, as_json: bool) -> CanvasResult<()> {
    let manifest = inspect_artifact_manifest(std::path::Path::new(manifest))?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&manifest)?);
        return Ok(());
    }

    info!("Manifest: {}", manifest.name);
    info!("Version: {}", manifest.version);
    info!("Target: {}", manifest.target);
    info!("Schema: {}", manifest.schema);
    info!("WASM hash: {}", manifest.artifact.wasm_hash);
    info!("Graph hash: {}", manifest.source.graph_hash);
    info!("WIT package: {}", manifest.abi.wit_package);
    info!("WIT hash: {}", manifest.abi.wit_hash);
    info!("Validation status: {}", manifest.validation.status);
    info!("Signatures: {}", manifest.signatures.len());
    Ok(())
}

fn resolve_signing_key_hex(
    source: &SigningKeySource<'_>,
    flags: &str,
) -> CanvasResult<Option<String>> {
    match (source.env, source.file) {
        (Some(_), Some(_)) => Err(CanvasError::Config(format!("Use only one of {}", flags))),
        (Some(env_name), None) => {
            let value = std::env::var(env_name).map_err(|_| {
                CanvasError::Config(format!("Signing key env var '{}' is not set", env_name))
            })?;
            Ok(Some(value.trim().to_string()))
        }
        // Same permission check as deploy keys: the file must not be group-
        // or world-readable.
        (None, Some(path)) => read_private_key_file(path).map(Some),
        (None, None) => Ok(None),
    }
}

fn wasm_validate(wasm: &str, profile: &str, out: Option<&str>) -> CanvasResult<()> {
    let wasm_bytes = std::fs::read(wasm).map_err(CanvasError::Io)?;
    let runtime_profile = match profile {
        "baals-wasm-v1" => baals_wasm_v1_profile(),
        other => {
            return Err(CanvasError::Config(format!(
                "Unsupported runtime profile '{}'",
                other
            )))
        }
    };

    let report = validate_wasm_against_profile(&wasm_bytes, &runtime_profile)?;
    if let Some(out_path) = out {
        let content = serde_json::to_string_pretty(&report)?;
        std::fs::write(out_path, content).map_err(CanvasError::Io)?;
        info!("WASM validation report written to {}", out_path);
    }

    info!("WASM validation status: {}", report.status);
    info!("Profile: {}", report.target_profile);
    info!("WASM size: {} bytes", report.inspection.size_bytes);
    info!("Imports: {}", report.inspection.imports.len());
    info!("Exports: {}", report.inspection.exports.len());

    if !report.warnings.is_empty() {
        for warning in &report.warnings {
            info!("warning: {}", warning);
        }
    }
    if !report.errors.is_empty() {
        for err in &report.errors {
            error!("error: {}", err);
        }
        return Err(CanvasError::Validation(
            "WASM validation failed".to_string(),
        ));
    }
    Ok(())
}

fn wasm_inspect(wasm: &str, as_json: bool, wat_out: Option<&str>) -> CanvasResult<()> {
    let wasm_bytes = std::fs::read(wasm).map_err(CanvasError::Io)?;
    let inspection = inspect_wasm(&wasm_bytes)?;

    if as_json {
        println!("{}", serde_json::to_string_pretty(&inspection)?);
    } else {
        info!("WASM inspect:");
        info!("  size_bytes={}", inspection.size_bytes);
        info!("  imports={}", inspection.imports.len());
        info!("  exports={}", inspection.exports.len());
        info!("  memory_pages={}", inspection.memory_pages);
        info!("  has_wasi={}", inspection.has_wasi);
        info!("  has_threads={}", inspection.has_threads);
        info!("  has_multi_memory={}", inspection.has_multi_memory);
        info!("  has_memory64={}", inspection.has_memory64);
        info!("  float_operator_count={}", inspection.float_operator_count);
    }

    if let Some(wat_path) = wat_out {
        let wat = print_wat(&wasm_bytes)?;
        std::fs::write(wat_path, wat).map_err(CanvasError::Io)?;
        info!("WAT disassembly written to {}", wat_path);
    }
    Ok(())
}

fn wit_generate(input: Option<&str>, out: &str) -> CanvasResult<()> {
    let out_dir = std::path::Path::new(out);
    let files = if let Some(path) = input {
        let graph_content = std::fs::read_to_string(path).map_err(CanvasError::Io)?;
        let graph: VisualGraph =
            serde_json::from_str(&graph_content).map_err(CanvasError::Serialization)?;
        info!(
            "Generating graph-driven WIT package from '{}' into '{}'",
            path,
            out_dir.display()
        );
        generate_wit_package_from_graph(&graph, out_dir)?
    } else {
        generate_wit_package(out_dir)?
    };
    let hash = hash_wit_package(out_dir)?;
    info!(
        "Generated {} WIT files in {}",
        files.len(),
        out_dir.display()
    );
    info!("WIT hash: {}", hash);
    Ok(())
}

fn wit_validate(wit: &str) -> CanvasResult<()> {
    let dir = std::path::Path::new(wit);
    let report = validate_wit_package(dir)?;
    info!("WIT package: {}", report.package);
    if !report.warnings.is_empty() {
        for warning in &report.warnings {
            info!("warning: {}", warning);
        }
    }
    if !report.errors.is_empty() {
        for err in &report.errors {
            error!("error: {}", err);
        }
        return Err(CanvasError::Validation("WIT validation failed".to_string()));
    }
    info!("WIT validation passed");
    Ok(())
}

fn archive_submit(
    bundle: &str,
    chrononode_url: Option<&str>,
    manifest: Option<&str>,
    config: &Config,
) -> CanvasResult<()> {
    let env_url = std::env::var("CANVAS_CHRONONODE_URL").ok();
    let chrononode_url = resolve_archive_chrononode_url(
        chrononode_url,
        config.chrononode.api_url.as_deref(),
        env_url.as_deref(),
    )?;
    let result = submit_artifact_bundle(std::path::Path::new(bundle), &chrononode_url)?;
    info!("Archive submit successful");
    info!("Storage pointer: {}", result.storage_pointer);
    info!("Content hash: {}", result.content_hash);
    if let Some(checkpoint) = &result.checkpoint_id {
        info!("Checkpoint id: {}", checkpoint);
    }

    if let Some(manifest_path) = manifest {
        let manifest_path = std::path::Path::new(manifest_path);
        let mut contract_manifest = ContractManifest::read_from_path(manifest_path)?;
        contract_manifest.archive.chrononode_pointer = Some(result.storage_pointer.clone());
        contract_manifest.archive.checkpoint_id = result.checkpoint_id.clone();
        contract_manifest.write_to_path(manifest_path)?;
        info!(
            "Updated manifest archive fields at {}",
            manifest_path.display()
        );
    }
    Ok(())
}

fn archive_verify(
    content_hash: &str,
    fetch: bool,
    chrononode_url: Option<&str>,
    bundle: Option<&str>,
    config: &Config,
) -> CanvasResult<()> {
    use canvas_contracts::artifact::bundle::{
        unpack_artifact_bundle_bytes, MAX_BUNDLE_UNPACKED_BYTES,
    };

    validate_content_hash_format(content_hash)?;
    info!("Archive content hash format is valid: {}", content_hash);
    if !fetch {
        return Ok(());
    }

    let env_url = std::env::var("CANVAS_CHRONONODE_URL").ok();
    let chrononode_url = resolve_archive_chrononode_url(
        chrononode_url,
        config.chrononode.api_url.as_deref(),
        env_url.as_deref(),
    )?;
    // A packed bundle is compressed, so its size is well under the unpacked cap.
    let bytes = canvas_contracts::chrononode::fetch_artifact_bytes(
        &chrononode_url,
        content_hash,
        MAX_BUNDLE_UNPACKED_BYTES,
    )?;
    info!(
        "Downloaded {} bytes from ChronoNode; they hash to the requested content hash",
        bytes.len()
    );

    if let Some(local) = bundle {
        let local_hash = hash_bytes_prefixed(&std::fs::read(local).map_err(CanvasError::Io)?);
        if !local_hash.eq_ignore_ascii_case(content_hash) {
            return Err(CanvasError::Validation(format!(
                "Local bundle `{local}` does not match the archived copy: local={local_hash}, archived={content_hash}"
            )));
        }
        info!(
            "Local bundle {} is byte-identical to the archived copy",
            local
        );
    }

    let unpacked = tempfile::tempdir().map_err(CanvasError::Io)?;
    unpack_artifact_bundle_bytes(&bytes, unpacked.path())?;
    let verified =
        canvas_contracts::verify_artifact_manifest(&unpacked.path().join("canvas.contract.json"))?;
    info!("Archived bundle verified: status {}", verified.status);
    report_signature_check(&verified.signatures);
    Ok(())
}

fn artifact_pack(dir: &str, out: Option<&str>) -> CanvasResult<()> {
    let dir_path = std::path::Path::new(dir);
    let out_path = match out {
        Some(out) => std::path::PathBuf::from(out),
        None => {
            let name = std::fs::canonicalize(dir_path)
                .map_err(CanvasError::Io)?
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::to_string)
                .ok_or_else(|| {
                    CanvasError::Config("Cannot name the bundle; pass --out".to_string())
                })?;
            let parent = std::fs::canonicalize(dir_path)
                .map_err(CanvasError::Io)?
                .parent()
                .map(std::path::Path::to_path_buf)
                .ok_or_else(|| {
                    CanvasError::Config("Cannot place the bundle; pass --out".to_string())
                })?;
            parent.join(format!(
                "{name}{}",
                canvas_contracts::artifact::bundle::BUNDLE_EXTENSION
            ))
        }
    };
    let content_hash =
        canvas_contracts::artifact::bundle::pack_artifact_bundle(dir_path, &out_path)?;
    info!("Packed bundle: {}", out_path.display());
    info!("Content hash: {}", content_hash);
    Ok(())
}

fn compile_contract(
    input: &str,
    output: &str,
    _optimize: bool,
    config_manager: &ConfigManager,
) -> CanvasResult<()> {
    info!("Compiling contract from {} to {}", input, output);

    // Load the visual graph
    let graph_content = std::fs::read_to_string(input).map_err(CanvasError::Io)?;

    let graph: canvas_contracts::types::VisualGraph =
        serde_json::from_str(&graph_content).map_err(CanvasError::Serialization)?;

    // Create compiler
    let compiler = Compiler::new(config_manager.config())?;

    // Validate before generating artifacts
    let validator = compiler.validator()?;
    let val_res = validator.validate(&graph)?;
    let output_path = std::path::Path::new(output);
    let val_path = derive_compile_sidecar_path(output_path, "validation-report.json");
    let graph_hash = canonical_graph_hash(&graph)?;
    let target_adapter = graph
        .metadata
        .get("target_adapter")
        .cloned()
        .unwrap_or_else(|| "baals".to_string());
    let val_json = serde_json::json!({
        "schema_version": "canvas.validation.v1",
        "graph_schema_version": graph.schema_version,
        "graph_hash": graph_hash,
        "graph_canonicalization": GRAPH_CANONICALIZATION,
        "target_adapter": target_adapter,
        "node_count": graph.nodes.len(),
        "connection_count": graph.connections.len(),
        "is_valid": val_res.is_valid,
        "errors": val_res.errors.clone(),
        "warnings": val_res.warnings.clone()
    });
    std::fs::write(&val_path, serde_json::to_string_pretty(&val_json)?).map_err(CanvasError::Io)?;

    if !val_res.is_valid {
        return Err(CanvasError::Validation(format!(
            "Graph validation failed with {} error(s). See {} for details.",
            val_res.errors.len(),
            val_path.display()
        )));
    }

    // Compile the graph (CoreIR back end when lowerable, legacy fallback otherwise)
    let result = compiler.compile_with_coreir(&graph)?;

    // Write WASM output
    std::fs::write(output_path, &result.wasm_bytes).map_err(CanvasError::Io)?;

    // Write ABI
    let abi_path = derive_compile_sidecar_path(output_path, "abi.json");
    let abi_content =
        serde_json::to_string_pretty(&result.abi).map_err(CanvasError::Serialization)?;
    std::fs::write(&abi_path, abi_content).map_err(CanvasError::Io)?;

    // Calculate hashes for lockfile
    let wasm_hash = hash_bytes_prefixed(&result.wasm_bytes);
    let mut node_types: Vec<String> = graph.nodes.iter().map(|n| n.node_type.clone()).collect();
    node_types.sort();
    node_types.dedup();

    // Write graph.lock.json
    let lock_path = derive_compile_sidecar_path(output_path, "graph.lock.json");
    let lock_json = serde_json::json!({
        "schema_version": "canvas.graph.lock.v1",
        "graph_schema_version": graph.schema_version,
        "project_name": graph.name,
        "target_adapter": target_adapter,
        "graph_canonicalization": GRAPH_CANONICALIZATION,
        "node_count": graph.nodes.len(),
        "connection_count": graph.connections.len(),
        "node_types": node_types,
        "gas_estimate": result.gas_estimate,
        "compiler": {
            "name": env!("CARGO_PKG_NAME"),
            "version": env!("CARGO_PKG_VERSION"),
            "wasm_target": "wasm32-unknown-unknown",
            "wasm_encoder_version": "0.38",
            "wasmtime_validation_version": "43.0.1"
        },
        "graph_hash": graph_hash,
        "wasm_hash": wasm_hash
    });
    std::fs::write(&lock_path, serde_json::to_string_pretty(&lock_json)?)
        .map_err(CanvasError::Io)?;

    info!("Compilation successful!");
    info!("WASM file: {}", output_path.display());
    info!("ABI file: {}", abi_path.display());
    info!("Lock file: {}", lock_path.display());
    info!("Validation report file: {}", val_path.display());
    info!("Gas estimate: {}", result.gas_estimate);

    if !result.warnings.is_empty() {
        info!("Warnings:");
        for warning in &result.warnings {
            info!("  - {}", warning);
        }
    }

    Ok(())
}

fn derive_compile_sidecar_path(
    output_wasm: &std::path::Path,
    sidecar_suffix: &str,
) -> std::path::PathBuf {
    let parent = output_wasm
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."));
    let stem = output_wasm
        .file_stem()
        .and_then(std::ffi::OsStr::to_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("contract");
    parent.join(format!("{}.{}", stem, sidecar_suffix))
}

fn simulate_graph(
    graph_path: &str,
    _input: Option<&str>,
    gas_limit: u64,
    config_manager: &ConfigManager,
) -> CanvasResult<()> {
    info!("Simulating graph: {}", graph_path);

    // Load the visual graph
    let graph_content = std::fs::read_to_string(graph_path).map_err(CanvasError::Io)?;
    let graph: VisualGraph =
        serde_json::from_str(&graph_content).map_err(CanvasError::Serialization)?;

    // Build a fully populated node registry
    let mut registry = NodeRegistry::new();
    for def in builtin_node_definitions() {
        registry.register_node(def);
    }

    // Create executor and execution context. Attach a ChronoNode client when
    // an explicit non-mock endpoint is configured so ChronoNode fetch nodes
    // query real history instead of failing closed.
    let config = config_manager.config();
    let mut executor = GraphExecutor::new(registry);
    if let Some(url) = config
        .chrononode
        .api_url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty() && !url.eq_ignore_ascii_case("mock"))
    {
        executor = executor.with_chrononode_client(std::sync::Arc::new(
            canvas_contracts::adapter::HttpChronoNodeClient::new(url.to_string()),
        ));
    }
    let context = ExecutionContext::new(gas_limit);

    // Execute the graph
    let (trace, _final_context) = executor.execute(&graph, context)?;

    // Print execution trace
    info!("Execution completed!");
    info!("Success: {}", trace.success);
    info!("Total gas used: {}", trace.total_gas);
    info!("Steps: {}", trace.steps.len());

    for step in &trace.steps {
        info!(
            "  Step {}: {} ({})",
            step.step_number, step.node_type, step.node_id
        );
        info!(
            "    Gas: {}, Duration: {}ms",
            step.gas_consumed, step.duration_ms
        );
        if let Some(err) = &step.error {
            info!("    Error: {}", err);
        }
    }

    if let Some(err) = &trace.error {
        error!("Execution failed: {}", err);
        return Err(CanvasError::ExecutionError(err.clone()));
    }

    Ok(())
}

fn parse_simulate_arg(raw: &str) -> CanvasResult<Vec<u8>> {
    let value: serde_json::Value = serde_json::from_str(raw).map_err(|error| {
        CanvasError::Config(format!(
            "Invalid --arg JSON `{raw}` (quote bare strings for JSON): {error}"
        ))
    })?;
    encode_simulate_arg(&value)
}

fn json_u128(value: &serde_json::Value, context: &str) -> CanvasResult<u128> {
    match value {
        serde_json::Value::String(text) => text
            .parse::<u128>()
            .map_err(|error| CanvasError::Config(format!("Invalid {context} `{text}`: {error}"))),
        serde_json::Value::Number(number) => number
            .as_u64()
            .map(u128::from)
            .ok_or_else(|| CanvasError::Config(format!("{context} must be an unsigned integer"))),
        _ => Err(CanvasError::Config(format!(
            "{context} must be a decimal string or unsigned integer"
        ))),
    }
}

fn json_i128(value: &serde_json::Value, context: &str) -> CanvasResult<i128> {
    match value {
        serde_json::Value::String(text) => text
            .parse::<i128>()
            .map_err(|error| CanvasError::Config(format!("Invalid {context} `{text}`: {error}"))),
        serde_json::Value::Number(number) => number
            .as_i64()
            .map(i128::from)
            .ok_or_else(|| CanvasError::Config(format!("{context} must be a signed integer"))),
        _ => Err(CanvasError::Config(format!(
            "{context} must be a decimal string or integer"
        ))),
    }
}

fn hex_field(text: &str, context: &str) -> CanvasResult<Vec<u8>> {
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    hex::decode(digits)
        .map_err(|error| CanvasError::Config(format!("Invalid {context} hex `{text}`: {error}")))
}

/// Encodes one `--arg` JSON value into the canonical raw bytes expected by a
/// CoreIR WASM handler parameter (16-byte LE uint/int, 1-byte bool, raw UTF-8
/// text/address, or raw bytes).
fn encode_simulate_arg(value: &serde_json::Value) -> CanvasResult<Vec<u8>> {
    match value {
        serde_json::Value::String(text) => Ok(text.as_bytes().to_vec()),
        serde_json::Value::Bool(flag) => Ok(vec![u8::from(*flag)]),
        serde_json::Value::Number(number) => {
            if let Some(unsigned) = number.as_u64() {
                Ok(u128::from(unsigned).to_le_bytes().to_vec())
            } else if let Some(signed) = number.as_i64() {
                Ok(i128::from(signed).to_le_bytes().to_vec())
            } else {
                Err(CanvasError::Config(format!(
                    "Unsupported --arg number `{number}`; use {{\"type\":\"uint\"|\"int\",\"value\":\"<decimal>\"}}"
                )))
            }
        }
        serde_json::Value::Object(object) => {
            let kind = object
                .get("type")
                .or_else(|| object.get("kind"))
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    CanvasError::Config(
                        "--arg object needs a string `type` (uint, int, bool, text, address, bytes)"
                            .to_string(),
                    )
                })?;
            match kind {
                "uint" => {
                    let value = object.get("value").ok_or_else(|| {
                        CanvasError::Config("--arg uint needs a `value`".to_string())
                    })?;
                    Ok(json_u128(value, "uint argument")?
                        .to_le_bytes()
                        .to_vec())
                }
                "int" => {
                    let value = object.get("value").ok_or_else(|| {
                        CanvasError::Config("--arg int needs a `value`".to_string())
                    })?;
                    Ok(json_i128(value, "int argument")?
                        .to_le_bytes()
                        .to_vec())
                }
                "bool" => {
                    let value = object
                        .get("value")
                        .and_then(serde_json::Value::as_bool)
                        .ok_or_else(|| {
                            CanvasError::Config(
                                "--arg bool needs a boolean `value`".to_string(),
                            )
                        })?;
                    Ok(vec![u8::from(value)])
                }
                "text" | "address" => {
                    let value = object
                        .get("value")
                        .and_then(serde_json::Value::as_str)
                        .ok_or_else(|| {
                            CanvasError::Config(format!(
                                "--arg {kind} needs a string `value`"
                            ))
                        })?;
                    Ok(value.as_bytes().to_vec())
                }
                "bytes" => {
                    let value = object
                        .get("value")
                        .or_else(|| object.get("hex"))
                        .and_then(serde_json::Value::as_str)
                        .ok_or_else(|| {
                            CanvasError::Config(
                                "--arg bytes needs a hex string `value` or `hex`".to_string(),
                            )
                        })?;
                    hex_field(value, "bytes argument")
                }
                other => Err(CanvasError::Config(format!(
                    "Unknown --arg type `{other}` (expected uint, int, bool, text, address or bytes)"
                ))),
            }
        }
        _ => Err(CanvasError::Config(
            "--arg must be a JSON string, bool, integer, or typed object".to_string(),
        )),
    }
}

fn load_simulate_storage(path: &str) -> CanvasResult<std::collections::BTreeMap<Vec<u8>, Vec<u8>>> {
    let content = std::fs::read_to_string(path).map_err(CanvasError::Io)?;
    let value: serde_json::Value =
        serde_json::from_str(&content).map_err(CanvasError::Serialization)?;
    let object = value.as_object().ok_or_else(|| {
        CanvasError::Config(
            "Storage JSON must be an object mapping hex keys to hex values".to_string(),
        )
    })?;
    let mut storage = std::collections::BTreeMap::new();
    for (key, value) in object {
        let key_bytes = hex_field(key, "storage key")?;
        let value_text = value.as_str().ok_or_else(|| {
            CanvasError::Config(format!(
                "Storage value for key `{key}` must be a hex string"
            ))
        })?;
        let value_bytes = hex_field(value_text, "storage value")?;
        storage.insert(key_bytes, value_bytes);
    }
    Ok(storage)
}

#[allow(clippy::too_many_arguments)]
fn simulate_contract(
    contract: &str,
    input: Option<&str>,
    method: &str,
    raw_args: &[String],
    storage_path: Option<&str>,
    gas_limit: u64,
    json: bool,
    config_manager: &ConfigManager,
) -> CanvasResult<()> {
    if !json {
        info!("Simulating contract: {}", contract);
    }

    // Load WASM bytes
    let wasm_bytes = std::fs::read(contract).map_err(CanvasError::Io)?;

    // Load input data if provided
    let input_data = if let Some(input_file) = input {
        let content = std::fs::read_to_string(input_file).map_err(CanvasError::Io)?;
        serde_json::from_str(&content).map_err(CanvasError::Serialization)?
    } else {
        serde_json::Value::Null
    };

    let args: Vec<Vec<u8>> = raw_args
        .iter()
        .map(|raw| parse_simulate_arg(raw))
        .collect::<CanvasResult<_>>()?;
    let initial_storage = match storage_path {
        Some(path) => load_simulate_storage(path)?,
        None => std::collections::BTreeMap::new(),
    };

    // Create runtime
    let runtime = canvas_contracts::wasm::WasmRuntime::new(config_manager.config())?;

    // Simulate execution through BaaLS method dispatch with raw args/storage
    let result = runtime.call_with_storage(
        &wasm_bytes,
        method,
        &args,
        input_data,
        gas_limit,
        &initial_storage,
    )?;

    if json {
        let storage_json: std::collections::BTreeMap<String, String> = result
            .env_storage
            .iter()
            .map(|(key, value)| (hex::encode(key), hex::encode(value)))
            .collect();
        let report = serde_json::json!({
            "method": method,
            "output": result.output,
            "gas_used": result.gas_used,
            "events": result.events,
            "storage": storage_json,
        });
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }

    info!("Simulation completed!");
    info!("Gas used: {}", result.gas_used);
    info!("Output: {}", serde_json::to_string_pretty(&result.output)?);

    if !result.events.is_empty() {
        info!("Events emitted:");
        for event in &result.events {
            info!(
                "  - {}: {}",
                event.name,
                serde_json::to_string_pretty(&event.data)?
            );
        }
    }

    Ok(())
}

fn deploy_contract(
    contract: Option<&str>,
    manifest: Option<&str>,
    args: Option<&str>,
    key: Option<&str>,
    key_env: Option<&str>,
    trusted_signers: Option<&str>,
    config_manager: &ConfigManager,
) -> CanvasResult<()> {
    let trust = load_trusted_signers(trusted_signers)?;
    let (wasm_bytes, manifest_path) = resolve_deploy_wasm(contract, manifest, trust.as_ref())?;
    info!("Deploying contract artifact ({} bytes)", wasm_bytes.len());

    // Zeroized when dropped, including on every early return below.
    let private_key = resolve_deploy_private_key(key, key_env)?;

    // Parse constructor arguments
    let constructor_args = if let Some(args_str) = args {
        serde_json::from_str(args_str).map_err(CanvasError::Serialization)?
    } else {
        serde_json::Value::Null
    };

    // Create BaaLS client
    let baals_client = canvas_contracts::baals::create_client(config_manager.config())?;

    // Deploy contract
    let deployment_result =
        baals_client.deploy_contract(&wasm_bytes, constructor_args, &private_key)?;

    if baals_client.is_mock() {
        warn!("MOCK deployment: nothing was sent to a BaaLS node.");
        warn!("Mock contract id: {}", deployment_result.contract_address);
        if manifest_path.is_some() {
            warn!("The manifest was left unchanged; mock results are never recorded as receipts.");
        }
        return Ok(());
    }

    info!("Deployment successful!");
    info!("Contract id: {}", deployment_result.contract_address);
    if !deployment_result.transaction_hash.is_empty() {
        info!("Transaction hash: {}", deployment_result.transaction_hash);
    }

    if let Some(manifest_path) = manifest_path {
        let mut contract_manifest = ContractManifest::read_from_path(&manifest_path)?;
        contract_manifest.deployment.contract_id = Some(deployment_result.contract_address.clone());
        contract_manifest.deployment.transaction_hash =
            Some(deployment_result.transaction_hash.clone()).filter(|h| !h.is_empty());
        contract_manifest.deployment.block_height =
            Some(deployment_result.block_number).filter(|h| *h > 0);
        contract_manifest.write_to_path(&manifest_path)?;
        info!("Updated deployment receipt in {}", manifest_path.display());
    }

    Ok(())
}

fn resolve_deploy_wasm(
    contract: Option<&str>,
    manifest: Option<&str>,
    trust: Option<&TrustedSigners>,
) -> CanvasResult<(Vec<u8>, Option<std::path::PathBuf>)> {
    match (contract, manifest) {
        (Some(_), Some(_)) => Err(CanvasError::Config(
            "Provide either --contract or --manifest, not both".to_string(),
        )),
        (None, None) => Err(CanvasError::Config(
            "Provide --manifest for bundle-first deploy (or --contract for legacy deploy)"
                .to_string(),
        )),
        (Some(contract_path), None) => {
            if trust.is_some() {
                return Err(CanvasError::Config(
                    "A trusted signers policy needs a signed bundle: use --manifest, not --contract"
                        .to_string(),
                ));
            }
            warn!("Deploying a bare WASM file: no hashes or signatures are checked");
            let wasm_bytes = std::fs::read(contract_path).map_err(CanvasError::Io)?;
            Ok((wasm_bytes, None))
        }
        (None, Some(manifest_path)) => {
            let manifest_path = std::path::PathBuf::from(manifest_path);
            if canvas_contracts::artifact::bundle::is_bundle_archive(&manifest_path) {
                return Err(CanvasError::Config(
                    "Deploy from the bundle directory's canvas.contract.json, not a packed .tar.zst: the deployment receipt is written into the manifest"
                        .to_string(),
                ));
            }
            let verified = verify_artifact_manifest_with_trust(&manifest_path, trust)?;
            report_signature_check(&verified.signatures);
            report_safety_report_signature_check(&verified.safety_report_signatures);
            let bundle_dir = manifest_path.parent().ok_or_else(|| {
                CanvasError::Validation("Manifest path must have a parent directory".to_string())
            })?;
            let wasm_path = bundle_dir.join("contract.wasm");
            let wasm_bytes = std::fs::read(&wasm_path).map_err(CanvasError::Io)?;
            Ok((wasm_bytes, Some(manifest_path)))
        }
    }
}

/// Environment variable read for the deploy key when neither `--key` nor
/// `--key-env` is given.
const DEPLOY_KEY_ENV: &str = "CANVAS_PRIVATE_KEY";

/// Resolves the deploy key: `--key` file (mode 600), `--key-env VAR`,
/// `CANVAS_PRIVATE_KEY`, then a no-echo prompt, but only when stdin is a
/// terminal so scripts fail fast instead of hanging. The key is returned in a
/// buffer that is wiped when dropped.
fn resolve_deploy_private_key(
    key_file: Option<&str>,
    key_env: Option<&str>,
) -> CanvasResult<zeroize::Zeroizing<String>> {
    use std::io::IsTerminal;

    let explicit = resolve_signing_key_hex(
        &SigningKeySource {
            env: key_env,
            file: key_file,
        },
        "--key or --key-env",
    )?
    .map(zeroize::Zeroizing::new);
    let key = match explicit {
        Some(key) => key,
        None => match std::env::var(DEPLOY_KEY_ENV) {
            Ok(value) => {
                let value = zeroize::Zeroizing::new(value);
                zeroize::Zeroizing::new(value.trim().to_string())
            }
            Err(_) if std::io::stdin().is_terminal() => {
                let value = zeroize::Zeroizing::new(
                    rpassword::prompt_password("Private key for deployment: ")
                        .map_err(CanvasError::Io)?,
                );
                zeroize::Zeroizing::new(value.trim().to_string())
            }
            Err(_) => {
                return Err(CanvasError::Config(format!(
                    "No deploy key: pass --key <file>, --key-env <VAR>, or set {DEPLOY_KEY_ENV}"
                )))
            }
        },
    };
    if key.is_empty() {
        return Err(CanvasError::Config(
            "Deploy private key must not be empty".to_string(),
        ));
    }
    Ok(key)
}

fn read_private_key_file(path: &str) -> CanvasResult<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = std::fs::metadata(path).map_err(CanvasError::Io)?;
        let mode = metadata.permissions().mode() & 0o777;
        if (mode & 0o077) != 0 {
            return Err(CanvasError::PermissionDenied(format!(
                "Insecure key file permissions for '{}': {:o}. Expected 600.",
                path, mode
            )));
        }
    }

    let key_content = std::fs::read_to_string(path).map_err(CanvasError::Io)?;
    let private_key = key_content.trim().to_string();
    if private_key.is_empty() {
        return Err(CanvasError::Validation(format!(
            "Private key file '{}' is empty",
            path
        )));
    }
    Ok(private_key)
}

/// The CLI has no editor server: the visual editor is the Tauri desktop app in
/// `frontend/`. Refuse instead of reporting success for a server that never
/// starts.
fn start_editor(port: u16, host: &str) -> CanvasResult<()> {
    Err(CanvasError::Config(format!(
        "`canvas-contracts editor` cannot serve the editor on {}:{}: the CLI has no \
         editor server. Run the desktop app instead: `cd frontend && npm install && \
         npm run tauri dev` (or `npm run dev` for browser-only UI work).",
        host, port
    )))
}

fn show_info() -> CanvasResult<()> {
    let info = lib_info();
    println!("Canvas Contracts");
    println!("===============");
    println!("Name: {}", info.name);
    println!("Version: {}", info.version);
    println!("Description: {}", info.description);
    println!();
    println!("Features:");
    println!("  - Visual smart contract development");
    println!("  - WASM compilation pipeline");
    println!("  - BaaLS integration");
    println!("  - Real-time simulation");
    println!("  - Cross-platform support");

    Ok(())
}

fn validate_graph(input: &str, config_manager: &ConfigManager) -> CanvasResult<()> {
    info!("Validating graph: {}", input);

    // Load the visual graph
    let graph_content = std::fs::read_to_string(input).map_err(CanvasError::Io)?;

    let graph: canvas_contracts::types::VisualGraph =
        serde_json::from_str(&graph_content).map_err(CanvasError::Serialization)?;

    // Create validator
    let validator = canvas_contracts::compiler::Validator::new(config_manager.config())?;

    // Validate the graph
    let validation_result = validator.validate(&graph)?;

    if validation_result.is_valid {
        info!("Graph validation successful!");
        if !validation_result.warnings.is_empty() {
            info!("Warnings:");
            for warning in &validation_result.warnings {
                info!("  - {}", warning);
            }
        }
    } else {
        error!("Graph validation failed!");
        for error in &validation_result.errors {
            error!("  - {}", error);
        }
        return Err(CanvasError::Validation(
            "Graph validation failed".to_string(),
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        acquire_rollout_state_lock, encode_simulate_arg, load_simulate_storage, parse_simulate_arg,
        read_private_key_file, resolve_deploy_private_key,
    };
    use std::fs;

    #[test]
    fn deploy_key_comes_from_named_env_var_trimmed() {
        let var = "CANVAS_TEST_DEPLOY_KEY_NAMED_ENV";
        std::env::set_var(var, "  abcd1234\n");
        let key = resolve_deploy_private_key(None, Some(var)).unwrap();
        std::env::remove_var(var);
        assert_eq!(key.as_str(), "abcd1234");
    }

    #[test]
    fn deploy_key_rejects_missing_or_blank_named_env_var() {
        let var = "CANVAS_TEST_DEPLOY_KEY_UNSET_OR_BLANK";
        std::env::remove_var(var);
        let error = resolve_deploy_private_key(None, Some(var)).unwrap_err();
        assert!(error.to_string().contains("is not set"), "{error}");

        std::env::set_var(var, "   ");
        let error = resolve_deploy_private_key(None, Some(var)).unwrap_err();
        std::env::remove_var(var);
        assert!(error.to_string().contains("must not be empty"), "{error}");
    }

    #[test]
    fn deploy_key_rejects_both_file_and_env() {
        let error =
            resolve_deploy_private_key(Some("/nonexistent/key"), Some("ANY_VAR")).unwrap_err();
        assert!(error.to_string().contains("Use only one of"), "{error}");
    }

    #[test]
    fn simulate_arg_json_encodes_canonical_handler_bytes() {
        let encode = |text: &str| parse_simulate_arg(text).unwrap();
        assert_eq!(
            encode("{\"type\":\"uint\",\"value\":\"340282366920938463463374607431768211455\"}"),
            u128::MAX.to_le_bytes().to_vec()
        );
        assert_eq!(encode("42"), 42u128.to_le_bytes().to_vec());
        assert_eq!(
            encode("{\"type\":\"int\",\"value\":\"-170141183460469231731687303715884105728\"}"),
            i128::MIN.to_le_bytes().to_vec()
        );
        assert_eq!(encode("-7"), (-7i128).to_le_bytes().to_vec());
        assert_eq!(encode("true"), vec![1]);
        assert_eq!(encode("{\"type\":\"bool\",\"value\":false}"), vec![0]);
        assert_eq!(encode("\"alice\""), b"alice".to_vec());
        assert_eq!(
            encode("{\"type\":\"address\",\"value\":\"0xabc\"}"),
            b"0xabc".to_vec()
        );
        assert_eq!(
            encode("{\"type\":\"bytes\",\"value\":\"0x00ff\"}"),
            vec![0x00, 0xff]
        );
        assert_eq!(
            encode("{\"type\":\"bytes\",\"hex\":\"deadbeef\"}"),
            vec![0xde, 0xad, 0xbe, 0xef]
        );
        assert!(parse_simulate_arg("not-json").is_err());
        assert!(parse_simulate_arg("{\"type\":\"uint\",\"value\":\"-1\"}").is_err());
        assert!(parse_simulate_arg("{\"type\":\"bytes\",\"value\":\"zz\"}").is_err());
        assert!(parse_simulate_arg("{\"type\":\"mystery\",\"value\":1}").is_err());
        assert!(encode_simulate_arg(&serde_json::json!({"type": "bool", "value": 1})).is_err());
    }

    #[test]
    fn simulate_storage_json_roundtrips_hex_keys_and_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("storage.json");
        fs::write(&path, r#"{"0x00ff":"deadbeef","":""}"#).unwrap();
        let storage = load_simulate_storage(path.to_str().unwrap()).unwrap();
        assert_eq!(
            storage.get(&vec![0x00, 0xff]).unwrap(),
            &vec![0xde, 0xad, 0xbe, 0xef]
        );
        assert_eq!(storage.get(&Vec::<u8>::new()).unwrap(), &Vec::<u8>::new());

        fs::write(&path, "[]").unwrap();
        assert!(load_simulate_storage(path.to_str().unwrap()).is_err());
        fs::write(&path, "{\"00\":\"zz\"}").unwrap();
        assert!(load_simulate_storage(path.to_str().unwrap()).is_err());
    }

    #[test]
    fn read_private_key_file_rejects_empty() {
        let dir = tempfile::tempdir().unwrap();
        let key_path = dir.path().join("key.txt");
        fs::write(&key_path, " \n ").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&key_path).unwrap().permissions();
            perms.set_mode(0o600);
            fs::set_permissions(&key_path, perms).unwrap();
        }
        let err = read_private_key_file(key_path.to_str().unwrap()).unwrap_err();
        assert!(err.to_string().contains("is empty"));
    }

    #[cfg(unix)]
    #[test]
    fn read_private_key_file_requires_0600_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let key_path = dir.path().join("key.txt");
        fs::write(&key_path, "deadbeef").unwrap();

        let mut perms = fs::metadata(&key_path).unwrap().permissions();
        perms.set_mode(0o644);
        fs::set_permissions(&key_path, perms).unwrap();

        let err = read_private_key_file(key_path.to_str().unwrap()).unwrap_err();
        assert!(err.to_string().contains("Expected 600"));
    }

    #[cfg(unix)]
    #[test]
    fn read_private_key_file_accepts_0600_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let key_path = dir.path().join("key.txt");
        fs::write(&key_path, "deadbeef").unwrap();

        let mut perms = fs::metadata(&key_path).unwrap().permissions();
        perms.set_mode(0o600);
        fs::set_permissions(&key_path, perms).unwrap();

        let key = read_private_key_file(key_path.to_str().unwrap()).unwrap();
        assert_eq!(key, "deadbeef");
    }

    #[test]
    fn rollout_state_lock_is_exclusive_and_creates_parent_and_lock_file() {
        let dir = tempfile::tempdir().unwrap();
        let state_path = dir.path().join("nested").join("state.json");
        let state_arg = state_path.to_str().unwrap().to_string();
        let first = acquire_rollout_state_lock(&state_arg).unwrap();
        assert!(dir.path().join("nested").is_dir());
        assert!(dir.path().join("nested").join("state.json.lock").is_file());

        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<()>();
        let second_path = state_arg.clone();
        let second = std::thread::spawn(move || {
            let _lock = acquire_rollout_state_lock(&second_path).unwrap();
            ready_tx.send(()).unwrap();
        });
        assert!(
            ready_rx
                .recv_timeout(std::time::Duration::from_millis(200))
                .is_err(),
            "second lock must wait while the first guard is held"
        );
        drop(first);
        ready_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("second lock acquired after first released");
        second.join().unwrap();
    }
}
