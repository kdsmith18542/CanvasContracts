import { invoke } from '@tauri-apps/api/tauri'
import { VisualGraph, CompilationResult, ValidationResult, NodeDefinition, ExecutionStep } from '../types'

export interface ExecutionTrace {
    steps: ExecutionStep[]
    total_gas: number
    success: boolean
}

export interface DebugState {
    state: 'running' | 'paused' | 'stepping' | 'finished' | 'error'
    current_step: number
    total_steps: number
    variables: Record<string, any>
}

export interface WitFileEntry {
    name: string
    content: string
}

export interface ArchiveInfo {
    status: string
    storage_pointer: string | null
    content_hash: string | null
    checkpoint_id?: string | null
}

export interface AuditBundleResult {
    wasm_bytes: string
    abi: any
    manifest: any
    safety_report: any
    canonical_graph: any
    wit_files: WitFileEntry[]
    lock: any
    validation_report: any
    archive: ArchiveInfo
}

export interface EvmCompileResult {
    contract_name: string
    source: string
    source_size_bytes: number
    source_sha256: string
    core_ir_hash: string
    graph_hash: string
    backend_schema: string
    solidity_pragma: string
    lowering_notes: string[]
}

export interface EvmArtifactManifestInfo {
    schema: string
    backend_schema: string
    input_kind: string
    contract: string
    contract_name: string
    handlers: string[]
    solidity_pragma: string
    source_file: string
    source_size_bytes: number
    source_sha256: string
    core_json_file: string
    core_json_size_bytes: number
    core_json_sha256: string
    core_ir_file: string
    core_ir_size_bytes: number
    core_ir_sha256: string
    core_ir_hash: string
    graph_hash: string | null
    ccl_text_hash: string | null
    lowering_notes: string[]
    notes: string[]
}

export interface EvmPackageResult {
    artifact_dir: string
    manifest_path: string
    files: string[]
    manifest: EvmArtifactManifestInfo
}

export interface EvmArtifactVerifyResult {
    schema: string
    manifest_path: string
    artifact_schema: string
    backend_schema: string
    contract: string
    contract_name: string
    handlers: string[]
    input_kind: string
    graph_hash: string | null
    ccl_text_hash: string | null
    source_file: string
    source_size_bytes: number
    source_sha256: string
    core_json_sha256: string
    core_ir_hash: string
    core_ir_sha256: string
    verified: boolean
    checks: string[]
}

export interface EvmBuildManifestInfo {
    schema: string
    backend_schema: string
    artifact_schema: string
    contract: string
    contract_name: string
    handlers: string[]
    solidity_pragma: string
    compiler: {
        name: string
        version: string
        optimizer_enabled: boolean
        optimizer_runs: number
        evm_version: string
    }
    source_file: string
    source_size_bytes: number
    source_sha256: string
    artifact_manifest_file: string
    artifact_manifest_sha256: string
    abi_file: string
    abi_size_bytes: number
    abi_sha256: string
    bytecode_file: string
    bytecode_size_bytes: number
    bytecode_sha256: string
    bytecode_bytes: number
    runtime_bytecode_file: string
    runtime_bytecode_size_bytes: number
    runtime_bytecode_sha256: string
    runtime_bytecode_bytes: number
    notes: string[]
}

export interface EvmBuildResult {
    artifact_dir: string
    manifest_path: string
    files: string[]
    manifest: EvmBuildManifestInfo
}

export interface EvmBuildVerifyResult {
    schema: string
    manifest_path: string
    artifact_manifest_path: string
    verified: boolean
    checks: string[]
    contract: string
    contract_name: string
    handlers: string[]
    compiler_version: string
    optimizer_enabled: boolean
    optimizer_runs: number
    evm_version: string
    source_sha256: string
    abi_sha256: string
    bytecode_sha256: string
    runtime_bytecode_sha256: string
    bytecode_bytes: number
    runtime_bytecode_bytes: number
}

