//! Executable reference interpreter for CoreIR.
//!
//! Runs one handler call at a time with the core rules the Lean semantics
//! define:
//! - guards: caller (`by`), typestate (`in_state`) and argument arity;
//! - checked integer arithmetic: overflow, underflow and division by zero
//!   abort the whole call;
//! - linear values (`Bind { linear: true }`) must be consumed exactly once
//!   (stored, sent, merged or burned); dropping or reusing one aborts;
//! - outgoing messages are queued and only returned after the state change is
//!   saved; any abort leaves storage and typestate untouched.

use super::{
    AssetTransfer, BinaryOp, CallerSpec, CompareOp, CoreContract, CoreType, ExprKind, Handler,
    Literal, Operand, SendMessage, Stmt, ValueId,
};
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use thiserror::Error;

/// A runtime value in the core interpreter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Value {
    Unit,
    Bool(bool),
    #[serde(rename = "uint")]
    UInt(#[serde(with = "super::serde_decimal::u128_decimal")] u128),
    #[serde(rename = "int")]
    Int(#[serde(with = "super::serde_decimal::i128_decimal")] i128),
    Text(String),
    Bytes(Vec<u8>),
}

impl Value {
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Unit => "unit",
            Value::Bool(_) => "bool",
            Value::UInt(_) => "uint",
            Value::Int(_) => "int",
            Value::Text(_) => "text",
            Value::Bytes(_) => "bytes",
        }
    }
}

/// Caller information supplied to a handler call.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Caller {
    /// Caller address (used by `ExprKind::CallerAddress` and `by actor` guards).
    pub address: Option<String>,
    /// Roles held by the caller (`by role <name>` guards).
    pub roles: BTreeSet<String>,
    /// Address values of named actors (storage fields or parameters) used by
    /// `by <actor>` guards, e.g. `"buyer" -> "0xbuyer"`.
    pub actors: BTreeMap<String, String>,
    /// Runtime contract identifier (`ExprKind::ContractId`).
    pub contract_id: Option<String>,
    /// Runtime block height (`ExprKind::BlockHeight`).
    pub block_height: Option<u128>,
    /// Runtime block timestamp (`ExprKind::Now`).
    pub block_timestamp: Option<u128>,
    /// Native payment amount sent with the call (`ExprKind::Payment`).
    pub payment: Option<u128>,
    /// Host answers to `ExprKind::ContractView` calls into other contracts.
    pub views: Vec<ViewResult>,
}

/// The host's answer to one read-only `ContractView` call: the callee's
/// result, or `None` when the callee failed (the view reverts with
/// [`VIEW_FAILED`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewResult {
    pub contract: Value,
    pub method: String,
    pub args: Vec<Value>,
    pub result: Option<Value>,
}

/// Revert reason of a `ContractView` whose callee failed or returned a value
/// of another type than declared (the WASM back end reverts with the same).
pub const VIEW_FAILED: &str = "VIEW_FAILED";

impl Caller {
    pub fn anyone() -> Self {
        Self::default()
    }

    pub fn with_role(mut self, role: &str) -> Self {
        self.roles.insert(role.to_string());
        self
    }

    pub fn with_address(mut self, address: &str) -> Self {
        self.address = Some(address.to_string());
        self
    }

    pub fn with_contract_id(mut self, contract_id: &str) -> Self {
        self.contract_id = Some(contract_id.to_string());
        self
    }

    pub fn with_block_height(mut self, height: u128) -> Self {
        self.block_height = Some(height);
        self
    }

    pub fn with_block_timestamp(mut self, timestamp: u128) -> Self {
        self.block_timestamp = Some(timestamp);
        self
    }

    pub fn with_payment(mut self, payment: u128) -> Self {
        self.payment = Some(payment);
        self
    }
}

/// An outgoing message queued by a handler; delivered only if the call succeeds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingMessage {
    pub route: String,
    pub recipient: Value,
    pub asset: Option<String>,
    pub amount: Option<u128>,
    pub args: Vec<Value>,
}

/// An event emitted by a handler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmittedEvent {
    pub event: String,
    pub data: Vec<Value>,
}

/// Result of a successful handler call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandlerOutcome {
    pub sends: Vec<OutgoingMessage>,
    pub events: Vec<EmittedEvent>,
    pub state: Option<String>,
}

/// Why a handler call aborted. Aborts are atomic: storage and typestate stay
/// exactly as they were before the call.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AbortReason {
    #[error("unknown handler '{0}'")]
    UnknownHandler(String),
    #[error("handler '{handler}' runs in state '{expected}', contract is in '{actual}'")]
    WrongState {
        handler: String,
        expected: String,
        actual: String,
    },
    #[error("caller is not allowed to call handler '{0}'")]
    Unauthorized(String),
    #[error("missing capability Cap<{0}>")]
    MissingCapability(String),
    #[error("handler '{handler}' expects {expected} argument(s), got {actual}")]
    ArityMismatch {
        handler: String,
        expected: usize,
        actual: usize,
    },
    #[error("insufficient balance in '{map}': available {available}, requested {requested}")]
    InsufficientBalance {
        map: String,
        available: u128,
        requested: u128,
    },
    #[error("arithmetic overflow")]
    Overflow,
    #[error("arithmetic underflow")]
    Underflow,
    #[error("division by zero")]
    DivideByZero,
    #[error("expected {expected}, found {found}")]
    TypeMismatch {
        expected: &'static str,
        found: &'static str,
    },
    #[error("missing value v{0}")]
    MissingValue(u32),
    #[error("linear value v{0} used more than once")]
    LinearUsedTwice(u32),
    #[error("linear value v{0} was not consumed")]
    LinearDropped(u32),
    #[error("value v{0} is bound more than once")]
    DuplicateValue(u32),
    #[error("value v{0} cannot be used as a storage key")]
    InvalidStorageKey(u32),
    #[error("storage map '{0}' is not declared in the contract")]
    UnknownStorageMap(String),
    #[error("storage map '{map}' is full (max {max} entries)")]
    MapFull { map: String, max: u32 },
    #[error("state '{0}' is not declared in the contract")]
    UnknownState(String),
    #[error("parameter index {0} is out of range")]
    ParamOutOfRange(u32),
    #[error("missing environment value '{0}'")]
    MissingEnv(String),
    #[error("handler reverted: {0}")]
    Reverted(String),
}

/// Revert reason of a `ChronoQuery` read that finds nothing or whose input is
/// not JSON of the expected shape (the WASM back end reverts with the same).
pub const CHRONO_QUERY_FAILED: &str = "CHRONO_QUERY_FAILED";

fn chrono_bytes(value: Value) -> Result<Vec<u8>, AbortReason> {
    match value {
        Value::Bytes(raw) => Ok(raw),
        Value::Text(text) => Ok(text.into_bytes()),
        other => Err(AbortReason::TypeMismatch {
            expected: "bytes or text",
            found: other.type_name(),
        }),
    }
}

fn chrono_text(value: Value) -> Result<String, AbortReason> {
    match value {
        Value::Text(text) => Ok(text),
        other => Err(AbortReason::TypeMismatch {
            expected: "text",
            found: other.type_name(),
        }),
    }
}

fn chrono_uint(value: Value) -> Result<u128, AbortReason> {
    match value {
        Value::UInt(number) => Ok(number),
        other => Err(AbortReason::TypeMismatch {
            expected: "uint",
            found: other.type_name(),
        }),
    }
}

