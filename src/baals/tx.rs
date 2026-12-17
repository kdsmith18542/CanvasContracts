//! Signed BaaLS `ContractCall` transactions.
//!
//! State-changing contract calls must go through BaaLS's transaction pool
//! (`POST /api/v1/transactions`): only calls included in a block have their
//! storage writes and events applied to the ledger. This module builds the
//! transaction exactly as BaaLS's `Transaction::calculate_hash` and
//! `Transaction::sign` expect, and renders it in the node's serde JSON form.
//!
//! Hash preimage (BaaLS `types.rs`): `sender (32 bytes) || nonce u64 LE ||
//! timestamp u64 LE || gas_limit u64 LE || gas_price u64 LE || priority u8 ||
//! chain_id u64 LE || bincode(recipient) || bincode(payload)`, then
//! `bincode(metadata)` only when metadata is present (never, here). bincode is
//! the 1.x default encoding: u32 LE enum variant indices, u64 LE lengths, and
//! fixed arrays without a length prefix. The signature is Ed25519 over the
//! 32-byte SHA-256 hash.

use crate::error::{CanvasError, CanvasResult};
use ed25519_dalek::Signer;
use sha2::{Digest, Sha256};

/// `Address::Contract` variant index in BaaLS's `Address` enum.
const ADDRESS_CONTRACT: u32 = 1;
/// `Address::Wallet` variant index in BaaLS's `Address` enum.
const ADDRESS_WALLET: u32 = 0;
/// `TransactionPayload::ContractDeploy` variant index in BaaLS's payload enum.
const PAYLOAD_CONTRACT_DEPLOY: u32 = 1;
/// `TransactionPayload::ContractCall` variant index in BaaLS's payload enum.
const PAYLOAD_CONTRACT_CALL: u32 = 2;

/// Fields every BaaLS transaction carries besides recipient and payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TxHeader {
    pub nonce: u64,
    pub timestamp: u64,
    pub gas_limit: u64,
    pub gas_price: u64,
    pub priority: u8,
    pub chain_id: u64,
}

impl TxHeader {
    /// `Transaction::calculate_hash`: header fields, then the bincode
    /// recipient and payload (metadata is always `None`).
    fn hash(&self, sender: &[u8; 32], recipient: &[u8], payload: &[u8]) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(sender);
        hasher.update(self.nonce.to_le_bytes());
        hasher.update(self.timestamp.to_le_bytes());
        hasher.update(self.gas_limit.to_le_bytes());
        hasher.update(self.gas_price.to_le_bytes());
        hasher.update(self.priority.to_le_bytes());
        hasher.update(self.chain_id.to_le_bytes());
        hasher.update(recipient);
        hasher.update(payload);
        hasher.finalize().into()
    }

    /// Signs `hash` and renders BaaLS's serde JSON `Transaction`.
    fn sign(
        &self,
        key: &ed25519_dalek::SigningKey,
        hash: [u8; 32],
        recipient: serde_json::Value,
        payload: serde_json::Value,
    ) -> SignedTx {
        let sender = key.verifying_key().to_bytes();
        let signature = key.sign(&hash).to_bytes();
        let json = serde_json::json!({
            "hash": hash.to_vec(),
            "sender": sender.to_vec(),
            "nonce": self.nonce,
            "timestamp": self.timestamp,
            "recipient": recipient,
            "payload": payload,
            "signature": signature.to_vec(),
            "gas_limit": self.gas_limit,
            "gas_price": self.gas_price,
            "priority": self.priority,
            "metadata": serde_json::Value::Null,
            "chain_id": self.chain_id,
        });
        SignedTx { hash, json }
    }
}

/// A BaaLS contract-deploy transaction before signing. The node derives the
/// contract id from sender, nonce, code and init payload, and reports it in
/// the receipt's `contract_address`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractDeployTx {
    pub header: TxHeader,
    pub wasm_bytes: Vec<u8>,
    pub init_payload: Option<Vec<u8>>,
}

