//! ChronoNode proof-format verification and DormancyProof signature tests.

use canvas_contracts::proof::{
    chain_id_bytes32, encode_dormancy_public_values, encode_dormancy_public_values_v2,
    parse_evm_address, ChronoBlockProof, ChronoDormancyProof, ChronoProofCheckpoint,
    ChronoProofSibling,
};
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};

const LIVE_BLOCK_PROOF: &str = r#"{
  "proof": {
    "block_hash": "000024a132b37b93939504f73f8b3d6477f256c072254bc9379dde44321f3cfa",
    "chain_id": "luckylode",
    "checkpoint": {
      "anchored_chain_id": null,
      "anchored_tx_hash": null,
      "checkpoint_id": "luckylode-0-0",
      "end_height": 0,
      "root": "59056eb05e343c082ab7a673d6839ca8fea3e8fb68797c8302714d20e55943f6",
      "signature": null,
      "signer_pubkey": null,
      "start_height": 0
    },
    "height": 0,
    "proof": [],
    "storage_backend": "local_fs",
    "storage_pointer": "local_fs:8389db25695c114f32d2966bfa9a19cd0ffa2a7f85782eeb1f8903033f3be794",
    "version": "chrononode-proof-v1"
  }
}"#;

fn leaf_hash(
    chain_id: &str,
    height: u64,
    block_hash: &[u8],
    backend: &str,
    pointer: &str,
) -> [u8; 32] {
    const TAG: &[u8] = b"chrononode:v1:block";
    let mut h = Sha256::new();
    h.update((TAG.len() as u16).to_be_bytes());
    h.update(TAG);
    h.update((chain_id.len() as u16).to_be_bytes());
    h.update(chain_id.as_bytes());
    h.update(height.to_be_bytes());
    h.update(block_hash);
    h.update((backend.len() as u16).to_be_bytes());
    h.update(backend.as_bytes());
    h.update((pointer.len() as u16).to_be_bytes());
    h.update(pointer.as_bytes());
    h.finalize().into()
}

fn hash_pair(left: &[u8; 32], right: &[u8; 32]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(left);
    h.update(right);
    h.finalize().into()
}

fn signed_dormancy_proof() -> ChronoDormancyProof {
    let signing_key = SigningKey::from_bytes(&[7u8; 32]);
    let mut proof = ChronoDormancyProof {
        version: "chrononode:dormancy:v1".to_string(),
        chain_id: "bitcoin".to_string(),
        address: "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa".to_string(),
        dormant_since_block: 800_000,
        current_block: 900_000,
        threshold_blocks: 100_000,
        signer_pubkey: None,
        signature: None,
        evm_wallet: Some("0x00000000000000000000000000000000000000aa".to_string()),
        claim_type: 5,
        proof_type: "ed25519".to_string(),
        zk_proof: None,
        zk_proof_bincode: None,
        public_inputs: None,
        confidence_tier: 2,
        zk_proof_version: 0,
        checkpoint: None,
        checkpoint_signature: None,
        source_address_hash: None,
        proof_hash_v2: None,
        activity_proof: None,
    };
    let signature = signing_key.sign(&proof.signing_message());
    proof.signer_pubkey = Some(hex::encode(signing_key.verifying_key().to_bytes()));
    proof.signature = Some(hex::encode(signature.to_bytes()));
    proof
}

#[test]
fn live_block_proof_envelope_verifies_and_tampering_fails() {
    let proof = ChronoBlockProof::parse(LIVE_BLOCK_PROOF).unwrap();
    assert!(proof.verify());
    assert_eq!(proof.chain_id, "luckylode");
    assert_eq!(proof.height, 0);
    assert_eq!(proof.block_hash_bytes().unwrap().len(), 32);

    let mut wrong_hash = proof.clone();
    wrong_hash.block_hash = format!("{}00", wrong_hash.block_hash);
    assert!(!wrong_hash.verify());

    let mut wrong_root = proof.clone();
    wrong_root.checkpoint.root = "00".repeat(32);
    assert!(!wrong_root.verify());

    let mut wrong_version = proof.clone();
    wrong_version.version = "chrononode-proof-v2".to_string();
    assert!(!wrong_version.verify());

    let mut missing_one_signer = proof.clone();
    missing_one_signer.checkpoint.signer_pubkey = Some(hex::encode([1u8; 32]));
    assert!(!missing_one_signer.verify());
}

