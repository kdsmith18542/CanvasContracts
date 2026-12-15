import { useCallback, useEffect, useState, type ReactNode } from 'react'
import { Link, useParams } from 'react-router-dom'
import {
    ArchiveInfo,
    ArtifactRecord,
    ArtifactSummary,
    NodePackSummary,
    TauriService,
    WitFileEntry,
} from '../services/tauriService'

function shortHash(value: string | null | undefined, length = 16): string {
    if (!value) return 'n/a'
    return value.length > length ? `${value.slice(0, length)}...` : value
}

function formatBytes(value: number | null | undefined): string {
    if (typeof value !== 'number') return 'n/a'
    if (value < 1024) return `${value} B`
    if (value < 1024 * 1024) return `${(value / 1024).toFixed(1)} KiB`
    return `${(value / (1024 * 1024)).toFixed(2)} MiB`
}

function LoadingPanel({ label }: { label: string }) {
    return (
        <div className="bg-gray-800 rounded-xl p-6 border border-gray-700 text-sm text-gray-400">
            {label}
        </div>
    )
}

function ErrorPanel({ title, error, hint }: { title: string; error: string; hint?: string }) {
    return (
        <div className="bg-red-900/20 rounded-xl p-6 border border-red-800/40 text-sm text-red-300">
            <p className="font-semibold mb-1">{title}</p>
            <p className="text-red-400/90 break-words">{error}</p>
            {hint && <p className="text-gray-400 mt-2">{hint}</p>}
        </div>
    )
}

function useArtifact(id: string | undefined) {
    const [record, setRecord] = useState<ArtifactRecord | null>(null)
    const [loading, setLoading] = useState(true)
    const [error, setError] = useState<string | null>(null)

    const reload = useCallback(async () => {
        if (!id) {
            setError('Missing artifact identifier')
            setLoading(false)
            return
        }
        setLoading(true)
        setError(null)
        try {
            const result = await TauriService.getArtifact(id)
            setRecord(result)
        } catch (err) {
            setError(err instanceof Error ? err.message : String(err))
        } finally {
            setLoading(false)
        }
    }, [id])

    useEffect(() => {
        void reload()
    }, [reload])

    return { record, loading, error, reload }
}

function ArchivePanel({ record, onArchived }: { record: ArtifactRecord; onArchived: () => Promise<void> }) {
    const [busy, setBusy] = useState(false)
    const [error, setError] = useState<string | null>(null)
    const [archive, setArchive] = useState<ArchiveInfo>(record.archive)

    useEffect(() => {
        setArchive(record.archive)
    }, [record.archive])

    const archiveNow = async () => {
        setBusy(true)
        setError(null)
        try {
            const info = await TauriService.archiveArtifact(record.graph_hash)
            setArchive(info)
            await onArchived()
        } catch (err) {
            setError(err instanceof Error ? err.message : String(err))
        } finally {
            setBusy(false)
        }
    }

    return (
        <div className="bg-slate-950/40 border border-slate-800 rounded p-3 text-xs space-y-2">
            <h4 className="font-semibold text-slate-300">ChronoNode Archive</h4>
            <div className="text-[11px] text-slate-400 space-y-1">
                <div>Status: <span className={archive.status === 'archived' ? 'text-emerald-400' : 'text-amber-400'}>{archive.status || 'not_archived'}</span></div>
                <div className="truncate">Pointer: {archive.storage_pointer || 'not archived'}</div>
                <div className="truncate">Content Hash: {archive.content_hash || 'not available'}</div>
                {archive.checkpoint_id && <div className="truncate">Checkpoint: {archive.checkpoint_id}</div>}
            </div>
            <button
                onClick={() => void archiveNow()}
                disabled={busy}
                className="w-full bg-teal-600 hover:bg-teal-500 disabled:opacity-50 text-white font-medium text-[11px] py-1.5 rounded"
            >
                {busy ? 'Submitting to ChronoNode...' : archive.status === 'archived' ? 'Re-submit to ChronoNode' : 'Archive to ChronoNode'}
            </button>
            {error && <div className="text-red-300 break-words">{error}</div>}
        </div>
    )
}

function WitFilesPanel({ files }: { files: WitFileEntry[] }) {
    const [selected, setSelected] = useState(0)
    if (files.length === 0) {
        return <div className="text-xs text-gray-500">No WIT files were generated for this artifact.</div>
    }
    const active = files[Math.min(selected, files.length - 1)]
    return (
        <div className="space-y-3">
            <div className="flex flex-wrap gap-1.5">
                {files.map((file, index) => (
                    <button
                        key={file.name}
                        onClick={() => setSelected(index)}
                        className={`px-2 py-1 rounded text-[11px] font-mono border ${
                            index === selected
                                ? 'bg-green-950/50 border-green-700 text-green-300'
                                : 'bg-gray-900 border-gray-700 text-gray-300 hover:border-gray-500'
                        }`}
                    >
                        {file.name}
                    </button>
                ))}
            </div>
            <pre className="bg-gray-950 p-4 rounded-xl border border-gray-700 font-mono text-xs text-green-400 whitespace-pre overflow-x-auto max-h-96 overflow-y-auto">
                {active.content}
            </pre>
        </div>
    )
}

function SummaryRow({ label, children }: { label: string; children: ReactNode }) {
    return (
        <div className="flex justify-between gap-3 border-b border-gray-700/40 py-1.5 last:border-b-0">
            <span className="text-gray-500 shrink-0">{label}</span>
            <span className="text-gray-200 font-mono text-right break-all">{children}</span>
        </div>
    )
}

