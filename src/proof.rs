//! Shared parsing for `DormancyProof` JSON payloads.
//!
//! Used by both the `DecodeProof` simulation node and the compile-time
//! `DecodeProof` folding in the compiler so the two never disagree. The parser
//! accepts a JSON object with string `chain_id`, string `address` and unsigned
//! integer `dormant_since_block` (extra fields are ignored) and returns typed
//! errors for anything else. It never panics on arbitrary input.

use crate::error::{CanvasError, CanvasResult};
use sha2::{Digest, Sha256};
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
    InvalidField(String),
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
            ProofJsonError::InvalidField(message) => write!(f, "invalid proof field: {message}"),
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
            ProofJsonError::InvalidField(message) => {
                format!("Proof has an invalid field: {message}")
            }
        })
    })
}

/// Full ChronoNode `DormancyProof` document (v1/v2, ed25519 or SP1).
///
/// This mirrors `chrononode_core::DormancyProof` and is used for operator
/// signature verification and evidence validation. `parse_dormancy_proof`
/// stays intentionally narrow for the `DecodeProof` graph node; this type
/// keeps all fields needed to verify a proof from ChronoNode.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ChronoDormancyProof {
    pub version: String,
    pub chain_id: String,
    pub address: String,
    pub dormant_since_block: u64,
    pub current_block: u64,
    pub threshold_blocks: u64,
    #[serde(default)]
    pub signer_pubkey: Option<String>,
    #[serde(default)]
    pub signature: Option<String>,
    #[serde(default)]
    pub evm_wallet: Option<String>,
    #[serde(default)]
    pub claim_type: u8,
    #[serde(default = "default_chrono_proof_type")]
    pub proof_type: String,
    #[serde(default)]
    pub zk_proof: Option<String>,
    #[serde(default)]
    pub zk_proof_bincode: Option<String>,
    #[serde(default)]
    pub public_inputs: Option<String>,
    #[serde(default)]
    pub confidence_tier: u8,
    #[serde(default)]
    pub zk_proof_version: u8,
    #[serde(default)]
    pub checkpoint: Option<serde_json::Value>,
    #[serde(default)]
    pub checkpoint_signature: Option<String>,
    #[serde(default)]
    pub source_address_hash: Option<String>,
    #[serde(default)]
    pub proof_hash_v2: Option<String>,
    #[serde(default)]
    pub activity_proof: Option<Vec<String>>,
}

fn default_chrono_proof_type() -> String {
    "ed25519".to_string()
}

impl ChronoDormancyProof {
    /// Parses a full ChronoNode dormancy proof JSON document (or a
    /// `{"proof": {...}}` response envelope).
    pub fn parse(json: &str) -> Result<Self, ProofJsonError> {
        let value: serde_json::Value = serde_json::from_str(json)
            .map_err(|error| ProofJsonError::InvalidJson(error.to_string()))?;
        Self::from_value(value)
    }

    pub fn from_value(value: serde_json::Value) -> Result<Self, ProofJsonError> {
        if !value.is_object() {
            return Err(ProofJsonError::NotAnObject);
        }
        let value = if let Some(object) = value.as_object() {
            if object.len() == 1 {
                object.get("proof").cloned().unwrap_or(value)
            } else {
                value
            }
        } else {
            value
        };
        if !value.is_object() {
            return Err(ProofJsonError::NotAnObject);
        }
        serde_json::from_value(value)
            .map_err(|error| ProofJsonError::InvalidField(error.to_string()))
    }

    /// Canonical ed25519 message signed by the ChronoNode operator:
    /// `version:chain_id:address:dormant_since_block:current_block:threshold_blocks`
    /// with the three block heights as big-endian u64 bytes.
    pub fn signing_message(&self) -> Vec<u8> {
        let mut message = Vec::new();
        message.extend_from_slice(self.version.as_bytes());
        message.push(b':');
        message.extend_from_slice(self.chain_id.as_bytes());
        message.push(b':');
        message.extend_from_slice(self.address.as_bytes());
        message.push(b':');
        message.extend_from_slice(&self.dormant_since_block.to_be_bytes());
        message.extend_from_slice(&self.current_block.to_be_bytes());
        message.extend_from_slice(&self.threshold_blocks.to_be_bytes());
        message
    }