export interface EvmDeploymentPlanResult {
    schema: string
    backend_schema: string
    build_schema: string
    contract: string
    contract_name: string
    handlers: string[]
    compiler_version: string
    network: string
    hardfork: string
    broadcast: boolean
    deployer: string
    local_contract_address: string
    gas_used: number
    bytecode_file: string
    bytecode_sha256: string
    bytecode_bytes: number
    runtime_bytecode_file: string
    runtime_bytecode_sha256: string
    runtime_bytecode_bytes: number
    deployed_runtime_bytes: number
    deployed_runtime_sha256: string
    runtime_matches_build: boolean
    notes: string[]
}

export interface EvmDeployRequest {
    manifest: string
    rpcUrl: string
    chainId: number | null
    privateKeyEnv: string | null
    privateKeyFile: string | null
    nonce: number | null
    gasLimit: number | null
    maxFeePerGas: string | null
    maxPriorityFeePerGas: string | null
    receiptTimeoutSeconds: number | null
    confirmations: number | null
    finalized: boolean
    finalityTimeoutSeconds: number | null
    receiptOut: string | null
    trustedSigners: string | null
}

export interface EvmDeploymentReceiptResult {
    schema: string
    backend_schema: string
    build_schema: string
    contract: string
    contract_name: string
    handlers: string[]
    compiler_version: string
    chain_id: number
    transaction_type: string
    deployer: string
    nonce: number
    contract_address: string
    transaction_hash: string
    block_number: number
    block_hash: string
    confirmations: number
    required_confirmations: number
    finalized: boolean
    finalized_block_number?: number | null
    finalized_block_hash?: string | null
    gas_used: number
    gas_limit: number
    effective_gas_price_wei: string | null
    max_fee_per_gas_wei: string
    max_priority_fee_per_gas_wei: string
    value_wei: string
    confirmed: boolean
    on_chain_code_verified: boolean
    source_sha256: string
    bytecode_sha256: string
    bytecode_bytes: number
    runtime_bytecode_sha256: string
    runtime_bytecode_bytes: number
    deployed_runtime_bytes: number
    deployed_runtime_sha256: string
    runtime_matches_build: boolean
    build_manifest_sha256: string
    notes: string[]
}

export interface EvmDeployReportResult {
    schema: string
    receipt_path: string
    receipt: EvmDeploymentReceiptResult
}

export interface EvmVerifyReceiptRequest {
    receipt: string
    manifest: string | null
    rpcUrl: string | null
    chainId: number | null
    confirmations: number | null
    finalized: boolean
    finalityTimeoutSeconds: number | null
    trustedSigners: string | null
}

export interface EvmSignatureCheckResult {
    status: 'unsigned' | 'valid_untrusted' | 'trusted'
    signature_count: number
    hybrid_count: number
    trusted_signers: string[]
}

export interface EvmSignReceiptRequest {
    receipt: string
    keyEnv: string | null
    keyFile: string | null
    pqKeyEnv: string | null
    pqKeyFile: string | null
    classicalOnly: boolean
}

export interface EvmSignatureEntryResult {
    algorithm: string
    public_key: string
    signature: string
    pq_public_key?: string | null
    pq_signature?: string | null
}

export interface EvmSignReceiptResult {
    receipt: string
    signature_path: string
    entry: EvmSignatureEntryResult
}

export interface EvmReceiptRpcCheckResult {
    chain_id: number
    transaction_hash: string
    transaction_status: number
    block_number: number
    block_hash: string
    from: string
    contract_address: string
    gas_used: number
    effective_gas_price_wei: string | null
    code_block_tag: string
    code_bytes: number
    code_sha256: string
    canonical_block_number: number
    canonical_block_hash: string
    confirmations: number
    required_confirmations: number
    finality_verified: boolean
    finalized_block_number?: number | null
    finalized_block_hash?: string | null
    checks: string[]
}

export interface EvmVerifyReceiptReportResult {
    schema: string
    verified: boolean
    mode: string
    receipt_path: string
    manifest_path: string
    checks: string[]
    receipt: EvmDeploymentReceiptResult
    rpc?: EvmReceiptRpcCheckResult | null
    signature?: EvmSignatureCheckResult | null
    notes: string[]
}