function SecurityReportView({ report, record, onArchived }: { report: any; record: ArtifactRecord; onArchived: () => Promise<void> }) {
    const warnings: string[] = Array.isArray(report?.warnings) ? report.warnings : []
    const errors: string[] = Array.isArray(report?.errors) ? report.errors : []
    const imports: string[] = Array.isArray(report?.wasm?.imports) ? report.wasm.imports : []
    const exports: string[] = Array.isArray(report?.wasm?.exports) ? report.wasm.exports : []
    const forbidden: string[] = Array.isArray(report?.wasm?.forbidden_features) ? report.wasm.forbidden_features : []
    const trust: string[] = Array.isArray(report?.trust_assumptions) ? report.trust_assumptions : []
    const core = report?.core_ir
    const valueFlow = report?.value_flow
    const flowHandlers: any[] = Array.isArray(valueFlow?.handlers) ? valueFlow.handlers : []

    return (
        <div className="space-y-4">
            <div className="flex items-center justify-between">
                <h2 className="text-lg font-semibold text-white">Safety Report</h2>
                <span className={`text-xs font-semibold px-2 py-0.5 rounded-full border ${
                    report?.status === 'pass'
                        ? 'bg-green-500/10 text-green-400 border-green-500/20'
                        : 'bg-red-500/10 text-red-400 border-red-500/20'
                }`}>
                    {String(report?.status || 'unknown').toUpperCase()}
                </span>
            </div>

            <div className="grid grid-cols-1 md:grid-cols-2 gap-4 text-xs">
                <div className="bg-gray-800 rounded-xl p-4 border border-gray-700 space-y-1">
                    <h3 className="text-sm font-semibold text-white mb-2">Runtime and WASM</h3>
                    <SummaryRow label="Target Profile">{report?.target_profile || 'n/a'}</SummaryRow>
                    <SummaryRow label="WASM Valid">{String(Boolean(report?.wasm?.valid))}</SummaryRow>
                    <SummaryRow label="WASM Size">{formatBytes(report?.wasm?.size_bytes)}</SummaryRow>
                    <SummaryRow label="Memory Pages">{report?.wasm?.memory_pages ?? 'n/a'}</SummaryRow>
                    <SummaryRow label="Forbidden Features">{forbidden.length ? forbidden.join(', ') : 'none'}</SummaryRow>
                    <SummaryRow label="Gas Estimate">{report?.gas?.estimate ?? 'n/a'}</SummaryRow>
                </div>
                <div className="bg-gray-800 rounded-xl p-4 border border-gray-700 space-y-1">
                    <h3 className="text-sm font-semibold text-white mb-2">Graph Summary</h3>
                    <SummaryRow label="Nodes">{report?.graph?.nodes ?? 'n/a'}</SummaryRow>
                    <SummaryRow label="Connections">{report?.graph?.connections ?? 'n/a'}</SummaryRow>
                    <SummaryRow label="Storage Writes">{report?.graph?.storage_writes ?? 'n/a'}</SummaryRow>
                    <SummaryRow label="Auth Guards">{report?.graph?.auth_guards ?? 'n/a'}</SummaryRow>
                    <SummaryRow label="Warnings">{warnings.length}</SummaryRow>
                    <SummaryRow label="Errors">{errors.length}</SummaryRow>
                </div>
            </div>

            {warnings.length > 0 && (
                <div className="bg-amber-900/20 border border-amber-800/40 rounded-xl p-4 text-xs text-amber-200">
                    <div className="font-semibold mb-1">Warnings</div>
                    <ul className="list-disc pl-4 space-y-1">{warnings.map((w, i) => <li key={i}>{w}</li>)}</ul>
                </div>
            )}
            {errors.length > 0 && (
                <div className="bg-red-900/20 border border-red-800/40 rounded-xl p-4 text-xs text-red-200">
                    <div className="font-semibold mb-1">Errors</div>
                    <ul className="list-disc pl-4 space-y-1">{errors.map((e, i) => <li key={i}>{e}</li>)}</ul>
                </div>
            )}

            <div className="grid grid-cols-1 md:grid-cols-2 gap-4 text-xs">
                <div className="bg-gray-800 rounded-xl p-4 border border-gray-700">
                    <h3 className="text-sm font-semibold text-white mb-2">WASM Imports ({imports.length})</h3>
                    <div className="space-y-1 font-mono text-[11px] text-gray-300">
                        {imports.length ? imports.map((item) => <div key={item}>{item}</div>) : <span className="text-gray-500">none</span>}
                    </div>
                </div>
                <div className="bg-gray-800 rounded-xl p-4 border border-gray-700">
                    <h3 className="text-sm font-semibold text-white mb-2">WASM Exports ({exports.length})</h3>
                    <div className="space-y-1 font-mono text-[11px] text-gray-300">
                        {exports.length ? exports.map((item) => <div key={item}>{item}</div>) : <span className="text-gray-500">none</span>}
                    </div>
                </div>
            </div>

            <div className="bg-gray-800 rounded-xl p-4 border border-gray-700 text-xs space-y-1">
                <h3 className="text-sm font-semibold text-white mb-2">Trust Assumptions</h3>
                {trust.length ? trust.map((item) => <div key={item} className="text-gray-300">{item}</div>) : <span className="text-gray-500">none</span>}
            </div>

            <div className="bg-gray-800 rounded-xl p-4 border border-gray-700 text-xs space-y-1">
                <h3 className="text-sm font-semibold text-white mb-2">CoreIR</h3>
                <SummaryRow label="Status">{core?.status || 'not_lowerable'}</SummaryRow>
                {core?.contract && <SummaryRow label="Contract">{core.contract}</SummaryRow>}
                {core?.handler && <SummaryRow label="Handler">{core.handler}</SummaryRow>}
                {core?.core_ir_hash && <SummaryRow label="CoreIR Hash">{core.core_ir_hash}</SummaryRow>}
                {core?.cbor_size_bytes != null && <SummaryRow label="CBOR Size">{formatBytes(core.cbor_size_bytes)}</SummaryRow>}
                {core?.reason && <SummaryRow label="Reason">{core.reason}</SummaryRow>}
                {Array.isArray(core?.notes) && core.notes.length > 0 && (
                    <div className="pt-2 text-gray-400">
                        <div className="text-gray-500 mb-1">Notes</div>
                        <ul className="list-disc pl-4 space-y-1">{core.notes.map((note: string, i: number) => <li key={i}>{note}</li>)}</ul>
                    </div>
                )}
            </div>

            {valueFlow && (
                <div className="bg-gray-800 rounded-xl p-4 border border-gray-700 text-xs space-y-3">
                    <h3 className="text-sm font-semibold text-white">Value-Flow Analysis ({valueFlow.schema})</h3>
                    {flowHandlers.length === 0 && <div className="text-gray-500">No handlers analyzed.</div>}
                    {flowHandlers.map((handler: any) => (
                        <div key={handler.handler} className="bg-gray-950/50 border border-gray-700 rounded-lg p-3 space-y-2">
                            <div className="font-mono text-gray-200">handler {handler.handler}</div>
                            {Array.isArray(handler.sends) && handler.sends.length > 0 ? (
                                handler.sends.map((send: any, index: number) => (
                                    <div key={index} className="text-gray-400 font-mono text-[11px]">
                                        send {send.route} {send.asset ? `asset ${send.asset}` : '(value-less)'} amount {send.min}..={send.max}
                                    </div>
                                ))
                            ) : (
                                <div className="text-gray-500">no outgoing sends</div>
                            )}
                            {Array.isArray(handler.totals) && handler.totals.map((total: any) => (
                                <div key={total.asset} className="text-gray-300 font-mono text-[11px]">
                                    total {total.asset}: min {total.min}, max {total.max ?? 'unbounded'}
                                </div>
                            ))}
                        </div>
                    ))}
                </div>
            )}

            <ArchivePanel record={record} onArchived={onArchived} />
        </div>
    )
}

