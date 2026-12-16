import React, { useCallback, useEffect, useMemo, useState } from 'react'
import { AlertTriangle, CheckCircle, Loader, RefreshCw, Rocket } from 'lucide-react'
import {
    RolloutListResponse,
    RolloutMode,
    RolloutSlot,
    TauriService,
} from '../services/tauriService'
import { VisualGraph } from '../types'

interface RolloutPanelProps {
    graph: VisualGraph
    replicas: number
    minReplicas: number
    maxReplicas: number
}

const SLOT_LABELS: Record<RolloutSlot, string> = {
    blue: 'Blue',
    green: 'Green',
    stable: 'Stable',
    canary: 'Canary',
}

function slotsForMode(mode: RolloutMode): RolloutSlot[] {
    return mode === 'canary' ? ['stable', 'canary'] : ['blue', 'green']
}

function shortValue(value: string, max = 26): string {
    if (!value) return 'n/a'
    return value.length > max ? `${value.slice(0, max)}...` : value
}

function formatBytes(bytes: number): string {
    if (!Number.isFinite(bytes) || bytes < 0) return 'n/a'
    if (bytes < 1024) return `${bytes} B`
    if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`
    return `${(bytes / (1024 * 1024)).toFixed(2)} MiB`
}

function formatDeployedAt(seconds: number): string {
    if (!Number.isFinite(seconds) || seconds <= 0) return 'n/a'
    return new Date(seconds * 1000).toLocaleString()
}

function errorMessage(error: unknown, fallback: string): string {
    return error instanceof Error ? error.message : fallback
}

export const RolloutPanel: React.FC<RolloutPanelProps> = ({
    graph,
    replicas,
    minReplicas,
    maxReplicas,
}) => {
    const [data, setData] = useState<RolloutListResponse | null>(null)
    const [loading, setLoading] = useState(false)
    const [busy, setBusy] = useState(false)
    const [error, setError] = useState<string | null>(null)
    const [notice, setNotice] = useState<string | null>(null)
    const [selectedId, setSelectedId] = useState('')
    const [newId, setNewId] = useState('')
    const [newName, setNewName] = useState('')
    const [newMode, setNewMode] = useState<RolloutMode>('blue_green')
    const [splitStable, setSplitStable] = useState('100')
    const [splitCanary, setSplitCanary] = useState('0')

    const rollouts = useMemo(() => data?.rollouts ?? [], [data])
    const selected = rollouts.find((rollout) => rollout.id === selectedId) ?? null

    const loadRollouts = useCallback(async () => {
        setLoading(true)
        setError(null)
        try {
            const result = await TauriService.listRollouts()
            setData(result)
            setSelectedId((previous) => (
                result.rollouts.some((rollout) => rollout.id === previous)
                    ? previous
                    : result.rollouts[0]?.id ?? ''
            ))
        } catch (loadError) {
            setError(errorMessage(loadError, 'Failed to load staged rollouts'))
        } finally {
            setLoading(false)
        }
    }, [])

    useEffect(() => {
        void loadRollouts()
    }, [loadRollouts])

    useEffect(() => {
        if (!selected) {
            setSplitStable('100')
            setSplitCanary('0')
            return
        }
        setSplitStable(String(selected.traffic_split?.stable_percentage ?? 100))
        setSplitCanary(String(selected.traffic_split?.canary_percentage ?? 0))
    }, [selected])

    const handleCreate = async (event: React.FormEvent) => {
        event.preventDefault()
        setBusy(true)
        setError(null)
        setNotice(null)
        try {
            const created = await TauriService.createRollout({
                id: newId.trim(),
                name: newName.trim(),
                mode: newMode,
                replicas,
                minReplicas,
                maxReplicas,
            })
            setNewId('')
            setNewName('')
            await loadRollouts()
            setSelectedId(created.id)
            setNotice(`Created ${created.mode === 'canary' ? 'canary' : 'blue/green'} rollout "${created.id}". No contract was deployed.`)
        } catch (createError) {
            setError(errorMessage(createError, 'Failed to create rollout'))
        } finally {
            setBusy(false)
        }
    }

    const handleDeploy = async (slot: RolloutSlot) => {
        if (!selected) return
        let privateKey = ''
        try {
            privateKey = window.prompt('Enter private key for rollout deployment (not stored):', '') ?? ''
            if (!privateKey.trim()) {
                setError('A private key is required to deploy a rollout slot.')
                return
            }
            setBusy(true)
            setError(null)
            setNotice(null)
            const receipt = await TauriService.deployRolloutSlot({
                id: selected.id,
                slot,
                graph,
                privateKey,
            })
            setNotice(
                `Deployed ${SLOT_LABELS[slot]} slot through ${receipt.backend}: `
                + `contract ${shortValue(receipt.contract_id, 20)}, ${formatBytes(receipt.wasm_size_bytes)}.`,
            )
            await loadRollouts()
        } catch (deployError) {
            setError(errorMessage(deployError, `Failed to deploy ${slot} slot`))
        } finally {
            privateKey = ''
            setBusy(false)
        }
    }

    const handleActivate = async (slot: RolloutSlot) => {
        if (!selected) return
        setBusy(true)
        setError(null)
        setNotice(null)
        try {
            const updated = await TauriService.activateRolloutSlot(selected.id, slot)
            setNotice(`Active slot is now ${SLOT_LABELS[updated.active_slot]} (routing metadata only).`)
            await loadRollouts()
        } catch (activateError) {
            setError(errorMessage(activateError, 'Failed to activate rollout slot'))
        } finally {
            setBusy(false)
        }
    }

    const handleRollback = async () => {
        if (!selected) return
        setBusy(true)
        setError(null)
        setNotice(null)
        try {
            const updated = await TauriService.rollbackRollout(selected.id)
            setNotice(`Rolled back to ${SLOT_LABELS[updated.active_slot]}. Deployed receipts were kept for audit.`)
            await loadRollouts()
        } catch (rollbackError) {
            setError(errorMessage(rollbackError, 'Failed to roll back rollout'))
        } finally {
            setBusy(false)
        }
    }

    const handleSplit = async () => {
        if (!selected) return
        const stable = Number(splitStable)
        const canary = Number(splitCanary)
        if (!Number.isFinite(stable) || !Number.isFinite(canary)) {
            setError('Traffic split percentages must be finite numbers.')
            return
        }
        setBusy(true)
        setError(null)
        setNotice(null)
        try {
            await TauriService.updateRolloutSplit(selected.id, stable, canary)
            setNotice('Canary traffic split recorded as routing metadata; no traffic was changed on BaaLS.')
            await loadRollouts()
        } catch (splitError) {
            setError(errorMessage(splitError, 'Failed to update canary traffic split'))
        } finally {
            setBusy(false)
        }
    }

    const actionsDisabled = busy || loading || !selected
    const deployDisabled = actionsDisabled || data?.is_mock === true

    return (
        <section>
            <div className="flex items-center justify-between mb-2">
                <h3 className="text-sm font-semibold text-gray-900 flex items-center">
                    <Rocket className="w-4 h-4 mr-1.5 text-purple-600" />
                    Staged Rollouts
                </h3>
                <button
                    type="button"
                    onClick={() => void loadRollouts()}
                    disabled={loading || busy}
                    className="flex items-center text-xs text-blue-600 disabled:text-gray-400"
                    title="Reload staged rollouts from the desktop session"
                >
                    {loading ? <Loader className="w-3 h-3 mr-1 animate-spin" /> : <RefreshCw className="w-3 h-3 mr-1" />}
                    Refresh
                </button>
            </div>

            {data?.is_mock && (
                <div className="mb-2 p-2 bg-amber-50 border border-amber-200 rounded text-[11px] text-amber-800 flex items-start gap-1.5">
                    <AlertTriangle className="w-3.5 h-3.5 mt-0.5 shrink-0" />
                    <span>
                        MOCK BaaLS client. Rollout slot deployments are refused, so no mock receipt can be recorded.
                    </span>
                </div>
            )}
            {data && !data.is_mock && (
                <p className="mb-2 text-[10px] text-gray-500">
                    Backend: <span className="font-mono">{data.backend}</span>. Receipts are recorded only after a real backend deployment succeeds.
                </p>
            )}

            {error && (
                <div role="alert" className="mb-2 p-2 bg-red-50 border border-red-200 rounded text-[11px] text-red-700 break-words">
                    {error}
                </div>
            )}
            {notice && (
                <div role="status" className="mb-2 p-2 bg-emerald-50 border border-emerald-200 rounded text-[11px] text-emerald-800 flex items-start gap-1.5">
                    <CheckCircle className="w-3.5 h-3.5 mt-0.5 shrink-0" />
                    <span className="break-words">{notice}</span>
                </div>
            )}

            <form onSubmit={(event) => void handleCreate(event)} className="mb-3 p-3 bg-gray-50 border border-gray-200 rounded-lg space-y-2">
                <div className="text-[10px] font-semibold uppercase tracking-wide text-gray-500">New rollout</div>
                <div className="grid grid-cols-2 gap-2">
                    <label className="text-[10px] text-gray-500">
                        Id
                        <input
                            type="text"
                            value={newId}
                            onChange={(event) => setNewId(event.target.value)}
                            placeholder="release-1"
                            className="mt-1 w-full bg-white border border-gray-300 rounded px-2 py-1 text-xs text-gray-900"
                        />
                    </label>
                    <label className="text-[10px] text-gray-500">
                        Name
                        <input
                            type="text"
                            value={newName}
                            onChange={(event) => setNewName(event.target.value)}
                            placeholder="Release 1"
                            className="mt-1 w-full bg-white border border-gray-300 rounded px-2 py-1 text-xs text-gray-900"
                        />
                    </label>
                </div>
                <label className="block text-[10px] text-gray-500">
                    Strategy
                    <select
                        value={newMode}
                        onChange={(event) => setNewMode(event.target.value as RolloutMode)}
                        className="mt-1 w-full bg-white border border-gray-300 rounded px-2 py-1 text-xs text-gray-900"
                    >
                        <option value="blue_green">Blue / Green</option>
                        <option value="canary">Canary (stable / canary)</option>
                    </select>
                </label>
                <button
                    type="submit"
                    disabled={busy || loading || !newId.trim() || !newName.trim()}
                    className="w-full bg-purple-600 hover:bg-purple-700 disabled:opacity-50 text-white text-xs font-medium py-1.5 rounded"
                >
                    {busy ? 'Working...' : 'Create rollout'}
                </button>
                <p className="text-[10px] text-gray-500">
                    Uses the replica bounds above. Creating a rollout deploys nothing.
                </p>
            </form>

            {!data && loading && (
                <div className="flex items-center text-xs text-gray-500 py-2">
                    <Loader className="w-3.5 h-3.5 mr-1.5 animate-spin" /> Loading rollouts...
                </div>
            )}
            {data && rollouts.length === 0 && (
                <p className="text-xs text-gray-500">No staged rollouts in this desktop session.</p>
            )}
            {rollouts.length > 0 && (
                <>
                    <select
                        aria-label="Selected rollout"
                        value={selectedId}
                        onChange={(event) => setSelectedId(event.target.value)}
                        className="mb-2 w-full bg-white border border-gray-300 rounded px-2 py-1 text-xs text-gray-900"
                    >
                        {rollouts.map((rollout) => (
                            <option key={rollout.id} value={rollout.id}>
                                {rollout.id} - {rollout.name} ({rollout.mode === 'canary' ? 'canary' : 'blue/green'})
                            </option>
                        ))}
                    </select>

                    {selected && (
                        <div className="p-3 border border-gray-200 rounded-lg space-y-3">
                            <div className="flex items-start justify-between gap-2">
                                <div className="min-w-0">
                                    <div className="text-sm font-medium text-gray-900 truncate" title={selected.name}>{selected.name}</div>
                                    <div className="text-[10px] font-mono text-gray-500">{selected.id}</div>
                                </div>
                                <span className="px-1.5 py-0.5 bg-purple-50 text-purple-700 rounded text-[10px] font-semibold shrink-0">
                                    {selected.mode === 'canary' ? 'CANARY' : 'BLUE/GREEN'}
                                </span>
                            </div>
                            <div className="flex justify-between text-xs">
                                <span className="text-gray-500">Active slot</span>
                                <span className="font-medium text-gray-800">{SLOT_LABELS[selected.active_slot]}</span>
                            </div>
                            <div className="flex justify-between text-xs">
                                <span className="text-gray-500">Replicas</span>
                                <span className="text-gray-700">{selected.config.replicas} ({selected.config.scaling.min_replicas}..{selected.config.scaling.max_replicas})</span>
                            </div>

                            <div className="space-y-2">
                                {slotsForMode(selected.mode).map((slot) => {
                                    const receipt = selected.slots[slot]
                                    const active = selected.active_slot === slot
                                    return (
                                        <div key={slot} className="p-2 border border-gray-100 rounded bg-gray-50 space-y-1.5">
                                            <div className="flex items-center justify-between gap-2">
                                                <span className="text-xs font-medium text-gray-800 flex items-center">
                                                    {SLOT_LABELS[slot]}
                                                    {active && (
                                                        <span className="ml-1.5 px-1 py-0.5 bg-emerald-100 text-emerald-700 rounded text-[9px] font-semibold">ACTIVE</span>
                                                    )}
                                                </span>
                                                <span className={`text-[10px] ${receipt ? 'text-emerald-700' : 'text-gray-400'}`}>
                                                    {receipt ? 'deployed' : 'not deployed'}
                                                </span>
                                            </div>
                                            {receipt ? (
                                                <div className="text-[10px] text-gray-500 space-y-0.5">
                                                    <div className="font-mono truncate" title={receipt.contract_id}>Contract: {shortValue(receipt.contract_id, 24)}</div>
                                                    <div>WASM: {formatBytes(receipt.wasm_size_bytes)} · gas {receipt.gas_used.toLocaleString()}</div>
                                                    <div>Compiler: {receipt.compiler_backend ?? 'legacy (pre-metadata receipt)'}</div>
                                                    <div>Deployed: {formatDeployedAt(receipt.deployed_at)}</div>
                                                    <div className="font-mono truncate" title={receipt.wasm_hash}>Hash: {shortValue(receipt.wasm_hash, 26)}</div>
                                                    {receipt.core_ir_hash && (
                                                        <div className="font-mono truncate" title={receipt.core_ir_hash}>CoreIR: {shortValue(receipt.core_ir_hash, 26)}</div>
                                                    )}
                                                    {receipt.transaction_hash && (
                                                        <div className="font-mono truncate" title={receipt.transaction_hash}>Tx: {shortValue(receipt.transaction_hash, 26)}</div>
                                                    )}
                                                    {receipt.block_height !== null && <div>Block: {receipt.block_height}</div>}
                                                </div>
                                            ) : (
                                                <p className="text-[10px] text-gray-400">Deploy the current graph to create a receipt for this slot.</p>
                                            )}
                                            <div className="flex gap-1.5">
                                                <button
                                                    type="button"
                                                    onClick={() => void handleDeploy(slot)}
                                                    disabled={deployDisabled}
                                                    className="flex-1 bg-blue-600 hover:bg-blue-700 disabled:opacity-50 text-white text-[10px] font-medium py-1 rounded"
                                                    title={data?.is_mock ? 'Mock backend deployments are refused' : 'Compile the current graph and deploy this slot'}
                                                >
                                                    {receipt ? 'Redeploy current graph' : 'Deploy current graph'}
                                                </button>
                                                {receipt && !active && (
                                                    <button
                                                        type="button"
                                                        onClick={() => void handleActivate(slot)}
                                                        disabled={actionsDisabled}
                                                        className="flex-1 bg-emerald-600 hover:bg-emerald-700 disabled:opacity-50 text-white text-[10px] font-medium py-1 rounded"
                                                    >
                                                        Activate
                                                    </button>
                                                )}
                                            </div>
                                        </div>
                                    )
                                })}
                            </div>

                            <button
                                type="button"
                                onClick={() => void handleRollback()}
                                disabled={actionsDisabled}
                                className="w-full bg-gray-700 hover:bg-gray-800 disabled:opacity-50 text-white text-[10px] font-medium py-1.5 rounded"
                            >
                                Roll back to previous slot
                            </button>

                            {selected.mode === 'canary' && (
                                <div className="space-y-2 pt-2 border-t border-gray-100">
                                    <div className="text-[10px] font-semibold uppercase tracking-wide text-gray-500">Canary split metadata</div>
                                    <div className="grid grid-cols-2 gap-2">
                                        <label className="text-[10px] text-gray-500">
                                            Stable %
                                            <input
                                                type="number"
                                                min={0}
                                                max={100}
                                                step="0.1"
                                                value={splitStable}
                                                onChange={(event) => setSplitStable(event.target.value)}
                                                className="mt-1 w-full bg-white border border-gray-300 rounded px-2 py-1 text-xs text-gray-900"
                                            />
                                        </label>
                                        <label className="text-[10px] text-gray-500">
                                            Canary %
                                            <input
                                                type="number"
                                                min={0}
                                                max={100}
                                                step="0.1"
                                                value={splitCanary}
                                                onChange={(event) => setSplitCanary(event.target.value)}
                                                className="mt-1 w-full bg-white border border-gray-300 rounded px-2 py-1 text-xs text-gray-900"
                                            />
                                        </label>
                                    </div>
                                    <button
                                        type="button"
                                        onClick={() => void handleSplit()}
                                        disabled={actionsDisabled}
                                        className="w-full bg-purple-600 hover:bg-purple-700 disabled:opacity-50 text-white text-[10px] font-medium py-1.5 rounded"
                                    >
                                        Record traffic split
                                    </button>
                                    <p className="text-[10px] text-gray-400">
                                        Routing metadata only. BaaLS has no weighted router; your external router must honor this split.
                                    </p>
                                </div>
                            )}
                        </div>
                    )}
                </>
            )}
            <p className="mt-2 text-[10px] text-gray-400">
                Desktop rollout state is session-local. Private keys are requested directly for each deployment and are not stored in rollout state.
            </p>
        </section>
    )
}