export interface ArtifactSummary {
    id: string
    name: string
    graph_hash: string
    wasm_hash: string
    manifest_hash: string
    safety_report_hash: string
    wit_package: string
    wit_hash: string
    updated_at: string
    wasm_size_bytes: number
    archive_status: string
    archive_pointer: string | null
}

export interface ArtifactRecord extends AuditBundleResult {
    id: string
    name: string
    graph_hash: string
    wasm_hash: string
    manifest_hash: string
    safety_report_hash: string
    wit_package: string
    wit_hash: string
    updated_at: string
    wasm_size_bytes: number
    archive: ArchiveInfo
}

export interface DeploymentPlan {
    schema_version: string
    name: string
    graph_name: string
    replicas: number
    min_replicas: number
    max_replicas: number
    node_count: number
    connection_count: number
    wasm_size_bytes: number
    wasm_hash: string
    gas_estimate: number
    optimization_passes: string[]
}

export interface ProfileSummary {
    operation: string
    duration_ms: number
    memory_usage: number
    cpu_usage: number
    gas_consumed: number
    timestamp: number
    metadata: Record<string, string>
}

export interface ContractStateSnapshot {
    success: boolean
    address: string
    is_mock: boolean
    balance: number
    code_hash: string
    storage: Record<string, any>
    error: string | null
}

export type RolloutMode = 'blue_green' | 'canary'
export type RolloutSlot = 'blue' | 'green' | 'stable' | 'canary'

export interface RolloutReceipt {
    schema_version: string
    rollout_id: string
    slot: RolloutSlot
    backend: string
    graph_name: string
    wasm_hash: string
    wasm_size_bytes: number
    contract_id: string
    transaction_hash: string | null
    block_height: number | null
    gas_used: number
    compiler_backend?: 'coreir' | 'legacy'
    core_ir_hash?: string
    deployed_at: number
}

export interface RolloutTrafficSplit {
    stable_percentage: number
    canary_percentage: number
    routing_rules: unknown[]
}

export interface StagedRollout {
    schema_version: string
    id: string
    name: string
    mode: RolloutMode
    active_slot: RolloutSlot
    config: Record<string, any>
    slots: Partial<Record<RolloutSlot, RolloutReceipt>>
    traffic_split: RolloutTrafficSplit | null
    created_at: number
    updated_at: number
}

export interface RolloutListResponse {
    backend: string
    is_mock: boolean
    rollouts: StagedRollout[]
}

export type AiSeverity = 'low' | 'medium' | 'high' | 'critical'
export type AiPatternCategory = 'token' | 'voting' | 'escrow' | 'marketplace' | 'governance' | 'custom'

export interface AiContractPattern {
    name: string
    description: string
    confidence: number
    nodes: string[]
    category: AiPatternCategory
}

export interface AiAntiPattern {
    name: string
    description: string
    severity: AiSeverity
    nodes: string[]
    suggestion: string
}

export interface AiSecurityIssue {
    name: string
    description: string
    severity: AiSeverity
    nodes: string[]
    cve_reference: string | null
    mitigation: string
}

export interface AiPatternAnalysis {
    patterns_found: AiContractPattern[]
    anti_patterns: AiAntiPattern[]
    security_issues: AiSecurityIssue[]
    suggestions: string[]
}

export interface BackendPort {
    id: string
    name: string
    value_type: string
    required: boolean
    description: string | null
}

export interface BackendVisualNode {
    id: string
    node_type: string
    position: { x: number; y: number }
    size: { width: number; height: number }
    inputs: BackendPort[]
    outputs: BackendPort[]
    properties: Record<string, unknown>
    metadata: Record<string, string>
}

export interface BackendConnection {
    id: string
    source_node: string
    source_port: string
    target_node: string
    target_port: string
    metadata: Record<string, string>
}