    /// True when the dormancy window satisfies the proof's threshold.
    pub fn meets_dormancy_threshold(&self) -> bool {
        self.current_block >= self.dormant_since_block
            && self.current_block.saturating_sub(self.dormant_since_block) >= self.threshold_blocks
    }

    /// True when the proof has both a signer public key and a signature.
    pub fn has_operator_signature(&self) -> bool {
        self.signer_pubkey.is_some() && self.signature.is_some()
    }

    /// Verifies the ChronoNode operator ed25519 signature over the canonical
    /// dormancy message. Returns false when unsigned, malformed or invalid.
    pub fn verify_operator_signature(&self) -> bool {
        use ed25519_dalek::Verifier;
        let (Some(pubkey_hex), Some(signature_hex)) = (&self.signer_pubkey, &self.signature) else {
            return false;
        };
        let Ok(pubkey_bytes) = hex::decode(pubkey_hex) else {
            return false;
        };
        let Ok(signature_bytes) = hex::decode(signature_hex) else {
            return false;
        };
        let Ok(pubkey): Result<[u8; 32], _> = pubkey_bytes.as_slice().try_into() else {
            return false;
        };
        let Ok(signature) = ed25519_dalek::Signature::from_slice(&signature_bytes) else {
            return false;
        };
        let Ok(verifying_key) = ed25519_dalek::VerifyingKey::from_bytes(&pubkey) else {
            return false;
        };
        verifying_key
            .verify(&self.signing_message(), &signature)
            .is_ok()
    }

    pub fn is_sp1(&self) -> bool {
        self.proof_type == "sp1_groth16"
    }

    pub fn is_v2(&self) -> bool {
        self.zk_proof_version == 2
    }
}

