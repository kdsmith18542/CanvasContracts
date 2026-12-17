//! Node system for Canvas Contracts

pub mod custom;
mod definitions;
mod implementations;

use std::collections::HashMap;

use crate::{
    error::{CanvasError, CanvasResult},
    types::{ExecutionContext, PortId},
};

pub use custom::{CustomNodeBuilder, CustomNodeDefinition, CustomNodeRegistry};
pub use definitions::{builtin_node_definitions, NodeDefinition};
pub use implementations::{dormancy_proof_manifest, Node, NodeFactory};

/// Node context for execution
pub struct NodeContext {
    pub execution_context: ExecutionContext,
    pub inputs: std::collections::HashMap<PortId, serde_json::Value>,
    pub outputs: std::collections::HashMap<PortId, serde_json::Value>,
    /// Optional ChronoNode client supplied by the executor for graph nodes
    /// that query historical blocks, checkpoints or proofs.
    pub chrononode_client: Option<std::sync::Arc<dyn crate::adapter::ChronoNodeClient>>,
}

impl NodeContext {
    pub fn new(execution_context: ExecutionContext) -> Self {
        Self {
            execution_context,
            inputs: std::collections::HashMap::new(),
            outputs: std::collections::HashMap::new(),
            chrononode_client: None,
        }
    }

    pub fn get_input(&self, port_id: &PortId) -> Option<&serde_json::Value> {
        self.inputs.get(port_id)
    }

    /// Returns the configured ChronoNode client, if any.
    pub fn chrononode_client(&self) -> Option<&dyn crate::adapter::ChronoNodeClient> {
        self.chrononode_client.as_deref()
    }

    pub fn set_output(&mut self, port_id: PortId, value: serde_json::Value) {
        self.outputs.insert(port_id, value);
    }

    pub fn use_gas(&mut self, amount: u64) -> CanvasResult<()> {
        self.execution_context
            .use_gas(amount)
            .map_err(CanvasError::Validation)
    }

    pub fn emit_event(
        &mut self,
        name: String,
        data: std::collections::HashMap<String, serde_json::Value>,
    ) {
        let event = crate::types::Event {
            name,
            data,
            indexed_data: Vec::new(),
        };
        self.execution_context.emit_event(event);
    }
}

/// Node registry for managing available node types
pub struct NodeRegistry {
    definitions: std::collections::HashMap<String, NodeDefinition>,
}

impl NodeRegistry {
    pub fn new() -> Self {
        Self {
            definitions: std::collections::HashMap::new(),
        }
    }

    pub fn register_node(&mut self, definition: NodeDefinition) {
        self.definitions.insert(definition.id.clone(), definition);
    }

    pub fn get_node_definition(&self, node_type: &str) -> Option<&NodeDefinition> {
        self.definitions.get(node_type)
    }

    pub fn list_node_types(&self) -> Vec<String> {
        self.definitions.keys().cloned().collect()
    }

    pub fn create_node(
        &self,
        node_type: &str,
        properties: &HashMap<String, serde_json::Value>,
    ) -> CanvasResult<Box<dyn Node>> {
        let _definition = self
            .get_node_definition(node_type)
            .ok_or_else(|| CanvasError::Node(format!("Unknown node type: {}", node_type)))?;

        // Delegate to NodeFactory with provided properties.
        implementations::NodeFactory::create_node(node_type, properties)
    }
}

impl Default for NodeRegistry {
    fn default() -> Self {
        Self::new()
    }
}