/// `ChronoQuery` semantics, matching the BaaLS host functions.
fn eval_chrono_query(op: &super::ChronoOp, values: Vec<Value>) -> Result<Value, AbortReason> {
    use super::chrono::{self, JsonOp};
    use super::ChronoOp;
    let mut values = values.into_iter();
    let mut next = || values.next().expect("arity checked");
    let signer = || {
        op.signer_bytes().ok_or(AbortReason::TypeMismatch {
            expected: "32-byte signer key",
            found: "malformed signer",
        })
    };
    let failed = || AbortReason::Reverted(CHRONO_QUERY_FAILED.to_string());
    match op {
        ChronoOp::VerifyProof { .. } => {
            let proof = chrono_bytes(next())?;
            let data = chrono_bytes(next())?;
            Ok(Value::Bool(chrono::verify_block_proof(
                &proof,
                &data,
                &signer()?,
            )))
        }
        ChronoOp::VerifyRange { .. } => {
            let proofs = chrono_bytes(next())?;
            let chain = chrono_text(next())?;
            let from = chrono_uint(next())?;
            let to = chrono_uint(next())?;
            // The host takes i64 heights; larger ones cannot verify.
            let (Ok(from), Ok(to)) = (i64::try_from(from), i64::try_from(to)) else {
                return Ok(Value::Bool(false));
            };
            Ok(Value::Bool(chrono::verify_range(
                &proofs,
                &chain,
                from as u64,
                to as u64,
                &signer()?,
            )))
        }
        ChronoOp::FindEvent | ChronoOp::TxBySender | ChronoOp::TxByRecipient => {
            let json = chrono_bytes(next())?;
            let arg = chrono_text(next())?;
            let json_op = match op {
                ChronoOp::FindEvent => JsonOp::FindEvent,
                ChronoOp::TxBySender => JsonOp::TxBySender,
                _ => JsonOp::TxByRecipient,
            };
            chrono::json_query(&json, json_op, arg.as_bytes())
                .map(Value::Bytes)
                .ok_or_else(failed)
        }
        ChronoOp::StringField { field } => {
            let json = chrono_bytes(next())?;
            let out = chrono::json_query(&json, JsonOp::StringField, field.as_bytes())
                .ok_or_else(failed)?;
            String::from_utf8(out)
                .map(Value::Text)
                .map_err(|_| failed())
        }
        ChronoOp::U64Field { field } => {
            let json = chrono_bytes(next())?;
            let out =
                chrono::json_query(&json, JsonOp::U64Field, field.as_bytes()).ok_or_else(failed)?;
            let raw: [u8; 8] = out.as_slice().try_into().map_err(|_| failed())?;
            Ok(Value::UInt(u64::from_le_bytes(raw) as u128))
        }
    }
}

/// Map value types stored as numeric amounts (balances): missing keys default
/// to 0, `put` adds with overflow checks and `take` subtracts.
fn is_amount_type(ty: &CoreType) -> bool {
    matches!(ty, CoreType::UInt { .. } | CoreType::Asset(_))
}

fn map_max_entries(contract: &CoreContract, map: &str) -> Option<u32> {
    contract
        .storage
        .iter()
        .find(|field| field.name == map)
        .and_then(|field| match &field.ty {
            CoreType::Map { max_entries, .. } => *max_entries,
            _ => None,
        })
}

fn storage_type_name(ty: &CoreType) -> &'static str {
    match ty {
        CoreType::Unit => "unit",
        CoreType::Bool => "bool",
        CoreType::UInt { .. } | CoreType::Asset(_) => "uint",
        CoreType::Int { .. } => "int",
        CoreType::Text | CoreType::Address { .. } => "text",
        CoreType::Bytes => "bytes",
        _ => "storage value",
    }
}

fn storage_value_matches(ty: &CoreType, value: &Value) -> bool {
    match ty {
        CoreType::Unit => matches!(value, Value::Unit),
        CoreType::Bool => matches!(value, Value::Bool(_)),
        CoreType::Int { .. } => matches!(value, Value::Int(_)),
        CoreType::Text | CoreType::Address { .. } => matches!(value, Value::Text(_)),
        CoreType::Bytes => matches!(value, Value::Bytes(_)),
        CoreType::UInt { .. } | CoreType::Asset(_) => matches!(value, Value::UInt(_)),
        _ => false,
    }
}

fn default_storage_value(ty: &CoreType) -> Option<Value> {
    match ty {
        CoreType::Unit => Some(Value::Unit),
        CoreType::Bool => Some(Value::Bool(false)),
        CoreType::UInt { .. } | CoreType::Asset(_) => Some(Value::UInt(0)),
        CoreType::Int { .. } => Some(Value::Int(0)),
        CoreType::Text | CoreType::Address { .. } => Some(Value::Text(String::new())),
        CoreType::Bytes => Some(Value::Bytes(Vec::new())),
        _ => None,
    }
}

/// Deterministic storage key encoding for interpreter values.
fn storage_key_bytes(value: &Value) -> Option<Vec<u8>> {
    match value {
        Value::UInt(number) => {
            let mut bytes = vec![0x00];
            bytes.extend_from_slice(&number.to_be_bytes());
            Some(bytes)
        }
        Value::Int(number) => {
            let mut bytes = vec![0x01];
            bytes.extend_from_slice(&number.to_be_bytes());
            Some(bytes)
        }
        Value::Text(text) => {
            let mut bytes = vec![0x02];
            bytes.extend_from_slice(text.as_bytes());
            Some(bytes)
        }
        Value::Bytes(raw) => {
            let mut bytes = vec![0x03];
            bytes.extend_from_slice(raw);
            Some(bytes)
        }
        Value::Bool(flag) => Some(vec![0x04, u8::from(*flag)]),
        Value::Unit => None,
    }
}

fn literal_value(literal: &Literal) -> Value {
    match literal {
        Literal::Unit => Value::Unit,
        Literal::Bool(value) => Value::Bool(*value),
        Literal::UInt(value) => Value::UInt(*value),
        Literal::Int(value) => Value::Int(*value),
        Literal::Text(value) => Value::Text(value.clone()),
        Literal::Bytes(value) => Value::Bytes(value.clone()),
    }
}

/// State of one interpreter instance: contract, storage maps and typestate.
#[derive(Debug, Clone)]
pub struct Interpreter {
    contract: CoreContract,
    storage: BTreeMap<String, BTreeMap<Vec<u8>, Value>>,
    state: Option<String>,
}

impl Interpreter {
    pub fn new(contract: CoreContract) -> Self {
        let state = contract
            .initial_state
            .clone()
            .or_else(|| contract.states.first().cloned());
        Self {
            contract,
            storage: BTreeMap::new(),
            state,
        }
    }

    pub fn contract(&self) -> &CoreContract {
        &self.contract
    }

    pub fn state(&self) -> Option<&str> {
        self.state.as_deref()
    }

    /// Current storage entries per map (`BTreeMap` order is deterministic).
    pub fn storage(&self) -> &BTreeMap<String, BTreeMap<Vec<u8>, Value>> {
        &self.storage
    }

    /// Seeds a numeric storage balance directly (test and migration helper).
    pub fn set_balance(&mut self, map: &str, key: &Value, amount: u128) -> Result<(), AbortReason> {
        let key_bytes = self.key_bytes(key)?;
        self.storage
            .entry(map.to_string())
            .or_default()
            .insert(key_bytes, Value::UInt(amount));
        Ok(())
    }

    /// Reads an asset balance from a storage map (0 when absent).
    pub fn balance(&self, map: &str, key: &Value) -> Result<u128, AbortReason> {
        let key_bytes = self.key_bytes(key)?;
        match self
            .storage
            .get(map)
            .and_then(|entries| entries.get(&key_bytes))
        {
            None => Ok(0),
            Some(Value::UInt(amount)) => Ok(*amount),
            Some(other) => Err(AbortReason::TypeMismatch {
                expected: "uint",
                found: other.type_name(),
            }),
        }
    }

