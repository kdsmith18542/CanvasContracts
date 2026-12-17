//! Encoding of typed call arguments for CoreIR WASM handlers on BaaLS.
//!
//! BaaLS passes call arguments to a handler as bincode `Vec<Vec<u8>>`; each
//! entry carries the canonical raw bytes for one parameter type. This module
//! turns the JSON forms used by the CLI and the BaaLS client into those bytes.

use crate::error::{CanvasError, CanvasResult};

/// Encodes raw argument bytes as BaaLS's bincode `Vec<Vec<u8>>`.
pub fn encode_args_bincode(args: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(args.len() as u64).to_le_bytes());
    for arg in args {
        out.extend_from_slice(&(arg.len() as u64).to_le_bytes());
        out.extend_from_slice(arg);
    }
    out
}

fn json_u128(value: &serde_json::Value, context: &str) -> CanvasResult<u128> {
    match value {
        serde_json::Value::String(text) => text
            .parse::<u128>()
            .map_err(|error| CanvasError::Config(format!("Invalid {context} `{text}`: {error}"))),
        serde_json::Value::Number(number) => number
            .as_u64()
            .map(u128::from)
            .ok_or_else(|| CanvasError::Config(format!("{context} must be an unsigned integer"))),
        _ => Err(CanvasError::Config(format!(
            "{context} must be a decimal string or unsigned integer"
        ))),
    }
}

fn json_i128(value: &serde_json::Value, context: &str) -> CanvasResult<i128> {
    match value {
        serde_json::Value::String(text) => text
            .parse::<i128>()
            .map_err(|error| CanvasError::Config(format!("Invalid {context} `{text}`: {error}"))),
        serde_json::Value::Number(number) => number
            .as_i64()
            .map(i128::from)
            .ok_or_else(|| CanvasError::Config(format!("{context} must be a signed integer"))),
        _ => Err(CanvasError::Config(format!(
            "{context} must be a decimal string or integer"
        ))),
    }
}

fn hex_field(text: &str, context: &str) -> CanvasResult<Vec<u8>> {
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    hex::decode(digits)
        .map_err(|error| CanvasError::Config(format!("Invalid {context} hex `{text}`: {error}")))
}

/// Encodes one JSON call argument (a CLI `--arg` or a BaaLS client call
/// argument) into the canonical raw bytes expected by a
/// CoreIR WASM handler parameter (16-byte LE uint/int, 1-byte bool, raw UTF-8
/// text/address, or raw bytes).
pub fn encode_call_arg(value: &serde_json::Value) -> CanvasResult<Vec<u8>> {
    match value {
        serde_json::Value::String(text) => Ok(text.as_bytes().to_vec()),
        serde_json::Value::Bool(flag) => Ok(vec![u8::from(*flag)]),
        serde_json::Value::Number(number) => {
            if let Some(unsigned) = number.as_u64() {
                Ok(u128::from(unsigned).to_le_bytes().to_vec())
            } else if let Some(signed) = number.as_i64() {
                Ok(i128::from(signed).to_le_bytes().to_vec())
            } else {
                Err(CanvasError::Config(format!(
                    "Unsupported --arg number `{number}`; use {{\"type\":\"uint\"|\"int\",\"value\":\"<decimal>\"}}"
                )))
            }
        }
        serde_json::Value::Object(object) => {
            let kind = object
                .get("type")
                .or_else(|| object.get("kind"))
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    CanvasError::Config(
                        "--arg object needs a string `type` (uint, int, bool, text, address, bytes)"
                            .to_string(),
                    )
                })?;
            match kind {
                "uint" => {
                    let value = object.get("value").ok_or_else(|| {
                        CanvasError::Config("--arg uint needs a `value`".to_string())
                    })?;
                    Ok(json_u128(value, "uint argument")?
                        .to_le_bytes()
                        .to_vec())
                }
                "int" => {
                    let value = object.get("value").ok_or_else(|| {
                        CanvasError::Config("--arg int needs a `value`".to_string())
                    })?;
                    Ok(json_i128(value, "int argument")?
                        .to_le_bytes()
                        .to_vec())
                }
                "bool" => {
                    let value = object
                        .get("value")
                        .and_then(serde_json::Value::as_bool)
                        .ok_or_else(|| {
                            CanvasError::Config(
                                "--arg bool needs a boolean `value`".to_string(),
                            )
                        })?;
                    Ok(vec![u8::from(value)])
                }
                "text" | "address" => {
                    let value = object
                        .get("value")
                        .and_then(serde_json::Value::as_str)
                        .ok_or_else(|| {
                            CanvasError::Config(format!(
                                "--arg {kind} needs a string `value`"
                            ))
                        })?;
                    Ok(value.as_bytes().to_vec())
                }
                "bytes" => {
                    let value = object
                        .get("value")
                        .or_else(|| object.get("hex"))
                        .and_then(serde_json::Value::as_str)
                        .ok_or_else(|| {
                            CanvasError::Config(
                                "--arg bytes needs a hex string `value` or `hex`".to_string(),
                            )
                        })?;
                    hex_field(value, "bytes argument")
                }
                other => Err(CanvasError::Config(format!(
                    "Unknown --arg type `{other}` (expected uint, int, bool, text, address or bytes)"
                ))),
            }
        }
        _ => Err(CanvasError::Config(
            "--arg must be a JSON string, bool, integer, or typed object".to_string(),
        )),
    }
}
