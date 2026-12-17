//! Node implementations

use crate::{
    error::{CanvasError, CanvasResult},
    types::NodeResult,
};

/// Node trait that all nodes must implement
pub trait Node: Send + Sync {
    /// Execute the node with given context
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult>;

    /// Get the node type identifier
    fn node_type(&self) -> &str;

    /// Get the node name
    fn name(&self) -> &str;
}

type NodeExecutor =
    Box<dyn Fn(&mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> + Send + Sync>;

#[allow(dead_code)]
/// Basic node implementation
pub struct BasicNode {
    node_type: String,
    name: String,
    executor: NodeExecutor,
}

#[allow(dead_code)]
impl BasicNode {
    pub fn new(
        node_type: impl Into<String>,
        name: impl Into<String>,
        executor: impl Fn(&mut crate::nodes::NodeContext) -> CanvasResult<NodeResult>
            + Send
            + Sync
            + 'static,
    ) -> Self {
        Self {
            node_type: node_type.into(),
            name: name.into(),
            executor: Box::new(executor),
        }
    }
}

impl Node for BasicNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        (self.executor)(context)
    }

    fn node_type(&self) -> &str {
        &self.node_type
    }

    fn name(&self) -> &str {
        &self.name
    }
}

/// If node implementation
pub struct IfNode {
    condition: String,
}

impl IfNode {
    pub fn new(condition: impl Into<String>) -> Self {
        Self {
            condition: condition.into(),
        }
    }
}

impl Node for IfNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        // Get the condition input
        let condition_bool = if let Some(val) = context.get_input(&"condition".to_string()) {
            val.as_bool()
                .ok_or_else(|| CanvasError::Node("Condition must be a boolean".to_string()))?
        } else {
            // Fallback to property
            self.condition.to_lowercase() == "true"
        };

        // Use gas for condition evaluation
        context.use_gas(10)?;

        let mut outputs = std::collections::HashMap::new();

        if condition_bool {
            outputs.insert("true_flow".to_string(), serde_json::Value::Bool(true));
        } else {
            outputs.insert("false_flow".to_string(), serde_json::Value::Bool(true));
        }

        Ok(NodeResult::success(outputs, 10))
    }

    fn node_type(&self) -> &str {
        "If"
    }

    fn name(&self) -> &str {
        "If Condition"
    }
}

/// Add node implementation
pub struct AddNode;

impl Node for AddNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        // Get input values
        let a = context
            .get_input(&"a".to_string())
            .ok_or_else(|| CanvasError::Node("Missing input 'a'".to_string()))?;
        let b = context
            .get_input(&"b".to_string())
            .ok_or_else(|| CanvasError::Node("Missing input 'b'".to_string()))?;

        // Parse as integers
        let a_int = a
            .as_i64()
            .ok_or_else(|| CanvasError::Node("Input 'a' must be an integer".to_string()))?;
        let b_int = b
            .as_i64()
            .ok_or_else(|| CanvasError::Node("Input 'b' must be an integer".to_string()))?;

        // Perform addition
        let result = a_int + b_int;

        // Use gas for arithmetic operation
        context.use_gas(3)?;

        let mut outputs = std::collections::HashMap::new();
        outputs.insert(
            "result".to_string(),
            serde_json::Value::Number(result.into()),
        );

        Ok(NodeResult::success(outputs, 3))
    }

    fn node_type(&self) -> &str {
        "Add"
    }

    fn name(&self) -> &str {
        "Add"
    }
}

/// Read Storage node implementation
pub struct ReadStorageNode {
    key: String,
}

impl ReadStorageNode {
    pub fn new(key: impl Into<String>) -> Self {
        Self { key: key.into() }
    }
}

impl Node for ReadStorageNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        // Get the key input, fallback to self.key
        let key = if let Some(val) = context.get_input(&"key".to_string()) {
            val.as_str()
                .ok_or_else(|| CanvasError::Node("Key must be a string".to_string()))?
                .to_string()
        } else {
            self.key.clone()
        };

        // Read from contract storage
        let value = context
            .execution_context
            .storage
            .get(&key)
            .cloned()
            .unwrap_or(serde_json::Value::Null);

        // Use gas for storage read
        context.use_gas(100)?;

        let mut outputs = std::collections::HashMap::new();
        outputs.insert("value".to_string(), value);

        Ok(NodeResult::success(outputs, 100))
    }

    fn node_type(&self) -> &str {
        "ReadStorage"
    }

    fn name(&self) -> &str {
        "Read Storage"
    }
}

/// Write Storage node implementation
pub struct WriteStorageNode {
    key: String,
}

impl WriteStorageNode {
    pub fn new(key: impl Into<String>) -> Self {
        Self { key: key.into() }
    }
}

impl Node for WriteStorageNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        // Get the key input, fallback to self.key
        let key = if let Some(val) = context.get_input(&"key".to_string()) {
            val.as_str()
                .ok_or_else(|| CanvasError::Node("Key must be a string".to_string()))?
                .to_string()
        } else {
            self.key.clone()
        };

        // Get the value input
        let value = context
            .get_input(&"value".to_string())
            .ok_or_else(|| CanvasError::Node("Missing value input".to_string()))?;

        // Write to storage
        context
            .execution_context
            .storage
            .insert(key.to_string(), value.clone());

        // Use gas for storage write
        context.use_gas(200)?;

        let mut outputs = std::collections::HashMap::new();
        outputs.insert("success".to_string(), serde_json::Value::Bool(true));

        Ok(NodeResult::success(outputs, 200))
    }

    fn node_type(&self) -> &str {
        "WriteStorage"
    }

    fn name(&self) -> &str {
        "Write Storage"
    }
}

/// Start node implementation
pub struct StartNode;

impl Node for StartNode {
    fn execute(&self, _context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        // Start node just initiates flow
        let mut outputs = std::collections::HashMap::new();
        outputs.insert("flow_out".to_string(), serde_json::Value::Bool(true));

        Ok(NodeResult::success(outputs, 0))
    }

    fn node_type(&self) -> &str {
        "Start"
    }

    fn name(&self) -> &str {
        "Start"
    }
}

/// End node implementation
pub struct EndNode;

impl Node for EndNode {
    fn execute(&self, _context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        // End node terminates flow
        Ok(NodeResult::success(std::collections::HashMap::new(), 0))
    }

    fn node_type(&self) -> &str {
        "End"
    }

    fn name(&self) -> &str {
        "End"
    }
}

/// Subtract node implementation
pub struct SubtractNode;

impl Node for SubtractNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        let a = context
            .get_input(&"a".to_string())
            .ok_or_else(|| CanvasError::Node("Missing input 'a'".to_string()))?;
        let b = context
            .get_input(&"b".to_string())
            .ok_or_else(|| CanvasError::Node("Missing input 'b'".to_string()))?;

        let a_int = a
            .as_i64()
            .ok_or_else(|| CanvasError::Node("Input 'a' must be an integer".to_string()))?;
        let b_int = b
            .as_i64()
            .ok_or_else(|| CanvasError::Node("Input 'b' must be an integer".to_string()))?;

        let result = a_int - b_int;
        context.use_gas(3)?;

        let mut outputs = std::collections::HashMap::new();
        outputs.insert(
            "result".to_string(),
            serde_json::Value::Number(result.into()),
        );
        Ok(NodeResult::success(outputs, 3))
    }

    fn node_type(&self) -> &str {
        "Subtract"
    }
    fn name(&self) -> &str {
        "Subtract"
    }
}

/// Multiply node implementation
pub struct MultiplyNode;

impl Node for MultiplyNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        let a = context
            .get_input(&"a".to_string())
            .ok_or_else(|| CanvasError::Node("Missing input 'a'".to_string()))?;
        let b = context
            .get_input(&"b".to_string())
            .ok_or_else(|| CanvasError::Node("Missing input 'b'".to_string()))?;

        let a_int = a
            .as_i64()
            .ok_or_else(|| CanvasError::Node("Input 'a' must be an integer".to_string()))?;
        let b_int = b
            .as_i64()
            .ok_or_else(|| CanvasError::Node("Input 'b' must be an integer".to_string()))?;

        let result = a_int * b_int;
        context.use_gas(5)?;

        let mut outputs = std::collections::HashMap::new();
        outputs.insert(
            "result".to_string(),
            serde_json::Value::Number(result.into()),
        );
        Ok(NodeResult::success(outputs, 5))
    }

    fn node_type(&self) -> &str {
        "Multiply"
    }
    fn name(&self) -> &str {
        "Multiply"
    }
}

