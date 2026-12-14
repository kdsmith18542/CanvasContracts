//! Shared parsing for `DormancyProof` JSON payloads.
//!
//! Used by both the `DecodeProof` simulation node and the compile-time
//! `DecodeProof` folding in the compiler so the two never disagree. The parser
//! accepts a JSON object with string `chain_id`, string `address` and unsigned
//! integer `dormant_since_block` (extra fields are ignored) and returns typed
//! errors for anything else. It never panics on arbitrary input.

use crate::error::{CanvasError, CanvasResult};
use std::fmt;

/// Fields of a `DormancyProof` JSON payload that Canvas Contracts consumes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DormancyProof {
    pub chain_id: String,
    pub address: String,
    pub dormant_since_block: u64,
}

/// Why a proof JSON payload was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProofJsonError {
    InvalidJson(String),
    NotAnObject,
    MissingStringField(&'static str),
    MissingIntegerField(&'static str),
}

impl fmt::Display for ProofJsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProofJsonError::InvalidJson(message) => write!(f, "invalid proof JSON: {message}"),
            ProofJsonError::NotAnObject => write!(f, "proof JSON must be an object"),
            ProofJsonError::MissingStringField(field) => {
                write!(f, "missing string field '{field}'")
            }
            ProofJsonError::MissingIntegerField(field) => {
                write!(f, "missing integer field '{field}'")
            }
        }
    }
}

impl std::error::Error for ProofJsonError {}

/// Parses a `DormancyProof` JSON payload.
pub fn parse_dormancy_proof(proof_json: &str) -> Result<DormancyProof, ProofJsonError> {
    let decoded: serde_json::Value = serde_json::from_str(proof_json)
        .map_err(|error| ProofJsonError::InvalidJson(error.to_string()))?;
    let object = decoded.as_object().ok_or(ProofJsonError::NotAnObject)?;
    let chain_id = object
        .get("chain_id")
        .and_then(|value| value.as_str())
        .ok_or(ProofJsonError::MissingStringField("chain_id"))?;
    let address = object
        .get("address")
        .and_then(|value| value.as_str())
        .ok_or(ProofJsonError::MissingStringField("address"))?;
    let dormant_since_block = object
        .get("dormant_since_block")
        .and_then(|value| value.as_u64())
        .ok_or(ProofJsonError::MissingIntegerField("dormant_since_block"))?;
    Ok(DormancyProof {
        chain_id: chain_id.to_string(),
        address: address.to_string(),
        dormant_since_block,
    })
}

/// Parses a proof payload for node execution, mapping errors to `CanvasError::Node`.
pub fn parse_dormancy_proof_node(proof_json: &str) -> CanvasResult<DormancyProof> {
    parse_dormancy_proof(proof_json).map_err(|error| {
        CanvasError::Node(match error {
            ProofJsonError::InvalidJson(message) => format!("Invalid proof JSON: {message}"),
            ProofJsonError::NotAnObject => "Proof JSON must be an object".to_string(),
            ProofJsonError::MissingStringField(field) => {
                format!("Proof is missing string field '{field}'")
            }
            ProofJsonError::MissingIntegerField(field) => {
                format!("Proof is missing integer field '{field}'")
            }
        })
    })
}
