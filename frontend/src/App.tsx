import { useState, useEffect, useCallback } from 'react'
import { CanvasEditor } from './components/CanvasEditor'
import { NodePalette } from './components/NodePalette'
import { Toolbar } from './components/Toolbar'
import { AiAssistant } from './components/AiAssistant'
import { Debugger } from './components/Debugger'
import { CustomNodeCreator } from './components/CustomNodeCreator'
import { Marketplace } from './components/Marketplace'
import { PropertyPanel } from './components/PropertyPanel'
import { ContractMonitor, DeployedContract } from './components/ContractMonitor'
import { ContractHistory } from './components/ContractHistory'
import { ProofExplorer } from './components/ProofExplorer'
import { AuditExport } from './components/AuditExport'
import { EvmPanel } from './components/EvmPanel'
import { useCanvasStore } from './store/useCanvasStore'
import { ProjectService } from './services/projectService'
import { DeployResult, TauriService } from './services/tauriService'
import { VisualNode } from './types'
import { Routes, Route, useLocation, Link } from 'react-router-dom'
import { ProjectsPage, GraphDetailPage, ArtifactDetailPage, ManifestDetailPage, DeploymentDetailPage, ProjectDetailPage, WitInterfaceDetailPage, SecurityReportDetailPage, TemplatesPage, NodePacksPage } from './components/RegistryPages'

function RegistryLayout() {
    return (
        <div className="h-screen flex flex-col bg-gray-900 text-white overflow-y-auto">
            <nav className="border-b border-gray-800 bg-gray-950 px-6 py-4 flex justify-between items-center shrink-0">
                <Link to="/canvas/projects" className="flex items-center gap-2">
                    <div className="w-8 h-8 rounded bg-gradient-to-r from-blue-500 to-indigo-500 flex items-center justify-center font-bold text-white">C</div>
                    <span className="font-bold text-lg">Canvas<span className="text-blue-400">Registry</span></span>
                </Link>
                <div className="flex gap-4 text-sm text-gray-400">
                    <Link to="/canvas/projects" className="hover:text-white">Projects</Link>
                    <Link to="/canvas/templates" className="hover:text-white">Templates</Link>
                    <Link to="/canvas/node-packs" className="hover:text-white">Node Packs</Link>
                    <a href="https://baals.network#explorer" target="_blank" rel="noopener noreferrer" className="hover:text-white">BaaLS Explorer</a>
                </div>
            </nav>
            <div className="flex-1 p-8 max-w-6xl w-full mx-auto">
                <Routes>
                    <Route path="/canvas" element={<ProjectsPage />} />
                    <Route path="/canvas/projects" element={<ProjectsPage />} />
                    <Route path="/canvas/projects/:projectId" element={<ProjectDetailPage />} />
                    <Route path="/canvas/graphs/:graphHash" element={<GraphDetailPage />} />
                    <Route path="/canvas/artifacts/:wasmHash" element={<ArtifactDetailPage />} />
                    <Route path="/canvas/manifests/:manifestHash" element={<ManifestDetailPage />} />
                    <Route path="/canvas/interfaces/:witPackage" element={<WitInterfaceDetailPage />} />
                    <Route path="/canvas/deployments/:txHash" element={<DeploymentDetailPage />} />
                    <Route path="/canvas/security-reports/:reportId" element={<SecurityReportDetailPage />} />
                    <Route path="/canvas/templates" element={<TemplatesPage />} />
                    <Route path="/canvas/node-packs" element={<NodePacksPage />} />
                </Routes>
            </div>
        </div>
    )
}