/// Divide node implementation
pub struct DivideNode;

impl Node for DivideNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        let a = context
            .get_input(&"a".to_string())
            .ok_or_else(|| CanvasError::Node("Missing input 'a'".to_string()))?;
        let b = context
            .get_input(&"b".to_string())
            .ok_or_else(|| CanvasError::Node("Missing input 'b'".to_string()))?;

        let a_int = a
            .as_i64()
            .ok_or_else(|| CanvasError::Node("Input 'a' must be an integer".to_string()))?;
        let b_int = b
            .as_i64()
            .ok_or_else(|| CanvasError::Node("Input 'b' must be an integer".to_string()))?;

        if b_int == 0 {
            return Err(CanvasError::Node("Division by zero".to_string()));
        }

        let result = a_int / b_int;
        context.use_gas(5)?;

        let mut outputs = std::collections::HashMap::new();
        outputs.insert(
            "result".to_string(),
            serde_json::Value::Number(result.into()),
        );
        Ok(NodeResult::success(outputs, 5))
    }

    fn node_type(&self) -> &str {
        "Divide"
    }
    fn name(&self) -> &str {
        "Divide"
    }
}

/// Logical AND node implementation
pub struct AndNode;

impl Node for AndNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        let a = context
            .get_input(&"a".to_string())
            .ok_or_else(|| CanvasError::Node("Missing input 'a'".to_string()))?;
        let b = context
            .get_input(&"b".to_string())
            .ok_or_else(|| CanvasError::Node("Missing input 'b'".to_string()))?;

        let a_bool = a
            .as_bool()
            .ok_or_else(|| CanvasError::Node("Input 'a' must be a boolean".to_string()))?;
        let b_bool = b
            .as_bool()
            .ok_or_else(|| CanvasError::Node("Input 'b' must be a boolean".to_string()))?;

        context.use_gas(5)?;

        let mut outputs = std::collections::HashMap::new();
        outputs.insert(
            "result".to_string(),
            serde_json::Value::Bool(a_bool && b_bool),
        );
        Ok(NodeResult::success(outputs, 5))
    }

    fn node_type(&self) -> &str {
        "And"
    }
    fn name(&self) -> &str {
        "Logical AND"
    }
}

/// Logical OR node implementation
pub struct OrNode;

impl Node for OrNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        let a = context
            .get_input(&"a".to_string())
            .ok_or_else(|| CanvasError::Node("Missing input 'a'".to_string()))?;
        let b = context
            .get_input(&"b".to_string())
            .ok_or_else(|| CanvasError::Node("Missing input 'b'".to_string()))?;

        let a_bool = a
            .as_bool()
            .ok_or_else(|| CanvasError::Node("Input 'a' must be a boolean".to_string()))?;
        let b_bool = b
            .as_bool()
            .ok_or_else(|| CanvasError::Node("Input 'b' must be a boolean".to_string()))?;

        context.use_gas(5)?;

        let mut outputs = std::collections::HashMap::new();
        outputs.insert(
            "result".to_string(),
            serde_json::Value::Bool(a_bool || b_bool),
        );
        Ok(NodeResult::success(outputs, 5))
    }

    fn node_type(&self) -> &str {
        "Or"
    }
    fn name(&self) -> &str {
        "Logical OR"
    }
}

/// Logical NOT node implementation
pub struct NotNode;

impl Node for NotNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        let input = context
            .get_input(&"input".to_string())
            .ok_or_else(|| CanvasError::Node("Missing input 'input'".to_string()))?;

        let input_bool = input
            .as_bool()
            .ok_or_else(|| CanvasError::Node("Input must be a boolean".to_string()))?;

        context.use_gas(3)?;

        let mut outputs = std::collections::HashMap::new();
        outputs.insert("result".to_string(), serde_json::Value::Bool(!input_bool));
        Ok(NodeResult::success(outputs, 3))
    }

    fn node_type(&self) -> &str {
        "Not"
    }
    fn name(&self) -> &str {
        "Logical NOT"
    }
}

/// VerifySignature node — verifies ed25519 signature
pub struct VerifySignatureNode;

impl Node for VerifySignatureNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        let msg = context
            .get_input(&"message".to_string())
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let sig_hex = context
            .get_input(&"signature".to_string())
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let pk_hex = context
            .get_input(&"public_key".to_string())
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        context.use_gas(100)?;

        let result = if msg.is_empty() || sig_hex.is_empty() || pk_hex.is_empty() {
            false
        } else {
            match verify_ed25519(&msg, &sig_hex, &pk_hex) {
                Ok(valid) => valid,
                Err(e) => {
                    log::warn!("Signature verification failed: {}", e);
                    false
                }
            }
        };

        let mut outputs = std::collections::HashMap::new();
        outputs.insert("result".to_string(), serde_json::Value::Bool(result));

        Ok(NodeResult::success(outputs, 100))
    }

    fn node_type(&self) -> &str {
        "VerifySignature"
    }
    fn name(&self) -> &str {
        "Verify Signature"
    }
}

/// Real ed25519 signature verification using ed25519-dalek
fn verify_ed25519(message: &str, signature_hex: &str, public_key_hex: &str) -> CanvasResult<bool> {
    use ed25519_dalek::Verifier;

    let sig_bytes = hex::decode(signature_hex)
        .map_err(|_| CanvasError::Node("Invalid signature hex".to_string()))?;
    let pk_bytes = hex::decode(public_key_hex)
        .map_err(|_| CanvasError::Node("Invalid public key hex".to_string()))?;

    let sig = ed25519_dalek::Signature::from_slice(&sig_bytes)
        .map_err(|e| CanvasError::Node(format!("Invalid signature bytes: {}", e)))?;
    let pk_array: [u8; 32] = pk_bytes
        .as_slice()
        .try_into()
        .map_err(|_| CanvasError::Node("Public key must be 32 bytes".to_string()))?;
    let pubkey = ed25519_dalek::VerifyingKey::from_bytes(&pk_array)
        .map_err(|e| CanvasError::Node(format!("Invalid Ed25519 public key: {}", e)))?;

    Ok(pubkey.verify(message.as_bytes(), &sig).is_ok())
}

/// DecodeProof node — deserializes DormancyProof JSON payload
pub struct DecodeProofNode;

impl Node for DecodeProofNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        let proof_json = context
            .get_input(&"proof_json".to_string())
            .and_then(|v| v.as_str())
            .ok_or_else(|| CanvasError::Node("Missing required input 'proof_json'".to_string()))?
            .to_string();

        context.use_gas(50)?;

        let proof = crate::proof::parse_dormancy_proof_node(&proof_json)?;

        let mut outputs = std::collections::HashMap::new();
        outputs.insert(
            "chain_id".to_string(),
            serde_json::Value::String(proof.chain_id),
        );
        outputs.insert(
            "address".to_string(),
            serde_json::Value::String(proof.address),
        );
        outputs.insert(
            "dormant_since_block".to_string(),
            serde_json::json!(proof.dormant_since_block),
        );

        Ok(NodeResult::success(outputs, 50))
    }

    fn node_type(&self) -> &str {
        "DecodeProof"
    }
    fn name(&self) -> &str {
        "Decode Proof"
    }
}

// BaaLS Runtime Nodes

pub struct GetSenderNode;

impl Node for GetSenderNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        context.use_gas(10)?;
        let sender = context
            .get_input(&"flow_in".to_string())
            .and_then(|v| v.as_str())
            .unwrap_or("0x0000000000000000000000000000000000000000")
            .to_string();
        let mut outputs = std::collections::HashMap::new();
        outputs.insert("sender".to_string(), serde_json::Value::String(sender));
        Ok(NodeResult::success(outputs, 10))
    }
    fn node_type(&self) -> &str {
        "GetSender"
    }
    fn name(&self) -> &str {
        "Get Sender"
    }
}

pub struct GetContractIdNode;

impl Node for GetContractIdNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        context.use_gas(10)?;
        let contract_id = context
            .get_input(&"contract_id".to_string())
            .and_then(|v| v.as_str())
            .unwrap_or("0x0000000000000000000000000000000000000000")
            .to_string();
        let mut outputs = std::collections::HashMap::new();
        outputs.insert(
            "contract_id".to_string(),
            serde_json::Value::String(contract_id),
        );
        Ok(NodeResult::success(outputs, 10))
    }
    fn node_type(&self) -> &str {
        "GetContractId"
    }
    fn name(&self) -> &str {
        "Get Contract ID"
    }
}

