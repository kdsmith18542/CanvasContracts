//! Serde helpers that encode 128-bit integers as decimal JSON strings.
//!
//! `serde_json` represents numbers as 64-bit, so CoreIR's JSON wire format
//! (shared with the Lean differential runner in `lean/`) carries `u128`/`i128`
//! values as decimal strings. That keeps the full range lossless in both
//! directions.

use serde::{Deserialize, Deserializer, Serializer};

/// Module for `#[serde(with = "...")]` on `u128` fields.
pub mod u128_decimal {
    use super::*;

    pub fn serialize<S: Serializer>(value: &u128, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&value.to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u128, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse::<u128>().map_err(serde::de::Error::custom)
    }
}

/// Module for `#[serde(with = "...")]` on `i128` fields.
pub mod i128_decimal {
    use super::*;

    pub fn serialize<S: Serializer>(value: &i128, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&value.to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<i128, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse::<i128>().map_err(serde::de::Error::custom)
    }
}

/// Module for `#[serde(with = "...")]` on `Option<u128>` fields.
pub mod opt_u128_decimal {
    use super::*;

    pub fn serialize<S: Serializer>(
        value: &Option<u128>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(number) => serializer.serialize_some(&number.to_string()),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<u128>, D::Error> {
        let text = Option::<String>::deserialize(deserializer)?;
        text.map(|value| value.parse::<u128>().map_err(serde::de::Error::custom))
            .transpose()
    }
}