// 1. Projects Page
export function ProjectsPage() {
    const [artifacts, setArtifacts] = useState<ArtifactSummary[]>([])
    const [loading, setLoading] = useState(true)
    const [error, setError] = useState<string | null>(null)

    const load = useCallback(async () => {
        setLoading(true)
        setError(null)
        try {
            setArtifacts(await TauriService.listArtifacts())
        } catch (err) {
            setError(err instanceof Error ? err.message : String(err))
        } finally {
            setLoading(false)
        }
    }, [])

    useEffect(() => {
        void load()
    }, [load])

    return (
        <div className="space-y-6 text-left">
            <div className="flex items-start justify-between gap-4">
                <div>
                    <h1 className="text-3xl font-bold tracking-tight">Contract Artifact Registry</h1>
                    <p className="text-gray-400 text-sm mt-1">
                        Artifact bundles built in this desktop session, with their signed safety reports, WIT packages and archive status.
                    </p>
                </div>
                <button
                    onClick={() => void load()}
                    className="px-3 py-1.5 text-xs font-medium rounded bg-gray-800 border border-gray-700 hover:border-gray-500"
                >
                    Refresh
                </button>
            </div>

            {loading && <LoadingPanel label="Loading artifacts from the desktop backend..." />}
            {error && <ErrorPanel title="Could not load artifacts" error={error} hint="Open the editor and generate an audit bundle from the Audit panel first." />}

            {!loading && !error && artifacts.length === 0 && (
                <div className="bg-gray-800 rounded-xl p-8 border border-gray-700 text-center">
                    <h2 className="text-lg font-semibold text-white mb-2">No artifacts built yet</h2>
                    <p className="text-sm text-gray-400">
                        Return to the editor and use <span className="text-gray-200">Audit &amp; Manifest Export</span> to build a verifiable bundle.
                        Built artifacts appear here with their real safety, WIT ABI and ChronoNode archive data.
                    </p>
                </div>
            )}

            {!loading && !error && artifacts.length > 0 && (
                <div className="grid grid-cols-1 md:grid-cols-2 gap-6">
                    {artifacts.map((artifact) => (
                        <div key={artifact.id} className="bg-gray-800 border border-gray-700/60 rounded-xl p-6 flex flex-col justify-between hover:border-gray-500 transition-colors">
                            <div>
                                <div className="flex justify-between items-start gap-3 mb-2">
                                    <h3 className="text-lg font-semibold text-white">{artifact.name}</h3>
                                    <span className={`text-xs font-bold px-2 py-0.5 rounded border whitespace-nowrap ${
                                        artifact.archive_status === 'archived'
                                            ? 'bg-teal-900/30 text-teal-300 border-teal-800/40'
                                            : 'bg-blue-900/30 text-blue-400 border-blue-800/20'
                                    }`}>
                                        {artifact.archive_status === 'archived' ? 'ARCHIVED' : 'WASM'}
                                    </span>
                                </div>
                                <div className="text-xs text-gray-400 space-y-1 font-mono">
                                    <div className="truncate">WIT {artifact.wit_package} ({shortHash(artifact.wit_hash, 18)})</div>
                                    <div>{formatBytes(artifact.wasm_size_bytes)}</div>
                                </div>
                            </div>

                            <div className="space-y-2 border-t border-gray-700/40 pt-4 mt-4 text-xs text-gray-500">
                                <div className="flex justify-between gap-2">
                                    <span>Source Graph Hash</span>
                                    <Link to={`/canvas/graphs/${encodeURIComponent(artifact.graph_hash)}`} className="font-mono text-blue-400 hover:underline">{shortHash(artifact.graph_hash)}</Link>
                                </div>
                                <div className="flex justify-between gap-2">
                                    <span>WASM Bytecode Hash</span>
                                    <Link to={`/canvas/artifacts/${encodeURIComponent(artifact.wasm_hash)}`} className="font-mono text-blue-400 hover:underline">{shortHash(artifact.wasm_hash)}</Link>
                                </div>
                                <div className="flex justify-between gap-2">
                                    <span>Manifest Hash</span>
                                    <Link to={`/canvas/manifests/${encodeURIComponent(artifact.manifest_hash)}`} className="font-mono text-blue-400 hover:underline">{shortHash(artifact.manifest_hash)}</Link>
                                </div>
                                <div className="flex justify-between gap-2">
                                    <span>Safety Report</span>
                                    <Link to={`/canvas/security-reports/${encodeURIComponent(artifact.safety_report_hash)}`} className="font-mono text-blue-400 hover:underline">{shortHash(artifact.safety_report_hash)}</Link>
                                </div>
                                <div className="flex justify-between gap-2">
                                    <span>WIT ABI</span>
                                    <Link to={`/canvas/interfaces/${encodeURIComponent(artifact.id)}`} className="font-mono text-blue-400 hover:underline">{artifact.wit_package}</Link>
                                </div>
                                {artifact.updated_at && (
                                    <div className="flex justify-between mt-2 pt-2 border-t border-gray-700/20 text-[10px]">
                                        <span>Built At</span>
                                        <span>{artifact.updated_at}</span>
                                    </div>
                                )}
                            </div>
                        </div>
                    ))}
                </div>
            )}
        </div>
    )
}

