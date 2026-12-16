import React, { useCallback, useEffect, useState } from 'react'
import {
    Activity,
    AlertTriangle,
    CheckCircle,
    ExternalLink,
    Layers,
    Loader,
    RefreshCw,
    XCircle,
} from 'lucide-react'
import {
    DeploymentPlan,
    ProfileSummary,
    TauriService,
} from '../services/tauriService'
import { VisualGraph } from '../types'
import { RolloutPanel } from './RolloutPanel'

export interface DeployedContract {
    address: string
    name: string
    status: 'pending' | 'confirmed' | 'failed'
    txHash: string
    gasUsed: number
    timestamp: number
    isMock?: boolean
    balance?: number
    codeHash?: string
    storageKeys?: number
    lastChecked?: number
    error?: string
}

interface ContractMonitorProps {
    graph: VisualGraph
    contracts: DeployedContract[]
    onRefresh: (address: string) => void | Promise<void>
    onClose: () => void
}

function formatBytes(bytes: number): string {
    if (!Number.isFinite(bytes) || bytes < 0) return 'n/a'
    if (bytes < 1024) return `${bytes} B`
    if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`
    return `${(bytes / (1024 * 1024)).toFixed(2)} MiB`
}

function formatTimestamp(seconds: number): string {
    if (!Number.isFinite(seconds) || seconds <= 0) return 'n/a'
    return new Date(seconds * 1000).toLocaleString()
}

function shortValue(value: string, max = 20): string {
    if (!value) return 'n/a'
    return value.length > max ? `${value.slice(0, max)}...` : value
}

export const ContractMonitor: React.FC<ContractMonitorProps> = ({ graph, contracts, onRefresh, onClose }) => {
    const [autoRefresh, setAutoRefresh] = useState(true)
    const [plan, setPlan] = useState<DeploymentPlan | null>(null)
    const [profile, setProfile] = useState<ProfileSummary | null>(null)
    const [planLoading, setPlanLoading] = useState(false)
    const [profileLoading, setProfileLoading] = useState(false)
    const [planError, setPlanError] = useState<string | null>(null)
    const [profileError, setProfileError] = useState<string | null>(null)
    const [replicas, setReplicas] = useState(1)
    const [minReplicas, setMinReplicas] = useState(1)
    const [maxReplicas, setMaxReplicas] = useState(10)

    const loadPlan = useCallback(async () => {
        setPlanLoading(true)
        setPlanError(null)
        try {
            const result = await TauriService.deploymentPlan(graph, {
                name: graph.name,
                replicas,
                minReplicas,
                maxReplicas,
            })
            setPlan(result)
        } catch (e) {
            setPlanError(e instanceof Error ? e.message : 'Failed to build deployment plan')
        } finally {
            setPlanLoading(false)
        }
    }, [graph, replicas, minReplicas, maxReplicas])

    const loadProfile = useCallback(async () => {
        setProfileLoading(true)
        setProfileError(null)
        try {
            const result = await TauriService.monitorCompileProfile(graph)
            setProfile(result)
        } catch (e) {
            setProfileError(e instanceof Error ? e.message : 'Failed to measure compile profile')
        } finally {
            setProfileLoading(false)
        }
    }, [graph])

    const runChecks = useCallback(() => {
        void loadPlan()
        void loadProfile()
    }, [loadPlan, loadProfile])

    useEffect(() => {
        void loadPlan()
        void loadProfile()
        // Initial snapshot when the monitoring panel opens; refresh explicitly
        // after editing the graph or replica bounds.
        // eslint-disable-next-line react-hooks/exhaustive-deps
    }, [])

    useEffect(() => {
        if (!autoRefresh || contracts.length === 0) return
        const interval = setInterval(() => {
            contracts.forEach(c => {
                if (c.status === 'pending') void onRefresh(c.address)
            })
        }, 5000)
        return () => clearInterval(interval)
    }, [autoRefresh, contracts, onRefresh])

    const busy = planLoading || profileLoading
    const planStale = plan !== null && (
        plan.graph_name !== graph.name ||
        plan.node_count !== graph.nodes.length ||
        plan.connection_count !== graph.edges.length
    )
    const profileStale = profile !== null && profile.metadata.graph_name !== graph.name

    return (
        <div className="w-96 bg-white border-l border-gray-200 flex flex-col">
            <div className="p-4 border-b border-gray-200">
                <div className="flex items-center justify-between mb-1">
                    <h2 className="text-lg font-semibold text-gray-900 flex items-center">
                        <Activity className="w-5 h-5 mr-2" />
                        Deployment & Monitoring
                    </h2>
                    <button onClick={onClose} className="text-gray-400 hover:text-gray-600 text-xl leading-none">&times;</button>
                </div>
                <p className="text-xs text-gray-500">
                    Graph: <span className="font-medium text-gray-700">{graph.name}</span>
                </p>
            </div>

            <div className="flex-1 overflow-y-auto p-4 space-y-5">
                <div className="p-3 bg-gray-50 border border-gray-200 rounded-lg space-y-3">
                    <div className="grid grid-cols-3 gap-2">
                        <label className="text-[10px] font-semibold uppercase tracking-wide text-gray-500">
                            Replicas
                            <input
                                type="number"
                                min={1}
                                value={replicas}
                                onChange={(e) => setReplicas(Number.parseInt(e.target.value, 10) || 0)}
                                className="mt-1 w-full bg-white border border-gray-300 rounded px-2 py-1 text-xs text-gray-900"
                            />
                        </label>
                        <label className="text-[10px] font-semibold uppercase tracking-wide text-gray-500">
                            Min
                            <input
                                type="number"
                                min={1}
                                value={minReplicas}
                                onChange={(e) => setMinReplicas(Number.parseInt(e.target.value, 10) || 0)}
                                className="mt-1 w-full bg-white border border-gray-300 rounded px-2 py-1 text-xs text-gray-900"
                            />
                        </label>
                        <label className="text-[10px] font-semibold uppercase tracking-wide text-gray-500">
                            Max
                            <input
                                type="number"
                                min={1}
                                value={maxReplicas}
                                onChange={(e) => setMaxReplicas(Number.parseInt(e.target.value, 10) || 0)}
                                className="mt-1 w-full bg-white border border-gray-300 rounded px-2 py-1 text-xs text-gray-900"
                            />
                        </label>
                    </div>
                    <button
                        onClick={runChecks}
                        disabled={busy}
                        className="w-full flex items-center justify-center bg-blue-600 hover:bg-blue-700 disabled:opacity-50 text-white text-xs font-medium py-2 rounded"
                    >
                        {busy ? (
                            <Loader className="w-3.5 h-3.5 mr-1.5 animate-spin" />
                        ) : (
                            <RefreshCw className="w-3.5 h-3.5 mr-1.5" />
                        )}
                        {busy ? 'Running checks...' : 'Run plan & compile profile'}
                    </button>
                    <p className="text-[10px] leading-relaxed text-gray-500">
                        The plan is compiled locally from this graph and is not a deployment receipt.
                        Profile values are measured from the compile run; no metrics are simulated.
                    </p>
                </div>

                <section>
                    <div className="flex items-center justify-between mb-2">
                        <h3 className="text-sm font-semibold text-gray-900 flex items-center">
                            <Layers className="w-4 h-4 mr-1.5 text-blue-600" />
                            Deployment Plan
                        </h3>
                        {planLoading && <Loader className="w-4 h-4 text-blue-500 animate-spin" />}
                    </div>
                    {planStale && (
                        <div className="mb-2 p-2 bg-amber-50 border border-amber-200 rounded text-[11px] text-amber-800 flex items-start gap-1.5">
                            <AlertTriangle className="w-3.5 h-3.5 mt-0.5 shrink-0" />
                            Graph changed since this plan was generated. Run checks to refresh.
                        </div>
                    )}
                    {planError && (
                        <div className="p-2 bg-red-50 border border-red-200 rounded text-[11px] text-red-700 break-words">
                            {planError}
                        </div>
                    )}
                    {plan && !planError && (
                        <div className="p-3 border border-gray-200 rounded-lg space-y-1.5 text-xs">
                            <div className="flex justify-between gap-2">
                                <span className="text-gray-500">Name</span>
                                <span className="font-medium text-gray-800 truncate" title={plan.name}>{plan.name}</span>
                            </div>
                            <div className="flex justify-between gap-2">
                                <span className="text-gray-500">Schema</span>
                                <span className="font-mono text-gray-700">{plan.schema_version}</span>
                            </div>
                            <div className="flex justify-between gap-2">
                                <span className="text-gray-500">Replicas</span>
                                <span className="text-gray-700">{plan.replicas} ({plan.min_replicas}..{plan.max_replicas})</span>
                            </div>
                            <div className="flex justify-between gap-2">
                                <span className="text-gray-500">Graph</span>
                                <span className="text-gray-700">{plan.node_count} nodes / {plan.connection_count} connections</span>
                            </div>
                            <div className="flex justify-between gap-2">
                                <span className="text-gray-500">WASM</span>
                                <span className="text-gray-700">{formatBytes(plan.wasm_size_bytes)}</span>
                            </div>
                            <div className="flex justify-between gap-2">
                                <span className="text-gray-500">Gas estimate</span>
                                <span className="text-gray-700">{plan.gas_estimate.toLocaleString()}</span>
                            </div>
                            <div className="flex justify-between gap-2">
                                <span className="text-gray-500">WASM hash</span>
                                <span className="font-mono text-[10px] text-gray-600 truncate" title={plan.wasm_hash}>{shortValue(plan.wasm_hash, 26)}</span>
                            </div>
                            {plan.optimization_passes.length > 0 && (
                                <div className="pt-1 border-t border-gray-100">
                                    <div className="text-gray-500 mb-1">Optimization passes</div>
                                    <div className="flex flex-wrap gap-1">
                                        {plan.optimization_passes.map((pass) => (
                                            <span key={pass} className="px-1.5 py-0.5 bg-gray-100 text-gray-600 rounded text-[10px]">{pass}</span>
                                        ))}
                                    </div>
                                </div>
                            )}
                        </div>
                    )}
                </section>

                <RolloutPanel
                    graph={graph}
                    replicas={replicas}
                    minReplicas={minReplicas}
                    maxReplicas={maxReplicas}
                />

                <section>
                    <div className="flex items-center justify-between mb-2">
                        <h3 className="text-sm font-semibold text-gray-900 flex items-center">
                            <Activity className="w-4 h-4 mr-1.5 text-emerald-600" />
                            Compile Profile
                        </h3>
                        {profileLoading && <Loader className="w-4 h-4 text-emerald-500 animate-spin" />}
                    </div>
                    {profileStale && (
                        <div className="mb-2 p-2 bg-amber-50 border border-amber-200 rounded text-[11px] text-amber-800 flex items-start gap-1.5">
                            <AlertTriangle className="w-3.5 h-3.5 mt-0.5 shrink-0" />
                            Graph changed since this profile was measured. Run checks to refresh.
                        </div>
                    )}
                    {profileError && (
                        <div className="p-2 bg-red-50 border border-red-200 rounded text-[11px] text-red-700 break-words">
                            {profileError}
                        </div>
                    )}
                    {profile && !profileError && (
                        <div className="p-3 border border-gray-200 rounded-lg space-y-1.5 text-xs">
                            <div className="flex justify-between gap-2">
                                <span className="text-gray-500">Operation</span>
                                <span className="font-mono text-gray-700">{profile.operation}</span>
                            </div>
                            <div className="flex justify-between gap-2">
                                <span className="text-gray-500">Duration</span>
                                <span className="text-gray-700">{profile.duration_ms.toFixed(3)} ms</span>
                            </div>
                            <div className="flex justify-between gap-2">
                                <span className="text-gray-500">Memory</span>
                                <span className="text-gray-700">{formatBytes(profile.memory_usage)}</span>
                            </div>
                            <div className="flex justify-between gap-2">
                                <span className="text-gray-500">CPU</span>
                                <span className="text-gray-700">{profile.cpu_usage.toFixed(2)}%</span>
                            </div>
                            <div className="flex justify-between gap-2">
                                <span className="text-gray-500">Gas consumed</span>
                                <span className="text-gray-700">{profile.gas_consumed.toLocaleString()}</span>
                            </div>
                            <div className="flex justify-between gap-2">
                                <span className="text-gray-500">Measured at</span>
                                <span className="text-gray-700">{formatTimestamp(profile.timestamp)}</span>
                            </div>
                            {Object.keys(profile.metadata).length > 0 && (
                                <div className="pt-1 border-t border-gray-100 space-y-1">
                                    <div className="text-gray-500">Metadata</div>
                                    {Object.entries(profile.metadata)
                                        .sort(([a], [b]) => a.localeCompare(b))
                                        .map(([key, value]) => (
                                            <div key={key} className="flex justify-between gap-2">
                                                <span className="font-mono text-[10px] text-gray-500">{key}</span>
                                                <span className="font-mono text-[10px] text-gray-700 truncate max-w-[190px]" title={value}>{value}</span>
                                            </div>
                                        ))}
                                </div>
                            )}
                        </div>
                    )}
                </section>

                <section>
                    <div className="flex items-center justify-between mb-2">
                        <h3 className="text-sm font-semibold text-gray-900 flex items-center">
                            <Activity className="w-4 h-4 mr-1.5 text-gray-700" />
                            Deployed Contracts
                        </h3>
                        <button
                            onClick={() => setAutoRefresh(!autoRefresh)}
                            className={`flex items-center text-xs ${autoRefresh ? 'text-blue-600' : 'text-gray-400'}`}
                            title="Refresh pending contracts every 5 seconds"
                        >
                            <RefreshCw className="w-3 h-3 mr-1" />
                            Auto
                        </button>
                    </div>

                    {contracts.length === 0 && (
                        <div className="text-center py-6">
                            <Activity className="w-8 h-8 text-gray-300 mx-auto mb-2" />
                            <p className="text-sm text-gray-500">No deployed contracts</p>
                            <p className="text-xs text-gray-400 mt-1">Compile and deploy from the toolbar</p>
                        </div>
                    )}

                    <div className="space-y-3">
                        {contracts.map((c, i) => (
                            <div key={`${c.address}-${c.txHash}-${i}`} className="p-3 border border-gray-200 rounded-lg">
                                <div className="flex items-center justify-between mb-1 gap-2">
                                    <span className="text-sm font-medium text-gray-900 truncate" title={c.address}>
                                        {shortValue(c.address, 16)}
                                    </span>
                                    <div className="flex items-center gap-1.5 shrink-0">
                                        {c.isMock && (
                                            <span className="px-1.5 py-0.5 bg-amber-100 text-amber-800 rounded text-[10px] font-semibold">
                                                MOCK
                                            </span>
                                        )}
                                        {c.status === 'confirmed' ? (
                                            <CheckCircle className="w-4 h-4 text-green-500" />
                                        ) : c.status === 'failed' ? (
                                            <XCircle className="w-4 h-4 text-red-500" />
                                        ) : (
                                            <RefreshCw className="w-4 h-4 text-yellow-500 animate-spin" />
                                        )}
                                    </div>
                                </div>
                                <div className="text-xs text-gray-500 truncate" title={c.txHash}>
                                    Tx: {c.txHash || 'no transaction hash reported'}
                                </div>
                                <div className="flex items-center justify-between mt-1 text-xs text-gray-400">
                                    <span>Gas: {c.gasUsed.toLocaleString()}</span>
                                    <button
                                        onClick={() => void onRefresh(c.address)}
                                        className="text-blue-500 hover:text-blue-700"
                                        title="Query contract state from BaaLS"
                                    >
                                        <ExternalLink className="w-3 h-3" />
                                    </button>
                                </div>
                                {c.isMock && (
                                    <div className="mt-1 text-[10px] text-amber-700">
                                        Mock client result; not a real BaaLS deployment.
                                    </div>
                                )}
                                {c.status === 'confirmed' && c.lastChecked !== undefined && (
                                    <div className="mt-1 pt-1 border-t border-gray-100 text-[10px] text-gray-500 space-y-0.5">
                                        <div>State checked: {formatTimestamp(c.lastChecked / 1000)}</div>
                                        {c.balance !== undefined && <div>Balance: {c.balance.toLocaleString()}</div>}
                                        {c.storageKeys !== undefined && <div>Storage keys: {c.storageKeys}</div>}
                                        {c.codeHash && (
                                            <div className="truncate" title={c.codeHash}>Code hash: {shortValue(c.codeHash, 24)}</div>
                                        )}
                                    </div>
                                )}
                                {c.error && (
                                    <div className="mt-1 text-[10px] text-red-600 break-words">{c.error}</div>
                                )}
                            </div>
                        ))}
                    </div>
                </section>
            </div>
        </div>
    )
}