pub struct GetBlockHeightNode;

impl Node for GetBlockHeightNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        context.use_gas(10)?;
        let height = context
            .get_input(&"height".to_string())
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let mut outputs = std::collections::HashMap::new();
        outputs.insert(
            "height".to_string(),
            serde_json::Value::Number(height.into()),
        );
        Ok(NodeResult::success(outputs, 10))
    }
    fn node_type(&self) -> &str {
        "GetBlockHeight"
    }
    fn name(&self) -> &str {
        "Get Block Height"
    }
}

pub struct GetBlockTimestampNode;

impl Node for GetBlockTimestampNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        context.use_gas(10)?;
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let mut outputs = std::collections::HashMap::new();
        outputs.insert(
            "timestamp".to_string(),
            serde_json::Value::Number(timestamp.into()),
        );
        Ok(NodeResult::success(outputs, 10))
    }
    fn node_type(&self) -> &str {
        "GetBlockTimestamp"
    }
    fn name(&self) -> &str {
        "Get Block Timestamp"
    }
}

pub struct EmitEventNode;

impl Node for EmitEventNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        context.use_gas(50)?;
        let event_name = context
            .get_input(&"event_name".to_string())
            .and_then(|v| v.as_str())
            .unwrap_or("UnknownEvent")
            .to_string();
        let mut outputs = std::collections::HashMap::new();
        outputs.insert(
            "event_name".to_string(),
            serde_json::Value::String(event_name.clone()),
        );
        context.emit_event(event_name, std::collections::HashMap::new());
        Ok(NodeResult::success(outputs, 50))
    }
    fn node_type(&self) -> &str {
        "EmitEvent"
    }
    fn name(&self) -> &str {
        "Emit Event"
    }
}

pub struct RevertNode;

impl Node for RevertNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        context.use_gas(10)?;
        let reason = context
            .get_input(&"reason".to_string())
            .and_then(|v| v.as_str())
            .unwrap_or("Reverted")
            .to_string();
        Err(crate::error::CanvasError::ExecutionError(reason))
    }
    fn node_type(&self) -> &str {
        "Revert"
    }
    fn name(&self) -> &str {
        "Revert"
    }
}

pub struct HashSha256Node;

impl Node for HashSha256Node {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        use sha2::{Digest, Sha256};
        context.use_gas(100)?;
        let input = context
            .get_input(&"input".to_string())
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .as_bytes()
            .to_vec();
        let hash = Sha256::digest(&input);
        let mut outputs = std::collections::HashMap::new();
        outputs.insert(
            "hash".to_string(),
            serde_json::Value::String(hex::encode(hash)),
        );
        Ok(NodeResult::success(outputs, 100))
    }
    fn node_type(&self) -> &str {
        "HashSha256"
    }
    fn name(&self) -> &str {
        "Hash SHA-256"
    }
}

pub struct CallContractNode;
impl Node for CallContractNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        context.use_gas(500)?;
        Err(CanvasError::ExecutionError(
            "CallContract is unavailable in local execution mode; run against a real BaaLS runtime"
                .to_string(),
        ))
    }
    fn node_type(&self) -> &str {
        "CallContract"
    }
    fn name(&self) -> &str {
        "Call Contract"
    }
}

pub struct ReadCallResultNode;
impl Node for ReadCallResultNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        context.use_gas(10)?;
        let result_object = context
            .get_input(&"result_object".to_string())
            .unwrap_or(&serde_json::Value::Null);
        let field_name = context
            .get_input(&"field_name".to_string())
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let value = result_object
            .get(&field_name)
            .cloned()
            .unwrap_or(serde_json::Value::Null);

        let mut outputs = std::collections::HashMap::new();
        outputs.insert("value".to_string(), value);
        Ok(NodeResult::success(outputs, 10))
    }
    fn node_type(&self) -> &str {
        "ReadCallResult"
    }
    fn name(&self) -> &str {
        "Read Call Result"
    }
}

pub struct TransferValueNode;
impl Node for TransferValueNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        context.use_gas(150)?;
        Err(CanvasError::ExecutionError(
            "TransferValue is unavailable in local execution mode; run against a real BaaLS runtime"
                .to_string(),
        ))
    }
    fn node_type(&self) -> &str {
        "TransferValue"
    }
    fn name(&self) -> &str {
        "Transfer Value"
    }
}

// ChronoNode Proof Node Implementations

fn node_string_input(
    context: &crate::nodes::NodeContext,
    port: &str,
    node_name: &str,
) -> CanvasResult<String> {
    context
        .get_input(&port.to_string())
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            CanvasError::Node(format!(
                "{node_name} requires a non-empty string input '{port}'"
            ))
        })
}

fn node_u64_input(
    context: &crate::nodes::NodeContext,
    port: &str,
    node_name: &str,
) -> CanvasResult<u64> {
    let value = context
        .get_input(&port.to_string())
        .ok_or_else(|| CanvasError::Node(format!("{node_name} requires integer input '{port}'")))?;
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|text| text.parse::<u64>().ok()))
        .ok_or_else(|| {
            CanvasError::Node(format!(
                "{node_name} input '{port}' must be a non-negative integer"
            ))
        })
}

fn parse_chrono_block_proof_value(
    value: &serde_json::Value,
) -> Result<crate::proof::ChronoBlockProof, String> {
    match value {
        serde_json::Value::String(text) => {
            crate::proof::ChronoBlockProof::parse(text).map_err(|error| error.to_string())
        }
        serde_json::Value::Object(_) => crate::proof::ChronoBlockProof::from_value(value.clone())
            .map_err(|error| error.to_string()),
        _ => Err("proof must be a JSON object or JSON string".to_string()),
    }
}

fn value_matches_block_hash(
    proof: &crate::proof::ChronoBlockProof,
    data: &serde_json::Value,
) -> bool {
    let Some(expected) = proof.block_hash_bytes() else {
        return false;
    };
    match data {
        serde_json::Value::String(text) => {
            let trimmed = text
                .trim()
                .trim_start_matches("0x")
                .trim_start_matches("0X");
            hex::decode(trimmed)
                .map(|bytes| bytes == expected)
                .unwrap_or(false)
        }
        serde_json::Value::Array(bytes) => {
            let mut decoded = Vec::with_capacity(bytes.len());
            for byte in bytes {
                let Some(value) = byte.as_u64().filter(|value| *value <= 255) else {
                    return false;
                };
                decoded.push(value as u8);
            }
            decoded == expected
        }
        serde_json::Value::Object(object) => object
            .get("block_hash")
            .or_else(|| object.get("hash"))
            .and_then(|value| value.as_str())
            .map(|hash| {
                let trimmed = hash
                    .trim()
                    .trim_start_matches("0x")
                    .trim_start_matches("0X");
                hex::decode(trimmed)
                    .map(|bytes| bytes == expected)
                    .unwrap_or(false)
            })
            .unwrap_or(false),
        _ => false,
    }
}

/// An argument of the contract call. A compiled graph takes one handler
/// parameter per `CallInput`; a local run reads the `value` property instead.
pub struct CallInputNode;
impl Node for CallInputNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        let name = node_string_input(context, "name", "CallInput")?;
        let value = context
            .get_input(&"value".to_string())
            .cloned()
            .ok_or_else(|| {
                CanvasError::Node(format!(
                    "CallInput `{name}` has no `value` for a local run (a deployed contract takes it as a call argument)"
                ))
            })?;
        let mut outputs = std::collections::HashMap::new();
        outputs.insert("value".to_string(), value);
        Ok(NodeResult::success(outputs, 0))
    }
    fn node_type(&self) -> &str {
        "CallInput"
    }
    fn name(&self) -> &str {
        "Call Input"
    }
}

/// The optional `trusted_signer` property (hex ed25519 key) of a ChronoNode
/// proof node. With one, a proof only counts when its checkpoint is signed by
/// that key; graphs compiled for BaaLS must set it.
fn trusted_signer(
    context: &crate::nodes::NodeContext,
    node: &str,
) -> CanvasResult<Option<[u8; 32]>> {
    let Some(value) = context.get_input(&"trusted_signer".to_string()) else {
        return Ok(None);
    };
    let text = value.as_str().map(str::trim).unwrap_or_default();
    if text.is_empty() {
        return Ok(None);
    }
    hex::decode(text.trim_start_matches("0x"))
        .ok()
        .and_then(|bytes| <[u8; 32]>::try_from(bytes.as_slice()).ok())
        .map(Some)
        .ok_or_else(|| {
            CanvasError::Node(format!(
                "{node} property 'trusted_signer' must be a 32-byte hex ed25519 key"
            ))
        })
}