// 2. Graph Detail Page
export function GraphDetailPage() {
    const { graphHash } = useParams()
    const { record, loading, error } = useArtifact(graphHash)
    const nodes: any[] = Array.isArray(record?.canonical_graph?.nodes) ? record.canonical_graph.nodes : []
    const connections: any[] = Array.isArray(record?.canonical_graph?.connections) ? record.canonical_graph.connections : []

    return (
        <div className="space-y-6 text-left">
            <div className="text-sm text-gray-400 flex items-center gap-2">
                <Link to="/canvas/projects" className="hover:text-white transition-colors">Registry</Link>
                <span>/</span>
                <span className="text-white font-medium">Source Graph</span>
            </div>
            {loading && <LoadingPanel label="Loading graph artifact..." />}
            {error && <ErrorPanel title="Graph not found" error={error} />}
            {record && (
                <>
                    <div>
                        <span className="text-xs font-semibold text-blue-400 uppercase tracking-widest">Source Logic Graph</span>
                        <h1 className="text-2xl font-bold text-white mt-1 break-all bg-gray-950 px-3 py-2 rounded-lg border border-gray-800 font-mono">
                            {record.graph_hash}
                        </h1>
                        <p className="text-sm text-gray-400 mt-2">{record.name}</p>
                    </div>
                    <div className="grid grid-cols-1 md:grid-cols-2 gap-6">
                        <div className="bg-gray-800 rounded-xl p-6 border border-gray-700 space-y-3">
                            <h3 className="text-lg font-semibold text-white">Graph Details</h3>
                            <div className="text-sm text-gray-400 space-y-2">
                                <SummaryRow label="Node Count">{nodes.length}</SummaryRow>
                                <SummaryRow label="Connections">{connections.length}</SummaryRow>
                                <SummaryRow label="Canonicalization">{record.canonical_graph?.schema || 'n/a'}</SummaryRow>
                                <SummaryRow label="WASM Size">{formatBytes(record.wasm_size_bytes)}</SummaryRow>
                            </div>
                        </div>
                        <div className="bg-gray-800 rounded-xl p-6 border border-gray-700 space-y-3">
                            <h3 className="text-lg font-semibold text-white">Artifact Links</h3>
                            <div className="flex flex-wrap gap-2 text-xs">
                                <Link to={`/canvas/artifacts/${encodeURIComponent(record.wasm_hash)}`} className="px-3 py-1.5 rounded bg-blue-950/50 border border-blue-800 text-blue-300 hover:border-blue-500">WASM Artifact</Link>
                                <Link to={`/canvas/manifests/${encodeURIComponent(record.manifest_hash)}`} className="px-3 py-1.5 rounded bg-gray-900 border border-gray-700 text-gray-200 hover:border-gray-500">Manifest</Link>
                                <Link to={`/canvas/interfaces/${encodeURIComponent(record.id)}`} className="px-3 py-1.5 rounded bg-gray-900 border border-gray-700 text-gray-200 hover:border-gray-500">WIT ABI</Link>
                                <Link to={`/canvas/security-reports/${encodeURIComponent(record.safety_report_hash)}`} className="px-3 py-1.5 rounded bg-gray-900 border border-gray-700 text-gray-200 hover:border-gray-500">Safety Report</Link>
                            </div>
                        </div>
                    </div>
                    <div className="bg-gray-800 rounded-xl p-6 border border-gray-700 space-y-3">
                        <h3 className="text-lg font-semibold text-white">Nodes</h3>
                        {nodes.length === 0 ? (
                            <p className="text-sm text-gray-500">No nodes present in the canonical graph.</p>
                        ) : (
                            <div className="space-y-2">
                                {nodes.map((node: any) => (
                                    <div key={node.id} className="flex flex-wrap items-center justify-between gap-2 bg-gray-950/50 border border-gray-700 rounded-lg px-3 py-2 text-xs">
                                        <span className="font-mono text-gray-200">{node.node_type}</span>
                                        <span className="font-mono text-gray-500">{node.id}</span>
                                    </div>
                                ))}
                            </div>
                        )}
                    </div>
                </>
            )}
        </div>
    )
}