#[test]
fn multi_leaf_proof_verifies_sibling_positions_and_checkpoint_signature() {
    let chain = "bitcoin";
    let backend = "local_fs";
    let p0 = "local_fs:0";
    let p1 = "local_fs:1";
    let h0 = [1u8; 32];
    let h1 = [2u8; 32];
    let left = leaf_hash(chain, 0, &h0, backend, p0);
    let right = leaf_hash(chain, 1, &h1, backend, p1);
    let root = hash_pair(&left, &right);

    let signing_key = SigningKey::from_bytes(&[9u8; 32]);
    let signature = signing_key.sign(&root);
    let checkpoint = ChronoProofCheckpoint {
        checkpoint_id: format!("{chain}-0-1"),
        start_height: 0,
        end_height: 1,
        root: hex::encode(root),
        signer_pubkey: Some(hex::encode(signing_key.verifying_key().to_bytes())),
        signature: Some(hex::encode(signature.to_bytes())),
        anchored_chain_id: None,
        anchored_tx_hash: None,
    };
    let proof = ChronoBlockProof {
        version: "chrononode-proof-v1".to_string(),
        chain_id: chain.to_string(),
        height: 0,
        block_hash: hex::encode(h0),
        storage_backend: backend.to_string(),
        storage_pointer: p0.to_string(),
        checkpoint: checkpoint.clone(),
        proof: vec![ChronoProofSibling {
            position: "right".to_string(),
            hash: hex::encode(right),
        }],
    };
    assert!(proof.verify());

    let mut bad_position = proof.clone();
    bad_position.proof[0].position = "up".to_string();
    assert!(!bad_position.verify());

    let mut bad_sig = proof.clone();
    let mut sig_bytes = hex::decode(checkpoint.signature.clone().unwrap()).unwrap();
    sig_bytes[0] ^= 0xff;
    bad_sig.checkpoint.signature = Some(hex::encode(sig_bytes));
    assert!(!bad_sig.verify());

    let leaf_one = ChronoBlockProof {
        height: 1,
        block_hash: hex::encode(h1),
        storage_pointer: p1.to_string(),
        proof: vec![ChronoProofSibling {
            position: "left".to_string(),
            hash: hex::encode(left),
        }],
        ..proof.clone()
    };
    assert!(leaf_one.verify());
}

#[test]
fn dormancy_proof_signature_uses_canonical_fields_and_detects_tampering() {
    let proof = signed_dormancy_proof();
    assert!(proof.has_operator_signature());
    assert!(proof.verify_operator_signature());
    assert!(proof.meets_dormancy_threshold());

    let mut expected_message =
        b"chrononode:dormancy:v1:bitcoin:1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa:".to_vec();
    expected_message.extend_from_slice(&800_000u64.to_be_bytes());
    expected_message.extend_from_slice(&900_000u64.to_be_bytes());
    expected_message.extend_from_slice(&100_000u64.to_be_bytes());
    assert_eq!(proof.signing_message(), expected_message);

    let mut tampered = proof.clone();
    tampered.current_block -= 1;
    assert!(!tampered.verify_operator_signature());
    assert!(!tampered.meets_dormancy_threshold());

    let mut tampered_address = proof.clone();
    tampered_address.address.push('x');
    assert!(!tampered_address.verify_operator_signature());

    let mut unsigned = proof.clone();
    unsigned.signature = None;
    assert!(!unsigned.has_operator_signature());
    assert!(!unsigned.verify_operator_signature());
}