/// ChronoNode block Merkle proof (`chrononode-proof-v1`), matching
/// `chrononode_core::proof::ProofJson`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ChronoBlockProof {
    pub version: String,
    pub chain_id: String,
    pub height: u64,
    pub block_hash: String,
    pub storage_backend: String,
    pub storage_pointer: String,
    pub checkpoint: ChronoProofCheckpoint,
    pub proof: Vec<ChronoProofSibling>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ChronoProofCheckpoint {
    pub checkpoint_id: String,
    pub start_height: u64,
    pub end_height: u64,
    pub root: String,
    #[serde(default)]
    pub signer_pubkey: Option<String>,
    #[serde(default)]
    pub signature: Option<String>,
    #[serde(default)]
    pub anchored_chain_id: Option<String>,
    #[serde(default)]
    pub anchored_tx_hash: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ChronoProofSibling {
    pub position: String,
    pub hash: String,
}

const BLOCK_LEAF_TAG: &[u8] = b"chrononode:v1:block";

impl ChronoBlockProof {
    /// Parses a block proof JSON document (or a `{"proof": {...}}` envelope).
    pub fn parse(json: &str) -> Result<Self, ProofJsonError> {
        let value: serde_json::Value = serde_json::from_str(json)
            .map_err(|error| ProofJsonError::InvalidJson(error.to_string()))?;
        Self::from_value(value)
    }

    pub fn from_value(value: serde_json::Value) -> Result<Self, ProofJsonError> {
        if !value.is_object() {
            return Err(ProofJsonError::NotAnObject);
        }
        let value = if let Some(object) = value.as_object() {
            if object.len() == 1 {
                object.get("proof").cloned().unwrap_or(value)
            } else {
                value
            }
        } else {
            value
        };
        if !value.is_object() {
            return Err(ProofJsonError::NotAnObject);
        }
        serde_json::from_value(value)
            .map_err(|error| ProofJsonError::InvalidField(error.to_string()))
    }

    fn leaf_hash(&self) -> Option<[u8; 32]> {
        let block_hash = hex::decode(&self.block_hash).ok()?;
        let chain_len = u16::try_from(self.chain_id.len()).ok()?;
        let backend_len = u16::try_from(self.storage_backend.len()).ok()?;
        let pointer_len = u16::try_from(self.storage_pointer.len()).ok()?;
        let tag_len = u16::try_from(BLOCK_LEAF_TAG.len()).ok()?;
        let mut hasher = Sha256::default();
        hasher.update(tag_len.to_be_bytes());
        hasher.update(BLOCK_LEAF_TAG);
        hasher.update(chain_len.to_be_bytes());
        hasher.update(self.chain_id.as_bytes());
        hasher.update(self.height.to_be_bytes());
        hasher.update(&block_hash);
        hasher.update(backend_len.to_be_bytes());
        hasher.update(self.storage_backend.as_bytes());
        hasher.update(pointer_len.to_be_bytes());
        hasher.update(self.storage_pointer.as_bytes());
        Some(hasher.finalize().into())
    }

    /// Verifies the leaf hash, Merkle path and optional checkpoint ed25519
    /// signature (over the 32-byte checkpoint root) exactly as ChronoNode's
    /// `verify_proof_json` does.
    pub fn verify(&self) -> bool {
        if self.version != "chrononode-proof-v1" {
            return false;
        }
        let Some(mut current) = self.leaf_hash() else {
            return false;
        };
        let Ok(root_bytes) = hex::decode(&self.checkpoint.root) else {
            return false;
        };
        let Ok(root): Result<[u8; 32], _> = root_bytes.as_slice().try_into() else {
            return false;
        };
        for sibling in &self.proof {
            let Ok(hash_bytes) = hex::decode(&sibling.hash) else {
                return false;
            };
            let Ok(hash): Result<[u8; 32], _> = hash_bytes.as_slice().try_into() else {
                return false;
            };
            let mut hasher = Sha256::default();
            match sibling.position.as_str() {
                "left" => {
                    hasher.update(hash);
                    hasher.update(current);
                }
                "right" => {
                    hasher.update(current);
                    hasher.update(hash);
                }
                _ => return false,
            }
            current = hasher.finalize().into();
        }
        if current != root {
            return false;
        }
        match (
            self.checkpoint.signer_pubkey.as_deref(),
            self.checkpoint.signature.as_deref(),
        ) {
            (None, None) => true,
            (Some(pubkey_hex), Some(signature_hex)) => {
                use ed25519_dalek::Verifier;
                let Ok(pubkey_bytes) = hex::decode(pubkey_hex) else {
                    return false;
                };
                let Ok(signature_bytes) = hex::decode(signature_hex) else {
                    return false;
                };
                let Ok(pubkey): Result<[u8; 32], _> = pubkey_bytes.as_slice().try_into() else {
                    return false;
                };
                let Ok(signature) = ed25519_dalek::Signature::from_slice(&signature_bytes) else {
                    return false;
                };
                let Ok(verifying_key) = ed25519_dalek::VerifyingKey::from_bytes(&pubkey) else {
                    return false;
                };
                verifying_key.verify(&root, &signature).is_ok()
            }
            _ => false,
        }
    }

    /// Returns the proof's block hash bytes when it is valid hex.
    pub fn block_hash_bytes(&self) -> Option<Vec<u8>> {
        hex::decode(&self.block_hash).ok()
    }
}

/// Chain id encoded as a Solidity `bytes32` (right-padded ASCII), matching
/// `chrononode_core::public_values::chain_id_bytes32`.
pub fn chain_id_bytes32(chain_id: &str) -> Result<[u8; 32], String> {
    let bytes = chain_id.as_bytes();
    if bytes.is_empty() {
        return Err("chain_id is empty".to_string());
    }
    if bytes.len() > 32 {
        return Err("chain_id is longer than 32 bytes".to_string());
    }
    if !chain_id.is_ascii() {
        return Err("chain_id must be ASCII".to_string());
    }
    let mut out = [0u8; 32];
    out[..bytes.len()].copy_from_slice(bytes);
    Ok(out)
}

/// Parses a `0x`-prefixed 20-byte EVM address; the zero address is refused
/// because Resurgence rejects it as a reward recipient.
pub fn parse_evm_address(address: &str) -> Result<[u8; 20], String> {
    let hex_part = address
        .strip_prefix("0x")
        .or_else(|| address.strip_prefix("0X"))
        .ok_or_else(|| "recipient must start with 0x".to_string())?;
    if hex_part.len() != 40 {
        return Err("recipient must be 20 bytes (40 hex characters)".to_string());
    }
    let mut out = [0u8; 20];
    hex::decode_to_slice(hex_part, &mut out)
        .map_err(|_| "recipient is not valid hex".to_string())?;
    if out == [0u8; 20] {
        return Err("recipient must not be the zero address".to_string());
    }
    Ok(out)
}

fn u64_word(value: u64) -> [u8; 32] {
    let mut word = [0u8; 32];
    word[24..].copy_from_slice(&value.to_be_bytes());
    word
}

/// ABI-encodes the v1 dormancy public values exactly as Resurgence's
/// `SP1DormancyVerifier.expectedPublicValues` does:
/// `abi.encode(bytes32 chainId, string walletAddress, uint64 dormantSinceBlock,
/// uint64 currentBlock, uint64 thresholdBlocks, address recipient)`.
pub fn encode_dormancy_public_values(
    chain_id: &str,
    wallet_address: &str,
    dormant_since_block: u64,
    current_block: u64,
    threshold_blocks: u64,
    recipient: &str,
) -> Result<Vec<u8>, String> {
    let chain = chain_id_bytes32(chain_id)?;
    let recipient = parse_evm_address(recipient)?;
    let wallet = wallet_address.as_bytes();
    if wallet.is_empty() {
        return Err("wallet address is empty".to_string());
    }
    const HEAD_WORDS: u64 = 6;
    let padded_len = wallet.len().div_ceil(32) * 32;
    let mut out = Vec::with_capacity(32 * 7 + padded_len);

    out.extend_from_slice(&chain);
    out.extend_from_slice(&u64_word(HEAD_WORDS * 32));
    out.extend_from_slice(&u64_word(dormant_since_block));
    out.extend_from_slice(&u64_word(current_block));
    out.extend_from_slice(&u64_word(threshold_blocks));
    let mut recipient_word = [0u8; 32];
    recipient_word[12..].copy_from_slice(&recipient);
    out.extend_from_slice(&recipient_word);

    out.extend_from_slice(&u64_word(wallet.len() as u64));
    out.extend_from_slice(wallet);
    out.resize(32 * 7 + padded_len, 0);
    Ok(out)
}

/// ABI-encodes the v2 checkpoint-anchored dormancy public values exactly as
/// Resurgence's `SP1DormancyVerifierV2.expectedPublicValuesV2` does.
#[allow(clippy::too_many_arguments)]
pub fn encode_dormancy_public_values_v2(
    chain_id: &str,
    wallet_address: &str,
    dormant_since_block: u64,
    current_block: u64,
    threshold_blocks: u64,
    recipient: &str,
    tip_hash: &[u8; 32],
    activity_root: &[u8; 32],
    last_activity: u64,
    first_seen: u64,
) -> Result<Vec<u8>, String> {
    let chain = chain_id_bytes32(chain_id)?;
    let recipient = parse_evm_address(recipient)?;
    let wallet = wallet_address.as_bytes();
    if wallet.is_empty() {
        return Err("wallet address is empty".to_string());
    }
    if wallet.len() > 128 {
        return Err("wallet address is longer than 128 bytes".to_string());
    }
    if tip_hash == &[0u8; 32] || activity_root == &[0u8; 32] {
        return Err("tip hash and activity root must be non-zero".to_string());
    }
    const HEAD_WORDS: u64 = 10;
    let padded_len = wallet.len().div_ceil(32) * 32;
    let mut out = Vec::with_capacity(32 * 11 + padded_len);

    out.extend_from_slice(&chain);
    out.extend_from_slice(&u64_word(HEAD_WORDS * 32));
    out.extend_from_slice(&u64_word(dormant_since_block));
    out.extend_from_slice(&u64_word(current_block));
    out.extend_from_slice(&u64_word(threshold_blocks));
    let mut recipient_word = [0u8; 32];
    recipient_word[12..].copy_from_slice(&recipient);
    out.extend_from_slice(&recipient_word);
    out.extend_from_slice(tip_hash);
    out.extend_from_slice(activity_root);
    out.extend_from_slice(&u64_word(last_activity));
    out.extend_from_slice(&u64_word(first_seen));

    out.extend_from_slice(&u64_word(wallet.len() as u64));
    out.extend_from_slice(wallet);
    out.resize(32 * 11 + padded_len, 0);
    Ok(out)
}