/// A JSON input as the bytes a contract receives: strings as their text,
/// anything else serialized compactly.
fn json_value_bytes(value: &serde_json::Value) -> Vec<u8> {
    match value {
        serde_json::Value::String(text) => text.as_bytes().to_vec(),
        other => serde_json::to_vec(other).unwrap_or_default(),
    }
}

pub struct FetchChronoBlockNode;
impl Node for FetchChronoBlockNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        context.use_gas(500)?;
        let chain_id = node_string_input(context, "chain_id", "FetchChronoBlock")?;
        let height = node_u64_input(context, "height", "FetchChronoBlock")?;
        let client = context.chrononode_client().ok_or_else(|| {
            CanvasError::Node(
                "FetchChronoBlock requires a configured ChronoNode client ([chrononode] api_url or CANVAS_CHRONONODE_URL); local simulation cannot invent block data"
                    .to_string(),
            )
        })?;
        let block = client
            .get_block(&chain_id, height)
            .map_err(|error| CanvasError::Node(format!("FetchChronoBlock failed: {error}")))?;
        let mut outputs = std::collections::HashMap::new();
        outputs.insert("block_data".to_string(), block);
        Ok(NodeResult::success(outputs, 500))
    }
    fn node_type(&self) -> &str {
        "FetchChronoBlock"
    }
    fn name(&self) -> &str {
        "Fetch Chrono Block"
    }
}

pub struct FetchCheckpointNode;
impl Node for FetchCheckpointNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        context.use_gas(300)?;
        let client = context.chrononode_client().ok_or_else(|| {
            CanvasError::Node(
                "FetchCheckpoint requires a configured ChronoNode client ([chrononode] api_url or CANVAS_CHRONONODE_URL); local simulation cannot invent checkpoint data"
                    .to_string(),
            )
        })?;
        let checkpoint = if let Some(checkpoint_id) = context
            .get_input(&"checkpoint_id".to_string())
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            client
                .get_checkpoint(checkpoint_id)
                .map_err(|error| CanvasError::Node(format!("FetchCheckpoint failed: {error}")))?
        } else {
            let chain_id = node_string_input(context, "chain_id", "FetchCheckpoint")?;
            let height = node_u64_input(context, "to_height", "FetchCheckpoint")?;
            client
                .get_checkpoint_anchor(&chain_id, height)
                .map_err(|error| CanvasError::Node(format!("FetchCheckpoint failed: {error}")))?
        };
        let mut outputs = std::collections::HashMap::new();
        outputs.insert("checkpoint".to_string(), checkpoint);
        Ok(NodeResult::success(outputs, 300))
    }
    fn node_type(&self) -> &str {
        "FetchCheckpoint"
    }
    fn name(&self) -> &str {
        "Fetch Checkpoint"
    }
}

pub struct VerifyChronoProofNode;
impl Node for VerifyChronoProofNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        context.use_gas(500)?;

        let proof_value = context.get_input(&"proof".to_string()).ok_or_else(|| {
            CanvasError::Node("Missing proof input for VerifyChronoProof".to_string())
        })?;
        let data = context.get_input(&"data".to_string()).ok_or_else(|| {
            CanvasError::Node("Missing data input for VerifyChronoProof".to_string())
        })?;

        let valid = match trusted_signer(context, "VerifyChronoProof")? {
            // A pinned signer: the same check a BaaLS contract runs on-chain.
            Some(signer) => {
                let proof_bytes = json_value_bytes(proof_value);
                let data_bytes = match data {
                    serde_json::Value::String(text) => text.as_bytes().to_vec(),
                    serde_json::Value::Array(items) => items
                        .iter()
                        .map(|item| item.as_u64().filter(|byte| *byte <= 255).map(|b| b as u8))
                        .collect::<Option<Vec<u8>>>()
                        .unwrap_or_default(),
                    _ => Vec::new(),
                };
                crate::core::chrono::verify_block_proof(&proof_bytes, &data_bytes, &signer)
            }
            None => match parse_chrono_block_proof_value(proof_value) {
                Ok(proof) => proof.verify() && value_matches_block_hash(&proof, data),
                Err(_) => false,
            },
        };

        let mut outputs = std::collections::HashMap::new();
        outputs.insert("valid".to_string(), serde_json::Value::Bool(valid));
        Ok(NodeResult::success(outputs, 500))
    }
    fn node_type(&self) -> &str {
        "VerifyChronoProof"
    }
    fn name(&self) -> &str {
        "Verify Chrono Proof"
    }
}

pub struct ExtractChronoEventNode;
impl Node for ExtractChronoEventNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        context.use_gas(100)?;
        let block_data = context
            .get_input(&"block_data".to_string())
            .ok_or_else(|| {
                CanvasError::Node("ExtractChronoEvent requires input 'block_data'".to_string())
            })?;
        let event_type = node_string_input(context, "event_type", "ExtractChronoEvent")?;
        let events = match block_data {
            serde_json::Value::Array(items) => items.clone(),
            serde_json::Value::Object(object) => object
                .get("events")
                .and_then(|value| value.as_array())
                .cloned()
                .ok_or_else(|| {
                    CanvasError::Node(
                        "ExtractChronoEvent requires block_data to be an events array or an object with an 'events' array"
                            .to_string(),
                    )
                })?,
            _ => {
                return Err(CanvasError::Node(
                    "ExtractChronoEvent requires block_data to be an events array or an object with an 'events' array"
                        .to_string(),
                ))
            }
        };
        let matched = events
            .into_iter()
            .find(|event| {
                event
                    .get("event_type")
                    .or_else(|| event.get("type"))
                    .and_then(|value| value.as_str())
                    == Some(event_type.as_str())
            })
            .ok_or_else(|| {
                CanvasError::Node(format!(
                    "ExtractChronoEvent found no event of type '{event_type}'"
                ))
            })?;
        let mut outputs = std::collections::HashMap::new();
        outputs.insert("event_data".to_string(), matched);
        Ok(NodeResult::success(outputs, 100))
    }
    fn node_type(&self) -> &str {
        "ExtractChronoEvent"
    }
    fn name(&self) -> &str {
        "Extract Chrono Event"
    }
}

fn normalize_hex_address(value: &str) -> String {
    value
        .trim()
        .trim_start_matches("0x")
        .trim_start_matches("0X")
        .to_ascii_lowercase()
}

fn chrono_transactions_from_value(
    block_data: &serde_json::Value,
) -> CanvasResult<Vec<serde_json::Value>> {
    match block_data {
        serde_json::Value::Array(items) => Ok(items.clone()),
        serde_json::Value::Object(object) => object
            .get("transactions")
            .and_then(|value| value.as_array())
            .cloned()
            .ok_or_else(|| {
                CanvasError::Node(
                    "Chrono transaction extraction requires block_data to be a transactions array or an object with a 'transactions' array"
                        .to_string(),
                )
            }),
        _ => Err(CanvasError::Node(
            "Chrono transaction extraction requires block_data to be a transactions array or an object with a 'transactions' array"
                .to_string(),
        )),
    }
}

pub struct ExtractTxBySenderNode;
impl Node for ExtractTxBySenderNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        context.use_gas(200)?;
        let block_data = context
            .get_input(&"block_data".to_string())
            .ok_or_else(|| {
                CanvasError::Node("ExtractTxBySender requires input 'block_data'".to_string())
            })?;
        let sender =
            normalize_hex_address(&node_string_input(context, "sender", "ExtractTxBySender")?);
        let transactions = chrono_transactions_from_value(block_data)?
            .into_iter()
            .filter(|tx| {
                tx.get("sender")
                    .or_else(|| tx.get("from"))
                    .and_then(|value| value.as_str())
                    .map(normalize_hex_address)
                    .as_deref()
                    == Some(sender.as_str())
            })
            .collect::<Vec<_>>();
        let mut outputs = std::collections::HashMap::new();
        outputs.insert(
            "transactions".to_string(),
            serde_json::Value::Array(transactions),
        );
        Ok(NodeResult::success(outputs, 200))
    }
    fn node_type(&self) -> &str {
        "ExtractTxBySender"
    }
    fn name(&self) -> &str {
        "Extract Tx By Sender"
    }
}