// 3. Artifact Detail Page
export function ArtifactDetailPage() {
    const { wasmHash } = useParams()
    const { record, loading, error, reload } = useArtifact(wasmHash)

    return (
        <div className="space-y-6 text-left">
            <div className="text-sm text-gray-400 flex items-center gap-2">
                <Link to="/canvas/projects" className="hover:text-white transition-colors">Registry</Link>
                <span>/</span>
                <span className="text-white font-medium">WASM Artifact</span>
            </div>
            {loading && <LoadingPanel label="Loading artifact..." />}
            {error && <ErrorPanel title="Artifact not found" error={error} />}
            {record && (
                <>
                    <div className="flex flex-col sm:flex-row justify-between items-start gap-4">
                        <div>
                            <span className="text-xs font-semibold text-blue-400 uppercase tracking-widest">WASM Compiled Bytecode</span>
                            <h1 className="text-2xl font-bold text-white mt-1 break-all bg-gray-950 px-3 py-2 rounded-lg border border-gray-800 font-mono">
                                {record.wasm_hash}
                            </h1>
                            <p className="text-sm text-gray-400 mt-2">{record.name}</p>
                        </div>
                    </div>

                    <div className="grid grid-cols-1 md:grid-cols-2 gap-6">
                        <div className="space-y-6">
                            <div className="bg-gray-800 rounded-xl p-6 border border-gray-700 space-y-3">
                                <h3 className="text-lg font-semibold text-white">Artifact Metadata</h3>
                                <div className="text-sm text-gray-400 space-y-1">
                                    <SummaryRow label="WASM Hash">{shortHash(record.wasm_hash, 30)}</SummaryRow>
                                    <SummaryRow label="WASM Size">{formatBytes(record.wasm_size_bytes)}</SummaryRow>
                                    <SummaryRow label="Graph Hash">{shortHash(record.graph_hash, 30)}</SummaryRow>
                                    <SummaryRow label="Manifest Hash">{shortHash(record.manifest_hash, 30)}</SummaryRow>
                                    <SummaryRow label="Runtime Profile">{record.manifest?.runtime?.profile || 'n/a'}</SummaryRow>
                                    <SummaryRow label="Compiler Target">{record.manifest?.compiler?.name} {record.manifest?.compiler?.version}</SummaryRow>
                                    <SummaryRow label="Validation Status">{record.manifest?.validation?.status || 'unknown'}</SummaryRow>
                                    <SummaryRow label="WIT Package">{record.wit_package}</SummaryRow>
                                    <SummaryRow label="WIT Hash">{shortHash(record.wit_hash, 30)}</SummaryRow>
                                    <SummaryRow label="JSON ABI Hash">{shortHash(record.manifest?.abi?.json_abi_hash, 30)}</SummaryRow>
                                    <SummaryRow label="Signatures">{Array.isArray(record.manifest?.signatures) ? record.manifest.signatures.length : 0}</SummaryRow>
                                    <SummaryRow label="Archive Status">{record.archive.status || 'not_archived'}</SummaryRow>
                                    <SummaryRow label="Archive Pointer">{record.archive.storage_pointer || 'not archived'}</SummaryRow>
                                </div>
                                <div className="flex flex-wrap gap-2 pt-2 text-xs">
                                    <Link to={`/canvas/interfaces/${encodeURIComponent(record.id)}`} className="px-3 py-1.5 rounded bg-gray-900 border border-gray-700 hover:border-gray-500">Open WIT ABI</Link>
                                    <Link to={`/canvas/security-reports/${encodeURIComponent(record.safety_report_hash)}`} className="px-3 py-1.5 rounded bg-gray-900 border border-gray-700 hover:border-gray-500">Open Safety Report</Link>
                                    <Link to={`/canvas/manifests/${encodeURIComponent(record.manifest_hash)}`} className="px-3 py-1.5 rounded bg-gray-900 border border-gray-700 hover:border-gray-500">Open Manifest</Link>
                                </div>
                            </div>
                            <ArchivePanel record={record} onArchived={reload} />
                        </div>

                        <div className="bg-gray-800 rounded-xl p-6 border border-gray-700 space-y-3">
                            <h3 className="text-lg font-semibold text-white">WIT ABI Package</h3>
                            <p className="text-gray-400 text-xs leading-relaxed">
                                Generated WIT files embedded in this artifact bundle.
                            </p>
                            <WitFilesPanel files={record.wit_files} />
                        </div>
                    </div>
                </>
            )}
        </div>
    )
}