    /// Reads a storage value; missing entries return the declared map value
    /// type's default (0, false, empty text/bytes, ...).
    pub fn storage_value(&self, map: &str, key: &Value) -> Result<Value, AbortReason> {
        let key_bytes = self.key_bytes(key)?;
        let value_type = self.map_value_type(map)?;
        if let Some(stored) = self
            .storage
            .get(map)
            .and_then(|entries| entries.get(&key_bytes))
        {
            return Ok(stored.clone());
        }
        if is_amount_type(&value_type) {
            return Ok(Value::UInt(0));
        }
        default_storage_value(&value_type).ok_or(AbortReason::TypeMismatch {
            expected: "storable map value",
            found: storage_type_name(&value_type),
        })
    }

    fn map_value_type(&self, map: &str) -> Result<CoreType, AbortReason> {
        self.contract
            .storage
            .iter()
            .find_map(|field| match &field.ty {
                CoreType::Map { value, .. } if field.name == map => Some((**value).clone()),
                _ => None,
            })
            .ok_or_else(|| AbortReason::UnknownStorageMap(map.to_string()))
    }

    fn key_bytes(&self, value: &Value) -> Result<Vec<u8>, AbortReason> {
        storage_key_bytes(value).ok_or(AbortReason::InvalidStorageKey(0))
    }

    /// Runs one handler call atomically. On error, storage and state are untouched.
    pub fn call(
        &mut self,
        handler_name: &str,
        args: &[Value],
        caller: &Caller,
    ) -> Result<HandlerOutcome, AbortReason> {
        let handler = self
            .contract
            .handler(handler_name)
            .ok_or_else(|| AbortReason::UnknownHandler(handler_name.to_string()))?
            .clone();

        if let Some(expected) = &handler.in_state {
            if self.state.as_deref() != Some(expected.as_str()) {
                return Err(AbortReason::WrongState {
                    handler: handler.name.clone(),
                    expected: expected.clone(),
                    actual: self.state.clone().unwrap_or_else(|| "none".to_string()),
                });
            }
        }

        let capabilities = match &handler.by {
            CallerSpec::Anyone => BTreeSet::new(),
            CallerSpec::Role(role) => {
                if !caller.roles.contains(role) {
                    return Err(AbortReason::Unauthorized(handler.name.clone()));
                }
                BTreeSet::from([role.clone()])
            }
            CallerSpec::Actor(actor) => {
                let allowed = matches!(
                    (&caller.address, caller.actors.get(actor)),
                    (Some(address), Some(expected)) if address == expected
                );
                if !allowed {
                    return Err(AbortReason::Unauthorized(handler.name.clone()));
                }
                BTreeSet::new()
            }
        };

        if args.len() != handler.params.len() {
            return Err(AbortReason::ArityMismatch {
                handler: handler.name.clone(),
                expected: handler.params.len(),
                actual: args.len(),
            });
        }

        let mut frame = Frame {
            contract: &self.contract,
            handler: &handler,
            caller,
            args,
            capabilities,
            env: BTreeMap::new(),
            linear_live: BTreeSet::new(),
            linear_consumed: BTreeSet::new(),
            storage: self.storage.clone(),
            state: self.state.clone(),
            sends: Vec::new(),
            events: Vec::new(),
        };

        for statement in &handler.body {
            frame.exec_stmt(statement)?;
        }
        for send in &handler.sends {
            frame.exec_send(send)?;
        }
        if let Some(id) = frame.linear_live.iter().next().copied() {
            return Err(AbortReason::LinearDropped(id.0));
        }
        if let Some(next) = &handler.next_state {
            if !self.contract.states.iter().any(|state| state == next) {
                return Err(AbortReason::UnknownState(next.clone()));
            }
            frame.state = Some(next.clone());
        }

        let outcome = HandlerOutcome {
            sends: frame.sends,
            events: frame.events,
            state: frame.state.clone(),
        };
        self.storage = frame.storage;
        self.state = frame.state;
        Ok(outcome)
    }
}

struct Frame<'a> {
    contract: &'a CoreContract,
    handler: &'a Handler,
    caller: &'a Caller,
    args: &'a [Value],
    capabilities: BTreeSet<String>,
    env: BTreeMap<ValueId, Value>,
    linear_live: BTreeSet<ValueId>,
    linear_consumed: BTreeSet<ValueId>,
    storage: BTreeMap<String, BTreeMap<Vec<u8>, Value>>,
    state: Option<String>,
    sends: Vec<OutgoingMessage>,
    events: Vec<EmittedEvent>,
}

