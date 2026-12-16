import { useEffect, useState } from 'react'
import { AlertTriangle, CheckCircle, Copy, Download, FileCode, Loader, X } from 'lucide-react'
import { EvmCompileResult, TauriService } from '../services/tauriService'
import { VisualGraph } from '../types'

interface EvmPanelProps {
    graph: VisualGraph
    onClose: () => void
}

export const EvmPanel: React.FC<EvmPanelProps> = ({ graph, onClose }) => {
    const [loading, setLoading] = useState(false)
    const [result, setResult] = useState<EvmCompileResult | null>(null)
    const [error, setError] = useState<string | null>(null)
    const [copied, setCopied] = useState(false)

    useEffect(() => {
        setResult(null)
        setError(null)
        setCopied(false)
    }, [graph])

    const handleGenerate = async () => {
        setLoading(true)
        setError(null)
        setResult(null)
        setCopied(false)
        try {
            const generated = await TauriService.evmCompileGraph(graph)
            setResult(generated)
        } catch (err) {
            setError(err instanceof Error ? err.message : 'Solidity generation failed')
        } finally {
            setLoading(false)
        }
    }

    const handleCopy = async () => {
        if (!result) return
        try {
            await navigator.clipboard.writeText(result.source)
            setCopied(true)
            window.setTimeout(() => setCopied(false), 2000)
        } catch {
            setError('Clipboard copy failed in this WebView; use Download Solidity instead.')
        }
    }

    const handleDownload = () => {
        if (!result) return
        const blob = new Blob([result.source], { type: 'text/plain;charset=utf-8' })
        const url = URL.createObjectURL(blob)
        const link = document.createElement('a')
        link.href = url
        link.download = `${result.contract_name}.sol`
        document.body.appendChild(link)
        link.click()
        document.body.removeChild(link)
        URL.revokeObjectURL(url)
    }

    return (
        <div className="flex flex-col h-full bg-slate-900 text-slate-100 border-l border-slate-800 w-96" data-testid="evm-panel">
            <div className="p-4 border-b border-slate-800 flex items-center justify-between">
                <h3 className="text-sm font-semibold flex items-center gap-2">
                    <FileCode className="w-4 h-4 text-cyan-400" />
                    Solidity Prototype
                </h3>
                <button
                    type="button"
                    onClick={onClose}
                    aria-label="Close Solidity prototype panel"
                    className="text-slate-400 hover:text-slate-100"
                >
                    <X className="w-4 h-4" />
                </button>
            </div>

            <div className="p-4 flex-1 overflow-y-auto space-y-4">
                <p className="text-xs text-slate-400 leading-relaxed">
                    Generate the conservative EVM Solidity preview for the current graph. This uses the same graph
                    validation, CoreIR lowering and source hashing as <code>canvas-contracts evm compile</code>.
                    It is a prototype preview only: no ABI/bytecode build or deployment is performed here.
                </p>

                <button
                    type="button"
                    onClick={handleGenerate}
                    disabled={loading}
                    className="w-full bg-cyan-600 hover:bg-cyan-500 disabled:opacity-50 text-white font-medium text-xs py-2 rounded flex items-center justify-center gap-1.5 transition-all shadow-lg shadow-cyan-900/35"
                >
                    {loading ? <Loader className="w-3.5 h-3.5 animate-spin" /> : <FileCode className="w-3.5 h-3.5" />}
                    {loading ? 'Generating Solidity...' : 'Generate Solidity'}
                </button>

                {error && (
                    <div role="alert" className="flex items-start gap-2 text-xs text-red-300 bg-red-950/40 border border-red-900 rounded p-3">
                        <AlertTriangle className="w-4 h-4 flex-shrink-0 mt-0.5" />
                        <span className="break-words">{error}</span>
                    </div>
                )}

                {result && (
                    <div className="space-y-3">
                        <div className="flex items-start justify-between gap-2 bg-slate-950 border border-slate-800 rounded p-3">
                            <div className="min-w-0">
                                <div className="text-[10px] uppercase tracking-wider text-slate-500">Contract</div>
                                <div className="font-mono text-xs text-cyan-300 break-all">{result.contract_name}</div>
                                <div className="text-[10px] text-slate-500 mt-1">
                                    {result.source_size_bytes} bytes | {result.solidity_pragma} | {result.backend_schema}
                                </div>
                            </div>
                            <CheckCircle className="w-4 h-4 text-emerald-400 flex-shrink-0 mt-0.5" />
                        </div>

                        <div className="space-y-1 text-[10px] bg-slate-950 border border-slate-800 rounded p-3">
                            <div>
                                <span className="text-slate-500">source_sha256 </span>
                                <span className="font-mono text-slate-300 break-all">{result.source_sha256}</span>
                            </div>
                            <div>
                                <span className="text-slate-500">core_ir_hash </span>
                                <span className="font-mono text-slate-300 break-all">{result.core_ir_hash}</span>
                            </div>
                            <div>
                                <span className="text-slate-500">graph_hash </span>
                                <span className="font-mono text-slate-300 break-all">{result.graph_hash}</span>
                            </div>
                        </div>

                        {result.lowering_notes.length > 0 && (
                            <div className="bg-slate-950 border border-slate-800 rounded p-3">
                                <div className="text-[10px] uppercase tracking-wider text-slate-500 mb-1">Lowering notes</div>
                                <ul className="list-disc pl-4 space-y-1 text-[10px] text-amber-200/90">
                                    {result.lowering_notes.map((note, index) => (
                                        <li key={index}>{note}</li>
                                    ))}
                                </ul>
                            </div>
                        )}

                        <div className="flex gap-2">
                            <button
                                type="button"
                                onClick={handleCopy}
                                className="flex-1 bg-slate-950 hover:bg-slate-900 border border-slate-800 text-slate-200 text-xs py-2 rounded flex items-center justify-center gap-1.5"
                            >
                                {copied ? <CheckCircle className="w-3.5 h-3.5 text-emerald-400" /> : <Copy className="w-3.5 h-3.5" />}
                                {copied ? 'Copied' : 'Copy source'}
                            </button>
                            <button
                                type="button"
                                onClick={handleDownload}
                                className="flex-1 bg-slate-950 hover:bg-slate-900 border border-slate-800 text-slate-200 text-xs py-2 rounded flex items-center justify-center gap-1.5"
                            >
                                <Download className="w-3.5 h-3.5" />
                                Download .sol
                            </button>
                        </div>

                        <div>
                            <div className="text-[10px] uppercase tracking-wider text-slate-500 mb-1">Generated source</div>
                            <pre
                                data-testid="evm-source"
                                className="bg-slate-950 border border-slate-800 rounded p-2 text-[10px] leading-relaxed font-mono text-slate-300 whitespace-pre overflow-auto max-h-96"
                            >
                                {result.source}
                            </pre>
                        </div>
                    </div>
                )}
            </div>
        </div>
    )
}