// 4. Manifest Detail Page
export function ManifestDetailPage() {
    const { manifestHash } = useParams()
    const { record, loading, error } = useArtifact(manifestHash)

    return (
        <div className="space-y-6 text-left">
            <div className="text-sm text-gray-400 flex items-center gap-2">
                <Link to="/canvas/projects" className="hover:text-white transition-colors">Registry</Link>
                <span>/</span>
                <span className="text-white font-medium">Manifest Details</span>
            </div>
            {loading && <LoadingPanel label="Loading manifest..." />}
            {error && <ErrorPanel title="Manifest not found" error={error} />}
            {record && (
                <>
                    <div>
                        <span className="text-xs font-semibold text-blue-400 uppercase tracking-widest">Deployment Manifest Schema</span>
                        <h1 className="text-2xl font-bold text-white mt-1 break-all bg-gray-950 px-3 py-2 rounded-lg border border-gray-800 font-mono">
                            {record.manifest_hash}
                        </h1>
                    </div>
                    <div className="bg-gray-800 rounded-xl p-6 border border-gray-700 space-y-4">
                        <h2 className="text-lg font-semibold text-white">{record.manifest?.name || record.name}</h2>
                        <div className="grid grid-cols-1 md:grid-cols-2 gap-4 text-xs">
                            <SummaryRow label="Manifest Schema">{record.manifest?.schema || 'n/a'}</SummaryRow>
                            <SummaryRow label="Version">{record.manifest?.version || 'n/a'}</SummaryRow>
                            <SummaryRow label="Target">{record.manifest?.target || 'n/a'}</SummaryRow>
                            <SummaryRow label="Created At">{record.manifest?.created_at || 'n/a'}</SummaryRow>
                            <SummaryRow label="Compiler Engine">{record.manifest?.compiler?.name} {record.manifest?.compiler?.version}</SummaryRow>
                            <SummaryRow label="Target ABI">{record.manifest?.runtime?.profile || 'n/a'}</SummaryRow>
                            <SummaryRow label="Graph Hash">{shortHash(record.manifest?.source?.graph_hash, 32)}</SummaryRow>
                            <SummaryRow label="WASM Hash">{shortHash(record.manifest?.artifact?.wasm_hash, 32)}</SummaryRow>
                            <SummaryRow label="WIT Package">{record.manifest?.abi?.wit_package || 'n/a'}</SummaryRow>
                            <SummaryRow label="WIT Hash">{shortHash(record.manifest?.abi?.wit_hash, 32)}</SummaryRow>
                            <SummaryRow label="JSON ABI Hash">{shortHash(record.manifest?.abi?.json_abi_hash, 32)}</SummaryRow>
                            <SummaryRow label="Validation Status">{record.manifest?.validation?.status || 'unknown'}</SummaryRow>
                            <SummaryRow label="Core Check Hash">{shortHash(record.manifest?.validation?.core_check_hash, 32)}</SummaryRow>
                            <SummaryRow label="Signatures">{Array.isArray(record.manifest?.signatures) ? record.manifest.signatures.length : 0}</SummaryRow>
                            <SummaryRow label="Archive Pointer">{record.archive.storage_pointer || record.manifest?.archive?.chrononode_pointer || 'not archived'}</SummaryRow>
                            <SummaryRow label="Checkpoint Id">{record.archive.checkpoint_id || record.manifest?.archive?.checkpoint_id || 'n/a'}</SummaryRow>
                        </div>
                    </div>
                </>
            )}
        </div>
    )
}

// 5. Deployment Detail Page
export function DeploymentDetailPage() {
    const { txHash } = useParams()

    return (
        <div className="space-y-6 text-left">
            <div className="text-sm text-gray-400 flex items-center gap-2">
                <Link to="/canvas/projects" className="hover:text-white transition-colors">Registry</Link>
                <span>/</span>
                <span className="text-white font-medium">Deployment Log</span>
            </div>
            <div>
                <span className="text-xs font-semibold text-blue-400 uppercase tracking-widest">Deployment Transaction</span>
                <h1 className="text-2xl font-bold text-white mt-1 break-all bg-gray-950 px-3 py-2 rounded-lg border border-gray-800 font-mono">
                    {txHash}
                </h1>
            </div>
            <div className="bg-gray-800 rounded-xl p-6 border border-gray-700 space-y-2 text-sm text-gray-400">
                <h2 className="text-lg font-semibold text-white">Deployment Receipt</h2>
                <p>No deployment receipt is recorded for this transaction in the current desktop session.</p>
                <p className="text-xs text-gray-500">Deployments must be verified against the BaaLS node; receipts are never fabricated from mock data.</p>
            </div>
        </div>
    )
}

// 6. Project Detail Page
export function ProjectDetailPage() {
    const { projectId } = useParams()
    const { record, loading, error } = useArtifact(projectId)

    return (
        <div className="space-y-6 text-left">
            <div className="text-sm text-gray-400 flex items-center gap-2">
                <Link to="/canvas/projects" className="hover:text-white transition-colors">Registry</Link>
                <span>/</span>
                <span className="text-white font-medium">Project Detail</span>
            </div>
            <div>
                <span className="text-xs font-semibold text-blue-400 uppercase tracking-widest">Project ID</span>
                <h1 className="text-2xl font-bold text-white mt-1 break-all bg-gray-950 px-3 py-2 rounded-lg border border-gray-800 font-mono">
                    {projectId}
                </h1>
            </div>
            {loading && <LoadingPanel label="Loading project artifact..." />}
            {error && <ErrorPanel title="Project not found in this session" error={error} />}
            {record && (
                <div className="bg-gray-800 rounded-xl p-6 border border-gray-700 space-y-2 text-sm text-gray-400">
                    <SummaryRow label="Name">{record.name}</SummaryRow>
                    <SummaryRow label="Graph Hash">{shortHash(record.graph_hash, 32)}</SummaryRow>
                    <SummaryRow label="WASM Hash">{shortHash(record.wasm_hash, 32)}</SummaryRow>
                    <SummaryRow label="Validation Status">{record.manifest?.validation?.status || 'unknown'}</SummaryRow>
                    <div className="pt-2">
                        <Link to={`/canvas/graphs/${encodeURIComponent(record.graph_hash)}`} className="text-blue-400 hover:underline text-xs">Open artifact graph details</Link>
                    </div>
                </div>
            )}
        </div>
    )
}