impl Frame<'_> {
    fn operand(&mut self, operand: &Operand) -> Result<Value, AbortReason> {
        match operand {
            Operand::Lit(literal) => Ok(literal_value(literal)),
            Operand::Param(index) => self
                .args
                .get(*index as usize)
                .cloned()
                .ok_or(AbortReason::ParamOutOfRange(*index)),
            Operand::Var(id) => {
                if self.linear_live.remove(id) {
                    self.linear_consumed.insert(*id);
                } else if self.linear_consumed.contains(id) {
                    return Err(AbortReason::LinearUsedTwice(id.0));
                }
                self.env
                    .get(id)
                    .cloned()
                    .ok_or(AbortReason::MissingValue(id.0))
            }
        }
    }

    fn map_value_type(&self, map: &str) -> Result<CoreType, AbortReason> {
        self.contract
            .storage
            .iter()
            .find_map(|field| match &field.ty {
                CoreType::Map { value, .. } if field.name == map => Some((**value).clone()),
                _ => None,
            })
            .ok_or_else(|| AbortReason::UnknownStorageMap(map.to_string()))
    }

    fn exec_stmt(&mut self, statement: &Stmt) -> Result<(), AbortReason> {
        match statement {
            Stmt::Bind {
                result,
                linear,
                expr,
            } => {
                if self.env.contains_key(result) {
                    return Err(AbortReason::DuplicateValue(result.0));
                }
                let value = self.eval_expr(expr)?;
                self.env.insert(*result, value);
                if *linear {
                    self.linear_live.insert(*result);
                }
                Ok(())
            }
            Stmt::PutStorage { map, key, value } => {
                let value_type = self.map_value_type(map)?;
                let key_value = self.operand(key)?;
                let key_bytes =
                    storage_key_bytes(&key_value).ok_or(AbortReason::InvalidStorageKey(0))?;
                let value = self.operand(value)?;
                let max_entries = map_max_entries(self.contract, map);
                if is_amount_type(&value_type) {
                    let Value::UInt(amount) = value else {
                        return Err(AbortReason::TypeMismatch {
                            expected: "uint",
                            found: value.type_name(),
                        });
                    };
                    let entries = self.storage.entry(map.clone()).or_default();
                    if !entries.contains_key(&key_bytes) {
                        if let Some(max) = max_entries {
                            if entries.len() >= max as usize {
                                return Err(AbortReason::MapFull {
                                    map: map.clone(),
                                    max,
                                });
                            }
                        }
                    }
                    let current = match entries.get(&key_bytes) {
                        Some(Value::UInt(current)) => *current,
                        Some(other) => {
                            return Err(AbortReason::TypeMismatch {
                                expected: "uint",
                                found: other.type_name(),
                            })
                        }
                        None => 0,
                    };
                    let next = current.checked_add(amount).ok_or(AbortReason::Overflow)?;
                    entries.insert(key_bytes, Value::UInt(next));
                } else {
                    if !storage_value_matches(&value_type, &value) {
                        return Err(AbortReason::TypeMismatch {
                            expected: storage_type_name(&value_type),
                            found: value.type_name(),
                        });
                    }
                    let entries = self.storage.entry(map.clone()).or_default();
                    if !entries.contains_key(&key_bytes) {
                        if let Some(max) = max_entries {
                            if entries.len() >= max as usize {
                                return Err(AbortReason::MapFull {
                                    map: map.clone(),
                                    max,
                                });
                            }
                        }
                    }
                    entries.insert(key_bytes, value);
                }
                Ok(())
            }
            Stmt::SetState { state } => {
                if !self.contract.states.iter().any(|known| known == state) {
                    return Err(AbortReason::UnknownState(state.clone()));
                }
                self.state = Some(state.clone());
                Ok(())
            }
            Stmt::Emit { event, data } => {
                let mut values = Vec::with_capacity(data.len());
                for operand in data {
                    values.push(self.operand(operand)?);
                }
                self.events.push(EmittedEvent {
                    event: event.clone(),
                    data: values,
                });
                Ok(())
            }
            Stmt::Revert { reason } => Err(AbortReason::Reverted(reason.clone())),
            Stmt::If {
                condition,
                then_body,
                else_body,
            } => {
                let condition = self.operand(condition)?;
                let Value::Bool(taken) = condition else {
                    return Err(AbortReason::TypeMismatch {
                        expected: "bool",
                        found: condition.type_name(),
                    });
                };
                let body = if taken { then_body } else { else_body };
                for statement in body {
                    self.exec_stmt(statement)?;
                }
                Ok(())
            }
        }
    }

    fn eval_expr(&mut self, expr: &ExprKind) -> Result<Value, AbortReason> {
        match expr {
            ExprKind::Const { value } => Ok(literal_value(value)),
            ExprKind::Param { index } => self
                .args
                .get(*index as usize)
                .cloned()
                .ok_or(AbortReason::ParamOutOfRange(*index)),
            ExprKind::CallerAddress => self
                .caller
                .address
                .clone()
                .map(Value::Text)
                .ok_or_else(|| AbortReason::Unauthorized(self.handler.name.clone())),
            ExprKind::ContractId => self
                .caller
                .contract_id
                .clone()
                .map(Value::Text)
                .ok_or_else(|| AbortReason::MissingEnv("contract_id".to_string())),
            ExprKind::BlockHeight => self
                .caller
                .block_height
                .map(Value::UInt)
                .ok_or_else(|| AbortReason::MissingEnv("block_height".to_string())),
            ExprKind::Now => self
                .caller
                .block_timestamp
                .map(Value::UInt)
                .ok_or_else(|| AbortReason::MissingEnv("now".to_string())),
            ExprKind::Payment => self
                .caller
                .payment
                .map(Value::UInt)
                .ok_or_else(|| AbortReason::MissingEnv("payment".to_string())),
            ExprKind::CheckedBinOp { op, left, right } => {
                let left = self.operand(left)?;
                let right = self.operand(right)?;
                eval_binop(*op, left, right)
            }
            ExprKind::Compare { op, left, right } => {
                let left = self.operand(left)?;
                let right = self.operand(right)?;
                eval_compare(*op, &left, &right)
            }
            ExprKind::And { left, right } => {
                let left = self.operand(left)?;
                let right = self.operand(right)?;
                eval_logical(true, left, right)
            }
            ExprKind::Or { left, right } => {
                let left = self.operand(left)?;
                let right = self.operand(right)?;
                eval_logical(false, left, right)
            }
            ExprKind::Not { operand } => match self.operand(operand)? {
                Value::Bool(flag) => Ok(Value::Bool(!flag)),
                other => Err(AbortReason::TypeMismatch {
                    expected: "bool",
                    found: other.type_name(),
                }),
            },
            ExprKind::ContractView {
                contract,
                method,
                args,
                returns,
            } => {
                let contract = self.operand(contract)?;
                let mut values = Vec::with_capacity(args.len());
                for arg in args {
                    values.push(self.operand(arg)?);
                }
                let answer = self
                    .caller
                    .views
                    .iter()
                    .find(|view| {
                        view.contract == contract && &view.method == method && view.args == values
                    })
                    .ok_or_else(|| AbortReason::MissingEnv("contract_view".to_string()))?;
                match (&answer.result, returns) {
                    (Some(value @ Value::UInt(_)), CoreType::UInt { .. })
                    | (Some(value @ Value::Int(_)), CoreType::Int { .. })
                    | (Some(value @ Value::Bool(_)), CoreType::Bool) => Ok(value.clone()),
                    _ => Err(AbortReason::Reverted(VIEW_FAILED.to_string())),
                }
            }
            ExprKind::ChronoQuery { op, inputs } => {
                if inputs.len() != op.arity() {
                    return Err(AbortReason::TypeMismatch {
                        expected: "chrono query operands",
                        found: "wrong operand count",
                    });
                }
                let mut values = Vec::with_capacity(inputs.len());
                for input in inputs {
                    values.push(self.operand(input)?);
                }
                eval_chrono_query(op, values)
            }
            ExprKind::HashSha256 { input } => match self.operand(input)? {
                Value::Bytes(raw) => Ok(Value::Bytes(Sha256::digest(&raw).to_vec())),
                Value::Text(text) => Ok(Value::Bytes(Sha256::digest(text.as_bytes()).to_vec())),
                other => Err(AbortReason::TypeMismatch {
                    expected: "bytes or text",
                    found: other.type_name(),
                }),
            },
            ExprKind::VerifySignature {
                message,
                signature,
                public_key,
            } => {
                let message_bytes = match self.operand(message)? {
                    Value::Bytes(raw) => raw,
                    Value::Text(text) => text.into_bytes(),
                    other => {
                        return Err(AbortReason::TypeMismatch {
                            expected: "bytes or text",
                            found: other.type_name(),
                        })
                    }
                };
                let signature_bytes = match self.operand(signature)? {
                    Value::Bytes(raw) => raw,
                    other => {
                        return Err(AbortReason::TypeMismatch {
                            expected: "bytes",
                            found: other.type_name(),
                        })
                    }
                };
                let public_key_bytes = match self.operand(public_key)? {
                    Value::Bytes(raw) => raw,
                    other => {
                        return Err(AbortReason::TypeMismatch {
                            expected: "bytes",
                            found: other.type_name(),
                        })
                    }
                };
                Ok(Value::Bool(verify_ed25519_bytes(
                    &message_bytes,
                    &signature_bytes,
                    &public_key_bytes,
                )))
            }
            ExprKind::StorageGet { map, key } => {
                let value_type = self.map_value_type(map)?;
                let key_value = self.operand(key)?;
                let key_bytes =
                    storage_key_bytes(&key_value).ok_or(AbortReason::InvalidStorageKey(0))?;
                if is_amount_type(&value_type) {
                    let amount = match self
                        .storage
                        .get(map)
                        .and_then(|entries| entries.get(&key_bytes))
                    {
                        Some(Value::UInt(amount)) => *amount,
                        Some(other) => {
                            return Err(AbortReason::TypeMismatch {
                                expected: "uint",
                                found: other.type_name(),
                            })
                        }
                        None => 0,
                    };
                    Ok(Value::UInt(amount))
                } else if let Some(stored) = self
                    .storage
                    .get(map)
                    .and_then(|entries| entries.get(&key_bytes))
                {
                    Ok(stored.clone())
                } else {
                    default_storage_value(&value_type).ok_or(AbortReason::TypeMismatch {
                        expected: "storable map value",
                        found: storage_type_name(&value_type),
                    })
                }
            }
            ExprKind::StorageTake { map, key, amount } => {
                let value_type = self.map_value_type(map)?;
                let key_value = self.operand(key)?;
                let key_bytes =
                    storage_key_bytes(&key_value).ok_or(AbortReason::InvalidStorageKey(0))?;
                let amount = self.operand(amount)?;
                let Value::UInt(requested) = amount else {
                    return Err(AbortReason::TypeMismatch {
                        expected: "uint",
                        found: amount.type_name(),
                    });
                };
                if !is_amount_type(&value_type) {
                    return Err(AbortReason::TypeMismatch {
                        expected: "uint amount map",
                        found: storage_type_name(&value_type),
                    });
                }
                let entries = self.storage.entry(map.clone()).or_default();
                let available = match entries.get(&key_bytes) {
                    Some(Value::UInt(available)) => *available,
                    Some(other) => {
                        return Err(AbortReason::TypeMismatch {
                            expected: "uint",
                            found: other.type_name(),
                        })
                    }
                    None => 0,
                };
                if available < requested {
                    return Err(AbortReason::InsufficientBalance {
                        map: map.clone(),
                        available,
                        requested,
                    });
                }
                let remaining = available - requested;
                if remaining == 0 {
                    entries.remove(&key_bytes);
                } else {
                    entries.insert(key_bytes, Value::UInt(remaining));
                }
                Ok(Value::UInt(requested))
            }
            ExprKind::AssetMint { asset, cap, amount } => {
                let declared = self
                    .contract
                    .assets
                    .iter()
                    .any(|declaration| &declaration.name == asset);
                if !declared {
                    return Err(AbortReason::TypeMismatch {
                        expected: "declared asset",
                        found: "undeclared asset",
                    });
                }
                if !self.capabilities.contains(cap) {
                    return Err(AbortReason::MissingCapability(cap.clone()));
                }
                let amount = self.operand(amount)?;
                match amount {
                    Value::UInt(value) => Ok(Value::UInt(value)),
                    other => Err(AbortReason::TypeMismatch {
                        expected: "uint",
                        found: other.type_name(),
                    }),
                }
            }
            ExprKind::AssetMerge { asset, left, right } => {
                let declared = self
                    .contract
                    .assets
                    .iter()
                    .any(|declaration| &declaration.name == asset);
                if !declared {
                    return Err(AbortReason::TypeMismatch {
                        expected: "declared asset",
                        found: "undeclared asset",
                    });
                }
                let left = self.operand(left)?;
                let right = self.operand(right)?;
                match (left, right) {
                    (Value::UInt(a), Value::UInt(b)) => a
                        .checked_add(b)
                        .map(Value::UInt)
                        .ok_or(AbortReason::Overflow),
                    (left, _) if !matches!(left, Value::UInt(_)) => {
                        Err(AbortReason::TypeMismatch {
                            expected: "uint",
                            found: left.type_name(),
                        })
                    }
                    (_, right) => Err(AbortReason::TypeMismatch {
                        expected: "uint",
                        found: right.type_name(),
                    }),
                }
            }
            ExprKind::AssetBurn { asset, cap, value } => {
                let declared = self
                    .contract
                    .assets
                    .iter()
                    .any(|declaration| &declaration.name == asset);
                if !declared {
                    return Err(AbortReason::TypeMismatch {
                        expected: "declared asset",
                        found: "undeclared asset",
                    });
                }
                if !self.capabilities.contains(cap) {
                    return Err(AbortReason::MissingCapability(cap.clone()));
                }
                let value = self.operand(value)?;
                match value {
                    Value::UInt(_) => Ok(Value::Unit),
                    other => Err(AbortReason::TypeMismatch {
                        expected: "uint",
                        found: other.type_name(),
                    }),
                }
            }
        }
    }

    fn exec_send(&mut self, send: &SendMessage) -> Result<(), AbortReason> {
        let recipient = self.operand(&send.recipient)?;
        let (asset, amount) = match &send.value {
            Some(AssetTransfer { asset, amount }) => {
                let value = self.operand(amount)?;
                let Value::UInt(amount) = value else {
                    return Err(AbortReason::TypeMismatch {
                        expected: "uint",
                        found: value.type_name(),
                    });
                };
                (Some(asset.clone()), Some(amount))
            }
            None => (None, None),
        };
        let args = send
            .args
            .iter()
            .map(|arg| self.operand(arg))
            .collect::<Result<Vec<_>, _>>()?;
        self.sends.push(OutgoingMessage {
            args,
            route: send.route.clone(),
            recipient,
            asset,
            amount,
        });
        Ok(())
    }
}