pub struct ExtractTxByRecipientNode;
impl Node for ExtractTxByRecipientNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        context.use_gas(200)?;
        let block_data = context
            .get_input(&"block_data".to_string())
            .ok_or_else(|| {
                CanvasError::Node("ExtractTxByRecipient requires input 'block_data'".to_string())
            })?;
        let recipient = normalize_hex_address(&node_string_input(
            context,
            "recipient",
            "ExtractTxByRecipient",
        )?);
        let transactions = chrono_transactions_from_value(block_data)?
            .into_iter()
            .filter(|tx| {
                tx.get("recipient")
                    .or_else(|| tx.get("to"))
                    .and_then(|value| value.as_str())
                    .map(normalize_hex_address)
                    .as_deref()
                    == Some(recipient.as_str())
            })
            .collect::<Vec<_>>();
        let mut outputs = std::collections::HashMap::new();
        outputs.insert(
            "transactions".to_string(),
            serde_json::Value::Array(transactions),
        );
        Ok(NodeResult::success(outputs, 200))
    }
    fn node_type(&self) -> &str {
        "ExtractTxByRecipient"
    }
    fn name(&self) -> &str {
        "Extract Tx By Recipient"
    }
}

pub struct VerifyArchiveRangeNode;
impl Node for VerifyArchiveRangeNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        context.use_gas(500)?;

        let chain_id = node_string_input(context, "chain_id", "VerifyArchiveRange")?;
        let from_height = node_u64_input(context, "from_height", "VerifyArchiveRange")?;
        let to_height = node_u64_input(context, "to_height", "VerifyArchiveRange")?;
        if to_height < from_height {
            return Err(CanvasError::Node(
                "VerifyArchiveRange requires to_height >= from_height".to_string(),
            ));
        }
        let span = to_height - from_height + 1;
        if span > 1000 {
            return Err(CanvasError::Node(
                "VerifyArchiveRange supports at most 1000 blocks per range".to_string(),
            ));
        }
        let proof_value = context.get_input(&"proof".to_string()).ok_or_else(|| {
            CanvasError::Node("Missing proof input for VerifyArchiveRange".to_string())
        })?;

        let parsed: Result<Vec<crate::proof::ChronoBlockProof>, String> = match proof_value {
            serde_json::Value::Array(items) => {
                items.iter().map(parse_chrono_block_proof_value).collect()
            }
            serde_json::Value::String(text) => {
                match serde_json::from_str::<serde_json::Value>(text) {
                    Ok(serde_json::Value::Array(items)) => {
                        items.iter().map(parse_chrono_block_proof_value).collect()
                    }
                    Ok(value) => parse_chrono_block_proof_value(&value).map(|proof| vec![proof]),
                    Err(error) => Err(format!("proof is not valid JSON: {error}")),
                }
            }
            value => parse_chrono_block_proof_value(value).map(|proof| vec![proof]),
        };

        if let Some(signer) = trusted_signer(context, "VerifyArchiveRange")? {
            let valid = crate::core::chrono::verify_range(
                &json_value_bytes(proof_value),
                &chain_id,
                from_height,
                to_height,
                &signer,
            );
            let mut outputs = std::collections::HashMap::new();
            outputs.insert("valid".to_string(), serde_json::Value::Bool(valid));
            return Ok(NodeResult::success(outputs, 500));
        }
        let valid = match parsed {
            Ok(proofs) => {
                if proofs.len() as u64 != span {
                    false
                } else {
                    let mut heights = std::collections::BTreeSet::new();
                    proofs.iter().all(|proof| {
                        proof.verify()
                            && proof.chain_id == chain_id
                            && proof.height >= from_height
                            && proof.height <= to_height
                            && heights.insert(proof.height)
                    }) && heights.len() as u64 == span
                }
            }
            Err(_) => false,
        };

        let mut outputs = std::collections::HashMap::new();
        outputs.insert("valid".to_string(), serde_json::Value::Bool(valid));
        Ok(NodeResult::success(outputs, 500))
    }
    fn node_type(&self) -> &str {
        "VerifyArchiveRange"
    }
    fn name(&self) -> &str {
        "Verify Archive Range"
    }
}

// Resurgence DormancyOracle Node Implementations

pub struct CheckTokenAgeNode;
impl Node for CheckTokenAgeNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        context.use_gas(50)?;
        let _token = node_string_input(context, "token_address", "CheckTokenAge")?;
        let current = node_u64_input(context, "current_block", "CheckTokenAge")?;
        let last_activity = node_u64_input(context, "last_activity_block", "CheckTokenAge")?;
        if last_activity > current {
            return Err(CanvasError::Node(
                "CheckTokenAge requires last_activity_block <= current_block".to_string(),
            ));
        }
        let mut outputs = std::collections::HashMap::new();
        outputs.insert(
            "age_blocks".to_string(),
            serde_json::Value::Number((current - last_activity).into()),
        );
        Ok(NodeResult::success(outputs, 50))
    }
    fn node_type(&self) -> &str {
        "CheckTokenAge"
    }
    fn name(&self) -> &str {
        "Check Token Age"
    }
}

pub struct CheckTokenActivityWindowNode;
impl Node for CheckTokenActivityWindowNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        context.use_gas(100)?;
        let _token = node_string_input(context, "token_address", "CheckTokenActivityWindow")?;
        let window_start = node_u64_input(context, "window_start", "CheckTokenActivityWindow")?;
        let window_end = node_u64_input(context, "window_end", "CheckTokenActivityWindow")?;
        if window_end < window_start {
            return Err(CanvasError::Node(
                "CheckTokenActivityWindow requires window_end >= window_start".to_string(),
            ));
        }
        let last_activity =
            node_u64_input(context, "last_activity_block", "CheckTokenActivityWindow")?;
        let active = last_activity >= window_start && last_activity <= window_end;
        let mut outputs = std::collections::HashMap::new();
        outputs.insert("active".to_string(), serde_json::Value::Bool(active));
        Ok(NodeResult::success(outputs, 100))
    }
    fn node_type(&self) -> &str {
        "CheckTokenActivityWindow"
    }
    fn name(&self) -> &str {
        "Check Token Activity Window"
    }
}

pub struct CheckLiquidityDormancyNode;
impl Node for CheckLiquidityDormancyNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        context.use_gas(100)?;
        let _pool = node_string_input(context, "pool_address", "CheckLiquidityDormancy")?;
        let liquidity = node_u64_input(context, "liquidity", "CheckLiquidityDormancy")?;
        let threshold = node_u64_input(context, "liquidity_threshold", "CheckLiquidityDormancy")?;
        if threshold == 0 {
            return Err(CanvasError::Node(
                "CheckLiquidityDormancy requires liquidity_threshold > 0".to_string(),
            ));
        }
        let dormant = liquidity < threshold;
        let deficit = threshold.saturating_sub(liquidity) as u128;
        let score = ((deficit * 100) / threshold as u128).min(100) as u64;
        let mut outputs = std::collections::HashMap::new();
        outputs.insert("dormant".to_string(), serde_json::Value::Bool(dormant));
        outputs.insert(
            "liquidity_score".to_string(),
            serde_json::Value::Number(score.into()),
        );
        Ok(NodeResult::success(outputs, 100))
    }
    fn node_type(&self) -> &str {
        "CheckLiquidityDormancy"
    }
    fn name(&self) -> &str {
        "Check Liquidity Dormancy"
    }
}

pub struct CheckGovernanceDormancyNode;
impl Node for CheckGovernanceDormancyNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        context.use_gas(100)?;
        let _token = node_string_input(context, "token_address", "CheckGovernanceDormancy")?;
        let activity_window =
            node_u64_input(context, "activity_window", "CheckGovernanceDormancy")?;
        let current = node_u64_input(context, "current_block", "CheckGovernanceDormancy")?;
        let last_governance =
            node_u64_input(context, "last_governance_block", "CheckGovernanceDormancy")?;
        if last_governance > current {
            return Err(CanvasError::Node(
                "CheckGovernanceDormancy requires last_governance_block <= current_block"
                    .to_string(),
            ));
        }
        let elapsed = current - last_governance;
        let dormant = elapsed > activity_window;
        let score = if activity_window == 0 {
            if elapsed > 0 {
                100
            } else {
                0
            }
        } else {
            ((elapsed as u128 * 100) / activity_window as u128).min(100) as u64
        };
        let mut outputs = std::collections::HashMap::new();
        outputs.insert("dormant".to_string(), serde_json::Value::Bool(dormant));
        outputs.insert(
            "governance_score".to_string(),
            serde_json::Value::Number(score.into()),
        );
        Ok(NodeResult::success(outputs, 100))
    }
    fn node_type(&self) -> &str {
        "CheckGovernanceDormancy"
    }
    fn name(&self) -> &str {
        "Check Governance Dormancy"
    }
}

