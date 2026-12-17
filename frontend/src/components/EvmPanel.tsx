import { useEffect, useState } from 'react'
import { AlertTriangle, CheckCircle, Copy, Download, FileCode, Loader, ShieldCheck, X } from 'lucide-react'
import {
    EvmArtifactVerifyResult,
    EvmBuildResult,
    EvmBuildVerifyResult,
    EvmCompileResult,
    EvmDeployReportResult,
    EvmDeploymentPlanResult,
    EvmPackageResult,
    EvmSignReceiptResult,
    EvmVerifyReceiptReportResult,
    TauriService,
} from '../services/tauriService'
import { VisualGraph } from '../types'

interface EvmPanelProps {
    graph: VisualGraph
    onClose: () => void
}

function parseOptionalUnsigned(value: string, label: string): number | null {
    const trimmed = value.trim()
    if (!trimmed) return null
    if (!/^\d+$/.test(trimmed)) {
        throw new Error(`${label} must be a non-negative integer.`)
    }
    const parsed = Number(trimmed)
    if (!Number.isSafeInteger(parsed)) {
        throw new Error(`${label} is too large.`)
    }
    return parsed
}

export const EvmPanel: React.FC<EvmPanelProps> = ({ graph, onClose }) => {
    const [loading, setLoading] = useState(false)
    const [result, setResult] = useState<EvmCompileResult | null>(null)
    const [error, setError] = useState<string | null>(null)
    const [copied, setCopied] = useState(false)
    const [artifactDir, setArtifactDir] = useState('')
    const [manifestPath, setManifestPath] = useState('')
    const [packaging, setPackaging] = useState(false)
    const [verifying, setVerifying] = useState(false)
    const [packageResult, setPackageResult] = useState<EvmPackageResult | null>(null)
    const [verifyResult, setVerifyResult] = useState<EvmArtifactVerifyResult | null>(null)
    const [artifactError, setArtifactError] = useState<string | null>(null)
    const [buildDir, setBuildDir] = useState('')
    const [buildManifestPath, setBuildManifestPath] = useState('')
    const [building, setBuilding] = useState(false)
    const [verifyingBuild, setVerifyingBuild] = useState(false)
    const [buildResult, setBuildResult] = useState<EvmBuildResult | null>(null)
    const [buildVerifyResult, setBuildVerifyResult] = useState<EvmBuildVerifyResult | null>(null)
    const [buildError, setBuildError] = useState<string | null>(null)
    const [planDeployer, setPlanDeployer] = useState('')
    const [planning, setPlanning] = useState(false)
    const [planResult, setPlanResult] = useState<EvmDeploymentPlanResult | null>(null)
    const [planError, setPlanError] = useState<string | null>(null)
    const [deployRpcUrl, setDeployRpcUrl] = useState('')
    const [deployChainId, setDeployChainId] = useState('')
    const [deployKeyEnv, setDeployKeyEnv] = useState('')
    const [deployKeyFile, setDeployKeyFile] = useState('')
    const [deployNonce, setDeployNonce] = useState('')
    const [deployGasLimit, setDeployGasLimit] = useState('')
    const [deployMaxFee, setDeployMaxFee] = useState('')
    const [deployPriorityFee, setDeployPriorityFee] = useState('')
    const [deployTimeoutSeconds, setDeployTimeoutSeconds] = useState('')
    const [deployConfirmations, setDeployConfirmations] = useState('')
    const [deployFinalized, setDeployFinalized] = useState(false)
    const [deployFinalityTimeoutSeconds, setDeployFinalityTimeoutSeconds] = useState('')
    const [deployReceiptOut, setDeployReceiptOut] = useState('')
    const [deployTrustedSigners, setDeployTrustedSigners] = useState('')
    const [deploying, setDeploying] = useState(false)
    const [deployResult, setDeployResult] = useState<EvmDeployReportResult | null>(null)
    const [deployError, setDeployError] = useState<string | null>(null)
    const [verifyReceiptPath, setVerifyReceiptPath] = useState('')
    const [verifyReceiptManifest, setVerifyReceiptManifest] = useState('')
    const [verifyReceiptRpcUrl, setVerifyReceiptRpcUrl] = useState('')
    const [verifyReceiptChainId, setVerifyReceiptChainId] = useState('')
    const [verifyReceiptConfirmations, setVerifyReceiptConfirmations] = useState('')
    const [verifyReceiptFinalized, setVerifyReceiptFinalized] = useState(false)
    const [verifyReceiptTimeoutSeconds, setVerifyReceiptTimeoutSeconds] = useState('')
    const [verifyReceiptTrustedSigners, setVerifyReceiptTrustedSigners] = useState('')
    const [verifyingReceipt, setVerifyingReceipt] = useState(false)
    const [receiptVerifyResult, setReceiptVerifyResult] = useState<EvmVerifyReceiptReportResult | null>(null)
    const [receiptVerifyError, setReceiptVerifyError] = useState<string | null>(null)
    const [signReceiptKeyEnv, setSignReceiptKeyEnv] = useState('')
    const [signReceiptKeyFile, setSignReceiptKeyFile] = useState('')
    const [signReceiptPqKeyEnv, setSignReceiptPqKeyEnv] = useState('')
    const [signReceiptPqKeyFile, setSignReceiptPqKeyFile] = useState('')
    const [signReceiptClassicalOnly, setSignReceiptClassicalOnly] = useState(false)
    const [signingReceipt, setSigningReceipt] = useState(false)
    const [receiptSignResult, setReceiptSignResult] = useState<EvmSignReceiptResult | null>(null)
    const [receiptSignError, setReceiptSignError] = useState<string | null>(null)

    useEffect(() => {
        setResult(null)
        setError(null)
        setCopied(false)
        setArtifactDir('')
        setManifestPath('')
        setPackageResult(null)
        setVerifyResult(null)
        setArtifactError(null)
        setBuildDir('')
        setBuildManifestPath('')
        setBuildResult(null)
        setBuildVerifyResult(null)
        setBuildError(null)
        setPlanDeployer('')
        setPlanResult(null)
        setPlanError(null)
        setDeployRpcUrl('')
        setDeployChainId('')
        setDeployKeyEnv('')
        setDeployKeyFile('')
        setDeployNonce('')
        setDeployGasLimit('')
        setDeployMaxFee('')
        setDeployPriorityFee('')
        setDeployTimeoutSeconds('')
        setDeployConfirmations('')
        setDeployFinalized(false)
        setDeployFinalityTimeoutSeconds('')
        setDeployReceiptOut('')
        setDeployTrustedSigners('')
        setDeployResult(null)
        setDeployError(null)
        setVerifyReceiptPath('')
        setVerifyReceiptManifest('')
        setVerifyReceiptRpcUrl('')
        setVerifyReceiptChainId('')
        setVerifyReceiptConfirmations('')
        setVerifyReceiptFinalized(false)
        setVerifyReceiptTimeoutSeconds('')
        setVerifyReceiptTrustedSigners('')
        setReceiptVerifyResult(null)
        setReceiptVerifyError(null)
        setSignReceiptKeyEnv('')
        setSignReceiptKeyFile('')
        setSignReceiptPqKeyEnv('')
        setSignReceiptPqKeyFile('')
        setSignReceiptClassicalOnly(false)
        setReceiptSignResult(null)
        setReceiptSignError(null)
    }, [graph])

    const handleGenerate = async () => {
        setLoading(true)
        setError(null)
        setResult(null)
        setCopied(false)
        try {
            const generated = await TauriService.evmCompileGraph(graph)
            setResult(generated)
            setPackageResult(null)
            setVerifyResult(null)
            setArtifactError(null)
            setManifestPath('')
            setArtifactDir('')
            setBuildResult(null)
            setBuildVerifyResult(null)
            setBuildError(null)
            setBuildManifestPath('')
            setBuildDir('')
            setPlanDeployer('')
            setPlanResult(null)
            setPlanError(null)
            setDeployResult(null)
            setDeployError(null)
            setReceiptVerifyResult(null)
            setReceiptVerifyError(null)
            setReceiptSignResult(null)
            setReceiptSignError(null)
            try {
                setArtifactDir(await TauriService.evmDefaultArtifactDir(generated.contract_name))
            } catch {
                // The user can still type an output folder manually.
            }
            try {
                setBuildDir(await TauriService.evmDefaultBuildDir(generated.contract_name))
            } catch {
                // The user can still type a build folder manually.
            }
        } catch (err) {
            setError(err instanceof Error ? err.message : 'Solidity generation failed')
        } finally {
            setLoading(false)
        }
    }

    const handlePackage = async () => {
        if (!result) return
        const outDir = artifactDir.trim()
        if (!outDir) {
            setArtifactError('Enter a new or empty artifact folder path first.')
            return
        }
        setPackaging(true)
        setArtifactError(null)
        setPackageResult(null)
        setVerifyResult(null)
        try {
            const packaged = await TauriService.evmPackageGraph(graph, outDir)
            setPackageResult(packaged)
            setManifestPath(packaged.manifest_path)
            try {
                setVerifyResult(await TauriService.evmVerifyArtifact(packaged.manifest_path))
            } catch (err) {
                setArtifactError(err instanceof Error ? err.message : 'Artifact verification failed')
            }
        } catch (err) {
            setArtifactError(err instanceof Error ? err.message : 'Artifact packaging failed')
        } finally {
            setPackaging(false)
        }
    }

    const handleVerify = async () => {
        const manifest = manifestPath.trim()
        if (!manifest) {
            setArtifactError('Enter the path of a canvas.evm-artifact.json manifest first.')
            return
        }
        setVerifying(true)
        setArtifactError(null)
        setVerifyResult(null)
        try {
            setVerifyResult(await TauriService.evmVerifyArtifact(manifest))
        } catch (err) {
            setArtifactError(err instanceof Error ? err.message : 'Artifact verification failed')
        } finally {
            setVerifying(false)
        }
    }

    const handleBuild = async () => {
        if (!result) return
        const outDir = buildDir.trim()
        if (!outDir) {
            setBuildError('Enter a new or empty build folder path first.')
            return
        }
        setBuilding(true)
        setBuildError(null)
        setBuildResult(null)
        setBuildVerifyResult(null)
        setPlanResult(null)
        setPlanError(null)
        setDeployResult(null)
        setDeployError(null)
        setReceiptVerifyResult(null)
        setReceiptVerifyError(null)
        setReceiptSignResult(null)
        setReceiptSignError(null)
        try {
            const built = await TauriService.evmBuildGraph(graph, outDir)
            setBuildResult(built)
            setBuildManifestPath(built.manifest_path)
            try {
                setBuildVerifyResult(await TauriService.evmVerifyBuild(built.manifest_path))
            } catch (err) {
                setBuildError(err instanceof Error ? err.message : 'Build verification failed')
            }
        } catch (err) {
            setBuildError(err instanceof Error ? err.message : 'Bytecode build failed')
        } finally {
            setBuilding(false)
        }
    }

    const handleVerifyBuild = async () => {
        const manifest = buildManifestPath.trim()
        if (!manifest) {
            setBuildError('Enter the path of a canvas.evm-build.json manifest first.')
            return
        }
        setVerifyingBuild(true)
        setBuildError(null)
        setBuildVerifyResult(null)
        try {
            setBuildVerifyResult(await TauriService.evmVerifyBuild(manifest))
        } catch (err) {
            setBuildError(err instanceof Error ? err.message : 'Build verification failed')
        } finally {
            setVerifyingBuild(false)
        }
    }

    const handlePlan = async () => {
        const manifest = buildManifestPath.trim()
        if (!manifest) {
            setPlanError('Build and verify an artifact first, or enter a build manifest path.')
            return
        }
        setPlanning(true)
        setPlanError(null)
        setPlanResult(null)
        try {
            setPlanResult(await TauriService.evmPlanBuild(manifest, planDeployer))
        } catch (err) {
            setPlanError(err instanceof Error ? err.message : 'Local deployment dry-run failed')
        } finally {
            setPlanning(false)
        }
    }

    const handleDeploy = async () => {
        const manifest = buildManifestPath.trim()
        if (!manifest) {
            setDeployError('Build and verify an artifact first, or enter a build manifest path.')
            return
        }
        const rpcUrl = deployRpcUrl.trim()
        if (!rpcUrl) {
            setDeployError('Enter a JSON-RPC endpoint URL.')
            return
        }
        let chainId: number | null
        let nonce: number | null
        let gasLimit: number | null
        let timeoutSeconds: number | null
        let confirmations: number | null
        let finalityTimeoutSeconds: number | null
        try {
            chainId = parseOptionalUnsigned(deployChainId, 'Chain ID')
            nonce = parseOptionalUnsigned(deployNonce, 'Nonce')
            gasLimit = parseOptionalUnsigned(deployGasLimit, 'Gas limit')
            timeoutSeconds = parseOptionalUnsigned(deployTimeoutSeconds, 'Receipt timeout seconds')
            confirmations = parseOptionalUnsigned(deployConfirmations, 'Confirmations')
            finalityTimeoutSeconds = parseOptionalUnsigned(deployFinalityTimeoutSeconds, 'Finality timeout seconds')
        } catch (err) {
            setDeployError(err instanceof Error ? err.message : 'Invalid deployment option')
            return
        }
        setDeploying(true)
        setDeployError(null)
        setDeployResult(null)
        try {
            const response = await TauriService.evmDeploy({
                manifest,
                rpcUrl,
                chainId,
                privateKeyEnv: deployKeyEnv.trim() || null,
                privateKeyFile: deployKeyFile.trim() || null,
                nonce,
                gasLimit,
                maxFeePerGas: deployMaxFee.trim() || null,
                maxPriorityFeePerGas: deployPriorityFee.trim() || null,
                receiptTimeoutSeconds: timeoutSeconds,
                confirmations,
                finalized: deployFinalized,
                finalityTimeoutSeconds,
                receiptOut: deployReceiptOut.trim() || null,
                trustedSigners: deployTrustedSigners.trim() || null,
            })
            setDeployResult(response)
            setVerifyReceiptPath(response.receipt_path)
            setVerifyReceiptManifest(manifest)
            setVerifyReceiptRpcUrl(rpcUrl)
            setVerifyReceiptChainId(String(response.receipt.chain_id))
            setVerifyReceiptConfirmations(String(response.receipt.required_confirmations))
            setVerifyReceiptFinalized(response.receipt.finalized)
            setVerifyReceiptTimeoutSeconds('')
            setReceiptVerifyResult(null)
            setReceiptVerifyError(null)
            setReceiptSignResult(null)
            setReceiptSignError(null)
        } catch (err) {
            setDeployError(err instanceof Error ? err.message : 'EVM JSON-RPC deployment failed')
        } finally {
            setDeploying(false)
        }
    }

    const handleVerifyReceipt = async () => {
        const receipt = verifyReceiptPath.trim()
        if (!receipt) {
            setReceiptVerifyError('Enter a deployment receipt path, or deploy first to prefill it.')
            return
        }
        let chainId: number | null
        let confirmations: number | null
        let timeoutSeconds: number | null
        try {
            chainId = parseOptionalUnsigned(verifyReceiptChainId, 'Chain ID')
            confirmations = parseOptionalUnsigned(verifyReceiptConfirmations, 'Confirmations')
            timeoutSeconds = parseOptionalUnsigned(verifyReceiptTimeoutSeconds, 'Finality timeout seconds')
        } catch (err) {
            setReceiptVerifyError(err instanceof Error ? err.message : 'Invalid verification option')
            return
        }
        setVerifyingReceipt(true)
        setReceiptVerifyError(null)
        setReceiptVerifyResult(null)
        try {
            setReceiptVerifyResult(
                await TauriService.evmVerifyReceipt({
                    receipt,
                    manifest: verifyReceiptManifest.trim() || null,
                    rpcUrl: verifyReceiptRpcUrl.trim() || null,
                    chainId,
                    confirmations,
                    finalized: verifyReceiptFinalized,
                    finalityTimeoutSeconds: timeoutSeconds,
                    trustedSigners: verifyReceiptTrustedSigners.trim() || null,
                }),
            )
        } catch (err) {
            setReceiptVerifyError(err instanceof Error ? err.message : 'EVM receipt verification failed')
        } finally {
            setVerifyingReceipt(false)
        }
    }

    const handleSignReceipt = async () => {
        const receipt = verifyReceiptPath.trim()
        if (!receipt) {
            setReceiptSignError('Enter a deployment receipt path, or deploy first to prefill it.')
            return
        }
        const keyEnv = signReceiptKeyEnv.trim()
        const keyFile = signReceiptKeyFile.trim()
        const pqKeyEnv = signReceiptPqKeyEnv.trim()
        const pqKeyFile = signReceiptPqKeyFile.trim()
        if (!!keyEnv === !!keyFile) {
            setReceiptSignError('Provide exactly one Ed25519 key source: an environment variable name or a key file path.')
            return
        }
        if (signReceiptClassicalOnly) {
            if (pqKeyEnv || pqKeyFile) {
                setReceiptSignError('Ed25519-only signing cannot be combined with an ML-DSA-65 key source.')
                return
            }
        } else if (!!pqKeyEnv === !!pqKeyFile) {
            setReceiptSignError('Provide exactly one ML-DSA-65 key source for a hybrid signature, or enable Ed25519-only.')
            return
        }
        setSigningReceipt(true)
        setReceiptSignError(null)
        setReceiptSignResult(null)
        try {
            setReceiptSignResult(
                await TauriService.evmSignReceipt({
                    receipt,
                    keyEnv: keyEnv || null,
                    keyFile: keyFile || null,
                    pqKeyEnv: pqKeyEnv || null,
                    pqKeyFile: pqKeyFile || null,
                    classicalOnly: signReceiptClassicalOnly,
                }),
            )
        } catch (err) {
            setReceiptSignError(err instanceof Error ? err.message : 'EVM receipt signing failed')
        } finally {
            setSigningReceipt(false)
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
                    You can also package/verify source artifacts, build and re-verify ABI/creation/runtime bytecode with
                    pinned solc, dry-run locally, or broadcast a verified EIP-1559 deployment over JSON-RPC. Network
                    deployment is real: it writes a receipt only after the transaction succeeds and on-chain runtime
                    code matches.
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

                        <div className="border-t border-slate-800 pt-3 space-y-2">
                            <div className="text-[10px] uppercase tracking-wider text-slate-500">Source artifact</div>
                            <p className="text-[10px] text-slate-400 leading-relaxed">
                                Package contract.sol, core.json, core.cbor and canvas.evm-artifact.json into a new or
                                empty folder, then verify by recomputing file hashes, CoreIR bytes and Solidity source.
                            </p>
                            <label className="block text-[10px] text-slate-400">
                                Artifact folder
                                <input
                                    data-testid="evm-artifact-dir"
                                    value={artifactDir}
                                    onChange={(event) => setArtifactDir(event.target.value)}
                                    placeholder="Path for a new or empty artifact folder"
                                    spellCheck={false}
                                    className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                />
                            </label>
                            <button
                                type="button"
                                data-testid="evm-package-button"
                                onClick={handlePackage}
                                disabled={packaging || verifying}
                                className="w-full bg-slate-950 hover:bg-slate-900 disabled:opacity-50 border border-slate-800 text-slate-200 text-xs py-2 rounded flex items-center justify-center gap-1.5"
                            >
                                {packaging ? <Loader className="w-3.5 h-3.5 animate-spin" /> : <Download className="w-3.5 h-3.5" />}
                                {packaging ? 'Packaging & verifying...' : 'Package & verify'}
                            </button>
                            <label className="block text-[10px] text-slate-400">
                                Manifest path
                                <input
                                    data-testid="evm-manifest-path"
                                    value={manifestPath}
                                    onChange={(event) => setManifestPath(event.target.value)}
                                    placeholder="Path to canvas.evm-artifact.json"
                                    spellCheck={false}
                                    className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                />
                            </label>
                            <button
                                type="button"
                                data-testid="evm-verify-button"
                                onClick={handleVerify}
                                disabled={verifying || packaging}
                                className="w-full bg-slate-950 hover:bg-slate-900 disabled:opacity-50 border border-slate-800 text-slate-200 text-xs py-2 rounded flex items-center justify-center gap-1.5"
                            >
                                {verifying ? <Loader className="w-3.5 h-3.5 animate-spin" /> : <ShieldCheck className="w-3.5 h-3.5" />}
                                {verifying ? 'Verifying...' : 'Verify manifest'}
                            </button>
                            {artifactError && (
                                <div role="alert" className="flex items-start gap-2 text-[10px] text-red-300 bg-red-950/40 border border-red-900 rounded p-2">
                                    <AlertTriangle className="w-3.5 h-3.5 flex-shrink-0 mt-0.5" />
                                    <span className="break-words">{artifactError}</span>
                                </div>
                            )}
                            {packageResult && (
                                <div data-testid="evm-package-result" className="bg-slate-950 border border-slate-800 rounded p-2 text-[10px] space-y-1">
                                    <div className="text-emerald-300 font-medium">Packaged {packageResult.manifest.contract_name}</div>
                                    <div className="text-slate-400 break-all">manifest: {packageResult.manifest_path}</div>
                                    <div className="text-slate-400">
                                        {packageResult.files.length} files | core_ir_hash {packageResult.manifest.core_ir_hash}
                                    </div>
                                </div>
                            )}
                            {verifyResult && (
                                <div data-testid="evm-verify-result" className="bg-emerald-950/30 border border-emerald-900 rounded p-2 text-[10px] text-emerald-200 space-y-1">
                                    <div className="flex items-center gap-1.5 font-medium">
                                        <CheckCircle className="w-3.5 h-3.5" />
                                        Verified {verifyResult.contract_name}
                                    </div>
                                    <div className="text-emerald-300/80">
                                        {verifyResult.checks.length} checks passed | {verifyResult.input_kind} input
                                    </div>
                                    <div className="font-mono text-emerald-300/70 break-all">
                                        {verifyResult.core_ir_hash}
                                    </div>
                                </div>
                            )}
                        </div>

                        <div className="border-t border-slate-800 pt-3 space-y-2">
                            <div className="text-[10px] uppercase tracking-wider text-slate-500">Bytecode build (pinned solc)</div>
                            <p className="text-[10px] text-slate-400 leading-relaxed">
                                Compile ABI, creation bytecode and runtime bytecode locally with Node and solc 0.8.30
                                (requires the frontend dev dependencies). Verification rechecks the source artifact and
                                recompiles to compare ABI/bytecode.
                            </p>
                            <label className="block text-[10px] text-slate-400">
                                Build folder
                                <input
                                    data-testid="evm-build-dir"
                                    value={buildDir}
                                    onChange={(event) => setBuildDir(event.target.value)}
                                    placeholder="Path for a new or empty build folder"
                                    spellCheck={false}
                                    className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                />
                            </label>
                            <button
                                type="button"
                                data-testid="evm-build-button"
                                onClick={handleBuild}
                                disabled={building || verifyingBuild}
                                className="w-full bg-slate-950 hover:bg-slate-900 disabled:opacity-50 border border-slate-800 text-slate-200 text-xs py-2 rounded flex items-center justify-center gap-1.5"
                            >
                                {building ? <Loader className="w-3.5 h-3.5 animate-spin" /> : <FileCode className="w-3.5 h-3.5" />}
                                {building ? 'Building & verifying...' : 'Build ABI & bytecode & verify'}
                            </button>
                            <label className="block text-[10px] text-slate-400">
                                Build manifest path
                                <input
                                    data-testid="evm-build-manifest-path"
                                    value={buildManifestPath}
                                    onChange={(event) => setBuildManifestPath(event.target.value)}
                                    placeholder="Path to canvas.evm-build.json"
                                    spellCheck={false}
                                    className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                />
                            </label>
                            <button
                                type="button"
                                data-testid="evm-verify-build-button"
                                onClick={handleVerifyBuild}
                                disabled={verifyingBuild || building}
                                className="w-full bg-slate-950 hover:bg-slate-900 disabled:opacity-50 border border-slate-800 text-slate-200 text-xs py-2 rounded flex items-center justify-center gap-1.5"
                            >
                                {verifyingBuild ? <Loader className="w-3.5 h-3.5 animate-spin" /> : <ShieldCheck className="w-3.5 h-3.5" />}
                                {verifyingBuild ? 'Verifying build...' : 'Verify build'}
                            </button>
                            {buildError && (
                                <div role="alert" className="flex items-start gap-2 text-[10px] text-red-300 bg-red-950/40 border border-red-900 rounded p-2">
                                    <AlertTriangle className="w-3.5 h-3.5 flex-shrink-0 mt-0.5" />
                                    <span className="break-words">{buildError}</span>
                                </div>
                            )}
                            {buildResult && (
                                <div data-testid="evm-build-result" className="bg-slate-950 border border-slate-800 rounded p-2 text-[10px] space-y-1">
                                    <div className="text-emerald-300 font-medium">Built {buildResult.manifest.contract_name}</div>
                                    <div className="text-slate-400 break-all">manifest: {buildResult.manifest_path}</div>
                                    <div className="text-slate-400">
                                        {buildResult.manifest.compiler.name} {buildResult.manifest.compiler.version}
                                    </div>
                                    <div className="text-slate-400">
                                        {buildResult.files.length} files | ABI {buildResult.manifest.abi_size_bytes} B | creation {buildResult.manifest.bytecode_bytes} B | runtime {buildResult.manifest.runtime_bytecode_bytes} B
                                    </div>
                                </div>
                            )}
                            {buildVerifyResult && (
                                <div data-testid="evm-build-verify-result" className="bg-emerald-950/30 border border-emerald-900 rounded p-2 text-[10px] text-emerald-200 space-y-1">
                                    <div className="flex items-center gap-1.5 font-medium">
                                        <CheckCircle className="w-3.5 h-3.5" />
                                        Verified build {buildVerifyResult.contract_name}
                                    </div>
                                    <div className="text-emerald-300/80">
                                        {buildVerifyResult.checks.length} checks passed | {buildVerifyResult.compiler_version}
                                    </div>
                                    <div className="text-emerald-300/70">
                                        {buildVerifyResult.bytecode_bytes} B creation | {buildVerifyResult.runtime_bytecode_bytes} B runtime
                                    </div>
                                </div>
                            )}

                            <div className="border-t border-slate-800 pt-2 space-y-2">
                                <div className="text-[10px] uppercase tracking-wider text-slate-500">Local deployment dry-run</div>
                                <p className="text-[10px] text-slate-400 leading-relaxed">
                                    Runs the built bytecode on the local ethereumjs Cancun EVM and reports local gas and
                                    address with runtime-code parity. No transaction is signed, broadcast or stored, and
                                    no deployment receipt is written.
                                </p>
                                <label className="block text-[10px] text-slate-400">
                                    Deployer address (optional)
                                    <input
                                        data-testid="evm-plan-deployer"
                                        value={planDeployer}
                                        onChange={(event) => setPlanDeployer(event.target.value)}
                                        placeholder="0x... (default 0x...00ee)"
                                        spellCheck={false}
                                        className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                    />
                                </label>
                                <button
                                    type="button"
                                    data-testid="evm-plan-button"
                                    onClick={handlePlan}
                                    disabled={planning || building || verifyingBuild}
                                    className="w-full bg-slate-950 hover:bg-slate-900 disabled:opacity-50 border border-slate-800 text-slate-200 text-xs py-2 rounded flex items-center justify-center gap-1.5"
                                >
                                    {planning ? <Loader className="w-3.5 h-3.5 animate-spin" /> : <ShieldCheck className="w-3.5 h-3.5" />}
                                    {planning ? 'Running dry-run...' : 'Dry-run local deployment'}
                                </button>
                                {planError && (
                                    <div role="alert" className="flex items-start gap-2 text-[10px] text-red-300 bg-red-950/40 border border-red-900 rounded p-2">
                                        <AlertTriangle className="w-3.5 h-3.5 flex-shrink-0 mt-0.5" />
                                        <span className="break-words">{planError}</span>
                                    </div>
                                )}
                                {planResult && (
                                    <div data-testid="evm-plan-result" className="bg-sky-950/30 border border-sky-900 rounded p-2 text-[10px] text-sky-200 space-y-1">
                                        <div className="font-medium">Dry-run only | {planResult.contract_name}</div>
                                        <div className="text-sky-300/80 break-all">
                                            local address: {planResult.local_contract_address}
                                        </div>
                                        <div className="text-sky-300/80">
                                            gas used: {planResult.gas_used} | {planResult.network} ({planResult.hardfork})
                                        </div>
                                        <div className="text-sky-300/80">
                                            runtime matches build: {String(planResult.runtime_matches_build)} ({planResult.deployed_runtime_bytes} B) | broadcast: {String(planResult.broadcast)}
                                        </div>
                                        <div className="text-sky-300/70">
                                            deployer: {planResult.deployer}
                                        </div>
                                    </div>
                                )}
                            </div>

                            <div className="border-t border-slate-800 pt-2 space-y-2">
                                <div className="text-[10px] uppercase tracking-wider text-slate-500">Network deployment (JSON-RPC)</div>
                                <p className="text-[10px] text-amber-300/90 leading-relaxed">
                                    Real EIP-1559 contract-creation broadcast. Uses the Build manifest path above, signs
                                    locally, and writes a verified receipt only after the transaction succeeds and
                                    on-chain runtime code matches. There is no automatic retry or replacement transaction.
                                </p>
                                <p className="text-[10px] text-slate-400 leading-relaxed">
                                    Keys never enter the frontend: enter an environment-variable name or a key-file path.
                                    If both are blank, <code>CANVAS_EVM_DEPLOY_PRIVATE_KEY</code> is used. The RPC URL is
                                    not persisted in the receipt.
                                </p>
                                <label className="block text-[10px] text-slate-400">
                                    JSON-RPC URL
                                    <input
                                        data-testid="evm-deploy-rpc-url"
                                        value={deployRpcUrl}
                                        onChange={(event) => setDeployRpcUrl(event.target.value)}
                                        placeholder="https://... or http://127.0.0.1:8545"
                                        spellCheck={false}
                                        className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                    />
                                </label>
                                <div className="grid grid-cols-2 gap-2">
                                    <label className="block text-[10px] text-slate-400">
                                        Chain ID (optional)
                                        <input
                                            data-testid="evm-deploy-chain-id"
                                            value={deployChainId}
                                            onChange={(event) => setDeployChainId(event.target.value)}
                                            placeholder="e.g. 31337"
                                            spellCheck={false}
                                            className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                        />
                                    </label>
                                    <label className="block text-[10px] text-slate-400">
                                        Receipt timeout (seconds)
                                        <input
                                            data-testid="evm-deploy-timeout-seconds"
                                            value={deployTimeoutSeconds}
                                            onChange={(event) => setDeployTimeoutSeconds(event.target.value)}
                                            placeholder="120"
                                            spellCheck={false}
                                            className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                        />
                                    </label>
                                </div>
                                <label className="block text-[10px] text-slate-400">
                                    Private key environment variable (optional)
                                    <input
                                        data-testid="evm-deploy-key-env"
                                        value={deployKeyEnv}
                                        onChange={(event) => setDeployKeyEnv(event.target.value)}
                                        placeholder="CANVAS_EVM_DEPLOY_PRIVATE_KEY"
                                        spellCheck={false}
                                        className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                    />
                                </label>
                                <label className="block text-[10px] text-slate-400">
                                    Private key file path (optional)
                                    <input
                                        data-testid="evm-deploy-key-file"
                                        value={deployKeyFile}
                                        onChange={(event) => setDeployKeyFile(event.target.value)}
                                        placeholder="Path to 0x-prefixed 32-byte hex key file"
                                        spellCheck={false}
                                        className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                    />
                                </label>
                                <label className="block text-[10px] text-slate-400">
                                    Trusted signers file (optional)
                                    <input
                                        data-testid="evm-deploy-trusted-signers"
                                        value={deployTrustedSigners}
                                        onChange={(event) => setDeployTrustedSigners(event.target.value)}
                                        placeholder="Require a trusted hybrid build signature before broadcasting"
                                        spellCheck={false}
                                        className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                    />
                                </label>
                                <details className="bg-slate-950/60 border border-slate-800 rounded px-2 py-1.5">
                                    <summary className="cursor-pointer text-[10px] text-slate-400">Advanced deployment options</summary>
                                    <div className="mt-2 space-y-2">
                                        <div className="grid grid-cols-2 gap-2">
                                            <label className="block text-[10px] text-slate-400">
                                                Nonce (optional)
                                                <input
                                                    data-testid="evm-deploy-nonce"
                                                    value={deployNonce}
                                                    onChange={(event) => setDeployNonce(event.target.value)}
                                                    placeholder="pending"
                                                    spellCheck={false}
                                                    className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                                />
                                            </label>
                                            <label className="block text-[10px] text-slate-400">
                                                Gas limit (optional)
                                                <input
                                                    data-testid="evm-deploy-gas-limit"
                                                    value={deployGasLimit}
                                                    onChange={(event) => setDeployGasLimit(event.target.value)}
                                                    placeholder="estimated"
                                                    spellCheck={false}
                                                    className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                                />
                                            </label>
                                        </div>
                                        <div className="grid grid-cols-2 gap-2">
                                            <label className="block text-[10px] text-slate-400">
                                                Max fee per gas (wei)
                                                <input
                                                    data-testid="evm-deploy-max-fee"
                                                    value={deployMaxFee}
                                                    onChange={(event) => setDeployMaxFee(event.target.value)}
                                                    placeholder="from RPC fee data"
                                                    spellCheck={false}
                                                    className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                                />
                                            </label>
                                            <label className="block text-[10px] text-slate-400">
                                                Priority fee per gas (wei)
                                                <input
                                                    data-testid="evm-deploy-priority-fee"
                                                    value={deployPriorityFee}
                                                    onChange={(event) => setDeployPriorityFee(event.target.value)}
                                                    placeholder="from RPC fee data"
                                                    spellCheck={false}
                                                    className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                                />
                                            </label>
                                        </div>
                                        <label className="block text-[10px] text-slate-400">
                                            Receipt output path (optional)
                                            <input
                                                data-testid="evm-deploy-receipt-out"
                                                value={deployReceiptOut}
                                                onChange={(event) => setDeployReceiptOut(event.target.value)}
                                                placeholder="canvas.evm-deployment-receipt.json in the build folder"
                                                spellCheck={false}
                                                className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                            />
                                        </label>
                                        <div className="grid grid-cols-2 gap-2">
                                            <label className="block text-[10px] text-slate-400">
                                                Confirmations required
                                                <input
                                                    data-testid="evm-deploy-confirmations"
                                                    value={deployConfirmations}
                                                    onChange={(event) => setDeployConfirmations(event.target.value)}
                                                    placeholder="1 (receipt only)"
                                                    spellCheck={false}
                                                    className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                                />
                                            </label>
                                            <label className="block text-[10px] text-slate-400">
                                                Finality timeout (seconds)
                                                <input
                                                    data-testid="evm-deploy-finality-timeout"
                                                    value={deployFinalityTimeoutSeconds}
                                                    onChange={(event) => setDeployFinalityTimeoutSeconds(event.target.value)}
                                                    placeholder="120"
                                                    spellCheck={false}
                                                    className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                                />
                                            </label>
                                        </div>
                                        <label className="flex items-start gap-2 text-[10px] text-slate-400">
                                            <input
                                                type="checkbox"
                                                data-testid="evm-deploy-finalized"
                                                checked={deployFinalized}
                                                onChange={(event) => setDeployFinalized(event.target.checked)}
                                                className="mt-0.5 accent-amber-500"
                                            />
                                            <span>
                                                Wait for finalized block (<code>eth_getBlockByNumber("finalized")</code>)
                                            </span>
                                        </label>
                                        <p className="text-[10px] text-slate-500 leading-relaxed">
                                            Confirmations above 1 or finalized waits poll the RPC and re-check that the
                                            receipt block is still canonical at its height. Failure or timeout writes no
                                            receipt; there is no automatic retry or replacement transaction.
                                        </p>
                                    </div>
                                </details>
                                <button
                                    type="button"
                                    data-testid="evm-deploy-button"
                                    onClick={handleDeploy}
                                    disabled={deploying || building || verifyingBuild || planning}
                                    className="w-full bg-amber-950/50 hover:bg-amber-900/50 disabled:opacity-50 border border-amber-800 text-amber-100 text-xs py-2 rounded flex items-center justify-center gap-1.5"
                                >
                                    {deploying ? <Loader className="w-3.5 h-3.5 animate-spin" /> : <ShieldCheck className="w-3.5 h-3.5" />}
                                    {deploying ? 'Deploying & waiting for receipt...' : 'Deploy over JSON-RPC (broadcasts transaction)'}
                                </button>
                                {deployError && (
                                    <div role="alert" className="flex items-start gap-2 text-[10px] text-red-300 bg-red-950/40 border border-red-900 rounded p-2">
                                        <AlertTriangle className="w-3.5 h-3.5 flex-shrink-0 mt-0.5" />
                                        <span className="break-words">{deployError}</span>
                                    </div>
                                )}
                                {deployResult && (
                                    <div data-testid="evm-deploy-result" className="bg-emerald-950/30 border border-emerald-900 rounded p-2 text-[10px] text-emerald-200 space-y-1">
                                        <div className="font-medium">Receipt written | {deployResult.receipt.contract_name}</div>
                                        <div className="text-emerald-300/80 break-all">
                                            contract: {deployResult.receipt.contract_address}
                                        </div>
                                        <div className="text-emerald-300/80 break-all">
                                            transaction: {deployResult.receipt.transaction_hash}
                                        </div>
                                        <div className="text-emerald-300/80 break-all">
                                            deployer: {deployResult.receipt.deployer} | nonce: {deployResult.receipt.nonce}
                                        </div>
                                        <div className="text-emerald-300/80">
                                            chain {deployResult.receipt.chain_id} | block {deployResult.receipt.block_number} | gas {deployResult.receipt.gas_used}/{deployResult.receipt.gas_limit}
                                        </div>
                                        <div className="text-emerald-300/80">
                                            confirmations: {deployResult.receipt.confirmations} (required {deployResult.receipt.required_confirmations}) | finalized: {String(deployResult.receipt.finalized)}
                                        </div>
                                        {deployResult.receipt.finalized_block_number !== undefined && deployResult.receipt.finalized_block_number !== null && (
                                            <div className="text-emerald-300/80 break-all">
                                                finalized block: {deployResult.receipt.finalized_block_number} ({deployResult.receipt.finalized_block_hash})
                                            </div>
                                        )}
                                        <div className="text-emerald-300/80">
                                            runtime matches build: {String(deployResult.receipt.runtime_matches_build)} ({deployResult.receipt.deployed_runtime_bytes} B) | confirmed: {String(deployResult.receipt.confirmed)}
                                        </div>
                                        <div className="text-emerald-300/70 break-all">
                                            receipt: {deployResult.receipt_path}
                                        </div>
                                    </div>
                                )}
                            </div>

                            <div className="border-t border-slate-800 pt-2 space-y-2">
                                <div className="text-[10px] uppercase tracking-wider text-slate-500">Verify deployment receipt</div>
                                <p className="text-[10px] text-slate-400 leading-relaxed">
                                    Re-verifies the build (pinned solc + 10 checks), validates receipt invariants and
                                    derives the contract address from deployer+nonce. With an RPC URL it also re-queries the
                                    transaction receipt, code at the receipt block, canonical block hash and recorded or
                                    requested confirmations/finality. A present signature sidecar is always validated;
                                    a Trusted signers policy requires a valid hybrid signature from a listed signer.
                                    Leave the RPC URL blank for offline checks only.
                                </p>
                                <label className="block text-[10px] text-slate-400">
                                    Receipt file
                                    <input
                                        data-testid="evm-verify-receipt-path"
                                        value={verifyReceiptPath}
                                        onChange={(event) => setVerifyReceiptPath(event.target.value)}
                                        placeholder="Path to canvas.evm-deployment-receipt.json"
                                        spellCheck={false}
                                        className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                    />
                                </label>
                                <div className="grid grid-cols-2 gap-2">
                                    <label className="block text-[10px] text-slate-400">
                                        RPC URL (optional; blank = offline)
                                        <input
                                            data-testid="evm-verify-receipt-rpc-url"
                                            value={verifyReceiptRpcUrl}
                                            onChange={(event) => setVerifyReceiptRpcUrl(event.target.value)}
                                            placeholder="https://... (blank = offline)"
                                            spellCheck={false}
                                            className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                        />
                                    </label>
                                    <label className="block text-[10px] text-slate-400">
                                        Chain ID (optional)
                                        <input
                                            data-testid="evm-verify-receipt-chain-id"
                                            value={verifyReceiptChainId}
                                            onChange={(event) => setVerifyReceiptChainId(event.target.value)}
                                            placeholder="from receipt"
                                            spellCheck={false}
                                            className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                        />
                                    </label>
                                </div>
                                <details className="bg-slate-950/60 border border-slate-800 rounded px-2 py-1.5">
                                    <summary className="cursor-pointer text-[10px] text-slate-400">Advanced verification options</summary>
                                    <div className="mt-2 space-y-2">
                                        <label className="block text-[10px] text-slate-400">
                                            Build manifest path (optional; default: sibling canvas.evm-build.json)
                                            <input
                                                data-testid="evm-verify-receipt-manifest"
                                                value={verifyReceiptManifest}
                                                onChange={(event) => setVerifyReceiptManifest(event.target.value)}
                                                placeholder="Path to canvas.evm-build.json next to the receipt"
                                                spellCheck={false}
                                                className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                            />
                                        </label>
                                        <div className="grid grid-cols-2 gap-2">
                                            <label className="block text-[10px] text-slate-400">
                                                Required confirmations
                                                <input
                                                    data-testid="evm-verify-receipt-confirmations"
                                                    value={verifyReceiptConfirmations}
                                                    onChange={(event) => setVerifyReceiptConfirmations(event.target.value)}
                                                    placeholder="receipt recorded counts"
                                                    spellCheck={false}
                                                    className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                                />
                                            </label>
                                            <label className="block text-[10px] text-slate-400">
                                                Finality timeout (seconds)
                                                <input
                                                    data-testid="evm-verify-receipt-timeout-seconds"
                                                    value={verifyReceiptTimeoutSeconds}
                                                    onChange={(event) => setVerifyReceiptTimeoutSeconds(event.target.value)}
                                                    placeholder="120"
                                                    spellCheck={false}
                                                    className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                                />
                                            </label>
                                        </div>
                                        <label className="flex items-start gap-2 text-[10px] text-slate-400">
                                            <input
                                                type="checkbox"
                                                data-testid="evm-verify-receipt-finalized"
                                                checked={verifyReceiptFinalized}
                                                onChange={(event) => setVerifyReceiptFinalized(event.target.checked)}
                                                className="mt-0.5 accent-emerald-500"
                                            />
                                            <span>Require a finalized block at/above the receipt when RPC verification is enabled</span>
                                        </label>
                                        <label className="block text-[10px] text-slate-400">
                                            Trusted signers policy (optional; requires a valid hybrid receipt signature)
                                            <input
                                                data-testid="evm-verify-receipt-trusted-signers"
                                                value={verifyReceiptTrustedSigners}
                                                onChange={(event) => setVerifyReceiptTrustedSigners(event.target.value)}
                                                placeholder="Path to signer.json / trusted-signers.json"
                                                spellCheck={false}
                                                className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                            />
                                        </label>
                                    </div>
                                </details>
                                <button
                                    type="button"
                                    data-testid="evm-verify-receipt-button"
                                    onClick={handleVerifyReceipt}
                                    disabled={verifyingReceipt}
                                    className="w-full bg-emerald-950/40 hover:bg-emerald-900/40 disabled:opacity-50 border border-emerald-800 text-emerald-100 text-xs py-2 rounded flex items-center justify-center gap-1.5"
                                >
                                    {verifyingReceipt ? <Loader className="w-3.5 h-3.5 animate-spin" /> : <ShieldCheck className="w-3.5 h-3.5" />}
                                    {verifyingReceipt ? 'Verifying receipt...' : 'Verify deployment receipt'}
                                </button>
                                {receiptVerifyError && (
                                    <div role="alert" className="flex items-start gap-2 text-[10px] text-red-300 bg-red-950/40 border border-red-900 rounded p-2">
                                        <AlertTriangle className="w-3.5 h-3.5 flex-shrink-0 mt-0.5" />
                                        <span className="break-words">{receiptVerifyError}</span>
                                    </div>
                                )}
                                {receiptVerifyResult && (
                                    <div data-testid="evm-verify-receipt-result" className="bg-emerald-950/30 border border-emerald-900 rounded p-2 text-[10px] text-emerald-200 space-y-1">
                                        <div className="font-medium">Receipt verified | {receiptVerifyResult.receipt.contract_name}</div>
                                        <div className="text-emerald-300/80">
                                            mode: {receiptVerifyResult.mode} | checks passed: {receiptVerifyResult.checks.length}
                                        </div>
                                        {receiptVerifyResult.signature && (
                                            <div data-testid="evm-verify-receipt-signature" className="text-emerald-300/80 break-all">
                                                signature: {receiptVerifyResult.signature.status} | valid {receiptVerifyResult.signature.signature_count} ({receiptVerifyResult.signature.hybrid_count} hybrid)
                                                {receiptVerifyResult.signature.trusted_signers.length > 0
                                                    ? ` | trusted signers: ${receiptVerifyResult.signature.trusted_signers.join(', ')}`
                                                    : ''}
                                            </div>
                                        )}
                                        <div className="text-emerald-300/80 break-all">
                                            contract: {receiptVerifyResult.receipt.contract_address}
                                        </div>
                                        <div className="text-emerald-300/80 break-all">
                                            transaction: {receiptVerifyResult.receipt.transaction_hash}
                                        </div>
                                        <div className="text-emerald-300/70 break-all">
                                            build manifest: {receiptVerifyResult.manifest_path}
                                        </div>
                                        {receiptVerifyResult.rpc && (
                                            <>
                                                <div className="text-emerald-300/80 break-all">
                                                    RPC chain {receiptVerifyResult.rpc.chain_id} | status {receiptVerifyResult.rpc.transaction_status} | block {receiptVerifyResult.rpc.block_number} ({receiptVerifyResult.rpc.block_hash})
                                                </div>
                                                <div className="text-emerald-300/80">
                                                    confirmations: {receiptVerifyResult.rpc.confirmations} (required {receiptVerifyResult.rpc.required_confirmations}) | finality verified: {String(receiptVerifyResult.rpc.finality_verified)}
                                                </div>
                                                {receiptVerifyResult.rpc.finalized_block_number !== undefined && receiptVerifyResult.rpc.finalized_block_number !== null && (
                                                    <div className="text-emerald-300/80 break-all">
                                                        RPC finalized block: {receiptVerifyResult.rpc.finalized_block_number} ({receiptVerifyResult.rpc.finalized_block_hash})
                                                    </div>
                                                )}
                                                <div className="text-emerald-300/80 break-all">
                                                    RPC code at {receiptVerifyResult.rpc.code_block_tag}: {receiptVerifyResult.rpc.code_bytes} B | {receiptVerifyResult.rpc.code_sha256}
                                                </div>
                                            </>
                                        )}
                                        {!receiptVerifyResult.rpc && (
                                            <div className="text-emerald-300/70">Offline checks only (no RPC URL supplied).</div>
                                        )}
                                    </div>
                                )}
                            </div>

                            <div className="border-t border-slate-800 pt-2 space-y-2">
                                <div className="text-[10px] uppercase tracking-wider text-slate-500">Sign deployment receipt (optional)</div>
                                <p className="text-[10px] text-slate-400 leading-relaxed">
                                    Writes a detached hybrid Ed25519 + ML-DSA-65 signature sidecar
                                    (canvas.evm-deployment-receipt.sig.json) next to the receipt. Signing needs
                                    no RPC and never modifies the receipt. Add the signer's public policy to
                                    Trusted signers above, then verify to require the signature.
                                </p>
                                <div className="grid grid-cols-2 gap-2">
                                    <label className="block text-[10px] text-slate-400">
                                        Ed25519 key env var
                                        <input
                                            data-testid="evm-sign-receipt-key-env"
                                            value={signReceiptKeyEnv}
                                            onChange={(event) => setSignReceiptKeyEnv(event.target.value)}
                                            placeholder="Environment variable name"
                                            spellCheck={false}
                                            className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                        />
                                    </label>
                                    <label className="block text-[10px] text-slate-400">
                                        Ed25519 key file
                                        <input
                                            data-testid="evm-sign-receipt-key-file"
                                            value={signReceiptKeyFile}
                                            onChange={(event) => setSignReceiptKeyFile(event.target.value)}
                                            placeholder="Path to ed25519.key"
                                            spellCheck={false}
                                            className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                        />
                                    </label>
                                </div>
                                <div className="grid grid-cols-2 gap-2">
                                    <label className="block text-[10px] text-slate-400">
                                        ML-DSA-65 key env var
                                        <input
                                            data-testid="evm-sign-receipt-pq-key-env"
                                            value={signReceiptPqKeyEnv}
                                            onChange={(event) => setSignReceiptPqKeyEnv(event.target.value)}
                                            placeholder="Environment variable name"
                                            spellCheck={false}
                                            className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                        />
                                    </label>
                                    <label className="block text-[10px] text-slate-400">
                                        ML-DSA-65 key file
                                        <input
                                            data-testid="evm-sign-receipt-pq-key-file"
                                            value={signReceiptPqKeyFile}
                                            onChange={(event) => setSignReceiptPqKeyFile(event.target.value)}
                                            placeholder="Path to ml-dsa-65.key"
                                            spellCheck={false}
                                            className="mt-1 w-full bg-slate-950 border border-slate-800 rounded px-2 py-1 text-[10px] font-mono text-slate-200"
                                        />
                                    </label>
                                </div>
                                <label className="flex items-start gap-2 text-[10px] text-slate-400">
                                    <input
                                        type="checkbox"
                                        data-testid="evm-sign-receipt-classical-only"
                                        checked={signReceiptClassicalOnly}
                                        onChange={(event) => setSignReceiptClassicalOnly(event.target.checked)}
                                        className="mt-0.5 accent-emerald-500"
                                    />
                                    <span>Sign with Ed25519 only (never satisfies a trusted signers policy)</span>
                                </label>
                                <button
                                    type="button"
                                    data-testid="evm-sign-receipt-button"
                                    onClick={handleSignReceipt}
                                    disabled={signingReceipt}
                                    className="w-full bg-slate-900 hover:bg-slate-800 disabled:opacity-50 border border-slate-700 text-slate-100 text-xs py-2 rounded flex items-center justify-center gap-1.5"
                                >
                                    {signingReceipt ? <Loader className="w-3.5 h-3.5 animate-spin" /> : <ShieldCheck className="w-3.5 h-3.5" />}
                                    {signingReceipt ? 'Signing receipt...' : 'Sign deployment receipt'}
                                </button>
                                {receiptSignError && (
                                    <div role="alert" className="flex items-start gap-2 text-[10px] text-red-300 bg-red-950/40 border border-red-900 rounded p-2">
                                        <AlertTriangle className="w-3.5 h-3.5 flex-shrink-0 mt-0.5" />
                                        <span className="break-words">{receiptSignError}</span>
                                    </div>
                                )}
                                {receiptSignResult && (
                                    <div data-testid="evm-sign-receipt-result" className="bg-slate-900/60 border border-slate-700 rounded p-2 text-[10px] text-slate-200 space-y-1">
                                        <div className="font-medium">Receipt signed | {receiptSignResult.entry.algorithm}</div>
                                        <div className="text-slate-300/80 break-all">
                                            Ed25519 public key: {receiptSignResult.entry.public_key}
                                        </div>
                                        {receiptSignResult.entry.pq_public_key && (
                                            <div className="text-slate-300/80 break-all">
                                                ML-DSA-65 public key: {receiptSignResult.entry.pq_public_key.slice(0, 32)}...
                                            </div>
                                        )}
                                        <div className="text-slate-300/80 break-all">
                                            sidecar: {receiptSignResult.signature_path}
                                        </div>
                                        <div className="text-slate-400">
                                            Add this signer's public policy under Trusted signers and verify to require it.
                                        </div>
                                    </div>
                                )}
                            </div>
                        </div>
                    </div>
                )}
            </div>
        </div>
    )
}
