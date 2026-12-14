//! Deterministic CBOR encoding (RFC 8949 core deterministic encoding) for CoreIR.
//!
//! CoreIR hashes must be reproducible across machines, Rust versions and Lean,
//! so only the deterministic subset is emitted:
//! - shortest-form integer arguments,
//! - definite-length byte, text, array and map items,
//! - map keys sorted bytewise by their encoded form (RFC 8949 section 4.2.1),
//! - no tags, floats, indefinite lengths or duplicate map keys.

use thiserror::Error;

/// Error raised while encoding a CBOR value.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CborError {
    #[error("duplicate CBOR map key")]
    DuplicateMapKey,
}

/// A CBOR data item restricted to the deterministic subset CoreIR uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cbor {
    Unsigned(u64),
    /// A negative integer in the range -2^64..=-1.
    Negative(i64),
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<Cbor>),
    Map(Vec<(Cbor, Cbor)>),
    Bool(bool),
    Null,
}

impl Cbor {
    /// Builds a CBOR map from string keys, keeping insertion order until
    /// [`Cbor::encode`] sorts the encoded keys.
    pub fn text_map(entries: Vec<(&str, Cbor)>) -> Self {
        Cbor::Map(
            entries
                .into_iter()
                .map(|(key, value)| (Cbor::Text(key.to_string()), value))
                .collect(),
        )
    }

    /// Encodes the value using RFC 8949 core deterministic encoding.
    pub fn encode(&self) -> Result<Vec<u8>, CborError> {
        let mut out = Vec::new();
        self.encode_into(&mut out)?;
        Ok(out)
    }

    fn encode_into(&self, out: &mut Vec<u8>) -> Result<(), CborError> {
        match self {
            Cbor::Unsigned(value) => encode_head(0, *value, out),
            Cbor::Negative(value) => {
                // Major type 1 encodes -1 - n for n >= 0.
                let n = (-1i128 - *value as i128) as u64;
                encode_head(1, n, out);
            }
            Cbor::Bytes(bytes) => {
                encode_head(2, bytes.len() as u64, out);
                out.extend_from_slice(bytes);
            }
            Cbor::Text(text) => {
                encode_head(3, text.len() as u64, out);
                out.extend_from_slice(text.as_bytes());
            }
            Cbor::Array(items) => {
                encode_head(4, items.len() as u64, out);
                for item in items {
                    item.encode_into(out)?;
                }
            }
            Cbor::Map(entries) => {
                let mut encoded: Vec<(Vec<u8>, Vec<u8>)> = Vec::with_capacity(entries.len());
                for (key, value) in entries {
                    encoded.push((key.encode()?, value.encode()?));
                }
                encoded.sort_by(|left, right| left.0.cmp(&right.0));
                for pair in encoded.windows(2) {
                    if pair[0].0 == pair[1].0 {
                        return Err(CborError::DuplicateMapKey);
                    }
                }
                encode_head(5, encoded.len() as u64, out);
                for (key, value) in encoded {
                    out.extend_from_slice(&key);
                    out.extend_from_slice(&value);
                }
            }
            Cbor::Bool(false) => out.push(0xf4),
            Cbor::Bool(true) => out.push(0xf5),
            Cbor::Null => out.push(0xf6),
        }
        Ok(())
    }
}

/// Writes a CBOR head with the shortest argument encoding.
fn encode_head(major: u8, argument: u64, out: &mut Vec<u8>) {
    let prefix = major << 5;
    if argument < 24 {
        out.push(prefix | argument as u8);
    } else if argument <= 0xff {
        out.push(prefix | 24);
        out.push(argument as u8);
    } else if argument <= 0xffff {
        out.push(prefix | 25);
        out.extend_from_slice(&(argument as u16).to_be_bytes());
    } else if argument <= 0xffff_ffff {
        out.push(prefix | 26);
        out.extend_from_slice(&(argument as u32).to_be_bytes());
    } else {
        out.push(prefix | 27);
        out.extend_from_slice(&argument.to_be_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex_of(value: &Cbor) -> String {
        hex::encode(value.encode().unwrap())
    }

    /// Test vectors from RFC 8949 Appendix A.
    #[test]
    fn encodes_rfc_8949_integer_and_text_vectors() {
        assert_eq!(hex_of(&Cbor::Unsigned(0)), "00");
        assert_eq!(hex_of(&Cbor::Unsigned(23)), "17");
        assert_eq!(hex_of(&Cbor::Unsigned(24)), "1818");
        assert_eq!(hex_of(&Cbor::Unsigned(1000)), "1903e8");
        assert_eq!(hex_of(&Cbor::Unsigned(1_000_000)), "1a000f4240");
        assert_eq!(
            hex_of(&Cbor::Unsigned(1_000_000_000_000)),
            "1b000000e8d4a51000"
        );
        assert_eq!(hex_of(&Cbor::Unsigned(u64::MAX)), "1bffffffffffffffff");
        assert_eq!(hex_of(&Cbor::Negative(-1)), "20");
        assert_eq!(hex_of(&Cbor::Negative(-100)), "3863");
        assert_eq!(hex_of(&Cbor::Negative(i64::MIN)), "3b7fffffffffffffff");
        assert_eq!(hex_of(&Cbor::Text(String::new())), "60");
        assert_eq!(hex_of(&Cbor::Text("a".to_string())), "6161");
        assert_eq!(hex_of(&Cbor::Text("IETF".to_string())), "6449455446");
        assert_eq!(hex_of(&Cbor::Bytes(vec![1, 2, 3, 4])), "4401020304");
        assert_eq!(hex_of(&Cbor::Bool(false)), "f4");
        assert_eq!(hex_of(&Cbor::Bool(true)), "f5");
        assert_eq!(hex_of(&Cbor::Null), "f6");
    }

    #[test]
    fn encodes_arrays_and_sorted_maps_like_rfc_8949() {
        let array = Cbor::Array(vec![
            Cbor::Unsigned(1),
            Cbor::Unsigned(2),
            Cbor::Unsigned(3),
        ]);
        assert_eq!(hex_of(&array), "83010203");

        let map = Cbor::text_map(vec![
            ("b", Cbor::Array(vec![Cbor::Unsigned(2), Cbor::Unsigned(3)])),
            ("a", Cbor::Unsigned(1)),
        ]);
        assert_eq!(hex_of(&map), "a26161016162820203");
    }

    #[test]
    fn map_encoding_does_not_depend_on_insertion_order() {
        let first = Cbor::text_map(vec![
            ("z", Cbor::Unsigned(1)),
            ("aa", Cbor::Unsigned(2)),
            ("b", Cbor::Unsigned(3)),
        ]);
        let second = Cbor::text_map(vec![
            ("b", Cbor::Unsigned(3)),
            ("z", Cbor::Unsigned(1)),
            ("aa", Cbor::Unsigned(2)),
        ]);
        assert_eq!(first.encode().unwrap(), second.encode().unwrap());
        // Encoded keys sort bytewise: the 1-byte strings "b" (0x61 0x62) and
        // "z" (0x61 0x7a) come before the 2-byte string "aa" (0x62 0x61 0x61).
        assert_eq!(hex_of(&first), "a3616203617a0162616102");
    }

    #[test]
    fn duplicate_map_keys_are_rejected() {
        let duplicate = Cbor::Map(vec![
            (Cbor::Text("a".to_string()), Cbor::Unsigned(1)),
            (Cbor::Text("a".to_string()), Cbor::Unsigned(2)),
        ]);
        assert_eq!(duplicate.encode(), Err(CborError::DuplicateMapKey));
    }
}