impl ContractDeployTx {
    /// bincode 1.x encoding of `TransactionPayload::ContractDeploy`.
    fn payload_bincode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.wasm_bytes.len() + 32);
        out.extend_from_slice(&PAYLOAD_CONTRACT_DEPLOY.to_le_bytes());
        put_len(&mut out, self.wasm_bytes.len());
        out.extend_from_slice(&self.wasm_bytes);
        match &self.init_payload {
            None => out.push(0),
            Some(payload) => {
                out.push(1);
                put_len(&mut out, payload.len());
                out.extend_from_slice(payload);
            }
        }
        out
    }

    /// The deployer's own wallet is the recipient: bincode
    /// `Address::Wallet(PublicKey)`, the key serialized as a byte sequence.
    fn recipient_bincode(sender: &[u8; 32]) -> Vec<u8> {
        let mut out = Vec::with_capacity(44);
        out.extend_from_slice(&ADDRESS_WALLET.to_le_bytes());
        put_len(&mut out, 32);
        out.extend_from_slice(sender);
        out
    }

    pub fn hash(&self, sender: &[u8; 32]) -> [u8; 32] {
        self.header.hash(
            sender,
            &Self::recipient_bincode(sender),
            &self.payload_bincode(),
        )
    }

    pub fn sign(&self, key: &ed25519_dalek::SigningKey) -> CanvasResult<SignedTx> {
        if self.wasm_bytes.len() < 8 || self.wasm_bytes[..4] != *b"\0asm" {
            return Err(CanvasError::Baals(
                "deploy needs a WASM module (missing magic bytes)".to_string(),
            ));
        }
        let sender = key.verifying_key().to_bytes();
        let hash = self.hash(&sender);
        Ok(self.header.sign(
            key,
            hash,
            serde_json::json!({ "Wallet": sender.to_vec() }),
            serde_json::json!({"ContractDeploy": {
                "wasm_bytes": self.wasm_bytes,
                "init_payload": self.init_payload,
            }}),
        ))
    }
}

/// A BaaLS contract-call transaction before signing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractCallTx {
    pub nonce: u64,
    pub timestamp: u64,
    pub contract_id: [u8; 32],
    pub method: String,
    pub args: Vec<Vec<u8>>,
    pub value: Option<u64>,
    pub gas_limit: u64,
    pub gas_price: u64,
    pub priority: u8,
    pub chain_id: u64,
}

/// A signed transaction: its hash and the JSON body the node accepts.
#[derive(Debug, Clone)]
pub struct SignedTx {
    pub hash: [u8; 32],
    pub json: serde_json::Value,
}

fn put_len(out: &mut Vec<u8>, len: usize) {
    out.extend_from_slice(&(len as u64).to_le_bytes());
}

impl ContractCallTx {
    /// bincode 1.x encoding of `Address::Contract(ContractId { id })`.
    fn recipient_bincode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(36);
        out.extend_from_slice(&ADDRESS_CONTRACT.to_le_bytes());
        out.extend_from_slice(&self.contract_id);
        out
    }

    /// bincode 1.x encoding of `TransactionPayload::ContractCall`.
    fn payload_bincode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&PAYLOAD_CONTRACT_CALL.to_le_bytes());
        put_len(&mut out, self.method.len());
        out.extend_from_slice(self.method.as_bytes());
        put_len(&mut out, self.args.len());
        for arg in &self.args {
            put_len(&mut out, arg.len());
            out.extend_from_slice(arg);
        }
        match self.value {
            None => out.push(0),
            Some(value) => {
                out.push(1);
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
        out
    }

    fn header(&self) -> TxHeader {
        TxHeader {
            nonce: self.nonce,
            timestamp: self.timestamp,
            gas_limit: self.gas_limit,
            gas_price: self.gas_price,
            priority: self.priority,
            chain_id: self.chain_id,
        }
    }

    /// The transaction hash BaaLS recomputes when verifying the signature.
    pub fn hash(&self, sender: &[u8; 32]) -> [u8; 32] {
        self.header()
            .hash(sender, &self.recipient_bincode(), &self.payload_bincode())
    }

    /// Signs the transaction and renders BaaLS's serde JSON `Transaction`.
    pub fn sign(&self, key: &ed25519_dalek::SigningKey) -> CanvasResult<SignedTx> {
        if self.method.is_empty() || self.method.len() > 256 {
            return Err(CanvasError::Baals(
                "BaaLS method names must be 1 to 256 bytes".to_string(),
            ));
        }
        let sender = key.verifying_key().to_bytes();
        let hash = self.hash(&sender);
        Ok(self.header().sign(
            key,
            hash,
            serde_json::json!({"Contract": {"id": self.contract_id.to_vec()}}),
            serde_json::json!({"ContractCall": {
                "method": self.method,
                "args": self.args,
                "value": self.value,
            }}),
        ))
    }
}

/// Parses a 64-hex-character BaaLS contract id.
/// The account key BaaLS keeps a contract's native balance under
/// (`contract_account_public_key` in the node): the contract id itself when it
/// is a valid Ed25519 key, else the first valid
/// `sha256("baals:contract-account:v1" || id || counter_be32)`.
pub fn contract_account_key(contract_id: &[u8; 32]) -> [u8; 32] {
    if ed25519_dalek::VerifyingKey::from_bytes(contract_id).is_ok() {
        return *contract_id;
    }
    let mut counter = 0u32;
    loop {
        let mut hasher = Sha256::new();
        hasher.update(b"baals:contract-account:v1");
        hasher.update(contract_id);
        hasher.update(counter.to_be_bytes());
        let candidate: [u8; 32] = hasher.finalize().into();
        if ed25519_dalek::VerifyingKey::from_bytes(&candidate).is_ok() {
            return candidate;
        }
        counter = counter.wrapping_add(1);
    }
}