function EditorApp() {
    const [activeSidebar, setActiveSidebar] = useState<'none' | 'ai' | 'debugger' | 'monitor' | 'history' | 'proofs' | 'audit' | 'evm'>('ai')
    const [showCustomNodeCreator, setShowCustomNodeCreator] = useState(false)
    const [showMarketplace, setShowMarketplace] = useState(false)
    const [deployedContracts, setDeployedContracts] = useState<DeployedContract[]>([])
    const [selectedNode, setSelectedNode] = useState<{ id: string; type: string; data: { label: string; properties?: Record<string, any> } } | null>(null)
    const { graph, updateGraph, undo, redo } = useCanvasStore()

    const handleNodeSelect = useCallback((node: any) => {
        if (!node) {
            setSelectedNode(null)
            return
        }
        setSelectedNode({
            id: node.id,
            type: node.type,
            data: node.data,
        })
    }, [])

    const handlePropertyChange = useCallback((nodeId: string, propertyName: string, value: any) => {
        const updatedNodes = graph.nodes.map((n: VisualNode) => {
            if (n.id === nodeId) {
                return {
                    ...n,
                    data: {
                        ...n.data,
                        properties: {
                            ...(n.data.properties || {}),
                            [propertyName]: value,
                        },
                    },
                }
            }
            return n
        })
        updateGraph({ ...graph, nodes: updatedNodes })
    }, [graph, updateGraph])

    const handleDeploy = useCallback((result: DeployResult) => {
        const contract: DeployedContract = {
            address: result.contract_address,
            name: `Contract ${deployedContracts.length + 1}`,
            status: 'confirmed',
            txHash: result.transaction_hash,
            gasUsed: result.gas_used,
            timestamp: Date.now(),
            isMock: result.is_mock ?? false,
        }
        setDeployedContracts(prev => [...prev, contract])
    }, [deployedContracts.length])

    const handleContractRefresh = useCallback(async (address: string) => {
        try {
            const snapshot = await TauriService.monitorContractState(address)
            setDeployedContracts(prev => prev.map(contract => {
                if (contract.address !== address) return contract
                if (!snapshot.success) {
                    return {
                        ...contract,
                        status: 'failed',
                        isMock: snapshot.is_mock,
                        lastChecked: Date.now(),
                        error: snapshot.error || 'Contract state query failed',
                    }
                }
                return {
                    ...contract,
                    status: 'confirmed',
                    isMock: snapshot.is_mock,
                    balance: snapshot.balance,
                    codeHash: snapshot.code_hash,
                    storageKeys: Object.keys(snapshot.storage).length,
                    lastChecked: Date.now(),
                    error: undefined,
                }
            }))
        } catch (e) {
            const message = e instanceof Error ? e.message : 'Contract state query failed'
            setDeployedContracts(prev => prev.map(contract => (
                contract.address === address
                    ? { ...contract, status: 'failed', lastChecked: Date.now(), error: message }
                    : contract
            )))
        }
    }, [])

    const handleSave = useCallback(async () => {
        await ProjectService.saveProject(graph)
    }, [graph])

    const handleLoad = useCallback(async () => {
        const loaded = await ProjectService.loadProject()
        if (loaded) {
            updateGraph(loaded)
        }
    }, [updateGraph])

    useEffect(() => {
        const handleKeyDown = (e: KeyboardEvent) => {
            if ((e.ctrlKey || e.metaKey) && e.key === 'z' && !e.shiftKey) {
                e.preventDefault()
                undo()
            }
            if ((e.ctrlKey || e.metaKey) && (e.key === 'y' || (e.key === 'z' && e.shiftKey))) {
                e.preventDefault()
                redo()
            }
        }
        document.addEventListener('keydown', handleKeyDown)
        return () => document.removeEventListener('keydown', handleKeyDown)
    }, [undo, redo])

    const latestContractAddress = deployedContracts.length > 0
        ? deployedContracts[deployedContracts.length - 1].address
        : null

    return (
        <div className="h-screen flex flex-col bg-gray-50">
            <Toolbar
                activeSidebar={activeSidebar}
                onSidebarToggle={(sidebar) => {
                    setActiveSidebar(sidebar)
                    if (sidebar !== 'none') {
                        setShowMarketplace(false)
                    }
                }}
                showMarketplace={showMarketplace}
                onMarketplaceToggle={() => {
                    const next = !showMarketplace
                    setShowMarketplace(next)
                    if (next) {
                        setActiveSidebar('none')
                    }
                }}
                onCustomNodeToggle={() => setShowCustomNodeCreator(!showCustomNodeCreator)}
                onSave={handleSave}
                onLoad={handleLoad}
                onDeploy={handleDeploy}
            />
            <div className="flex-1 flex overflow-hidden">
                {showMarketplace ? (
                    <Marketplace />
                ) : (
                    <>
                        <NodePalette />
                        <CanvasEditor onNodeSelect={handleNodeSelect} />
                        
                        {selectedNode && (
                            <PropertyPanel
                                node={selectedNode}
                                onClose={() => setSelectedNode(null)}
                                onPropertyChange={handlePropertyChange}
                            />
                        )}

                        {activeSidebar === 'ai' && <AiAssistant />}
                        {activeSidebar === 'debugger' && <Debugger />}
                        {activeSidebar === 'monitor' && (
                            <ContractMonitor
                                graph={graph}
                                contracts={deployedContracts}
                                onRefresh={handleContractRefresh}
                                onClose={() => setActiveSidebar('none')}
                            />
                        )}
                        {activeSidebar === 'history' && (
                            <ContractHistory contractAddress={latestContractAddress} />
                        )}
                        {activeSidebar === 'proofs' && <ProofExplorer />}
                        {activeSidebar === 'audit' && <AuditExport graph={graph} />}
                        {activeSidebar === 'evm' && (
                            <EvmPanel graph={graph} onClose={() => setActiveSidebar('none')} />
                        )}
                    </>
                )}
            </div>
            {showCustomNodeCreator && <CustomNodeCreator />}
        </div>
    )
}

function App() {
    const location = useLocation()
    const isRegistry = location.pathname.startsWith('/canvas')

    // Keep the editor and registry in separate components: the registry branch
    // uses fewer hooks, and an early return inside a single component would
    // violate React's hook ordering when navigating between them.
    return isRegistry ? <RegistryLayout /> : <EditorApp />
}

export default App