// 7. WIT Interface Detail Page
export function WitInterfaceDetailPage() {
    const { witPackage } = useParams()
    const { record, loading, error, reload } = useArtifact(witPackage)
    const functions: any[] = Array.isArray(record?.abi?.functions) ? record.abi.functions : []

    return (
        <div className="space-y-6 text-left">
            <div className="text-sm text-gray-400 flex items-center gap-2">
                <Link to="/canvas/projects" className="hover:text-white transition-colors">Registry</Link>
                <span>/</span>
                <span className="text-white font-medium">WIT Interface</span>
            </div>
            {loading && <LoadingPanel label="Loading WIT ABI package..." />}
            {error && <ErrorPanel title="WIT ABI package not found" error={error} />}
            {record && (
                <>
                    <div>
                        <span className="text-xs font-semibold text-blue-400 uppercase tracking-widest">WIT Package Name</span>
                        <h1 className="text-2xl font-bold text-white mt-1 break-all bg-gray-950 px-3 py-2 rounded-lg border border-gray-800 font-mono">
                            {record.wit_package}
                        </h1>
                    </div>
                    <div className="grid grid-cols-1 md:grid-cols-2 gap-4 text-xs">
                        <div className="bg-gray-800 rounded-xl p-4 border border-gray-700 space-y-1">
                            <h3 className="text-sm font-semibold text-white mb-2">ABI Bindings</h3>
                            <SummaryRow label="WIT Hash">{record.wit_hash}</SummaryRow>
                            <SummaryRow label="JSON ABI Hash">{record.manifest?.abi?.json_abi_hash || 'n/a'}</SummaryRow>
                            <SummaryRow label="WIT Files">{record.wit_files.length}</SummaryRow>
                            <SummaryRow label="Contract">{record.name}</SummaryRow>
                        </div>
                        <div className="bg-gray-800 rounded-xl p-4 border border-gray-700 space-y-1">
                            <h3 className="text-sm font-semibold text-white mb-2">WASM Exports / Imports</h3>
                            <SummaryRow label="Imports">{Array.isArray(record.manifest?.artifact?.imports) ? record.manifest.artifact.imports.length : 0}</SummaryRow>
                            <SummaryRow label="Exports">{Array.isArray(record.manifest?.artifact?.exports) ? record.manifest.artifact.exports.length : 0}</SummaryRow>
                            <SummaryRow label="Runtime Profile">{record.manifest?.runtime?.profile || 'n/a'}</SummaryRow>
                        </div>
                    </div>
                    <div className="bg-gray-800 rounded-xl p-6 border border-gray-700 space-y-3">
                        <h3 className="text-lg font-semibold text-white">Method Schemas ({functions.length})</h3>
                        {functions.length === 0 ? (
                            <p className="text-xs text-gray-500">The generated ABI has no callable functions for this graph.</p>
                        ) : (
                            <div className="space-y-2">
                                {functions.map((fn: any, index: number) => (
                                    <div key={fn.name || index} className="bg-gray-950/50 border border-gray-700 rounded-lg p-3 text-xs">
                                        <div className="font-mono text-green-300 mb-1">{fn.name}</div>
                                        <div className="text-gray-400 font-mono break-all">
                                            inputs: {(fn.inputs || []).map((p: any) => `${p.name}:${typeof p.value_type === 'string' ? p.value_type : JSON.stringify(p.value_type)}`).join(', ') || 'none'}
                                        </div>
                                        <div className="text-gray-400 font-mono break-all">
                                            outputs: {(fn.outputs || []).map((p: any) => `${p.name}:${typeof p.value_type === 'string' ? p.value_type : JSON.stringify(p.value_type)}`).join(', ') || 'none'}
                                        </div>
                                    </div>
                                ))}
                            </div>
                        )}
                    </div>
                    <div className="bg-gray-800 rounded-xl p-6 border border-gray-700 space-y-3">
                        <h3 className="text-lg font-semibold text-white">Generated WIT Files</h3>
                        <WitFilesPanel files={record.wit_files} />
                    </div>
                    <div className="text-xs">
                        <Link to={`/canvas/artifacts/${encodeURIComponent(record.wasm_hash)}`} className="text-blue-400 hover:underline">Back to WASM artifact</Link>
                        <span className="mx-2 text-gray-600">|</span>
                        <button onClick={() => void reload()} className="text-blue-400 hover:underline">Refresh</button>
                    </div>
                </>
            )}
        </div>
    )
}

// 8. Security Report Detail Page
export function SecurityReportDetailPage() {
    const { reportId } = useParams()
    const { record, loading, error, reload } = useArtifact(reportId)

    return (
        <div className="space-y-6 text-left">
            <div className="text-sm text-gray-400 flex items-center gap-2">
                <Link to="/canvas/projects" className="hover:text-white transition-colors">Registry</Link>
                <span>/</span>
                <span className="text-white font-medium">Security Report</span>
            </div>
            {loading && <LoadingPanel label="Loading safety report..." />}
            {error && <ErrorPanel title="Safety report not found" error={error} />}
            {record && (
                <>
                    <div>
                        <span className="text-xs font-semibold text-blue-400 uppercase tracking-widest">Report Hash</span>
                        <h1 className="text-2xl font-bold text-white mt-1 break-all bg-gray-950 px-3 py-2 rounded-lg border border-gray-800 font-mono">
                            {record.safety_report_hash}
                        </h1>
                    </div>
                    <SecurityReportView report={record.safety_report} record={record} onArchived={reload} />
                    <div className="text-xs">
                        <Link to={`/canvas/artifacts/${encodeURIComponent(record.wasm_hash)}`} className="text-blue-400 hover:underline">Back to WASM artifact</Link>
                    </div>
                </>
            )}
        </div>
    )
}