pub fn parse_contract_id(hex_id: &str) -> CanvasResult<[u8; 32]> {
    let bytes = hex::decode(hex_id.trim())
        .map_err(|_| CanvasError::Baals(format!("Contract id `{}` is not hex", hex_id)))?;
    bytes.try_into().map_err(|_| {
        CanvasError::Baals(format!(
            "Contract id `{}` must be 32 bytes (64 hex characters)",
            hex_id
        ))
    })
}

/// Extracts the minimum nonce from BaaLS's
/// `Invalid nonce: expected at least N, got M` rejection.
pub fn expected_nonce_from_error(message: &str) -> Option<u64> {
    let rest = message.split("expected at least ").nth(1)?;
    rest.split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contract_account_key_keeps_valid_keys_and_hashes_others() {
        let valid = ed25519_dalek::SigningKey::from_bytes(&[3u8; 32])
            .verifying_key()
            .to_bytes();
        assert_eq!(contract_account_key(&valid), valid);
        // y = 2 is not on the curve, so the key is derived by hashing.
        let mut invalid = [0u8; 32];
        invalid[0] = 2;
        assert!(ed25519_dalek::VerifyingKey::from_bytes(&invalid).is_err());
        let derived = contract_account_key(&invalid);
        assert_ne!(derived, invalid);
        assert!(ed25519_dalek::VerifyingKey::from_bytes(&derived).is_ok());
        assert_eq!(derived, contract_account_key(&invalid), "deterministic");
    }

    fn sample() -> ContractCallTx {
        ContractCallTx {
            nonce: 7,
            timestamp: 1_700_000_000,
            contract_id: [0xab; 32],
            method: "set".to_string(),
            args: vec![vec![1, 2], vec![]],
            value: None,
            gas_limit: 1_000_000,
            gas_price: 1,
            priority: 0,
            chain_id: 1,
        }
    }

    #[test]
    fn bincode_layouts_match_baals_enums() {
        let tx = sample();
        let recipient = tx.recipient_bincode();
        assert_eq!(&recipient[..4], &[1, 0, 0, 0]);
        assert_eq!(&recipient[4..], &[0xab; 32]);

        let payload = tx.payload_bincode();
        let mut expected = vec![2, 0, 0, 0];
        expected.extend_from_slice(&3u64.to_le_bytes());
        expected.extend_from_slice(b"set");
        expected.extend_from_slice(&2u64.to_le_bytes());
        expected.extend_from_slice(&2u64.to_le_bytes());
        expected.extend_from_slice(&[1, 2]);
        expected.extend_from_slice(&0u64.to_le_bytes());
        expected.push(0);
        assert_eq!(payload, expected);

        let mut with_value = sample();
        with_value.value = Some(5);
        let payload = with_value.payload_bincode();
        assert_eq!(&payload[payload.len() - 9..], &[1, 5, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn signature_verifies_over_hash_and_json_carries_it() {
        let key = ed25519_dalek::SigningKey::from_bytes(&[9u8; 32]);
        let tx = sample();
        let signed = tx.sign(&key).unwrap();
        assert_eq!(signed.hash, tx.hash(&key.verifying_key().to_bytes()));
        let signature: Vec<u8> = serde_json::from_value(signed.json["signature"].clone()).unwrap();
        let signature = ed25519_dalek::Signature::from_slice(&signature).unwrap();
        key.verifying_key()
            .verify_strict(&signed.hash, &signature)
            .unwrap();
        assert_eq!(signed.json["recipient"]["Contract"]["id"][0], 0xab);
        assert_eq!(signed.json["payload"]["ContractCall"]["method"], "set");
        assert!(signed.json["metadata"].is_null());

        let mut changed = tx.clone();
        changed.nonce += 1;
        assert_ne!(changed.hash(&key.verifying_key().to_bytes()), signed.hash);
    }

    #[test]
    fn rejects_bad_method_and_contract_ids() {
        let key = ed25519_dalek::SigningKey::from_bytes(&[9u8; 32]);
        let mut tx = sample();
        tx.method.clear();
        assert!(tx.sign(&key).is_err());
        assert!(parse_contract_id("abcd").is_err());
        assert!(parse_contract_id(&"zz".repeat(32)).is_err());
        assert_eq!(parse_contract_id(&"01".repeat(32)).unwrap(), [1u8; 32]);
    }

    #[test]
    fn reads_expected_nonce_from_rejection() {
        assert_eq!(
            expected_nonce_from_error(
                "Transaction submission failed with HTTP 400: Invalid transaction: Invalid nonce: expected at least 4, got 1"
            ),
            Some(4)
        );
        assert_eq!(expected_nonce_from_error("other"), None);
    }
}