pub struct CalculateDormancyScoreNode;
impl Node for CalculateDormancyScoreNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        context.use_gas(50)?;
        let age = context
            .get_input(&"age_score".to_string())
            .and_then(|value| value.as_u64())
            .unwrap_or(80);
        let liquidity = context
            .get_input(&"liquidity_score".to_string())
            .and_then(|value| value.as_u64())
            .unwrap_or(70);
        let governance = context
            .get_input(&"governance_score".to_string())
            .and_then(|value| value.as_u64())
            .unwrap_or(60);
        let score = (age * 4 + liquidity * 3 + governance * 3) / 10;
        let mut outputs = std::collections::HashMap::new();
        outputs.insert(
            "dormancy_score".to_string(),
            serde_json::Value::Number(score.into()),
        );
        Ok(NodeResult::success(outputs, 50))
    }
    fn node_type(&self) -> &str {
        "CalculateDormancyScore"
    }
    fn name(&self) -> &str {
        "Calculate Dormancy Score"
    }
}

pub struct NormalizeDeadCoinRiskNode;
impl Node for NormalizeDeadCoinRiskNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        context.use_gas(30)?;
        let raw = context
            .get_input(&"raw_score".to_string())
            .and_then(|value| value.as_u64())
            .unwrap_or(50);
        let normalized = raw.min(100);
        let label = if normalized > 80 {
            "Abandoned"
        } else if normalized > 50 {
            "Dormant"
        } else {
            "Active"
        };
        let mut outputs = std::collections::HashMap::new();
        outputs.insert(
            "normalized_score".to_string(),
            serde_json::Value::Number(normalized.into()),
        );
        outputs.insert(
            "risk_label".to_string(),
            serde_json::Value::String(label.to_string()),
        );
        Ok(NodeResult::success(outputs, 30))
    }
    fn node_type(&self) -> &str {
        "NormalizeDeadCoinRisk"
    }
    fn name(&self) -> &str {
        "Normalize Dead Coin Risk"
    }
}

/// Canonical `resurgence.dormancy_oracle.v1` manifest and its SHA-256 hex
/// hash, as `GenerateDormancyProof` outputs them (graph lowering folds the
/// same values for constant inputs).
pub fn dormancy_proof_manifest(
    chain_id: Option<String>,
    token: String,
    score: u64,
    mut evidence_sources: Vec<String>,
) -> CanvasResult<(String, serde_json::Map<String, serde_json::Value>)> {
    use sha2::{Digest, Sha256};
    evidence_sources.sort();
    evidence_sources.dedup();

    let mut manifest = serde_json::Map::new();
    manifest.insert(
        "schema".to_string(),
        serde_json::Value::String("resurgence.dormancy_oracle.v1".to_string()),
    );
    if let Some(chain_id) = chain_id {
        manifest.insert("chain_id".to_string(), serde_json::Value::String(chain_id));
    }
    manifest.insert(
        "token_address".to_string(),
        serde_json::Value::String(token),
    );
    manifest.insert(
        "dormancy_score".to_string(),
        serde_json::Value::Number(score.into()),
    );
    manifest.insert(
        "evidence_sources".to_string(),
        serde_json::Value::Array(
            evidence_sources
                .into_iter()
                .map(serde_json::Value::String)
                .collect(),
        ),
    );
    let canonical = serde_json::to_vec(&serde_json::Value::Object(manifest.clone()))
        .map_err(|error| CanvasError::Node(format!("manifest serialization failed: {error}")))?;
    let hash = Sha256::digest(&canonical);
    let proof_hash = hex::encode(hash);
    manifest.insert(
        "evidence_hash".to_string(),
        serde_json::Value::String(format!("0x{proof_hash}")),
    );

    Ok((proof_hash, manifest))
}

pub struct GenerateDormancyProofNode;
impl Node for GenerateDormancyProofNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        context.use_gas(200)?;
        let chain_id = context
            .get_input(&"chain_id".to_string())
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let token = context
            .get_input(&"token_address".to_string())
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("0x0")
            .to_string();
        let score = context
            .get_input(&"dormancy_score".to_string())
            .and_then(|value| value.as_u64())
            .unwrap_or(50);
        let evidence_items =
            match context.get_input(&"evidence_sources".to_string()) {
                None | Some(serde_json::Value::Null) => Vec::new(),
                Some(serde_json::Value::Array(items)) => items.clone(),
                Some(_) => return Err(CanvasError::Node(
                    "GenerateDormancyProof input 'evidence_sources' must be an array of strings"
                        .to_string(),
                )),
            };
        let mut evidence_sources = Vec::with_capacity(evidence_items.len());
        for item in &evidence_items {
            let source = item.as_str().ok_or_else(|| {
                CanvasError::Node(
                    "GenerateDormancyProof input 'evidence_sources' must contain only strings"
                        .to_string(),
                )
            })?;
            if source.trim().is_empty() {
                return Err(CanvasError::Node(
                    "GenerateDormancyProof evidence sources must be non-empty".to_string(),
                ));
            }
            evidence_sources.push(source.trim().to_string());
        }
        let (proof_hash, manifest) =
            dormancy_proof_manifest(chain_id, token, score, evidence_sources)?;

        let mut outputs = std::collections::HashMap::new();
        outputs.insert(
            "proof_hash".to_string(),
            serde_json::Value::String(proof_hash),
        );
        outputs.insert("manifest".to_string(), serde_json::Value::Object(manifest));
        Ok(NodeResult::success(outputs, 200))
    }
    fn node_type(&self) -> &str {
        "GenerateDormancyProof"
    }
    fn name(&self) -> &str {
        "Generate Dormancy Proof"
    }
}

pub struct EmitDormancyOracleResultNode;
impl Node for EmitDormancyOracleResultNode {
    fn execute(&self, context: &mut crate::nodes::NodeContext) -> CanvasResult<NodeResult> {
        context.use_gas(30)?;
        let token = context
            .get_input(&"token_address".to_string())
            .and_then(|value| value.as_str())
            .unwrap_or("0x0");
        let mut outputs = std::collections::HashMap::new();
        outputs.insert(
            "token".to_string(),
            serde_json::Value::String(token.to_string()),
        );
        context.emit_event(
            "DormancyOracleResult".to_string(),
            std::collections::HashMap::new(),
        );
        Ok(NodeResult::success(outputs, 30))
    }
    fn node_type(&self) -> &str {
        "EmitDormancyOracleResult"
    }
    fn name(&self) -> &str {
        "Emit Dormancy Oracle Result"
    }
}

/// Node factory for creating nodes by type identifier
pub struct NodeFactory;