/// Verifies an Ed25519 signature over raw message bytes. Malformed signature
/// or public-key bytes are an invalid signature (`false`), matching the
/// `VerifySignature` graph node and BaaLS host function.
fn verify_ed25519_bytes(message: &[u8], signature: &[u8], public_key: &[u8]) -> bool {
    let Ok(signature) = Signature::from_slice(signature) else {
        return false;
    };
    let Ok(public_key): Result<[u8; 32], _> = public_key.try_into() else {
        return false;
    };
    let Ok(public_key) = VerifyingKey::from_bytes(&public_key) else {
        return false;
    };
    public_key.verify(message, &signature).is_ok()
}

fn eval_logical(is_and: bool, left: Value, right: Value) -> Result<Value, AbortReason> {
    let Value::Bool(left) = left else {
        return Err(AbortReason::TypeMismatch {
            expected: "bool",
            found: left.type_name(),
        });
    };
    let Value::Bool(right) = right else {
        return Err(AbortReason::TypeMismatch {
            expected: "bool",
            found: right.type_name(),
        });
    };
    Ok(Value::Bool(if is_and {
        left && right
    } else {
        left || right
    }))
}

fn eval_binop(op: BinaryOp, left: Value, right: Value) -> Result<Value, AbortReason> {
    match (left, right) {
        (Value::UInt(a), Value::UInt(b)) => {
            let value = match op {
                BinaryOp::Add => a.checked_add(b).ok_or(AbortReason::Overflow)?,
                BinaryOp::Sub => a.checked_sub(b).ok_or(AbortReason::Underflow)?,
                BinaryOp::Mul => a.checked_mul(b).ok_or(AbortReason::Overflow)?,
                BinaryOp::Div => {
                    if b == 0 {
                        return Err(AbortReason::DivideByZero);
                    }
                    a / b
                }
                BinaryOp::Rem => {
                    if b == 0 {
                        return Err(AbortReason::DivideByZero);
                    }
                    a % b
                }
            };
            Ok(Value::UInt(value))
        }
        (Value::Int(a), Value::Int(b)) => {
            let value = match op {
                BinaryOp::Add => a.checked_add(b).ok_or(AbortReason::Overflow)?,
                BinaryOp::Sub => a.checked_sub(b).ok_or(AbortReason::Underflow)?,
                BinaryOp::Mul => a.checked_mul(b).ok_or(AbortReason::Overflow)?,
                BinaryOp::Div => {
                    if b == 0 {
                        return Err(AbortReason::DivideByZero);
                    }
                    a.checked_div(b).ok_or(AbortReason::Overflow)?
                }
                BinaryOp::Rem => {
                    if b == 0 {
                        return Err(AbortReason::DivideByZero);
                    }
                    a.checked_rem(b).ok_or(AbortReason::Overflow)?
                }
            };
            Ok(Value::Int(value))
        }
        (left, right) => Err(AbortReason::TypeMismatch {
            expected: "two integers of the same signedness",
            found: if matches!(left, Value::UInt(_) | Value::Int(_)) {
                right.type_name()
            } else {
                left.type_name()
            },
        }),
    }
}