#[test]
fn dormancy_proof_parses_envelopes_full_documents_and_rejects_bad_shapes() {
    let proof = signed_dormancy_proof();
    let json = serde_json::to_string(&proof).unwrap();
    assert_eq!(ChronoDormancyProof::parse(&json).unwrap(), proof);

    let envelope = serde_json::json!({ "proof": proof }).to_string();
    assert_eq!(ChronoDormancyProof::parse(&envelope).unwrap(), proof);

    assert!(ChronoDormancyProof::parse("[]").is_err());
    assert!(ChronoDormancyProof::parse("not json").is_err());
    assert!(ChronoDormancyProof::parse(r#"{"version":"chrononode:dormancy:v1"}"#).is_err());
    let wrong_type = serde_json::json!({
        "version": "chrononode:dormancy:v1",
        "chain_id": "bitcoin",
        "address": "x",
        "dormant_since_block": "800000",
        "current_block": 900000,
        "threshold_blocks": 100000
    })
    .to_string();
    assert!(ChronoDormancyProof::parse(&wrong_type).is_err());
}

#[test]
fn sp1_public_values_match_chrononode_and_resurgence_vectors() {
    let recipient = "0x00000000000000000000000000000000000000aa";
    let encoded = encode_dormancy_public_values(
        "bitcoin",
        "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa",
        100_000,
        850_000,
        26_280,
        recipient,
    )
    .unwrap();
    let expected = concat!(
        "626974636f696e00000000000000000000000000000000000000000000000000",
        "00000000000000000000000000000000000000000000000000000000000000c0",
        "00000000000000000000000000000000000000000000000000000000000186a0",
        "00000000000000000000000000000000000000000000000000000000000cf850",
        "00000000000000000000000000000000000000000000000000000000000066a8",
        "00000000000000000000000000000000000000000000000000000000000000aa",
        "0000000000000000000000000000000000000000000000000000000000000022",
        "3141317a5031655035514765666932444d505466544c35534c6d763744697666",
        "4e61000000000000000000000000000000000000000000000000000000000000",
    );
    assert_eq!(hex::encode(&encoded), expected);

    let golden = encode_dormancy_public_values(
        "bitcoin",
        "bc1qexamplewallettest000000000000000000000",
        800_000,
        850_000,
        144,
        "0x1234567890AbcdEF1234567890aBcdef12345678",
    )
    .unwrap();
    assert_eq!(golden.len(), 288);
    assert_eq!(
        hex::encode(&golden[32..64]),
        "00000000000000000000000000000000000000000000000000000000000000c0"
    );
    assert_eq!(
        hex::encode(&golden[160..192]),
        "0000000000000000000000001234567890abcdef1234567890abcdef12345678"
    );

    let tip = [0x11u8; 32];
    let root = [0x22u8; 32];
    let v2 = encode_dormancy_public_values_v2(
        "bitcoin",
        "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq",
        800_000,
        800_010,
        10,
        "0x99220419A29220ab0A2CDE25bF2C9ACBEddeEB1E",
        &tip,
        &root,
        790_000,
        1_000,
    )
    .unwrap();
    assert_eq!(v2.len(), 416);
    assert_eq!(&v2[192..224], &tip);
    assert_eq!(&v2[224..256], &root);

    assert!(encode_dormancy_public_values("bitcoin", "addr", 1, 2, 1, "").is_err());
    assert!(encode_dormancy_public_values_v2(
        "bitcoin",
        "",
        1,
        2,
        3,
        "0x00000000000000000000000000000000000000aa",
        &tip,
        &root,
        1,
        1
    )
    .is_err());
    assert!(encode_dormancy_public_values_v2(
        "bitcoin",
        &"x".repeat(129),
        1,
        2,
        3,
        "0x00000000000000000000000000000000000000aa",
        &tip,
        &root,
        1,
        1
    )
    .is_err());
    assert!(encode_dormancy_public_values_v2(
        "bitcoin",
        "addr",
        1,
        2,
        3,
        "0x00000000000000000000000000000000000000aa",
        &[0u8; 32],
        &root,
        1,
        1
    )
    .is_err());
    assert!(chain_id_bytes32("").is_err());
    assert!(chain_id_bytes32(&"x".repeat(33)).is_err());
    assert!(parse_evm_address("00000000000000000000000000000000000000aa").is_err());
    assert!(parse_evm_address("0x0000000000000000000000000000000000000000").is_err());
}