impl NodeFactory {
    /// Create a node by type. Supports all 12 built-in node types.
    pub fn create_node(
        node_type: &str,
        properties: &std::collections::HashMap<String, serde_json::Value>,
    ) -> CanvasResult<Box<dyn Node>> {
        match node_type {
            "If" => {
                let condition = properties
                    .get("condition")
                    .or_else(|| properties.get("condition_expression"))
                    .and_then(|v| {
                        v.as_str()
                            .map(|s| s.to_string())
                            .or_else(|| v.as_bool().map(|b| b.to_string()))
                    })
                    .unwrap_or_else(|| "true".to_string());
                Ok(Box::new(IfNode::new(condition)))
            }
            "Add" => Ok(Box::new(AddNode)),
            "Subtract" => Ok(Box::new(SubtractNode)),
            "Multiply" => Ok(Box::new(MultiplyNode)),
            "Divide" => Ok(Box::new(DivideNode)),
            "VerifySignature" => Ok(Box::new(VerifySignatureNode)),
            "DecodeProof" => Ok(Box::new(DecodeProofNode)),
            "And" => Ok(Box::new(AndNode)),
            "Or" => Ok(Box::new(OrNode)),
            "Not" => Ok(Box::new(NotNode)),
            "ReadStorage" => {
                let key = properties
                    .get("key")
                    .and_then(|v| v.as_str())
                    .unwrap_or("default_key")
                    .to_string();
                Ok(Box::new(ReadStorageNode::new(key)))
            }
            "WriteStorage" => {
                let key = properties
                    .get("key")
                    .and_then(|v| v.as_str())
                    .unwrap_or("default_key")
                    .to_string();
                Ok(Box::new(WriteStorageNode::new(key)))
            }
            "Start" => Ok(Box::new(StartNode)),
            "End" => Ok(Box::new(EndNode)),
            // BaaLS Runtime nodes
            "GetSender" => Ok(Box::new(GetSenderNode)),
            "GetContractId" => Ok(Box::new(GetContractIdNode)),
            "GetBlockTimestamp" => Ok(Box::new(GetBlockTimestampNode)),
            "GetBlockHeight" => Ok(Box::new(GetBlockHeightNode)),
            "EmitEvent" => {
                let _event_name = properties
                    .get("event_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("UnknownEvent")
                    .to_string();
                Ok(Box::new(EmitEventNode))
            }
            "Revert" => {
                let _reason = properties
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Reverted")
                    .to_string();
                Ok(Box::new(RevertNode))
            }
            "HashSha256" => Ok(Box::new(HashSha256Node)),
            "CallContract" => Ok(Box::new(CallContractNode)),
            "ReadCallResult" => Ok(Box::new(ReadCallResultNode)),
            "TransferValue" => Ok(Box::new(TransferValueNode)),
            "CallInput" => Ok(Box::new(CallInputNode)),
            // ChronoNode proof nodes
            "FetchChronoBlock" => Ok(Box::new(FetchChronoBlockNode)),
            "FetchCheckpoint" => Ok(Box::new(FetchCheckpointNode)),
            "VerifyChronoProof" => Ok(Box::new(VerifyChronoProofNode)),
            "ExtractChronoEvent" => Ok(Box::new(ExtractChronoEventNode)),
            "ExtractTxBySender" => Ok(Box::new(ExtractTxBySenderNode)),
            "ExtractTxByRecipient" => Ok(Box::new(ExtractTxByRecipientNode)),
            "VerifyArchiveRange" => Ok(Box::new(VerifyArchiveRangeNode)),
            // Resurgence DormancyOracle nodes
            "CheckTokenAge" => Ok(Box::new(CheckTokenAgeNode)),
            "CheckTokenActivityWindow" => Ok(Box::new(CheckTokenActivityWindowNode)),
            "CheckLiquidityDormancy" => Ok(Box::new(CheckLiquidityDormancyNode)),
            "CheckGovernanceDormancy" => Ok(Box::new(CheckGovernanceDormancyNode)),
            "CalculateDormancyScore" => Ok(Box::new(CalculateDormancyScoreNode)),
            "NormalizeDeadCoinRisk" => Ok(Box::new(NormalizeDeadCoinRiskNode)),
            "GenerateDormancyProof" => Ok(Box::new(GenerateDormancyProofNode)),
            "EmitDormancyOracleResult" => Ok(Box::new(EmitDormancyOracleResultNode)),
            _ => Err(CanvasError::Node(format!(
                "Unknown node type: {}",
                node_type
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ExecutionContext;

    /// Helper to create a context with the given gas limit
    fn ctx(gas: u64) -> crate::nodes::NodeContext {
        crate::nodes::NodeContext::new(ExecutionContext::new(gas))
    }

    // ── If ────────────────────────────────────────────────────────────

    #[test]
    fn test_if_node_true() {
        let mut c = ctx(1000);
        c.inputs
            .insert("condition".to_string(), serde_json::json!(true));
        let r = IfNode::new("true").execute(&mut c).unwrap();
        assert!(r.outputs.contains_key("true_flow"));
        assert!(!r.outputs.contains_key("false_flow"));
    }

    #[test]
    fn test_if_node_false() {
        let mut c = ctx(1000);
        c.inputs
            .insert("condition".to_string(), serde_json::json!(false));
        let r = IfNode::new("true").execute(&mut c).unwrap();
        assert!(r.outputs.contains_key("false_flow"));
        assert!(!r.outputs.contains_key("true_flow"));
    }

    #[test]
    fn test_if_node_missing_input_fallback() {
        let mut c = ctx(1000);
        // Should no longer error, but fallback to property value ("true")
        let r = IfNode::new("true").execute(&mut c).unwrap();
        assert!(r.outputs.contains_key("true_flow"));
    }

    #[test]
    fn test_if_node_wrong_type() {
        let mut c = ctx(1000);
        c.inputs
            .insert("condition".to_string(), serde_json::json!(42));
        assert!(IfNode::new("true").execute(&mut c).is_err());
    }

    // ── Add ───────────────────────────────────────────────────────────

    #[test]
    fn test_add_node() {
        let mut c = ctx(1000);
        c.inputs.insert("a".to_string(), serde_json::json!(5));
        c.inputs.insert("b".to_string(), serde_json::json!(3));
        let r = AddNode.execute(&mut c).unwrap();
        assert_eq!(r.outputs["result"].as_i64().unwrap(), 8);
        assert_eq!(r.gas_used, 3);
    }

    #[test]
    fn test_add_node_negative() {
        let mut c = ctx(1000);
        c.inputs.insert("a".to_string(), serde_json::json!(-10));
        c.inputs.insert("b".to_string(), serde_json::json!(3));
        let r = AddNode.execute(&mut c).unwrap();
        assert_eq!(r.outputs["result"].as_i64().unwrap(), -7);
    }

    // ── Subtract ──────────────────────────────────────────────────────

    #[test]
    fn test_subtract_node() {
        let mut c = ctx(1000);
        c.inputs.insert("a".to_string(), serde_json::json!(10));
        c.inputs.insert("b".to_string(), serde_json::json!(4));
        let r = SubtractNode.execute(&mut c).unwrap();
        assert_eq!(r.outputs["result"].as_i64().unwrap(), 6);
        assert_eq!(r.gas_used, 3);
    }

    #[test]
    fn test_subtract_node_negative_result() {
        let mut c = ctx(1000);
        c.inputs.insert("a".to_string(), serde_json::json!(3));
        c.inputs.insert("b".to_string(), serde_json::json!(10));
        let r = SubtractNode.execute(&mut c).unwrap();
        assert_eq!(r.outputs["result"].as_i64().unwrap(), -7);
    }

    // ── Multiply ──────────────────────────────────────────────────────

    #[test]
    fn test_multiply_node() {
        let mut c = ctx(1000);
        c.inputs.insert("a".to_string(), serde_json::json!(6));
        c.inputs.insert("b".to_string(), serde_json::json!(7));
        let r = MultiplyNode.execute(&mut c).unwrap();
        assert_eq!(r.outputs["result"].as_i64().unwrap(), 42);
        assert_eq!(r.gas_used, 5);
    }

    #[test]
    fn test_multiply_by_zero() {
        let mut c = ctx(1000);
        c.inputs.insert("a".to_string(), serde_json::json!(999));
        c.inputs.insert("b".to_string(), serde_json::json!(0));
        let r = MultiplyNode.execute(&mut c).unwrap();
        assert_eq!(r.outputs["result"].as_i64().unwrap(), 0);
    }

    // ── Divide ────────────────────────────────────────────────────────

    #[test]
    fn test_divide_node() {
        let mut c = ctx(1000);
        c.inputs.insert("a".to_string(), serde_json::json!(20));
        c.inputs.insert("b".to_string(), serde_json::json!(4));
        let r = DivideNode.execute(&mut c).unwrap();
        assert_eq!(r.outputs["result"].as_i64().unwrap(), 5);
        assert_eq!(r.gas_used, 5);
    }

    #[test]
    fn test_divide_by_zero() {
        let mut c = ctx(1000);
        c.inputs.insert("a".to_string(), serde_json::json!(10));
        c.inputs.insert("b".to_string(), serde_json::json!(0));
        let err = DivideNode.execute(&mut c).unwrap_err();
        assert!(err.to_string().contains("Division by zero"));
    }

    #[test]
    fn test_divide_integer_truncation() {
        let mut c = ctx(1000);
        c.inputs.insert("a".to_string(), serde_json::json!(7));
        c.inputs.insert("b".to_string(), serde_json::json!(2));
        let r = DivideNode.execute(&mut c).unwrap();
        assert_eq!(r.outputs["result"].as_i64().unwrap(), 3); // integer division
    }

    // ── And ───────────────────────────────────────────────────────────

    #[test]
    fn test_and_node_true_true() {
        let mut c = ctx(1000);
        c.inputs.insert("a".to_string(), serde_json::json!(true));
        c.inputs.insert("b".to_string(), serde_json::json!(true));
        let r = AndNode.execute(&mut c).unwrap();
        assert!(r.outputs["result"].as_bool().unwrap());
    }

    #[test]
    fn test_and_node_true_false() {
        let mut c = ctx(1000);
        c.inputs.insert("a".to_string(), serde_json::json!(true));
        c.inputs.insert("b".to_string(), serde_json::json!(false));
        let r = AndNode.execute(&mut c).unwrap();
        assert!(!r.outputs["result"].as_bool().unwrap());
    }

    #[test]
    fn test_and_node_wrong_type() {
        let mut c = ctx(1000);
        c.inputs.insert("a".to_string(), serde_json::json!(1));
        c.inputs.insert("b".to_string(), serde_json::json!(true));
        assert!(AndNode.execute(&mut c).is_err());
    }

    // ── Or ────────────────────────────────────────────────────────────

    #[test]
    fn test_or_node_false_false() {
        let mut c = ctx(1000);
        c.inputs.insert("a".to_string(), serde_json::json!(false));
        c.inputs.insert("b".to_string(), serde_json::json!(false));
        let r = OrNode.execute(&mut c).unwrap();
        assert!(!r.outputs["result"].as_bool().unwrap());
    }

    #[test]
    fn test_or_node_true_false() {
        let mut c = ctx(1000);
        c.inputs.insert("a".to_string(), serde_json::json!(true));
        c.inputs.insert("b".to_string(), serde_json::json!(false));
        let r = OrNode.execute(&mut c).unwrap();
        assert!(r.outputs["result"].as_bool().unwrap());
    }

    // ── Not ───────────────────────────────────────────────────────────

    #[test]
    fn test_not_node_true() {
        let mut c = ctx(1000);
        c.inputs
            .insert("input".to_string(), serde_json::json!(true));
        let r = NotNode.execute(&mut c).unwrap();
        assert!(!r.outputs["result"].as_bool().unwrap());
    }

    #[test]
    fn test_not_node_false() {
        let mut c = ctx(1000);
        c.inputs
            .insert("input".to_string(), serde_json::json!(false));
        let r = NotNode.execute(&mut c).unwrap();
        assert!(r.outputs["result"].as_bool().unwrap());
    }

    #[test]
    fn test_not_node_wrong_type() {
        let mut c = ctx(1000);
        c.inputs
            .insert("input".to_string(), serde_json::json!("not_a_bool"));
        assert!(NotNode.execute(&mut c).is_err());
    }

    // ── Storage ───────────────────────────────────────────────────────

    #[test]
    fn test_write_then_read_storage() {
        let mut c = ctx(10000);
        c.inputs
            .insert("key".to_string(), serde_json::json!("mykey"));
        c.inputs.insert("value".to_string(), serde_json::json!(42));
        WriteStorageNode::new("mykey").execute(&mut c).unwrap();

        // Now read it back
        let mut c2 = crate::nodes::NodeContext::new(c.execution_context);
        c2.inputs
            .insert("key".to_string(), serde_json::json!("mykey"));
        let r = ReadStorageNode::new("mykey").execute(&mut c2).unwrap();
        assert_eq!(r.outputs["value"].as_i64().unwrap(), 42);
    }

    // ── Start / End ───────────────────────────────────────────────────

    #[test]
    fn test_start_node() {
        let mut c = ctx(1000);
        let r = StartNode.execute(&mut c).unwrap();
        assert!(r.outputs.contains_key("flow_out"));
        assert_eq!(r.gas_used, 0);
    }

    #[test]
    fn test_end_node() {
        let mut c = ctx(1000);
        let r = EndNode.execute(&mut c).unwrap();
        assert!(r.outputs.is_empty());
        assert_eq!(r.gas_used, 0);
    }

    #[test]
    fn test_decode_proof_requires_valid_json_payload() {
        let mut c = ctx(1000);
        c.inputs.insert(
            "proof_json".to_string(),
            serde_json::json!(r#"{"chain_id":"baals","address":"0xabc","dormant_since_block":42}"#),
        );
        let r = DecodeProofNode.execute(&mut c).unwrap();
        assert_eq!(r.outputs["chain_id"], serde_json::json!("baals"));
        assert_eq!(r.outputs["address"], serde_json::json!("0xabc"));
        assert_eq!(r.outputs["dormant_since_block"], serde_json::json!(42));
    }

    #[test]
    fn test_decode_proof_rejects_invalid_json_payload() {
        let mut c = ctx(1000);
        c.inputs
            .insert("proof_json".to_string(), serde_json::json!("{not-json"));
        assert!(DecodeProofNode.execute(&mut c).is_err());
    }

    #[test]
    fn test_call_contract_fails_closed_in_local_mode() {
        let mut c = ctx(1000);
        c.inputs.insert(
            "contract_address".to_string(),
            serde_json::json!("0x0000000000000000000000000000000000000001"),
        );
        c.inputs
            .insert("method".to_string(), serde_json::json!("transfer"));
        assert!(CallContractNode.execute(&mut c).is_err());
    }

    #[test]
    fn test_transfer_value_fails_closed_in_local_mode() {
        let mut c = ctx(1000);
        c.inputs.insert(
            "recipient".to_string(),
            serde_json::json!("0x0000000000000000000000000000000000000002"),
        );
        c.inputs
            .insert("amount".to_string(), serde_json::json!(100));
        assert!(TransferValueNode.execute(&mut c).is_err());
    }

    #[test]
    fn test_verify_chrono_proof_defaults_to_false_without_external_verifier() {
        let mut c = ctx(2000);
        c.inputs
            .insert("proof".to_string(), serde_json::json!({"root":"0xabc"}));
        c.inputs
            .insert("data".to_string(), serde_json::json!("0xdeadbeef"));
        let r = VerifyChronoProofNode.execute(&mut c).unwrap();
        assert_eq!(r.outputs["valid"], serde_json::json!(false));
    }

    #[test]
    fn test_verify_archive_range_defaults_to_false_without_external_verifier() {
        let mut c = ctx(2000);
        c.inputs
            .insert("chain_id".to_string(), serde_json::json!("baals-local"));
        c.inputs
            .insert("from_height".to_string(), serde_json::json!(1));
        c.inputs
            .insert("to_height".to_string(), serde_json::json!(100));
        c.inputs
            .insert("proof".to_string(), serde_json::json!({"root":"0xabc"}));
        let r = VerifyArchiveRangeNode.execute(&mut c).unwrap();
        assert_eq!(r.outputs["valid"], serde_json::json!(false));
    }

    // ── Gas exhaustion ────────────────────────────────────────────────

    #[test]
    fn test_arithmetic_gas_exhaustion() {
        let mut c = ctx(2); // only 2 gas, Add costs 3
        c.inputs.insert("a".to_string(), serde_json::json!(1));
        c.inputs.insert("b".to_string(), serde_json::json!(2));
        assert!(AddNode.execute(&mut c).is_err());
    }

    // ── Factory ───────────────────────────────────────────────────────

    #[test]
    fn test_factory_creates_all_39_types() {
        let props = std::collections::HashMap::new();
        let types = [
            // Original 14
            "If",
            "Add",
            "Subtract",
            "Multiply",
            "Divide",
            "And",
            "Or",
            "Not",
            "ReadStorage",
            "WriteStorage",
            "Start",
            "End",
            "VerifySignature",
            "DecodeProof",
            // BaaLS Runtime (10)
            "GetSender",
            "GetContractId",
            "GetBlockTimestamp",
            "GetBlockHeight",
            "EmitEvent",
            "Revert",
            "HashSha256",
            "CallContract",
            "ReadCallResult",
            "TransferValue",
            "CallInput",
            // ChronoNode (7)
            "FetchChronoBlock",
            "FetchCheckpoint",
            "VerifyChronoProof",
            "ExtractChronoEvent",
            "ExtractTxBySender",
            "ExtractTxByRecipient",
            "VerifyArchiveRange",
            // Resurgence (8)
            "CheckTokenAge",
            "CheckTokenActivityWindow",
            "CheckLiquidityDormancy",
            "CheckGovernanceDormancy",
            "CalculateDormancyScore",
            "NormalizeDeadCoinRisk",
            "GenerateDormancyProof",
            "EmitDormancyOracleResult",
        ];
        for t in &types {
            let node = NodeFactory::create_node(t, &props);
            assert!(node.is_ok(), "Factory failed for type: {}", t);
            assert_eq!(node.unwrap().node_type(), *t);
        }
    }

    #[test]
    fn test_factory_unknown_type() {
        let props = std::collections::HashMap::new();
        assert!(NodeFactory::create_node("Nonexistent", &props).is_err());
    }
}