fn eval_compare(op: CompareOp, left: &Value, right: &Value) -> Result<Value, AbortReason> {
    let ordering = match (left, right) {
        (Value::UInt(a), Value::UInt(b)) => Some(a.cmp(b)),
        (Value::Int(a), Value::Int(b)) => Some(a.cmp(b)),
        (Value::Text(a), Value::Text(b)) => Some(a.cmp(b)),
        _ => None,
    };
    let result = match op {
        CompareOp::Eq => left == right,
        CompareOp::Ne => left != right,
        CompareOp::Lt => {
            ordering.ok_or(AbortReason::TypeMismatch {
                expected: "matching comparable values",
                found: right.type_name(),
            })? == std::cmp::Ordering::Less
        }
        CompareOp::Le => {
            ordering.ok_or(AbortReason::TypeMismatch {
                expected: "matching comparable values",
                found: right.type_name(),
            })? != std::cmp::Ordering::Greater
        }
        CompareOp::Gt => {
            ordering.ok_or(AbortReason::TypeMismatch {
                expected: "matching comparable values",
                found: right.type_name(),
            })? == std::cmp::Ordering::Greater
        }
        CompareOp::Ge => {
            ordering.ok_or(AbortReason::TypeMismatch {
                expected: "matching comparable values",
                found: right.type_name(),
            })? != std::cmp::Ordering::Less
        }
    };
    Ok(Value::Bool(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{
        AssetDecl, AssetKind, CallerSpec, CoreType, Effect, Handler, Param, StorageField,
    };

    fn address_param(name: &str) -> Param {
        Param {
            name: name.to_string(),
            ty: CoreType::Address { chain: None },
        }
    }

    fn amount_param(name: &str) -> Param {
        Param {
            name: name.to_string(),
            ty: CoreType::UInt { bits: 128 },
        }
    }

    fn balances_storage() -> StorageField {
        StorageField {
            name: "balances".to_string(),
            ty: CoreType::Map {
                key: Box::new(CoreType::Address { chain: None }),
                value: Box::new(CoreType::Asset("Coin".to_string())),
                max_entries: None,
            },
        }
    }

    /// The `Token` example from LANGUAGE_CORE_DESIGN.md, in CoreIR.
    fn token_contract() -> CoreContract {
        CoreContract::new("Token")
            .with_assets(vec![AssetDecl {
                name: "Coin".to_string(),
                kind: AssetKind::Coin,
            }])
            .with_roles(&["Minter"])
            .with_storage(vec![balances_storage()])
            .with_handler(Handler {
                name: "transfer".to_string(),
                by: CallerSpec::Anyone,
                uses: vec![Effect::Write("balances".to_string())],
                in_state: None,
                next_state: None,
                params: vec![address_param("to"), amount_param("amount")],
                body: vec![
                    Stmt::Bind {
                        result: ValueId(0),
                        linear: false,
                        expr: ExprKind::CallerAddress,
                    },
                    Stmt::Bind {
                        result: ValueId(1),
                        linear: true,
                        expr: ExprKind::StorageTake {
                            map: "balances".to_string(),
                            key: Operand::Var(ValueId(0)),
                            amount: Operand::Param(1),
                        },
                    },
                    Stmt::PutStorage {
                        map: "balances".to_string(),
                        key: Operand::Param(0),
                        value: Operand::Var(ValueId(1)),
                    },
                ],
                sends: vec![],
            })
            .with_handler(Handler {
                name: "mint".to_string(),
                by: CallerSpec::Role("Minter".to_string()),
                uses: vec![Effect::Write("balances".to_string())],
                in_state: None,
                next_state: None,
                params: vec![address_param("to"), amount_param("amount")],
                body: vec![
                    Stmt::Bind {
                        result: ValueId(0),
                        linear: true,
                        expr: ExprKind::AssetMint {
                            asset: "Coin".to_string(),
                            cap: "Minter".to_string(),
                            amount: Operand::Param(1),
                        },
                    },
                    Stmt::PutStorage {
                        map: "balances".to_string(),
                        key: Operand::Param(0),
                        value: Operand::Var(ValueId(0)),
                    },
                ],
                sends: vec![],
            })
    }

    fn text(value: &str) -> Value {
        Value::Text(value.to_string())
    }

    #[test]
    fn mint_then_transfer_conserves_total_supply() {
        let mut interpreter = Interpreter::new(token_contract());
        let minter = Caller::anyone().with_role("Minter");
        let alice = Caller::anyone().with_address("alice");
        let bob = text("bob");

        interpreter
            .call("mint", &[text("alice"), Value::UInt(100)], &minter)
            .unwrap();
        interpreter
            .call("transfer", &[bob.clone(), Value::UInt(40)], &alice)
            .unwrap();

        let alice_key = text("alice");
        assert_eq!(interpreter.balance("balances", &alice_key).unwrap(), 60);
        assert_eq!(interpreter.balance("balances", &bob).unwrap(), 40);
        assert_eq!(
            interpreter.balance("balances", &alice_key).unwrap()
                + interpreter.balance("balances", &bob).unwrap(),
            100
        );
    }

    #[test]
    fn insufficient_balance_aborts_and_leaves_storage_untouched() {
        let mut interpreter = Interpreter::new(token_contract());
        interpreter
            .set_balance("balances", &text("alice"), 25)
            .unwrap();
        let alice = Caller::anyone().with_address("alice");
        let error = interpreter
            .call("transfer", &[text("bob"), Value::UInt(30)], &alice)
            .unwrap_err();
        assert_eq!(
            error,
            AbortReason::InsufficientBalance {
                map: "balances".to_string(),
                available: 25,
                requested: 30
            }
        );
        assert_eq!(interpreter.balance("balances", &text("alice")).unwrap(), 25);
        assert_eq!(interpreter.balance("balances", &text("bob")).unwrap(), 0);
    }

    #[test]
    fn mint_requires_the_minter_role_and_never_changes_supply_without_it() {
        let mut interpreter = Interpreter::new(token_contract());
        let attacker = Caller::anyone().with_address("mallory");
        let error = interpreter
            .call("mint", &[text("mallory"), Value::UInt(1_000)], &attacker)
            .unwrap_err();
        assert_eq!(error, AbortReason::Unauthorized("mint".to_string()));
        assert_eq!(
            interpreter.balance("balances", &text("mallory")).unwrap(),
            0
        );
    }

    #[test]
    fn checked_arithmetic_aborts_on_overflow_underflow_and_zero_division() {
        assert_eq!(
            eval_binop(BinaryOp::Add, Value::UInt(u128::MAX), Value::UInt(1)),
            Err(AbortReason::Overflow)
        );
        assert_eq!(
            eval_binop(BinaryOp::Sub, Value::UInt(1), Value::UInt(2)),
            Err(AbortReason::Underflow)
        );
        assert_eq!(
            eval_binop(BinaryOp::Div, Value::UInt(1), Value::UInt(0)),
            Err(AbortReason::DivideByZero)
        );
        assert_eq!(
            eval_binop(BinaryOp::Add, Value::Int(i128::MAX), Value::Int(1)),
            Err(AbortReason::Overflow)
        );
        assert_eq!(
            eval_binop(BinaryOp::Div, Value::Int(i128::MIN), Value::Int(-1)),
            Err(AbortReason::Overflow)
        );
        assert_eq!(
            eval_binop(BinaryOp::Div, Value::UInt(7), Value::UInt(2)),
            Ok(Value::UInt(3))
        );
    }

    #[test]
    fn overflow_in_mint_aborts_atomically() {
        let mut interpreter = Interpreter::new(token_contract());
        let minter = Caller::anyone().with_role("Minter");
        interpreter
            .set_balance("balances", &text("alice"), u128::MAX)
            .unwrap();
        let error = interpreter
            .call("mint", &[text("alice"), Value::UInt(1)], &minter)
            .unwrap_err();
        assert_eq!(error, AbortReason::Overflow);
        assert_eq!(
            interpreter.balance("balances", &text("alice")).unwrap(),
            u128::MAX
        );
    }

    #[test]
    fn dropping_a_linear_coin_is_refused() {
        let mut contract = token_contract();
        contract.handlers[0].body.pop(); // forget balances.put(to, c)
        let mut interpreter = Interpreter::new(contract);
        interpreter
            .set_balance("balances", &text("alice"), 10)
            .unwrap();
        let alice = Caller::anyone().with_address("alice");
        let error = interpreter
            .call("transfer", &[text("bob"), Value::UInt(4)], &alice)
            .unwrap_err();
        assert_eq!(error, AbortReason::LinearDropped(1));
        assert_eq!(interpreter.balance("balances", &text("alice")).unwrap(), 10);
    }

    #[test]
    fn using_a_linear_coin_twice_is_refused() {
        let mut contract = token_contract();
        contract.handlers[0].body.push(Stmt::PutStorage {
            map: "balances".to_string(),
            key: Operand::Param(0),
            value: Operand::Var(ValueId(1)),
        });
        let mut interpreter = Interpreter::new(contract);
        interpreter
            .set_balance("balances", &text("alice"), 10)
            .unwrap();
        let alice = Caller::anyone().with_address("alice");
        let error = interpreter
            .call("transfer", &[text("bob"), Value::UInt(4)], &alice)
            .unwrap_err();
        assert_eq!(error, AbortReason::LinearUsedTwice(1));
        // The whole call aborted, so neither balance changed.
        assert_eq!(interpreter.balance("balances", &text("alice")).unwrap(), 10);
        assert_eq!(interpreter.balance("balances", &text("bob")).unwrap(), 0);
    }

    /// Escrow example from the design doc: typestate + actor guard + queued send.
    fn escrow_contract() -> CoreContract {
        CoreContract::new("Escrow")
            .with_assets(vec![AssetDecl {
                name: "Native".to_string(),
                kind: AssetKind::Coin,
            }])
            .with_roles(&["Arbiter"])
            .with_states(&["Open", "Released", "Refunded"])
            .with_storage(vec![StorageField {
                name: "held".to_string(),
                ty: CoreType::Map {
                    key: Box::new(CoreType::Address { chain: None }),
                    value: Box::new(CoreType::Asset("Native".to_string())),
                    max_entries: None,
                },
            }])
            .with_handler(Handler {
                name: "deposit".to_string(),
                by: CallerSpec::Actor("buyer".to_string()),
                uses: vec![Effect::Write("held".to_string())],
                in_state: Some("Open".to_string()),
                next_state: None,
                params: vec![amount_param("amount")],
                body: vec![
                    Stmt::Bind {
                        result: ValueId(0),
                        linear: true,
                        expr: ExprKind::Param { index: 0 },
                    },
                    Stmt::PutStorage {
                        map: "held".to_string(),
                        key: Operand::Lit(Literal::Text("escrow".to_string())),
                        value: Operand::Var(ValueId(0)),
                    },
                ],
                sends: vec![],
            })
            .with_handler(Handler {
                name: "release".to_string(),
                by: CallerSpec::Role("Arbiter".to_string()),
                uses: vec![
                    Effect::Write("held".to_string()),
                    Effect::Send("native".to_string()),
                    Effect::Emit("Released".to_string()),
                ],
                in_state: Some("Open".to_string()),
                next_state: Some("Released".to_string()),
                params: vec![address_param("to"), amount_param("amount")],
                body: vec![
                    Stmt::Bind {
                        result: ValueId(0),
                        linear: true,
                        expr: ExprKind::StorageTake {
                            map: "held".to_string(),
                            key: Operand::Lit(Literal::Text("escrow".to_string())),
                            amount: Operand::Param(1),
                        },
                    },
                    Stmt::Emit {
                        event: "Released".to_string(),
                        data: vec![Operand::Lit(Literal::Text("escrow".to_string()))],
                    },
                ],
                sends: vec![SendMessage {
                    args: vec![],
                    route: "native".to_string(),
                    recipient: Operand::Param(0),
                    value: Some(AssetTransfer {
                        asset: "Native".to_string(),
                        amount: Operand::Var(ValueId(0)),
                    }),
                }],
            })
    }

    #[test]
    fn escrow_enforces_actor_guard_typestate_and_queued_send() {
        let mut interpreter = Interpreter::new(escrow_contract());
        let buyer = Caller {
            address: Some("0xbuyer".to_string()),
            actors: BTreeMap::from([("buyer".to_string(), "0xbuyer".to_string())]),
            ..Caller::default()
        };
        let stranger = Caller::anyone().with_address("0xstranger");

        // `by buyer` rejects anyone else.
        assert_eq!(
            interpreter
                .call("deposit", &[Value::UInt(50)], &stranger)
                .unwrap_err(),
            AbortReason::Unauthorized("deposit".to_string())
        );
        interpreter
            .call("deposit", &[Value::UInt(50)], &buyer)
            .unwrap();
        assert_eq!(interpreter.balance("held", &text("escrow")).unwrap(), 50);

        let arbiter = Caller::anyone().with_role("Arbiter");
        assert_eq!(
            interpreter
                .call("release", &[text("seller"), Value::UInt(20)], &stranger)
                .unwrap_err(),
            AbortReason::Unauthorized("release".to_string())
        );

        let outcome = interpreter
            .call("release", &[text("seller"), Value::UInt(20)], &arbiter)
            .unwrap();
        assert_eq!(outcome.state.as_deref(), Some("Released"));
        assert_eq!(outcome.events.len(), 1);
        assert_eq!(outcome.events[0].event, "Released");
        assert_eq!(
            outcome.sends,
            vec![OutgoingMessage {
                args: vec![],
                route: "native".to_string(),
                recipient: text("seller"),
                asset: Some("Native".to_string()),
                amount: Some(20),
            }]
        );
        assert_eq!(interpreter.balance("held", &text("escrow")).unwrap(), 30);

        // Released is terminal: a second release is refused.
        assert_eq!(
            interpreter
                .call("release", &[text("seller"), Value::UInt(30)], &arbiter)
                .unwrap_err(),
            AbortReason::WrongState {
                handler: "release".to_string(),
                expected: "Open".to_string(),
                actual: "Released".to_string()
            }
        );
        assert_eq!(interpreter.state(), Some("Released"));
    }

    #[test]
    fn bounded_maps_reject_new_keys_when_full_and_allow_updates() {
        let map_field = |name: &str, value: CoreType, max_entries: Option<u32>| StorageField {
            name: name.to_string(),
            ty: CoreType::Map {
                key: Box::new(CoreType::Text),
                value: Box::new(value),
                max_entries,
            },
        };
        let contract = CoreContract::new("Bounded")
            .with_storage(vec![
                map_field("amounts", CoreType::UInt { bits: 128 }, Some(2)),
                map_field("labels", CoreType::Text, Some(1)),
            ])
            .with_handler(Handler {
                name: "put_amount".to_string(),
                by: CallerSpec::Anyone,
                uses: vec![Effect::Write("amounts".to_string())],
                in_state: None,
                next_state: None,
                params: vec![text_param("key"), amount_param("amount")],
                body: vec![Stmt::PutStorage {
                    map: "amounts".to_string(),
                    key: Operand::Param(0),
                    value: Operand::Param(1),
                }],
                sends: vec![],
            })
            .with_handler(Handler {
                name: "put_label".to_string(),
                by: CallerSpec::Anyone,
                uses: vec![Effect::Write("labels".to_string())],
                in_state: None,
                next_state: None,
                params: vec![text_param("key"), text_param("value")],
                body: vec![Stmt::PutStorage {
                    map: "labels".to_string(),
                    key: Operand::Param(0),
                    value: Operand::Param(1),
                }],
                sends: vec![],
            });
        let mut interpreter = Interpreter::new(contract);
        let anyone = Caller::anyone();
        interpreter
            .call("put_amount", &[text("a"), Value::UInt(1)], &anyone)
            .unwrap();
        interpreter
            .call("put_amount", &[text("b"), Value::UInt(2)], &anyone)
            .unwrap();
        assert_eq!(
            interpreter
                .call("put_amount", &[text("c"), Value::UInt(3)], &anyone)
                .unwrap_err(),
            AbortReason::MapFull {
                map: "amounts".to_string(),
                max: 2
            }
        );
        assert_eq!(interpreter.balance("amounts", &text("a")).unwrap(), 1);
        // Updating an existing key is allowed at capacity.
        interpreter
            .call("put_amount", &[text("a"), Value::UInt(4)], &anyone)
            .unwrap();
        assert_eq!(interpreter.balance("amounts", &text("a")).unwrap(), 5);

        interpreter
            .call("put_label", &[text("x"), text("one")], &anyone)
            .unwrap();
        assert_eq!(
            interpreter
                .call("put_label", &[text("y"), text("two")], &anyone)
                .unwrap_err(),
            AbortReason::MapFull {
                map: "labels".to_string(),
                max: 1
            }
        );
        interpreter
            .call("put_label", &[text("x"), text("updated")], &anyone)
            .unwrap();
        assert_eq!(
            interpreter.storage_value("labels", &text("x")).unwrap(),
            Value::Text("updated".to_string())
        );
    }

    fn text_param(name: &str) -> Param {
        Param {
            name: name.to_string(),
            ty: CoreType::Text,
        }
    }

    #[test]
    fn aborted_handler_does_not_commit_queued_messages_or_state() {
        let mut interpreter = Interpreter::new(escrow_contract());
        let buyer = Caller {
            address: Some("0xbuyer".to_string()),
            actors: BTreeMap::from([("buyer".to_string(), "0xbuyer".to_string())]),
            ..Caller::default()
        };
        interpreter
            .call("deposit", &[Value::UInt(5)], &buyer)
            .unwrap();
        let arbiter = Caller::anyone().with_role("Arbiter");
        let error = interpreter
            .call("release", &[text("seller"), Value::UInt(50)], &arbiter)
            .unwrap_err();
        assert_eq!(
            error,
            AbortReason::InsufficientBalance {
                map: "held".to_string(),
                available: 5,
                requested: 50
            }
        );
        assert_eq!(interpreter.state(), Some("Open"));
        assert_eq!(interpreter.balance("held", &text("escrow")).unwrap(), 5);
    }

    #[test]
    fn asset_burn_requires_capability_and_uint_value() {
        let burn_contract = |by: CallerSpec, value: Literal| {
            CoreContract::new("Burn")
                .with_assets(vec![AssetDecl {
                    name: "Coin".to_string(),
                    kind: AssetKind::Coin,
                }])
                .with_roles(&["Minter"])
                .with_handler(Handler {
                    name: "burn".to_string(),
                    by,
                    uses: vec![],
                    in_state: None,
                    next_state: None,
                    params: vec![],
                    body: vec![
                        Stmt::Bind {
                            result: ValueId(0),
                            linear: true,
                            expr: ExprKind::Const { value },
                        },
                        Stmt::Bind {
                            result: ValueId(1),
                            linear: false,
                            expr: ExprKind::AssetBurn {
                                asset: "Coin".to_string(),
                                cap: "Minter".to_string(),
                                value: Operand::Var(ValueId(0)),
                            },
                        },
                    ],
                    sends: vec![],
                })
        };

        let mut interpreter = Interpreter::new(burn_contract(CallerSpec::Anyone, Literal::UInt(5)));
        assert_eq!(
            interpreter
                .call("burn", &[], &Caller::anyone().with_role("Minter"))
                .unwrap_err(),
            AbortReason::MissingCapability("Minter".to_string())
        );

        let mut interpreter = Interpreter::new(burn_contract(
            CallerSpec::Role("Minter".to_string()),
            Literal::Bool(true),
        ));
        assert_eq!(
            interpreter
                .call("burn", &[], &Caller::anyone().with_role("Minter"))
                .unwrap_err(),
            AbortReason::TypeMismatch {
                expected: "uint",
                found: "bool",
            }
        );

        let mut interpreter = Interpreter::new(burn_contract(
            CallerSpec::Role("Minter".to_string()),
            Literal::UInt(5),
        ));
        assert!(interpreter
            .call("burn", &[], &Caller::anyone().with_role("Minter"))
            .is_ok());
    }

    #[test]
    fn verify_signature_checks_ed25519_and_reports_type_mismatches() {
        const MESSAGE: &str = "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa";
        const SIGNATURE_HEX: &str = "f984d6ce0945988ef50ebe934dd27c2d51598383b74328cca0403c508ef5411a7f4d1ebb2830321ab2af159a6091bc956fbdb69d490194cb508ba243dd864503";
        const PUBLIC_KEY_HEX: &str =
            "9a7d96547c998e805816a8843d88cb9d8ad7da58f1e56eeefd974306a5dab8b1";
        let signature = hex::decode(SIGNATURE_HEX).unwrap();
        let public_key = hex::decode(PUBLIC_KEY_HEX).unwrap();
        let contract = CoreContract::new("Signature")
            .with_storage(vec![StorageField {
                name: "results".to_string(),
                ty: CoreType::Map {
                    key: Box::new(CoreType::Text),
                    value: Box::new(CoreType::Bool),
                    max_entries: None,
                },
            }])
            .with_handler(Handler {
                name: "check".to_string(),
                by: CallerSpec::Anyone,
                uses: vec![Effect::Write("results".to_string())],
                in_state: None,
                next_state: None,
                params: vec![
                    Param {
                        name: "message".to_string(),
                        ty: CoreType::Text,
                    },
                    Param {
                        name: "signature".to_string(),
                        ty: CoreType::Bytes,
                    },
                    Param {
                        name: "public_key".to_string(),
                        ty: CoreType::Bytes,
                    },
                ],
                body: vec![
                    Stmt::Bind {
                        result: ValueId(0),
                        linear: false,
                        expr: ExprKind::VerifySignature {
                            message: Operand::Param(0),
                            signature: Operand::Param(1),
                            public_key: Operand::Param(2),
                        },
                    },
                    Stmt::PutStorage {
                        map: "results".to_string(),
                        key: Operand::Lit(Literal::Text("ok".to_string())),
                        value: Operand::Var(ValueId(0)),
                    },
                ],
                sends: vec![],
            });
        let mut interpreter = Interpreter::new(contract);
        let stored =
            |interpreter: &Interpreter| interpreter.storage_value("results", &text("ok")).unwrap();
        let valid_args = vec![
            text(MESSAGE),
            Value::Bytes(signature.clone()),
            Value::Bytes(public_key.clone()),
        ];
        interpreter
            .call("check", &valid_args, &Caller::anyone())
            .unwrap();
        assert_eq!(stored(&interpreter), Value::Bool(true));

        let mut tampered = signature.clone();
        tampered[0] ^= 0xff;
        interpreter
            .call(
                "check",
                &[
                    text(MESSAGE),
                    Value::Bytes(tampered),
                    Value::Bytes(public_key.clone()),
                ],
                &Caller::anyone(),
            )
            .unwrap();
        assert_eq!(stored(&interpreter), Value::Bool(false));

        // Malformed signature/public-key bytes verify as false, not an abort.
        interpreter
            .call(
                "check",
                &[
                    text(MESSAGE),
                    Value::Bytes(vec![1, 2, 3]),
                    Value::Bytes(vec![4, 5]),
                ],
                &Caller::anyone(),
            )
            .unwrap();
        assert_eq!(stored(&interpreter), Value::Bool(false));

        assert_eq!(
            interpreter
                .call(
                    "check",
                    &[
                        Value::UInt(5),
                        Value::Bytes(signature.clone()),
                        Value::Bytes(public_key.clone()),
                    ],
                    &Caller::anyone(),
                )
                .unwrap_err(),
            AbortReason::TypeMismatch {
                expected: "bytes or text",
                found: "uint",
            }
        );
        assert_eq!(
            interpreter
                .call(
                    "check",
                    &[text(MESSAGE), text("not-bytes"), Value::Bytes(public_key),],
                    &Caller::anyone(),
                )
                .unwrap_err(),
            AbortReason::TypeMismatch {
                expected: "bytes",
                found: "text",
            }
        );
    }
}