// 9. Templates Page
export function TemplatesPage() {
    return (
        <div className="space-y-6 text-left">
            <div>
                <h1 className="text-3xl font-bold tracking-tight">Ecosystem Logic Templates</h1>
                <p className="text-gray-400 text-sm mt-1">Ready-to-use visual templates for deploying custom BaaLS oracle adapters.</p>
            </div>
            <div className="grid grid-cols-1 md:grid-cols-2 gap-6">
                <div className="bg-gray-800 border border-gray-700/60 rounded-xl p-6 flex flex-col justify-between hover:border-gray-500 transition-colors">
                    <div>
                        <h3 className="text-lg font-semibold text-white mb-2">UTXO Dormancy Monitor</h3>
                        <p className="text-gray-400 text-sm leading-relaxed mb-4">
                            Pre-wired logic template to watched UTXO inputs, verifying block timestamps against time thresholds.
                        </p>
                    </div>
                    <div className="text-xs text-blue-400 font-semibold uppercase tracking-wider">Load Template</div>
                </div>
                <div className="bg-gray-800 border border-gray-700/60 rounded-xl p-6 flex flex-col justify-between hover:border-gray-500 transition-colors">
                    <div>
                        <h3 className="text-lg font-semibold text-white mb-2">ERC20 Bridge Custody</h3>
                        <p className="text-gray-400 text-sm leading-relaxed mb-4">
                            Cross-chain CCIP staking reward manager template for handling deposits on remote L2 chains.
                        </p>
                    </div>
                    <div className="text-xs text-blue-400 font-semibold uppercase tracking-wider">Load Template</div>
                </div>
            </div>
        </div>
    )
}

// 10. Node Packs Page
export function NodePacksPage() {
    const [packs, setPacks] = useState<NodePackSummary[]>([])
    const [loading, setLoading] = useState(true)
    const [error, setError] = useState<string | null>(null)

    useEffect(() => {
        let cancelled = false

        TauriService.getNodePacks()
            .then((result) => {
                if (!cancelled) {
                    setPacks(result)
                    setLoading(false)
                }
            })
            .catch((err) => {
                if (!cancelled) {
                    setError(err instanceof Error ? err.message : String(err))
                    setLoading(false)
                }
            })

        return () => {
            cancelled = true
        }
    }, [])

    return (
        <div className="space-y-6 text-left">
            <div>
                <h1 className="text-3xl font-bold tracking-tight">Node Packs</h1>
                <p className="text-gray-400 text-sm mt-1">
                    Official node-pack manifests compiled into the Canvas Contracts node catalogue.
                    Artifact bundles pin the packs they use in <code className="text-gray-300">node-pack.lock</code>.
                </p>
            </div>

            {loading && (
                <div className="bg-gray-800 rounded-xl p-6 border border-gray-700 text-sm text-gray-400">
                    Loading node packs from the desktop backend...
                </div>
            )}

            {error && (
                <div className="bg-red-900/20 rounded-xl p-6 border border-red-800/40 text-sm text-red-300">
                    <p className="font-semibold mb-1">Could not load node packs</p>
                    <p className="text-red-400/90 break-words">{error}</p>
                    <p className="text-gray-400 mt-2">
                        Node packs are served by the Rust backend. Run the desktop app with{' '}
                        <code className="text-gray-300">npm run tauri dev</code> from the frontend directory.
                    </p>
                </div>
            )}

            {!loading && !error && (
                <div className="grid grid-cols-1 gap-4">
                    {packs.map((pack) => (
                        <div key={pack.name} className="bg-gray-800 rounded-xl p-6 border border-gray-700">
                            <div className="flex justify-between items-start gap-4 mb-2">
                                <div>
                                    <h3 className="text-base font-semibold text-white">
                                        {pack.name}{' '}
                                        <span className="text-xs font-normal text-gray-400">v{pack.version}</span>
                                    </h3>
                                    <p className="text-sm text-gray-400 mt-1">{pack.description}</p>
                                </div>
                                <span className="text-xs font-bold px-2 py-1 rounded bg-blue-900/30 text-blue-400 border border-blue-800/20 whitespace-nowrap">
                                    {pack.nodes.length} nodes
                                </span>
                            </div>

                            <div className="flex flex-wrap gap-1.5 mt-3">
                                {pack.nodes.map((node) => (
                                    <span
                                        key={node}
                                        className="text-xs px-2 py-0.5 rounded bg-gray-900/70 text-gray-200 border border-gray-700"
                                    >
                                        {node}
                                    </span>
                                ))}
                            </div>

                            <div className="mt-4 grid grid-cols-1 md:grid-cols-3 gap-2 text-xs text-gray-400">
                                <div>
                                    <span className="text-gray-500">Security: </span>
                                    {pack.security.read_only_nodes} read-only, {pack.security.state_changing_nodes} state-changing
                                </div>
                                <div>
                                    <span className="text-gray-500">Auth guard required: </span>
                                    {pack.security.nodes_requiring_auth_guard.length > 0
                                        ? pack.security.nodes_requiring_auth_guard.join(', ')
                                        : 'none'}
                                </div>
                                <div>
                                    <span className="text-gray-500">Host imports: </span>
                                    {pack.security.host_imports.length > 0
                                        ? pack.security.host_imports.join(', ')
                                        : 'none'}
                                </div>
                            </div>

                            {pack.manifest_hash && (
                                <p className="mt-3 text-[11px] text-gray-500 font-mono break-all">
                                    manifest {pack.manifest_hash}
                                </p>
                            )}
                        </div>
                    ))}
                </div>
            )}
        </div>
    )
}
