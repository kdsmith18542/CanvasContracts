use crate::compiler::graph_ir::GraphIR;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize)]
pub enum ASTNode {
    I64Const(i64),
    /// Static byte buffer emitted into linear memory. The WASM generator
    /// evaluates it to an i64 descriptor `(ptr << 32) | len`.
    BytesConst(Vec<u8>),
    /// Ed25519 signature verification lowered to `env.baals_verify_signature`.
    /// Each operand evaluates to a packed `(ptr << 32) | len` byte descriptor.
    VerifySignature {
        message: Box<ASTNode>,
        signature: Box<ASTNode>,
        public_key: Box<ASTNode>,
    },
    I64BinOp {
        op: I64BinOpKind,
        left: Box<ASTNode>,
        right: Box<ASTNode>,
    },
    I64UnaryOp {
        op: I64UnaryOpKind,
        operand: Box<ASTNode>,
    },
    I64Condition {
        op: ConditionOpKind,
        left: Box<ASTNode>,
        right: Box<ASTNode>,
    },
    I64IfElse {
        condition: Box<ASTNode>,
        when_true: Box<ASTNode>,
        when_false: Box<ASTNode>,
    },
    IfElse {
        condition: Box<ASTNode>,
        true_body: Vec<ASTNode>,
        false_body: Vec<ASTNode>,
    },
    Call {
        import_module: String,
        import_name: String,
        args: Vec<ASTNode>,
    },
    Nop,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum I64BinOpKind {
    Add,
    Sub,
    Mul,
    Div,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum I64UnaryOpKind {
    Not,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum ConditionOpKind {
    Eq,
    Ne,
    Lt,
    Gt,
    And,
    Or,
}

#[derive(Debug, Clone, Serialize)]
pub struct AST {
    pub body: Vec<ASTNode>,
    pub imports: Vec<(String, String)>,
}

impl AST {
    pub fn new() -> Self {
        Self {
            body: Vec::new(),
            imports: Vec::new(),
        }
    }

    pub fn from_graph_ir(ir: &GraphIR) -> Result<Self, String> {
        let mut ast = AST::new();
        let order = petgraph::algo::toposort(&ir.graph, None)
            .map_err(|_| "Graph contains cycles".to_string())?;

        // Cache: node_id -> (port_id -> AST expression for that output)
        let mut output_exprs: HashMap<crate::types::NodeId, HashMap<String, ASTNode>> =
            HashMap::new();
        // DecodeProof is folded at compile time from its constant proof_json
        // property; the decoded fields become the node's output expressions.
        let mut decoded_proofs: HashMap<crate::types::NodeId, DecodedProof> = HashMap::new();

        for node_idx in order {
            let node_id = ir.graph[node_idx];
            let ir_node = ir
                .nodes
                .get(&node_id)
                .ok_or_else(|| format!("Node not found in IR: {}", node_id))?;

            if !is_compilable_node_type(&ir_node.node_type) {
                return Err(format!(
                    "Node {} of type '{}' is not currently compilable. Use graph simulation instead.",
                    node_id, ir_node.node_type
                ));
            }

            let node_flow_guard = resolve_flow_guard_expr(ir, node_id, &output_exprs);

            let ast_node = match ir_node.node_type.as_str() {
                "Add" | "Subtract" | "Multiply" | "Divide" => {
                    let a =
                        resolve_input_expr("a", ir, node_id, &output_exprs, &ir_node.properties);
                    let b =
                        resolve_input_expr("b", ir, node_id, &output_exprs, &ir_node.properties);
                    let op = match ir_node.node_type.as_str() {
                        "Add" => I64BinOpKind::Add,
                        "Subtract" => I64BinOpKind::Sub,
                        "Multiply" => I64BinOpKind::Mul,
                        "Divide" => I64BinOpKind::Div,
                        _ => unreachable!(),
                    };
                    ASTNode::I64BinOp {
                        op,
                        left: Box::new(a),
                        right: Box::new(b),
                    }
                }
                "And" => {
                    let a =
                        resolve_input_expr("a", ir, node_id, &output_exprs, &ir_node.properties);
                    let b =
                        resolve_input_expr("b", ir, node_id, &output_exprs, &ir_node.properties);
                    ASTNode::I64Condition {
                        op: ConditionOpKind::And,
                        left: Box::new(a),
                        right: Box::new(b),
                    }
                }
                "Or" => {
                    let a =
                        resolve_input_expr("a", ir, node_id, &output_exprs, &ir_node.properties);
                    let b =
                        resolve_input_expr("b", ir, node_id, &output_exprs, &ir_node.properties);
                    ASTNode::I64Condition {
                        op: ConditionOpKind::Or,
                        left: Box::new(a),
                        right: Box::new(b),
                    }
                }
                "Not" => {
                    let operand = resolve_input_expr(
                        "input",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    ASTNode::I64UnaryOp {
                        op: I64UnaryOpKind::Not,
                        operand: Box::new(operand),
                    }
                }
                "ReadStorage" => {
                    ast.register_import("baals", "baals_read_storage");
                    let key_expr = resolve_storage_key_expr(
                        "key",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    ASTNode::Call {
                        import_module: "baals".to_string(),
                        import_name: "baals_read_storage".to_string(),
                        args: vec![key_expr],
                    }
                }
                "WriteStorage" => {
                    ast.register_import("baals", "baals_write_storage");
                    let key_expr = resolve_storage_key_expr(
                        "key",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let value_expr = resolve_input_expr(
                        "value",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    ASTNode::Call {
                        import_module: "baals".to_string(),
                        import_name: "baals_write_storage".to_string(),
                        args: vec![key_expr, value_expr],
                    }
                }
                "GetSender" => {
                    ast.register_import("baals", "baals_get_sender");
                    ASTNode::Call {
                        import_module: "baals".to_string(),
                        import_name: "baals_get_sender".to_string(),
                        args: vec![],
                    }
                }
                "GetContractId" => {
                    ast.register_import("baals", "baals_get_contract_id");
                    ASTNode::Call {
                        import_module: "baals".to_string(),
                        import_name: "baals_get_contract_id".to_string(),
                        args: vec![],
                    }
                }
                "GetBlockTimestamp" => {
                    ast.register_import("baals", "baals_get_block_timestamp");
                    ASTNode::Call {
                        import_module: "baals".to_string(),
                        import_name: "baals_get_block_timestamp".to_string(),
                        args: vec![],
                    }
                }
                "GetBlockHeight" => {
                    ast.register_import("baals", "baals_get_block_height");
                    ASTNode::Call {
                        import_module: "baals".to_string(),
                        import_name: "baals_get_block_height".to_string(),
                        args: vec![],
                    }
                }
                "EmitEvent" => {
                    ast.register_import("baals", "baals_emit_event");
                    let event_name_expr = resolve_storage_key_expr(
                        "event_name",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let event_data_expr = resolve_input_expr(
                        "event_data",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    ASTNode::Call {
                        import_module: "baals".to_string(),
                        import_name: "baals_emit_event".to_string(),
                        args: vec![event_name_expr, event_data_expr],
                    }
                }
                "Revert" => {
                    ast.register_import("baals", "baals_revert");
                    let reason_expr = resolve_storage_key_expr(
                        "reason",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    ASTNode::Call {
                        import_module: "baals".to_string(),
                        import_name: "baals_revert".to_string(),
                        args: vec![reason_expr],
                    }
                }
                "HashSha256" => {
                    ast.register_import("baals", "baals_hash_sha256");
                    let input_expr = resolve_input_expr(
                        "input",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    ASTNode::Call {
                        import_module: "baals".to_string(),
                        import_name: "baals_hash_sha256".to_string(),
                        args: vec![input_expr],
                    }
                }
                "CallContract" => {
                    ast.register_import("baals", "baals_call_contract");
                    let contract_expr = resolve_storage_key_expr(
                        "contract_address",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let method_expr = resolve_storage_key_expr(
                        "method",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let arguments_expr = resolve_input_expr(
                        "arguments",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    ASTNode::Call {
                        import_module: "baals".to_string(),
                        import_name: "baals_call_contract".to_string(),
                        args: vec![contract_expr, method_expr, arguments_expr],
                    }
                }
                "ReadCallResult" => {
                    ast.register_import("baals", "baals_read_call_result");
                    let result_object_expr = resolve_input_expr(
                        "result_object",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let field_name_expr = resolve_storage_key_expr(
                        "field_name",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    ASTNode::Call {
                        import_module: "baals".to_string(),
                        import_name: "baals_read_call_result".to_string(),
                        args: vec![result_object_expr, field_name_expr],
                    }
                }
                "TransferValue" => {
                    ast.register_import("baals", "baals_transfer_value");
                    let recipient_expr = resolve_storage_key_expr(
                        "recipient",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let amount_expr = resolve_input_expr(
                        "amount",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    ASTNode::Call {
                        import_module: "baals".to_string(),
                        import_name: "baals_transfer_value".to_string(),
                        args: vec![recipient_expr, amount_expr],
                    }
                }
                "VerifySignature" => {
                    // The simulation node treats `message` as a UTF-8 string and
                    // `signature` / `public_key` as hex-encoded bytes.
                    let message_expr = resolve_bytes_input_expr(
                        "message",
                        BytesInputEncoding::Utf8,
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    )?;
                    let signature_expr = resolve_bytes_input_expr(
                        "signature",
                        BytesInputEncoding::Hex,
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    )?;
                    let public_key_expr = resolve_bytes_input_expr(
                        "public_key",
                        BytesInputEncoding::Hex,
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    )?;
                    ASTNode::VerifySignature {
                        message: Box::new(message_expr),
                        signature: Box::new(signature_expr),
                        public_key: Box::new(public_key_expr),
                    }
                }
                "DecodeProof" => {
                    let proof = resolve_constant_proof(ir, node_id, &ir_node.properties)?;
                    decoded_proofs.insert(node_id, proof);
                    ASTNode::Nop
                }
                "FetchChronoBlock" => {
                    ast.register_import("chrononode", "chrononode_fetch_block");
                    let chain_expr = resolve_storage_key_expr(
                        "chain_id",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let height_expr = resolve_input_expr(
                        "height",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    ASTNode::Call {
                        import_module: "chrononode".to_string(),
                        import_name: "chrononode_fetch_block".to_string(),
                        args: vec![chain_expr, height_expr],
                    }
                }
                "FetchCheckpoint" => {
                    ast.register_import("chrononode", "chrononode_fetch_checkpoint");
                    let chain_expr = resolve_storage_key_expr(
                        "chain_id",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let from_expr = resolve_input_expr(
                        "from_height",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let to_expr = resolve_input_expr(
                        "to_height",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    ASTNode::Call {
                        import_module: "chrononode".to_string(),
                        import_name: "chrononode_fetch_checkpoint".to_string(),
                        args: vec![chain_expr, from_expr, to_expr],
                    }
                }
                "VerifyChronoProof" => {
                    ast.register_import("chrononode", "chrononode_verify_proof");
                    let proof_expr = resolve_input_expr(
                        "proof",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let data_expr =
                        resolve_input_expr("data", ir, node_id, &output_exprs, &ir_node.properties);
                    ASTNode::Call {
                        import_module: "chrononode".to_string(),
                        import_name: "chrononode_verify_proof".to_string(),
                        args: vec![proof_expr, data_expr],
                    }
                }
                "ExtractChronoEvent" => {
                    ast.register_import("chrononode", "chrononode_extract_event");
                    let block_data_expr = resolve_input_expr(
                        "block_data",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let event_type_expr = resolve_storage_key_expr(
                        "event_type",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    ASTNode::Call {
                        import_module: "chrononode".to_string(),
                        import_name: "chrononode_extract_event".to_string(),
                        args: vec![block_data_expr, event_type_expr],
                    }
                }
                "ExtractTxBySender" => {
                    ast.register_import("chrononode", "chrononode_extract_tx_by_sender");
                    let block_data_expr = resolve_input_expr(
                        "block_data",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let sender_expr = resolve_storage_key_expr(
                        "sender",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    ASTNode::Call {
                        import_module: "chrononode".to_string(),
                        import_name: "chrononode_extract_tx_by_sender".to_string(),
                        args: vec![block_data_expr, sender_expr],
                    }
                }
                "ExtractTxByRecipient" => {
                    ast.register_import("chrononode", "chrononode_extract_tx_by_recipient");
                    let block_data_expr = resolve_input_expr(
                        "block_data",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let recipient_expr = resolve_storage_key_expr(
                        "recipient",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    ASTNode::Call {
                        import_module: "chrononode".to_string(),
                        import_name: "chrononode_extract_tx_by_recipient".to_string(),
                        args: vec![block_data_expr, recipient_expr],
                    }
                }
                "VerifyArchiveRange" => {
                    ast.register_import("chrononode", "chrononode_verify_archive_range");
                    let chain_expr = resolve_storage_key_expr(
                        "chain_id",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let from_expr = resolve_input_expr(
                        "from_height",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let to_expr = resolve_input_expr(
                        "to_height",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let proof_expr = resolve_input_expr(
                        "proof",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    ASTNode::Call {
                        import_module: "chrononode".to_string(),
                        import_name: "chrononode_verify_archive_range".to_string(),
                        args: vec![chain_expr, from_expr, to_expr, proof_expr],
                    }
                }
                "CheckTokenAge" => {
                    ast.register_import("resurgence", "resurgence_check_token_age");
                    let token_expr = resolve_storage_key_expr(
                        "token_address",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let current_block_expr = resolve_input_expr(
                        "current_block",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    ASTNode::Call {
                        import_module: "resurgence".to_string(),
                        import_name: "resurgence_check_token_age".to_string(),
                        args: vec![token_expr, current_block_expr],
                    }
                }
                "CheckTokenActivityWindow" => {
                    ast.register_import("resurgence", "resurgence_check_token_activity_window");
                    let token_expr = resolve_storage_key_expr(
                        "token_address",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let start_expr = resolve_input_expr(
                        "window_start",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let end_expr = resolve_input_expr(
                        "window_end",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    ASTNode::Call {
                        import_module: "resurgence".to_string(),
                        import_name: "resurgence_check_token_activity_window".to_string(),
                        args: vec![token_expr, start_expr, end_expr],
                    }
                }
                "CheckLiquidityDormancy" => {
                    ast.register_import("resurgence", "resurgence_check_liquidity_dormancy");
                    let pool_expr = resolve_storage_key_expr(
                        "pool_address",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let threshold_expr = resolve_input_expr(
                        "liquidity_threshold",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    ASTNode::Call {
                        import_module: "resurgence".to_string(),
                        import_name: "resurgence_check_liquidity_dormancy".to_string(),
                        args: vec![pool_expr, threshold_expr],
                    }
                }
                "CheckGovernanceDormancy" => {
                    ast.register_import("resurgence", "resurgence_check_governance_dormancy");
                    let token_expr = resolve_storage_key_expr(
                        "token_address",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let window_expr = resolve_input_expr(
                        "activity_window",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    ASTNode::Call {
                        import_module: "resurgence".to_string(),
                        import_name: "resurgence_check_governance_dormancy".to_string(),
                        args: vec![token_expr, window_expr],
                    }
                }
                "CalculateDormancyScore" => {
                    ast.register_import("resurgence", "resurgence_calculate_dormancy_score");
                    let age_expr = resolve_input_expr(
                        "age_score",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let liquidity_expr = resolve_input_expr(
                        "liquidity_score",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let governance_expr = resolve_input_expr(
                        "governance_score",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    ASTNode::Call {
                        import_module: "resurgence".to_string(),
                        import_name: "resurgence_calculate_dormancy_score".to_string(),
                        args: vec![age_expr, liquidity_expr, governance_expr],
                    }
                }
                "NormalizeDeadCoinRisk" => {
                    ast.register_import("resurgence", "resurgence_normalize_dead_coin_risk");
                    let raw_score_expr = resolve_input_expr(
                        "raw_score",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    ASTNode::Call {
                        import_module: "resurgence".to_string(),
                        import_name: "resurgence_normalize_dead_coin_risk".to_string(),
                        args: vec![raw_score_expr],
                    }
                }
                "GenerateDormancyProof" => {
                    ast.register_import("resurgence", "resurgence_generate_dormancy_proof");
                    let token_expr = resolve_storage_key_expr(
                        "token_address",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let score_expr = resolve_input_expr(
                        "dormancy_score",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let evidence_expr = resolve_input_expr(
                        "evidence_sources",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    ASTNode::Call {
                        import_module: "resurgence".to_string(),
                        import_name: "resurgence_generate_dormancy_proof".to_string(),
                        args: vec![token_expr, score_expr, evidence_expr],
                    }
                }
                "EmitDormancyOracleResult" => {
                    ast.register_import("resurgence", "resurgence_emit_dormancy_oracle_result");
                    let token_expr = resolve_storage_key_expr(
                        "token_address",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let score_expr = resolve_input_expr(
                        "dormancy_score",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let label_expr = resolve_storage_key_expr(
                        "risk_label",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    let proof_hash_expr = resolve_input_expr(
                        "proof_hash",
                        ir,
                        node_id,
                        &output_exprs,
                        &ir_node.properties,
                    );
                    ASTNode::Call {
                        import_module: "resurgence".to_string(),
                        import_name: "resurgence_emit_dormancy_oracle_result".to_string(),
                        args: vec![token_expr, score_expr, label_expr, proof_hash_expr],
                    }
                }
                "If" => ASTNode::Nop,
                "Start" | "End" => ASTNode::Nop,
                _ => unreachable!("unsupported node types are rejected above"),
            };

            let finalized_node = maybe_guard_node_for_flow(
                &ir_node.node_type,
                ast_node.clone(),
                node_flow_guard.clone(),
            );

            let mut outputs = HashMap::new();
            if ir_node.node_type == "If"
                || ir_node.node_type == "DecodeProof"
                || !matches!(&finalized_node, ASTNode::Nop)
            {
                match ir_node.node_type.as_str() {
                    "If" => {
                        let condition_expr = resolve_if_condition_expr(
                            ir,
                            node_id,
                            &output_exprs,
                            &ir_node.properties,
                        );
                        let true_flow = ASTNode::I64Condition {
                            op: ConditionOpKind::And,
                            left: Box::new(node_flow_guard.clone()),
                            right: Box::new(condition_expr.clone()),
                        };
                        let false_flow = ASTNode::I64Condition {
                            op: ConditionOpKind::And,
                            left: Box::new(node_flow_guard.clone()),
                            right: Box::new(ASTNode::I64UnaryOp {
                                op: I64UnaryOpKind::Not,
                                operand: Box::new(condition_expr),
                            }),
                        };
                        outputs.insert("true_flow".to_string(), true_flow);
                        outputs.insert("false_flow".to_string(), false_flow);
                    }
                    "ReadStorage" => {
                        outputs.insert("value".to_string(), finalized_node.clone());
                        outputs.insert("result".to_string(), finalized_node.clone());
                    }
                    "GetSender" => {
                        outputs.insert("sender".to_string(), finalized_node.clone());
                        outputs.insert("result".to_string(), finalized_node.clone());
                    }
                    "GetContractId" => {
                        outputs.insert("contract_id".to_string(), finalized_node.clone());
                        outputs.insert("result".to_string(), finalized_node.clone());
                    }
                    "GetBlockTimestamp" => {
                        outputs.insert("timestamp".to_string(), finalized_node.clone());
                        outputs.insert("result".to_string(), finalized_node.clone());
                    }
                    "GetBlockHeight" => {
                        outputs.insert("height".to_string(), finalized_node.clone());
                        outputs.insert("result".to_string(), finalized_node.clone());
                    }
                    "HashSha256" => {
                        outputs.insert("hash".to_string(), finalized_node.clone());
                        outputs.insert("result".to_string(), finalized_node.clone());
                    }
                    "ReadCallResult" => {
                        outputs.insert("value".to_string(), finalized_node.clone());
                        outputs.insert("result".to_string(), finalized_node.clone());
                    }
                    "CallContract" => {
                        outputs.insert("success".to_string(), node_flow_guard.clone());
                        outputs.insert("output".to_string(), ASTNode::I64Const(0));
                        outputs.insert("result".to_string(), ASTNode::I64Const(0));
                    }
                    "TransferValue" => {
                        outputs.insert("success".to_string(), node_flow_guard.clone());
                        outputs.insert("result".to_string(), node_flow_guard.clone());
                    }
                    "VerifySignature" => {
                        outputs.insert("result".to_string(), finalized_node.clone());
                    }
                    "DecodeProof" => {
                        let proof = decoded_proofs.get(&node_id).ok_or_else(|| {
                            format!("DecodeProof node {} was not decoded", node_id)
                        })?;
                        outputs.insert(
                            "chain_id".to_string(),
                            guard_expr(
                                &node_flow_guard,
                                ASTNode::BytesConst(proof.chain_id.as_bytes().to_vec()),
                            ),
                        );
                        outputs.insert(
                            "address".to_string(),
                            guard_expr(
                                &node_flow_guard,
                                ASTNode::BytesConst(proof.address.as_bytes().to_vec()),
                            ),
                        );
                        outputs.insert(
                            "dormant_since_block".to_string(),
                            guard_expr(
                                &node_flow_guard,
                                ASTNode::I64Const(proof.dormant_since_block),
                            ),
                        );
                        outputs.insert(
                            "result".to_string(),
                            guard_expr(&node_flow_guard, ASTNode::I64Const(1)),
                        );
                    }
                    "FetchChronoBlock" => {
                        outputs.insert("block_data".to_string(), finalized_node.clone());
                        outputs.insert("result".to_string(), finalized_node.clone());
                    }
                    "FetchCheckpoint" => {
                        outputs.insert("checkpoint".to_string(), finalized_node.clone());
                        outputs.insert("result".to_string(), finalized_node.clone());
                    }
                    "VerifyChronoProof" => {
                        outputs.insert("valid".to_string(), finalized_node.clone());
                        outputs.insert("result".to_string(), finalized_node.clone());
                    }
                    "ExtractChronoEvent" => {
                        outputs.insert("event_data".to_string(), finalized_node.clone());
                        outputs.insert("result".to_string(), finalized_node.clone());
                    }
                    "ExtractTxBySender" | "ExtractTxByRecipient" => {
                        outputs.insert("transactions".to_string(), finalized_node.clone());
                        outputs.insert("result".to_string(), finalized_node.clone());
                    }
                    "VerifyArchiveRange" => {
                        outputs.insert("valid".to_string(), finalized_node.clone());
                        outputs.insert("result".to_string(), finalized_node.clone());
                    }
                    "CheckTokenAge" => {
                        outputs.insert("age_blocks".to_string(), finalized_node.clone());
                        outputs.insert("result".to_string(), finalized_node.clone());
                    }
                    "CheckTokenActivityWindow" => {
                        outputs.insert("active".to_string(), finalized_node.clone());
                        outputs.insert("result".to_string(), finalized_node.clone());
                    }
                    "CheckLiquidityDormancy" => {
                        outputs.insert("dormant".to_string(), finalized_node.clone());
                        outputs.insert("liquidity_score".to_string(), finalized_node.clone());
                        outputs.insert("result".to_string(), finalized_node.clone());
                    }
                    "CheckGovernanceDormancy" => {
                        outputs.insert("dormant".to_string(), finalized_node.clone());
                        outputs.insert("governance_score".to_string(), finalized_node.clone());
                        outputs.insert("result".to_string(), finalized_node.clone());
                    }
                    "CalculateDormancyScore" => {
                        outputs.insert("dormancy_score".to_string(), finalized_node.clone());
                        outputs.insert("result".to_string(), finalized_node.clone());
                    }
                    "NormalizeDeadCoinRisk" => {
                        outputs.insert("normalized_score".to_string(), finalized_node.clone());
                        outputs.insert("risk_label".to_string(), finalized_node.clone());
                        outputs.insert("result".to_string(), finalized_node.clone());
                    }
                    "GenerateDormancyProof" => {
                        outputs.insert("proof_hash".to_string(), finalized_node.clone());
                        outputs.insert("manifest".to_string(), finalized_node.clone());
                        outputs.insert("result".to_string(), finalized_node.clone());
                    }
                    "EmitDormancyOracleResult" => {}
                    "EmitEvent" | "Revert" => {}
                    _ => {
                        outputs.insert("result".to_string(), finalized_node.clone());
                    }
                }
                if ir_node.node_type != "If"
                    && ir_node.outputs.iter().any(|output| output == "flow_out")
                {
                    outputs.insert("flow_out".to_string(), node_flow_guard.clone());
                }
            }
            output_exprs.insert(node_id, outputs);
            ast.body.push(finalized_node);
        }

        Ok(ast)
    }

    fn register_import(&mut self, module: &str, name: &str) {
        let key = (module.to_string(), name.to_string());
        if !self.imports.contains(&key) {
            self.imports.push(key);
        }
    }
}

impl Default for AST {
    fn default() -> Self {
        Self::new()
    }
}

/// Fields decoded from a constant `DecodeProof` `proof_json` property.
struct DecodedProof {
    chain_id: String,
    address: String,
    dormant_since_block: i64,
}

enum BytesInputEncoding {
    /// The property string is used as UTF-8 bytes (matches the simulation node
    /// for `VerifySignature.message`).
    Utf8,
    /// The property string is hex-decoded into bytes (`signature`, `public_key`).
    Hex,
}

/// Resolves a byte-typed node input: a connection's output expression when
/// wired, otherwise a byte constant built from the node property. Missing
/// properties compile to empty bytes, matching the simulation node defaults.
fn resolve_bytes_input_expr(
    port_id: &str,
    encoding: BytesInputEncoding,
    ir: &GraphIR,
    node_id: crate::types::NodeId,
    output_exprs: &HashMap<crate::types::NodeId, HashMap<String, ASTNode>>,
    properties: &HashMap<String, serde_json::Value>,
) -> Result<ASTNode, String> {
    for conn in &ir.connections {
        if conn.target == node_id && conn.target_port == port_id {
            return output_exprs
                .get(&conn.source)
                .and_then(|port_map| port_map.get(&conn.source_port))
                .cloned()
                .ok_or_else(|| {
                    format!(
                        "Input '{}' is connected to a source that produces no value",
                        port_id
                    )
                });
        }
    }

    match properties.get(port_id) {
        None | Some(serde_json::Value::Null) => Ok(ASTNode::BytesConst(Vec::new())),
        Some(serde_json::Value::String(value)) => match encoding {
            BytesInputEncoding::Utf8 => Ok(ASTNode::BytesConst(value.as_bytes().to_vec())),
            BytesInputEncoding::Hex => {
                let bytes = hex::decode(value).map_err(|e| {
                    format!(
                        "VerifySignature input '{}' must be hex-encoded bytes: {}",
                        port_id, e
                    )
                })?;
                Ok(ASTNode::BytesConst(bytes))
            }
        },
        Some(_) => Err(format!(
            "VerifySignature input '{}' must be a string property",
            port_id
        )),
    }
}

/// Decodes a `DecodeProof` node whose `proof_json` is a constant string
/// property. The proof format matches `DecodeProofNode` in simulation:
/// string `chain_id`, string `address`, unsigned integer `dormant_since_block`.
fn resolve_constant_proof(
    ir: &GraphIR,
    node_id: crate::types::NodeId,
    properties: &HashMap<String, serde_json::Value>,
) -> Result<DecodedProof, String> {
    if ir
        .connections
        .iter()
        .any(|conn| conn.target == node_id && conn.target_port == "proof_json")
    {
        return Err(
            "DecodeProof proof_json must be a constant string property when compiling for the \
             baals-wasm-v1 target; runtime proof JSON decoding needs a BaaLS host function. Set \
             proof_json on the DecodeProof node or run the graph with `simulate --graph`."
                .to_string(),
        );
    }

    let proof_json = properties
        .get("proof_json")
        .and_then(|value| value.as_str())
        .ok_or_else(|| {
            "DecodeProof requires a string property 'proof_json' (DormancyProof JSON) to compile \
             for the baals-wasm-v1 target"
                .to_string()
        })?;

    let proof = crate::proof::parse_dormancy_proof(proof_json).map_err(|error| match error {
        crate::proof::ProofJsonError::InvalidJson(message) => {
            format!("DecodeProof proof_json is not valid JSON: {message}")
        }
        crate::proof::ProofJsonError::NotAnObject => {
            "DecodeProof proof_json must be a JSON object".to_string()
        }
        crate::proof::ProofJsonError::MissingStringField(field) => {
            format!("DecodeProof proof_json is missing string field '{field}'")
        }
        crate::proof::ProofJsonError::MissingIntegerField(field) => {
            format!("DecodeProof proof_json is missing integer field '{field}'")
        }
        crate::proof::ProofJsonError::InvalidField(message) => {
            format!("DecodeProof proof_json has an invalid field: {message}")
        }
    })?;
    let dormant_since_block = i64::try_from(proof.dormant_since_block).map_err(|_| {
        "DecodeProof 'dormant_since_block' does not fit in a 64-bit signed integer".to_string()
    })?;

    Ok(DecodedProof {
        chain_id: proof.chain_id,
        address: proof.address,
        dormant_since_block,
    })
}

/// Guards a value expression by a flow condition: 0 (empty bytes for byte
/// values, false/zero for integers) when the flow is inactive.
fn guard_expr(guard: &ASTNode, expr: ASTNode) -> ASTNode {
    if is_always_true_expr(guard) {
        expr
    } else {
        ASTNode::I64IfElse {
            condition: Box::new(guard.clone()),
            when_true: Box::new(expr),
            when_false: Box::new(ASTNode::I64Const(0)),
        }
    }
}

fn is_compilable_node_type(node_type: &str) -> bool {
    matches!(
        node_type,
        "Start"
            | "End"
            | "Add"
            | "Subtract"
            | "Multiply"
            | "Divide"
            | "And"
            | "Or"
            | "Not"
            | "If"
            | "ReadStorage"
            | "WriteStorage"
            | "GetSender"
            | "GetContractId"
            | "GetBlockTimestamp"
            | "GetBlockHeight"
            | "EmitEvent"
            | "Revert"
            | "HashSha256"
            | "CallContract"
            | "ReadCallResult"
            | "TransferValue"
            | "VerifySignature"
            | "DecodeProof"
            | "FetchChronoBlock"
            | "FetchCheckpoint"
            | "VerifyChronoProof"
            | "ExtractChronoEvent"
            | "ExtractTxBySender"
            | "ExtractTxByRecipient"
            | "VerifyArchiveRange"
            | "CheckTokenAge"
            | "CheckTokenActivityWindow"
            | "CheckLiquidityDormancy"
            | "CheckGovernanceDormancy"
            | "CalculateDormancyScore"
            | "NormalizeDeadCoinRisk"
            | "GenerateDormancyProof"
            | "EmitDormancyOracleResult"
    )
}

fn maybe_guard_node_for_flow(node_type: &str, node: ASTNode, flow_guard: ASTNode) -> ASTNode {
    if is_always_true_expr(&flow_guard) || matches!(node, ASTNode::Nop) {
        return node;
    }

    match node_type {
        // Storage calls are side-effectful and must only run when flow is active.
        "WriteStorage"
        | "EmitEvent"
        | "Revert"
        | "CallContract"
        | "TransferValue"
        | "EmitDormancyOracleResult" => ASTNode::IfElse {
            condition: Box::new(flow_guard),
            true_body: vec![node],
            false_body: Vec::new(),
        },
        "ReadStorage" => ASTNode::I64IfElse {
            condition: Box::new(flow_guard),
            when_true: Box::new(node),
            when_false: Box::new(ASTNode::I64Const(0)),
        },
        // Pure expressions default to 0 when the flow gate is false.
        _ => ASTNode::I64IfElse {
            condition: Box::new(flow_guard),
            when_true: Box::new(node),
            when_false: Box::new(ASTNode::I64Const(0)),
        },
    }
}

fn resolve_flow_guard_expr(
    ir: &GraphIR,
    node_id: crate::types::NodeId,
    output_exprs: &HashMap<crate::types::NodeId, HashMap<String, ASTNode>>,
) -> ASTNode {
    let mut guards = Vec::new();
    for conn in &ir.connections {
        if conn.target == node_id
            && conn.target_port == "flow_in"
            && output_exprs.get(&conn.source).is_some()
        {
            if let Some(port_map) = output_exprs.get(&conn.source) {
                if let Some(expr) = port_map.get(&conn.source_port) {
                    guards.push(expr.clone());
                }
            }
        }
    }

    fold_or_exprs(guards).unwrap_or(ASTNode::I64Const(1))
}

fn fold_or_exprs(exprs: Vec<ASTNode>) -> Option<ASTNode> {
    let mut iter = exprs.into_iter();
    let first = iter.next()?;
    Some(iter.fold(first, |acc, expr| ASTNode::I64Condition {
        op: ConditionOpKind::Or,
        left: Box::new(acc),
        right: Box::new(expr),
    }))
}

fn is_always_true_expr(expr: &ASTNode) -> bool {
    matches!(expr, ASTNode::I64Const(v) if *v != 0)
}

fn resolve_input_expr(
    port_id: &str,
    ir: &GraphIR,
    node_id: crate::types::NodeId,
    output_exprs: &HashMap<crate::types::NodeId, HashMap<String, ASTNode>>,
    properties: &HashMap<String, serde_json::Value>,
) -> ASTNode {
    for conn in &ir.connections {
        if conn.target == node_id && conn.target_port == port_id {
            if let Some(port_map) = output_exprs.get(&conn.source) {
                if let Some(expr) = port_map.get(&conn.source_port) {
                    return expr.clone();
                }
            }
        }
    }
    property_to_i64_expr(properties.get(port_id))
}

fn resolve_storage_key_expr(
    port_id: &str,
    ir: &GraphIR,
    node_id: crate::types::NodeId,
    output_exprs: &HashMap<crate::types::NodeId, HashMap<String, ASTNode>>,
    properties: &HashMap<String, serde_json::Value>,
) -> ASTNode {
    if let Some(value) = properties.get(port_id) {
        if let Some(key) = value.as_str() {
            return ASTNode::I64Const(hash_string_to_i64(key));
        }
    }
    resolve_input_expr(port_id, ir, node_id, output_exprs, properties)
}

fn resolve_if_condition_expr(
    ir: &GraphIR,
    node_id: crate::types::NodeId,
    output_exprs: &HashMap<crate::types::NodeId, HashMap<String, ASTNode>>,
    properties: &HashMap<String, serde_json::Value>,
) -> ASTNode {
    for conn in &ir.connections {
        if conn.target == node_id
            && conn.target_port == "condition"
            && output_exprs.get(&conn.source).is_some()
        {
            if let Some(port_map) = output_exprs.get(&conn.source) {
                if let Some(expr) = port_map.get(&conn.source_port) {
                    return expr.clone();
                }
            }
        }
    }

    if let Some(v) = properties.get("condition") {
        if let Some(b) = v.as_bool() {
            return ASTNode::I64Const(if b { 1 } else { 0 });
        }
        if let Some(s) = v.as_str() {
            let normalized = s.trim().to_ascii_lowercase();
            if normalized == "true" {
                return ASTNode::I64Const(1);
            }
            if normalized == "false" {
                return ASTNode::I64Const(0);
            }
        }
    }

    if let Some(v) = properties.get("condition_expression") {
        if let Some(s) = v.as_str() {
            let normalized = s.trim().to_ascii_lowercase();
            if normalized == "true" {
                return ASTNode::I64Const(1);
            }
            if normalized == "false" {
                return ASTNode::I64Const(0);
            }
        }
    }

    ASTNode::I64Const(0)
}

fn property_to_i64_expr(value: Option<&serde_json::Value>) -> ASTNode {
    let Some(value) = value else {
        return ASTNode::I64Const(0);
    };

    if let Some(v) = value.as_i64() {
        return ASTNode::I64Const(v);
    }
    if let Some(v) = value.as_u64() {
        return ASTNode::I64Const(i64::try_from(v).unwrap_or(i64::MAX));
    }
    if let Some(v) = value.as_bool() {
        return ASTNode::I64Const(if v { 1 } else { 0 });
    }
    if let Some(v) = value.as_str() {
        return ASTNode::I64Const(hash_string_to_i64(v));
    }
    ASTNode::I64Const(0)
}

fn hash_string_to_i64(input: &str) -> i64 {
    let digest = Sha256::digest(input.as_bytes());
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&digest[..8]);
    i64::from_be_bytes(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Connection, Port, Position, ValueType, VisualGraph, VisualNode};
    use uuid::Uuid;

    #[test]
    fn test_from_graph_ir_rejects_unsupported_node_type() {
        let mut graph = VisualGraph::new("unsupported-node");
        graph.add_node(VisualNode::new(
            Uuid::new_v4(),
            "Start",
            Position::new(0.0, 0.0),
        ));
        graph.add_node(VisualNode::new(
            Uuid::new_v4(),
            "UnknownNodeType",
            Position::new(150.0, 0.0),
        ));

        let ir = GraphIR::from_visual_graph(&graph);
        let err = AST::from_graph_ir(&ir).unwrap_err();

        assert!(err.contains("UnknownNodeType"));
        assert!(err.contains("not currently compilable"));
    }

    #[test]
    fn test_baals_runtime_nodes_compile_to_imported_calls() {
        let start_id = Uuid::new_v4();
        let sender_id = Uuid::new_v4();
        let contract_id_id = Uuid::new_v4();
        let timestamp_id = Uuid::new_v4();
        let height_id = Uuid::new_v4();
        let emit_id = Uuid::new_v4();
        let hash_id = Uuid::new_v4();
        let call_id = Uuid::new_v4();
        let read_call_result_id = Uuid::new_v4();
        let transfer_id = Uuid::new_v4();
        let revert_id = Uuid::new_v4();

        let start = VisualNode::new(start_id, "Start", Position::new(0.0, 0.0))
            .with_outputs(vec![Port::new("flow_out", "Flow Out", ValueType::Flow)]);

        let get_sender = VisualNode::new(sender_id, "GetSender", Position::new(150.0, 0.0))
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required()
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("sender", "Sender", ValueType::String),
            ]);

        let get_contract_id =
            VisualNode::new(contract_id_id, "GetContractId", Position::new(300.0, 0.0))
                .with_inputs(vec![
                    Port::new("flow_in", "Flow In", ValueType::Flow).required()
                ])
                .with_outputs(vec![
                    Port::new("flow_out", "Flow Out", ValueType::Flow),
                    Port::new("contract_id", "Contract ID", ValueType::String),
                ]);

        let get_timestamp =
            VisualNode::new(timestamp_id, "GetBlockTimestamp", Position::new(450.0, 0.0))
                .with_inputs(vec![
                    Port::new("flow_in", "Flow In", ValueType::Flow).required()
                ])
                .with_outputs(vec![
                    Port::new("flow_out", "Flow Out", ValueType::Flow),
                    Port::new("timestamp", "Timestamp", ValueType::Integer),
                ]);

        let get_height = VisualNode::new(height_id, "GetBlockHeight", Position::new(600.0, 0.0))
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required()
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("height", "Height", ValueType::Integer),
            ]);

        let emit_event = VisualNode::new(emit_id, "EmitEvent", Position::new(750.0, 0.0))
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required()
            ])
            .with_outputs(vec![Port::new("flow_out", "Flow Out", ValueType::Flow)])
            .with_property("event_name", serde_json::json!("UserUpdated"));

        let hash_sha256 = VisualNode::new(hash_id, "HashSha256", Position::new(900.0, 0.0))
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required()
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("hash", "Hash", ValueType::Bytes),
            ])
            .with_property("input", serde_json::json!("payload"));

        let call_contract = VisualNode::new(call_id, "CallContract", Position::new(1050.0, 0.0))
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required()
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("success", "Success", ValueType::Boolean),
                Port::new("output", "Output", ValueType::Any),
            ])
            .with_property("contract_address", serde_json::json!("0xabc"))
            .with_property("method", serde_json::json!("set_value"))
            .with_property("arguments", serde_json::json!([1, 2, 3]));

        let read_call_result = VisualNode::new(
            read_call_result_id,
            "ReadCallResult",
            Position::new(1200.0, 0.0),
        )
        .with_inputs(vec![
            Port::new("flow_in", "Flow In", ValueType::Flow).required()
        ])
        .with_outputs(vec![
            Port::new("flow_out", "Flow Out", ValueType::Flow),
            Port::new("value", "Value", ValueType::Any),
        ])
        .with_property("field_name", serde_json::json!("value"));

        let transfer_value =
            VisualNode::new(transfer_id, "TransferValue", Position::new(1350.0, 0.0))
                .with_inputs(vec![
                    Port::new("flow_in", "Flow In", ValueType::Flow).required()
                ])
                .with_outputs(vec![
                    Port::new("flow_out", "Flow Out", ValueType::Flow),
                    Port::new("success", "Success", ValueType::Boolean),
                ])
                .with_property("recipient", serde_json::json!("0xdef"))
                .with_property("amount", serde_json::json!(100));

        let revert = VisualNode::new(revert_id, "Revert", Position::new(1500.0, 0.0))
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required()
            ])
            .with_property("reason", serde_json::json!("stop"));

        let mut graph = VisualGraph::new("baals-runtime-compilation");
        graph.add_node(start);
        graph.add_node(get_sender);
        graph.add_node(get_contract_id);
        graph.add_node(get_timestamp);
        graph.add_node(get_height);
        graph.add_node(emit_event);
        graph.add_node(hash_sha256);
        graph.add_node(call_contract);
        graph.add_node(read_call_result);
        graph.add_node(transfer_value);
        graph.add_node(revert);

        graph.add_connection(Connection::new(
            Uuid::new_v4(),
            start_id,
            "flow_out",
            sender_id,
            "flow_in",
        ));
        graph.add_connection(Connection::new(
            Uuid::new_v4(),
            sender_id,
            "flow_out",
            contract_id_id,
            "flow_in",
        ));
        graph.add_connection(Connection::new(
            Uuid::new_v4(),
            contract_id_id,
            "flow_out",
            timestamp_id,
            "flow_in",
        ));
        graph.add_connection(Connection::new(
            Uuid::new_v4(),
            timestamp_id,
            "flow_out",
            height_id,
            "flow_in",
        ));
        graph.add_connection(Connection::new(
            Uuid::new_v4(),
            height_id,
            "flow_out",
            emit_id,
            "flow_in",
        ));
        graph.add_connection(Connection::new(
            Uuid::new_v4(),
            emit_id,
            "flow_out",
            hash_id,
            "flow_in",
        ));
        graph.add_connection(Connection::new(
            Uuid::new_v4(),
            hash_id,
            "flow_out",
            call_id,
            "flow_in",
        ));
        graph.add_connection(Connection::new(
            Uuid::new_v4(),
            call_id,
            "flow_out",
            read_call_result_id,
            "flow_in",
        ));
        graph.add_connection(Connection::new(
            Uuid::new_v4(),
            call_id,
            "output",
            read_call_result_id,
            "result_object",
        ));
        graph.add_connection(Connection::new(
            Uuid::new_v4(),
            read_call_result_id,
            "flow_out",
            transfer_id,
            "flow_in",
        ));
        graph.add_connection(Connection::new(
            Uuid::new_v4(),
            transfer_id,
            "flow_out",
            revert_id,
            "flow_in",
        ));

        let ir = GraphIR::from_visual_graph(&graph);
        let ast = AST::from_graph_ir(&ir).expect("BaaLS runtime nodes should be compilable");

        let expected_imports = [
            ("baals".to_string(), "baals_get_sender".to_string()),
            ("baals".to_string(), "baals_get_contract_id".to_string()),
            ("baals".to_string(), "baals_get_block_timestamp".to_string()),
            ("baals".to_string(), "baals_get_block_height".to_string()),
            ("baals".to_string(), "baals_emit_event".to_string()),
            ("baals".to_string(), "baals_hash_sha256".to_string()),
            ("baals".to_string(), "baals_call_contract".to_string()),
            ("baals".to_string(), "baals_read_call_result".to_string()),
            ("baals".to_string(), "baals_transfer_value".to_string()),
            ("baals".to_string(), "baals_revert".to_string()),
        ];

        for import in expected_imports {
            assert!(
                ast.imports.contains(&import),
                "Expected import {:?} to be registered",
                import
            );
        }
    }

    #[test]
    fn test_decode_proof_folds_constant_proof_json_into_output_expressions() {
        let start_id = Uuid::new_v4();
        let decode_id = Uuid::new_v4();
        let start = VisualNode::new(start_id, "Start", Position::new(0.0, 0.0))
            .with_outputs(vec![Port::new("flow_out", "Flow Out", ValueType::Flow)]);
        let decode = VisualNode::new(decode_id, "DecodeProof", Position::new(200.0, 0.0))
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required()
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("chain_id", "Chain ID", ValueType::String),
                Port::new("address", "Address", ValueType::String),
                Port::new("dormant_since_block", "Dormant Since Block", ValueType::Integer),
            ])
            .with_property(
                "proof_json",
                serde_json::json!(
                    r#"{"chain_id":"bitcoin-light","address":"bc1qexample","dormant_since_block":800000}"#
                ),
            );

        let add_id = Uuid::new_v4();
        let add = VisualNode::new(add_id, "Add", Position::new(400.0, 0.0))
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("a", "A", ValueType::Integer),
                Port::new("b", "B", ValueType::Integer),
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("result", "Result", ValueType::Integer),
            ])
            .with_property("b", serde_json::json!(1));

        let mut graph = VisualGraph::new("decode-proof");
        graph.add_node(start);
        graph.add_node(decode);
        graph.add_node(add);
        graph.add_connection(Connection::new(
            Uuid::new_v4(),
            start_id,
            "flow_out",
            decode_id,
            "flow_in",
        ));
        graph.add_connection(Connection::new(
            Uuid::new_v4(),
            decode_id,
            "flow_out",
            add_id,
            "flow_in",
        ));
        graph.add_connection(Connection::new(
            Uuid::new_v4(),
            decode_id,
            "dormant_since_block",
            add_id,
            "a",
        ));

        let ir = GraphIR::from_visual_graph(&graph);
        let ast = AST::from_graph_ir(&ir).unwrap();
        assert!(ast.imports.is_empty());
        let decode_node = ast
            .body
            .iter()
            .find(|node| matches!(node, ASTNode::Nop))
            .expect("DecodeProof lowers to a compile-time fold (Nop)");
        let _ = decode_node;
        assert!(
            ast.body.iter().any(|node| matches!(
                node,
                ASTNode::I64BinOp {
                    op: I64BinOpKind::Add,
                    left,
                    right,
                } if matches!(left.as_ref(), ASTNode::I64Const(800000))
                    && matches!(right.as_ref(), ASTNode::I64Const(1))
            )),
            "decoded dormant_since_block should flow into the Add node: {:?}",
            ast.body
        );
    }

    #[test]
    fn test_decode_proof_requires_a_constant_proof_json_property() {
        let start_id = Uuid::new_v4();
        let decode_id = Uuid::new_v4();
        let mut graph = VisualGraph::new("decode-proof-missing");
        graph.add_node(
            VisualNode::new(start_id, "Start", Position::new(0.0, 0.0))
                .with_outputs(vec![Port::new("flow_out", "Flow Out", ValueType::Flow)]),
        );
        graph.add_node(
            VisualNode::new(decode_id, "DecodeProof", Position::new(200.0, 0.0))
                .with_inputs(vec![
                    Port::new("flow_in", "Flow In", ValueType::Flow).required()
                ])
                .with_outputs(vec![
                    Port::new("flow_out", "Flow Out", ValueType::Flow),
                    Port::new("chain_id", "Chain ID", ValueType::String),
                ]),
        );
        let ir = GraphIR::from_visual_graph(&graph);
        let err = AST::from_graph_ir(&ir).unwrap_err();
        assert!(err.contains("proof_json"), "{}", err);
    }

    #[test]
    fn test_decode_proof_with_connected_proof_json_is_refused() {
        let hash_id = Uuid::new_v4();
        let decode_id = Uuid::new_v4();
        let mut graph = VisualGraph::new("decode-proof-dynamic");
        graph.add_node(
            VisualNode::new(hash_id, "HashSha256", Position::new(0.0, 0.0))
                .with_outputs(vec![
                    Port::new("flow_out", "Flow Out", ValueType::Flow),
                    Port::new("hash", "Hash", ValueType::Bytes),
                ])
                .with_property("input", serde_json::json!("payload")),
        );
        graph.add_node(
            VisualNode::new(decode_id, "DecodeProof", Position::new(200.0, 0.0))
                .with_inputs(vec![
                    Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                    Port::new("proof_json", "Proof JSON", ValueType::String),
                ])
                .with_outputs(vec![
                    Port::new("flow_out", "Flow Out", ValueType::Flow),
                    Port::new("chain_id", "Chain ID", ValueType::String),
                ]),
        );
        graph.add_connection(Connection::new(
            Uuid::new_v4(),
            hash_id,
            "hash",
            decode_id,
            "proof_json",
        ));

        let ir = GraphIR::from_visual_graph(&graph);
        let err = AST::from_graph_ir(&ir).unwrap_err();
        assert!(err.contains("runtime proof JSON decoding"), "{}", err);
    }

    #[test]
    fn test_verify_signature_rejects_non_hex_signature_property() {
        let verify_id = Uuid::new_v4();
        let mut graph = VisualGraph::new("verify-signature-bad-hex");
        graph.add_node(
            VisualNode::new(verify_id, "VerifySignature", Position::new(0.0, 0.0))
                .with_outputs(vec![
                    Port::new("flow_out", "Flow Out", ValueType::Flow),
                    Port::new("result", "Result", ValueType::Boolean),
                ])
                .with_property("signature", serde_json::json!("not-hex"))
                .with_property("public_key", serde_json::json!("aabb")),
        );

        let ir = GraphIR::from_visual_graph(&graph);
        let err = AST::from_graph_ir(&ir).unwrap_err();
        assert!(err.contains("hex-encoded"), "{}", err);
    }

    #[test]
    fn test_verify_signature_lowers_to_byte_constants() {
        let start_id = Uuid::new_v4();
        let verify_id = Uuid::new_v4();
        let start = VisualNode::new(start_id, "Start", Position::new(0.0, 0.0))
            .with_outputs(vec![Port::new("flow_out", "Flow Out", ValueType::Flow)]);
        let verify = VisualNode::new(verify_id, "VerifySignature", Position::new(200.0, 0.0))
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required()
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("result", "Result", ValueType::Boolean),
            ])
            .with_property("message", serde_json::json!("hello"))
            .with_property("signature", serde_json::json!("00ff"))
            .with_property("public_key", serde_json::json!("aabb"));

        let mut graph = VisualGraph::new("verify-signature");
        graph.add_node(start);
        graph.add_node(verify);
        graph.add_connection(Connection::new(
            Uuid::new_v4(),
            start_id,
            "flow_out",
            verify_id,
            "flow_in",
        ));

        let ir = GraphIR::from_visual_graph(&graph);
        let ast = AST::from_graph_ir(&ir).unwrap();
        assert!(ast.imports.is_empty(), "crypto i64 imports are retired");
        match &ast.body[1] {
            ASTNode::VerifySignature {
                message,
                signature,
                public_key,
            } => {
                assert!(matches!(message.as_ref(), ASTNode::BytesConst(b) if b == b"hello"));
                assert!(matches!(signature.as_ref(), ASTNode::BytesConst(b) if b == &[0x00, 0xff]));
                assert!(
                    matches!(public_key.as_ref(), ASTNode::BytesConst(b) if b == &[0xaa, 0xbb])
                );
            }
            other => panic!("expected VerifySignature AST node, got {:?}", other),
        }
    }

    #[test]
    fn test_chrono_resurgence_nodes_compile_to_imported_calls() {
        let mut graph = VisualGraph::new("extended-node-families");
        graph.add_node(VisualNode::new(
            Uuid::new_v4(),
            "Start",
            Position::new(0.0, 0.0),
        ));

        let node_types = [
            "FetchChronoBlock",
            "FetchCheckpoint",
            "VerifyChronoProof",
            "ExtractChronoEvent",
            "ExtractTxBySender",
            "ExtractTxByRecipient",
            "VerifyArchiveRange",
            "CheckTokenAge",
            "CheckTokenActivityWindow",
            "CheckLiquidityDormancy",
            "CheckGovernanceDormancy",
            "CalculateDormancyScore",
            "NormalizeDeadCoinRisk",
            "GenerateDormancyProof",
            "EmitDormancyOracleResult",
        ];

        for (idx, node_type) in node_types.iter().enumerate() {
            graph.add_node(VisualNode::new(
                Uuid::new_v4(),
                *node_type,
                Position::new((idx as f64 + 1.0) * 120.0, 0.0),
            ));
        }

        let ir = GraphIR::from_visual_graph(&graph);
        let ast = AST::from_graph_ir(&ir)
            .expect("Crypto/ChronoNode/Resurgence nodes should be compilable");

        let expected_imports = [
            (
                "chrononode".to_string(),
                "chrononode_fetch_block".to_string(),
            ),
            (
                "chrononode".to_string(),
                "chrononode_fetch_checkpoint".to_string(),
            ),
            (
                "chrononode".to_string(),
                "chrononode_verify_proof".to_string(),
            ),
            (
                "chrononode".to_string(),
                "chrononode_extract_event".to_string(),
            ),
            (
                "chrononode".to_string(),
                "chrononode_extract_tx_by_sender".to_string(),
            ),
            (
                "chrononode".to_string(),
                "chrononode_extract_tx_by_recipient".to_string(),
            ),
            (
                "chrononode".to_string(),
                "chrononode_verify_archive_range".to_string(),
            ),
            (
                "resurgence".to_string(),
                "resurgence_check_token_age".to_string(),
            ),
            (
                "resurgence".to_string(),
                "resurgence_check_token_activity_window".to_string(),
            ),
            (
                "resurgence".to_string(),
                "resurgence_check_liquidity_dormancy".to_string(),
            ),
            (
                "resurgence".to_string(),
                "resurgence_check_governance_dormancy".to_string(),
            ),
            (
                "resurgence".to_string(),
                "resurgence_calculate_dormancy_score".to_string(),
            ),
            (
                "resurgence".to_string(),
                "resurgence_normalize_dead_coin_risk".to_string(),
            ),
            (
                "resurgence".to_string(),
                "resurgence_generate_dormancy_proof".to_string(),
            ),
            (
                "resurgence".to_string(),
                "resurgence_emit_dormancy_oracle_result".to_string(),
            ),
        ];

        for import in expected_imports {
            assert!(
                ast.imports.contains(&import),
                "Expected import {:?} to be registered",
                import
            );
        }
    }

    #[test]
    fn test_read_storage_value_connection_resolves_to_call_expression() {
        let start_id = Uuid::new_v4();
        let read_id = Uuid::new_v4();
        let add_id = Uuid::new_v4();
        let end_id = Uuid::new_v4();

        let start = VisualNode::new(start_id, "Start", Position::new(0.0, 0.0))
            .with_outputs(vec![Port::new("flow_out", "Flow Out", ValueType::Flow)]);

        let read = VisualNode::new(read_id, "ReadStorage", Position::new(200.0, 0.0))
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("key", "Key", ValueType::String).required(),
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("value", "Value", ValueType::Any),
            ])
            .with_property("key", serde_json::json!("stored_value"));

        let add = VisualNode::new(add_id, "Add", Position::new(400.0, 0.0))
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("a", "A", ValueType::Integer).required(),
                Port::new("b", "B", ValueType::Integer).required(),
            ])
            .with_outputs(vec![
                Port::new("flow_out", "Flow Out", ValueType::Flow),
                Port::new("result", "Result", ValueType::Integer),
            ])
            .with_property("b", serde_json::json!(5));

        let end =
            VisualNode::new(end_id, "End", Position::new(600.0, 0.0)).with_inputs(vec![Port::new(
                "flow_in",
                "Flow In",
                ValueType::Flow,
            )
            .required()]);

        let mut graph = VisualGraph::new("read-into-add");
        graph.add_node(start);
        graph.add_node(read);
        graph.add_node(add);
        graph.add_node(end);

        graph.add_connection(Connection::new(
            Uuid::new_v4(),
            start_id,
            "flow_out",
            read_id,
            "flow_in",
        ));
        graph.add_connection(Connection::new(
            Uuid::new_v4(),
            read_id,
            "flow_out",
            add_id,
            "flow_in",
        ));
        graph.add_connection(Connection::new(
            Uuid::new_v4(),
            read_id,
            "value",
            add_id,
            "a",
        ));
        graph.add_connection(Connection::new(
            Uuid::new_v4(),
            add_id,
            "flow_out",
            end_id,
            "flow_in",
        ));

        let ir = GraphIR::from_visual_graph(&graph);
        let ast = AST::from_graph_ir(&ir).expect("AST lowering should succeed");

        let mut found_connected_add = false;
        for node in ast.body {
            if let ASTNode::I64BinOp { op, left, right } = node {
                if op == I64BinOpKind::Add {
                    let left_ok = matches!(
                        left.as_ref(),
                        ASTNode::Call {
                            import_module,
                            import_name,
                            ..
                        } if import_module == "baals" && import_name == "baals_read_storage"
                    );
                    let right_ok = matches!(right.as_ref(), ASTNode::I64Const(5));
                    if left_ok && right_ok {
                        found_connected_add = true;
                        break;
                    }
                }
            }
        }

        assert!(
            found_connected_add,
            "Expected Add node to consume ReadStorage.value expression"
        );
    }

    #[test]
    fn test_if_branch_produces_guarded_write_storage_calls() {
        let start_id = Uuid::new_v4();
        let if_id = Uuid::new_v4();
        let write_true_id = Uuid::new_v4();
        let write_false_id = Uuid::new_v4();
        let end_id = Uuid::new_v4();

        let start = VisualNode::new(start_id, "Start", Position::new(0.0, 0.0))
            .with_outputs(vec![Port::new("flow_out", "Flow Out", ValueType::Flow)]);

        let if_node = VisualNode::new(if_id, "If", Position::new(100.0, 0.0))
            .with_inputs(vec![
                Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                Port::new("condition", "Condition", ValueType::Boolean).required(),
            ])
            .with_outputs(vec![
                Port::new("true_flow", "True Flow", ValueType::Flow),
                Port::new("false_flow", "False Flow", ValueType::Flow),
            ])
            .with_property("condition", serde_json::json!(true));

        let write_true =
            VisualNode::new(write_true_id, "WriteStorage", Position::new(250.0, -60.0))
                .with_inputs(vec![
                    Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                    Port::new("key", "Key", ValueType::String).required(),
                    Port::new("value", "Value", ValueType::Any).required(),
                ])
                .with_outputs(vec![Port::new("flow_out", "Flow Out", ValueType::Flow)])
                .with_property("key", serde_json::json!("branch_result"))
                .with_property("value", serde_json::json!("true_path"));

        let write_false =
            VisualNode::new(write_false_id, "WriteStorage", Position::new(250.0, 60.0))
                .with_inputs(vec![
                    Port::new("flow_in", "Flow In", ValueType::Flow).required(),
                    Port::new("key", "Key", ValueType::String).required(),
                    Port::new("value", "Value", ValueType::Any).required(),
                ])
                .with_outputs(vec![Port::new("flow_out", "Flow Out", ValueType::Flow)])
                .with_property("key", serde_json::json!("branch_result"))
                .with_property("value", serde_json::json!("false_path"));

        let end =
            VisualNode::new(end_id, "End", Position::new(400.0, 0.0)).with_inputs(vec![Port::new(
                "flow_in",
                "Flow In",
                ValueType::Flow,
            )
            .required()]);

        let mut graph = VisualGraph::new("if-branching");
        graph.add_node(start);
        graph.add_node(if_node);
        graph.add_node(write_true);
        graph.add_node(write_false);
        graph.add_node(end);

        graph.add_connection(Connection::new(
            Uuid::new_v4(),
            start_id,
            "flow_out",
            if_id,
            "flow_in",
        ));
        graph.add_connection(Connection::new(
            Uuid::new_v4(),
            if_id,
            "true_flow",
            write_true_id,
            "flow_in",
        ));
        graph.add_connection(Connection::new(
            Uuid::new_v4(),
            if_id,
            "false_flow",
            write_false_id,
            "flow_in",
        ));
        graph.add_connection(Connection::new(
            Uuid::new_v4(),
            write_true_id,
            "flow_out",
            end_id,
            "flow_in",
        ));
        graph.add_connection(Connection::new(
            Uuid::new_v4(),
            write_false_id,
            "flow_out",
            end_id,
            "flow_in",
        ));

        let ir = GraphIR::from_visual_graph(&graph);
        let ast = AST::from_graph_ir(&ir).expect("AST lowering for If branching should succeed");

        let guarded_writes = ast
            .body
            .iter()
            .filter(|n| {
                matches!(
                    n,
                    ASTNode::IfElse {
                        true_body,
                        false_body,
                        ..
                    } if true_body.iter().any(|b| matches!(b, ASTNode::Call { import_name, .. } if import_name == "baals_write_storage"))
                        && false_body.is_empty()
                )
            })
            .count();

        assert_eq!(
            guarded_writes, 2,
            "Expected two guarded WriteStorage calls under If branching"
        );
    }
}