export interface BackendVisualGraph {
    schema_version: string
    id: string
    name: string
    description?: string
    nodes: BackendVisualNode[]
    connections: BackendConnection[]
    metadata: Record<string, string>
}

const UUID_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i

function hash32(input: string): number {
    let hash = 0x811c9dc5
    for (let i = 0; i < input.length; i++) {
        hash ^= input.charCodeAt(i)
        hash = Math.imul(hash, 0x01000193) >>> 0
    }
    return hash >>> 0
}

/** Stable UUID for canvas ids (React Flow node ids are not UUIDs). */
export function backendUuid(seed: string): string {
    if (UUID_PATTERN.test(seed)) return seed.toLowerCase()
    const hex = [0, 1, 2, 3]
        .map((index) => hash32(`${seed}#${index}`).toString(16).padStart(8, '0'))
        .join('')
    return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20, 32)}`
}

/**
 * Converts the editor's canvas graph shape (`nodes` with React Flow ids/labels,
 * `edges`) into the backend `canvas.graph.v1` shape (`node_type`, `size`,
 * `properties`, `connections`, UUID ids) expected by the Tauri commands.
 */
export function toBackendGraph(graph: VisualGraph): BackendVisualGraph {
    const rawNodes: any[] = graph.nodes ?? []
    const nodes: BackendVisualNode[] = rawNodes.map((node) => ({
        id: backendUuid(String(node.id)),
        node_type: node.node_type ?? node.data?.nodeType ?? node.data?.label ?? node.type ?? 'Unknown',
        position: {
            x: typeof node.position?.x === 'number' ? node.position.x : 0,
            y: typeof node.position?.y === 'number' ? node.position.y : 0,
        },
        size: node.size ?? { width: 120, height: 80 },
        inputs: node.inputs ?? [],
        outputs: node.outputs ?? [],
        properties: node.properties ?? node.data?.properties ?? {},
        metadata: node.metadata ?? {},
    }))
    const rawEdges: any[] = (graph as any).connections ?? graph.edges ?? []
    const connections: BackendConnection[] = rawEdges.map((edge) => {
        const source = String(edge.source_node ?? edge.source ?? '')
        const target = String(edge.target_node ?? edge.target ?? '')
        return {
            id: backendUuid(String(edge.id ?? `${source}->${target}`)),
            source_node: backendUuid(source),
            source_port: edge.source_port ?? edge.sourceHandle ?? 'flow_out',
            target_node: backendUuid(target),
            target_port: edge.target_port ?? edge.targetHandle ?? 'flow_in',
            metadata: edge.metadata ?? {},
        }
    })
    return {
        schema_version: graph.schema_version ?? 'canvas.graph.v1',
        id: backendUuid(String(graph.id ?? graph.name ?? 'graph')),
        name: graph.name ?? 'Contract',
        description: graph.description,
        nodes,
        connections,
        metadata: graph.metadata ?? {},
    }
}

export class TauriService {
    static async compileContract(graph: VisualGraph, optimizationLevel: number = 1): Promise<CompilationResult> {
        try {
            const result = await invoke('compile_contract', {
                request: {
                    graph: toBackendGraph(graph),
                    optimization_level: optimizationLevel
                }
            })
            return result as CompilationResult
        } catch (error) {
            throw new Error(`Compilation failed: ${error}`)
        }
    }

    static async validateGraph(graph: VisualGraph): Promise<ValidationResult> {
        try {
            const result = await invoke('validate_graph', { graph: toBackendGraph(graph) })
            return result as ValidationResult
        } catch (error) {
            throw new Error(`Validation failed: ${error}`)
        }
    }

    static async evmCompileGraph(graph: VisualGraph): Promise<EvmCompileResult> {
        try {
            const result = await invoke<EvmCompileResult>('evm_compile_graph', { graph: toBackendGraph(graph) })
            return result
        } catch (error) {
            throw new Error(`Solidity generation failed: ${error}`)
        }
    }

    static async evmPackageGraph(graph: VisualGraph, outDir: string): Promise<EvmPackageResult> {
        try {
            return await invoke<EvmPackageResult>('evm_package_graph', {
                graph: toBackendGraph(graph),
                outDir,
            })
        } catch (error) {
            throw new Error(`EVM source artifact packaging failed: ${error}`)
        }
    }

    static async evmVerifyArtifact(manifest: string): Promise<EvmArtifactVerifyResult> {
        try {
            return await invoke<EvmArtifactVerifyResult>('evm_verify_artifact', { manifest })
        } catch (error) {
            throw new Error(`EVM source artifact verification failed: ${error}`)
        }
    }

    static async evmDefaultArtifactDir(contractName: string): Promise<string> {
        try {
            return await invoke<string>('evm_default_artifact_dir', { contractName })
        } catch (error) {
            throw new Error(`Default artifact folder lookup failed: ${error}`)
        }
    }

    static async evmBuildGraph(graph: VisualGraph, outDir: string): Promise<EvmBuildResult> {
        try {
            return await invoke<EvmBuildResult>('evm_build_graph', {
                graph: toBackendGraph(graph),
                outDir,
            })
        } catch (error) {
            throw new Error(`EVM bytecode build failed: ${error}`)
        }
    }

    static async evmVerifyBuild(manifest: string): Promise<EvmBuildVerifyResult> {
        try {
            return await invoke<EvmBuildVerifyResult>('evm_verify_build_command', { manifest })
        } catch (error) {
            throw new Error(`EVM bytecode build verification failed: ${error}`)
        }
    }

    static async evmDefaultBuildDir(contractName: string): Promise<string> {
        try {
            return await invoke<string>('evm_default_build_dir', { contractName })
        } catch (error) {
            throw new Error(`Default build folder lookup failed: ${error}`)
        }
    }

    static async evmPlanBuild(manifest: string, deployer?: string): Promise<EvmDeploymentPlanResult> {
        try {
            return await invoke<EvmDeploymentPlanResult>('evm_plan_command', {
                manifest,
                deployer: deployer?.trim() ? deployer.trim() : null,
            })
        } catch (error) {
            throw new Error(`EVM local deployment dry-run failed: ${error}`)
        }
    }

    static async evmDeploy(request: EvmDeployRequest): Promise<EvmDeployReportResult> {
        try {
            return await invoke<EvmDeployReportResult>('evm_deploy_command', { request })
        } catch (error) {
            throw new Error(`EVM JSON-RPC deployment failed: ${error}`)
        }
    }

    static async evmVerifyReceipt(request: EvmVerifyReceiptRequest): Promise<EvmVerifyReceiptReportResult> {
        try {
            return await invoke<EvmVerifyReceiptReportResult>('evm_verify_receipt_command', { request })
        } catch (error) {
            throw new Error(`EVM receipt verification failed: ${error}`)
        }
    }

    static async evmSignReceipt(request: EvmSignReceiptRequest): Promise<EvmSignReceiptResult> {
        try {
            return await invoke<EvmSignReceiptResult>('evm_sign_receipt_command', { request })
        } catch (error) {
            throw new Error(`EVM receipt signing failed: ${error}`)
        }
    }

    static async analyzePatterns(graph: VisualGraph): Promise<AiPatternAnalysis> {
        try {
            const result = await invoke('analyze_patterns', { graph: toBackendGraph(graph) })
            return result as AiPatternAnalysis
        } catch (error) {
            throw new Error(`Pattern analysis failed: ${error}`)
        }
    }

    static async deployContract(wasmBytes: number[], privateKey: string): Promise<DeployResult> {
        try {
            const result = await invoke('deploy_contract', {
                request: {
                    wasm_bytes: wasmBytes,
                    private_key: privateKey,
                }
            })
            return result as DeployResult
        } catch (error) {
            throw new Error(`Deployment failed: ${error}`)
        }
    }

    static async getNodeDefinitions(): Promise<NodeDefinition[]> {
        try {
            const result = await invoke('get_node_definitions')
            return result as NodeDefinition[]
        } catch (error) {
            throw new Error(`Failed to get node definitions: ${error}`)
        }
    }

    static async getNodePacks(): Promise<NodePackSummary[]> {
        try {
            const result = await invoke('get_node_packs')
            return result as NodePackSummary[]
        } catch (error) {
            throw new Error(`Failed to load node packs: ${error}`)
        }
    }

    static async debugStart(graph: VisualGraph): Promise<DebugState> {
        try {
            const result = await invoke('debug_start', { graph: toBackendGraph(graph) })
            return {
                state: 'paused',
                current_step: 0,
                total_steps: (result as any).total_steps || 0,
                variables: {}
            }
        } catch (error) {
            throw new Error(`Debug start failed: ${error}`)
        }
    }

    static async debugStep(): Promise<DebugState> {
        try {
            const result = await invoke('debug_step')
            return {
                state: 'stepping',
                current_step: (result as any).current_step || 0,
                total_steps: (result as any).total_steps || 0,
                variables: (result as any).variables || {}
            }
        } catch (error) {
            throw new Error(`Debug step failed: ${error}`)
        }
    }

    static async debugContinue(): Promise<DebugState> {
        try {
            const result = await invoke('debug_continue')
            return {
                state: 'finished',
                current_step: (result as any).current_step || 0,
                total_steps: (result as any).total_steps || 0,
                variables: (result as any).variables || {}
            }
        } catch (error) {
            throw new Error(`Debug continue failed: ${error}`)
        }
    }

    static async debugGetTrace(): Promise<ExecutionTrace> {
        try {
            const result = await invoke('debug_get_trace')
            return {
                steps: (result as any).trace || [],
                total_gas: (result as any).total_gas || 0,
                success: (result as any).success_at_end || false
            }
        } catch (error) {
            throw new Error(`Debug get trace failed: ${error}`)
        }
    }

    static async queryHistory(
        contractAddress: string,
        queryType: 'blocks' | 'transactions' | 'events',
        chainId?: string
    ): Promise<any> {
        try {
            return await invoke('query_history', {
                contractAddress,
                queryType,
                chainId: chainId ? chainId.trim() : '',
            })
        } catch (error) {
            throw new Error(`Query history failed: ${error}`)
        }
    }

    static async verifyProof(proof: any): Promise<boolean> {
        try {
            return await invoke('verify_proof', { proof }) as boolean
        } catch (error) {
            throw new Error(`Proof verification failed: ${error}`)
        }
    }

    static async exportAuditBundle(graph: VisualGraph): Promise<AuditBundleResult> {
        try {
            return await invoke('export_audit_bundle', { graph }) as AuditBundleResult
        } catch (error) {
            throw new Error(`Audit bundle export failed: ${error}`)
        }
    }

    static async listArtifacts(): Promise<ArtifactSummary[]> {
        try {
            return await invoke('list_artifacts') as ArtifactSummary[]
        } catch (error) {
            throw new Error(`Failed to list artifacts: ${error}`)
        }
    }

    static async getArtifact(id: string): Promise<ArtifactRecord> {
        try {
            return await invoke('get_artifact', { id }) as ArtifactRecord
        } catch (error) {
            throw new Error(`Failed to load artifact: ${error}`)
        }
    }

    static async archiveArtifact(graphHash: string): Promise<ArchiveInfo> {
        try {
            return await invoke('archive_artifact', { graphHash }) as ArchiveInfo
        } catch (error) {
            throw new Error(`ChronoNode archive failed: ${error}`)
        }
    }

    static async deploymentPlan(
        graph: VisualGraph,
        options: {
            name?: string
            replicas?: number
            minReplicas?: number
            maxReplicas?: number
        } = {}
    ): Promise<DeploymentPlan> {
        try {
            return await invoke('deployment_plan', {
                request: {
                    graph: toBackendGraph(graph),
                    name: options.name,
                    replicas: options.replicas,
                    min_replicas: options.minReplicas,
                    max_replicas: options.maxReplicas,
                },
            }) as DeploymentPlan
        } catch (error) {
            throw new Error(`Deployment plan failed: ${error}`)
        }
    }

    static async monitorCompileProfile(graph: VisualGraph): Promise<ProfileSummary> {
        try {
            return await invoke('monitor_compile_profile', {
                graph: toBackendGraph(graph),
            }) as ProfileSummary
        } catch (error) {
            throw new Error(`Compile profile failed: ${error}`)
        }
    }

    static async monitorContractState(contractAddress: string): Promise<ContractStateSnapshot> {
        try {
            return await invoke('monitor_contract_state', {
                contractAddress,
            }) as ContractStateSnapshot
        } catch (error) {
            throw new Error(`Contract state query failed: ${error}`)
        }
    }

    static async listRollouts(): Promise<RolloutListResponse> {
        try {
            return await invoke('list_rollouts') as RolloutListResponse
        } catch (error) {
            throw new Error(`Rollout list failed: ${error}`)
        }
    }

    static async getRollout(id: string): Promise<StagedRollout> {
        try {
            return await invoke('get_rollout', { id }) as StagedRollout
        } catch (error) {
            throw new Error(`Rollout lookup failed: ${error}`)
        }
    }

    static async createRollout(options: {
        id: string
        name: string
        mode: RolloutMode
        replicas?: number
        minReplicas?: number
        maxReplicas?: number
    }): Promise<StagedRollout> {
        try {
            return await invoke('create_rollout', {
                request: {
                    id: options.id,
                    name: options.name,
                    mode: options.mode,
                    replicas: options.replicas,
                    min_replicas: options.minReplicas,
                    max_replicas: options.maxReplicas,
                },
            }) as StagedRollout
        } catch (error) {
            throw new Error(`Rollout create failed: ${error}`)
        }
    }

    /**
     * Compiles and deploys the graph to a rollout slot through the backend.
     * The key is passed directly to the command and is never stored in
     * rollout state; mock backends are refused by the backend manager.
     */
    static async deployRolloutSlot(options: {
        id: string
        slot: RolloutSlot
        graph: VisualGraph
        privateKey: string
        constructorArgs?: unknown
    }): Promise<RolloutReceipt> {
        try {
            return await invoke('deploy_rollout_slot', {
                request: {
                    id: options.id,
                    slot: options.slot,
                    graph: toBackendGraph(options.graph),
                    private_key: options.privateKey,
                    constructor_args: options.constructorArgs ?? null,
                },
            }) as RolloutReceipt
        } catch (error) {
            throw new Error(`Rollout slot deploy failed: ${error}`)
        }
    }

    static async activateRolloutSlot(id: string, slot: RolloutSlot): Promise<StagedRollout> {
        try {
            return await invoke('activate_rollout_slot', { id, slot }) as StagedRollout
        } catch (error) {
            throw new Error(`Rollout activation failed: ${error}`)
        }
    }

    static async rollbackRollout(id: string): Promise<StagedRollout> {
        try {
            return await invoke('rollback_rollout', { id }) as StagedRollout
        } catch (error) {
            throw new Error(`Rollout rollback failed: ${error}`)
        }
    }

    static async updateRolloutSplit(
        id: string,
        stablePercentage: number,
        canaryPercentage: number,
    ): Promise<StagedRollout> {
        try {
            return await invoke('update_rollout_split', {
                id,
                stablePercentage,
                canaryPercentage,
            }) as StagedRollout
        } catch (error) {
            throw new Error(`Rollout split update failed: ${error}`)
        }
    }
}

export interface NodePackSecuritySummary {
    total_nodes: number
    read_only_nodes: number
    state_changing_nodes: number
    nodes_requiring_auth_guard: string[]
    host_imports: string[]
}

export interface NodePackSummary {
    name: string
    version: string
    description: string
    manifest_hash: string
    nodes: string[]
    security: NodePackSecuritySummary
}

export interface DeployResult {
    success: boolean
    contract_address: string
    transaction_hash: string
    gas_used: number
    is_mock?: boolean
    error?: string | null
}
