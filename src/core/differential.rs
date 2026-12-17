//! Rust side of the Rust ↔ Lean differential harness.
//!
//! A [`Scenario`] couples one CoreIR contract with seeded storage balances and
//! a list of handler calls. [`run_scenario`] executes it on the Rust reference
//! interpreter and returns a normalized [`ScenarioOutcome`] (JSON). The Lean
//! runner in `lean/` decodes the same scenario JSON, executes it on the Lean
//! reference interpreter and prints the same outcome shape, so a test can
//! compare them field by field.

use super::{
    AbortReason, Caller, CoreContract, EmittedEvent, Interpreter, OutgoingMessage, Value,
    ViewResult,
};
use serde::{Deserialize, Serialize};

/// Caller description in scenario JSON. Actors are `[name, address]` pairs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallerJson {
    pub address: Option<String>,
    #[serde(default)]
    pub roles: Vec<String>,
    #[serde(default)]
    pub actors: Vec<(String, String)>,
    #[serde(default)]
    pub contract_id: Option<String>,
    #[serde(default, with = "super::serde_decimal::opt_u128_decimal")]
    pub block_height: Option<u128>,
    #[serde(default, with = "super::serde_decimal::opt_u128_decimal")]
    pub block_timestamp: Option<u128>,
    #[serde(default, with = "super::serde_decimal::opt_u128_decimal")]
    pub payment: Option<u128>,
    /// Host-attested valid `(message, signature, public_key)` triples for the
    /// Lean reference interpreter's Ed25519 host oracle. The Rust interpreter
    /// verifies Ed25519 itself and ignores this field; scenarios that exercise
    /// `VerifySignature` populate it with the triples that actually verify so
    /// both interpreters agree.
    #[serde(default)]
    pub verified_signatures: Vec<(Vec<u8>, Vec<u8>, Vec<u8>)>,
    /// Host answers to `ContractView` calls, shared by both interpreters.
    #[serde(default)]
    pub views: Vec<ViewJson>,
}

/// One `ContractView` answer: `result` is `None` when the callee failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewJson {
    pub contract: Value,
    pub method: String,
    #[serde(default)]
    pub args: Vec<Value>,
    pub result: Option<Value>,
}

impl CallerJson {
    pub fn to_caller(&self) -> Caller {
        Caller {
            address: self.address.clone(),
            roles: self.roles.iter().cloned().collect(),
            actors: self.actors.iter().cloned().collect(),
            contract_id: self.contract_id.clone(),
            block_height: self.block_height,
            block_timestamp: self.block_timestamp,
            payment: self.payment,
            views: self
                .views
                .iter()
                .map(|view| ViewResult {
                    contract: view.contract.clone(),
                    method: view.method.clone(),
                    args: view.args.clone(),
                    result: view.result.clone(),
                })
                .collect(),
        }
    }

    pub fn with_verified_signature(
        mut self,
        message: &[u8],
        signature: &[u8],
        public_key: &[u8],
    ) -> Self {
        self.verified_signatures
            .push((message.to_vec(), signature.to_vec(), public_key.to_vec()));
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

impl From<&Caller> for CallerJson {
    fn from(caller: &Caller) -> Self {
        Self {
            address: caller.address.clone(),
            roles: caller.roles.iter().cloned().collect(),
            actors: caller
                .actors
                .iter()
                .map(|(name, address)| (name.clone(), address.clone()))
                .collect(),
            contract_id: caller.contract_id.clone(),
            block_height: caller.block_height,
            block_timestamp: caller.block_timestamp,
            payment: caller.payment,
            verified_signatures: Vec::new(),
            views: caller
                .views
                .iter()
                .map(|view| ViewJson {
                    contract: view.contract.clone(),
                    method: view.method.clone(),
                    args: view.args.clone(),
                    result: view.result.clone(),
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeedBalance {
    pub map: String,
    pub key: Value,
    #[serde(with = "super::serde_decimal::u128_decimal")]
    pub amount: u128,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallRequest {
    pub handler: String,
    #[serde(default)]
    pub args: Vec<Value>,
    #[serde(default)]
    pub caller: CallerJson,
}

/// One differential-test scenario: contract + seeded balances + calls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scenario {
    pub contract: CoreContract,
    #[serde(default)]
    pub initial_balances: Vec<SeedBalance>,
    #[serde(default)]
    pub calls: Vec<CallRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendJson {
    pub route: String,
    pub recipient: Value,
    pub asset: Option<String>,
    #[serde(with = "super::serde_decimal::opt_u128_decimal")]
    pub amount: Option<u128>,
    pub args: Vec<Value>,
}

impl From<&OutgoingMessage> for SendJson {
    fn from(message: &OutgoingMessage) -> Self {
        Self {
            route: message.route.clone(),
            recipient: message.recipient.clone(),
            asset: message.asset.clone(),
            amount: message.amount,
            args: message.args.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventJson {
    pub event: String,
    pub data: Vec<Value>,
}

impl From<&EmittedEvent> for EventJson {
    fn from(event: &EmittedEvent) -> Self {
        Self {
            event: event.event.clone(),
            data: event.data.clone(),
        }
    }
}

/// Normalized abort reason for comparison across the two interpreters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AbortJson {
    UnknownHandler {
        name: String,
    },
    WrongState {
        handler: String,
        expected: String,
        actual: String,
    },
    Unauthorized {
        handler: String,
    },
    MissingCapability {
        cap: String,
    },
    ArityMismatch {
        handler: String,
        expected: usize,
        actual: usize,
    },
    InsufficientBalance {
        map: String,
        #[serde(with = "super::serde_decimal::u128_decimal")]
        available: u128,
        #[serde(with = "super::serde_decimal::u128_decimal")]
        requested: u128,
    },
    Overflow,
    Underflow,
    DivideByZero,
    TypeMismatch {
        expected: String,
        found: String,
    },
    MissingValue {
        id: u32,
    },
    LinearUsedTwice {
        id: u32,
    },
    LinearDropped {
        id: u32,
    },
    DuplicateValue {
        id: u32,
    },
    InvalidStorageKey {
        id: u32,
    },
    UnknownStorageMap {
        map: String,
    },
    MapFull {
        map: String,
        max: u32,
    },
    UnknownState {
        state: String,
    },
    ParamOutOfRange {
        index: u32,
    },
    MissingEnv {
        name: String,
    },
    Reverted {
        reason: String,
    },
}

impl From<&AbortReason> for AbortJson {
    fn from(reason: &AbortReason) -> Self {
        match reason {
            AbortReason::UnknownHandler(name) => AbortJson::UnknownHandler { name: name.clone() },
            AbortReason::WrongState {
                handler,
                expected,
                actual,
            } => AbortJson::WrongState {
                handler: handler.clone(),
                expected: expected.clone(),
                actual: actual.clone(),
            },
            AbortReason::Unauthorized(handler) => AbortJson::Unauthorized {
                handler: handler.clone(),
            },
            AbortReason::MissingCapability(cap) => {
                AbortJson::MissingCapability { cap: cap.clone() }
            }
            AbortReason::ArityMismatch {
                handler,
                expected,
                actual,
            } => AbortJson::ArityMismatch {
                handler: handler.clone(),
                expected: *expected,
                actual: *actual,
            },
            AbortReason::InsufficientBalance {
                map,
                available,
                requested,
            } => AbortJson::InsufficientBalance {
                map: map.clone(),
                available: *available,
                requested: *requested,
            },
            AbortReason::Overflow => AbortJson::Overflow,
            AbortReason::Underflow => AbortJson::Underflow,
            AbortReason::DivideByZero => AbortJson::DivideByZero,
            AbortReason::TypeMismatch { expected, found } => AbortJson::TypeMismatch {
                expected: expected.to_string(),
                found: found.to_string(),
            },
            AbortReason::MissingValue(id) => AbortJson::MissingValue { id: *id },
            AbortReason::LinearUsedTwice(id) => AbortJson::LinearUsedTwice { id: *id },
            AbortReason::LinearDropped(id) => AbortJson::LinearDropped { id: *id },
            AbortReason::DuplicateValue(id) => AbortJson::DuplicateValue { id: *id },
            AbortReason::InvalidStorageKey(id) => AbortJson::InvalidStorageKey { id: *id },
            AbortReason::UnknownStorageMap(map) => {
                AbortJson::UnknownStorageMap { map: map.clone() }
            }
            AbortReason::MapFull { map, max } => AbortJson::MapFull {
                map: map.clone(),
                max: *max,
            },
            AbortReason::UnknownState(state) => AbortJson::UnknownState {
                state: state.clone(),
            },
            AbortReason::ParamOutOfRange(index) => AbortJson::ParamOutOfRange { index: *index },
            AbortReason::MissingEnv(name) => AbortJson::MissingEnv { name: name.clone() },
            AbortReason::Reverted(reason) => AbortJson::Reverted {
                reason: reason.clone(),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallResultJson {
    pub ok: bool,
    pub state: Option<String>,
    pub sends: Vec<SendJson>,
    pub events: Vec<EventJson>,
    pub error: Option<AbortJson>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntrySnapshot {
    /// Storage keys are already-encoded tagged bytes; hex keeps them JSON-safe.
    pub key_hex: String,
    /// Stored typed value (uint amounts, text, bool, ...).
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MapSnapshot {
    pub map: String,
    pub entries: Vec<EntrySnapshot>,
}

/// Normalized outcome of a whole scenario.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScenarioOutcome {
    pub results: Vec<CallResultJson>,
    pub state: Option<String>,
    pub storage: Vec<MapSnapshot>,
}

/// Executes a scenario on the Rust reference interpreter.
pub fn run_scenario(scenario: &Scenario) -> Result<ScenarioOutcome, String> {
    let mut interpreter = Interpreter::new(scenario.contract.clone());
    for seed in &scenario.initial_balances {
        interpreter
            .set_balance(&seed.map, &seed.key, seed.amount)
            .map_err(|reason| format!("seeding '{}' failed: {}", seed.map, reason))?;
    }

    let mut results = Vec::with_capacity(scenario.calls.len());
    for call in &scenario.calls {
        let caller = call.caller.to_caller();
        match interpreter.call(&call.handler, &call.args, &caller) {
            Ok(outcome) => results.push(CallResultJson {
                ok: true,
                state: outcome.state,
                sends: outcome.sends.iter().map(SendJson::from).collect(),
                events: outcome.events.iter().map(EventJson::from).collect(),
                error: None,
            }),
            Err(reason) => results.push(CallResultJson {
                ok: false,
                state: None,
                sends: Vec::new(),
                events: Vec::new(),
                error: Some(AbortJson::from(&reason)),
            }),
        }
    }

    let storage = interpreter
        .storage()
        .iter()
        .map(|(map, entries)| MapSnapshot {
            map: map.clone(),
            entries: entries
                .iter()
                .map(|(key, value)| EntrySnapshot {
                    key_hex: hex::encode(key),
                    value: value.clone(),
                })
                .collect(),
        })
        .collect();

    Ok(ScenarioOutcome {
        results,
        state: interpreter.state().map(str::to_string),
        storage,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{
        AssetDecl, AssetKind, CallerSpec, CoreType, Effect, ExprKind, Handler, Param, Stmt,
        StorageField, ValueId,
    };

    fn simple_contract() -> CoreContract {
        CoreContract::new("Simple")
            .with_assets(vec![AssetDecl {
                name: "Coin".to_string(),
                kind: AssetKind::Coin,
            }])
            .with_storage(vec![StorageField {
                name: "data".to_string(),
                ty: CoreType::Map {
                    key: Box::new(CoreType::Bytes),
                    value: Box::new(CoreType::Asset("Coin".to_string())),
                    max_entries: None,
                },
            }])
            .with_handler(Handler {
                name: "put".to_string(),
                by: CallerSpec::Anyone,
                uses: vec![Effect::Write("data".to_string())],
                in_state: None,
                next_state: None,
                params: vec![Param {
                    name: "key".to_string(),
                    ty: CoreType::Bytes,
                }],
                body: vec![Stmt::Bind {
                    result: ValueId(0),
                    linear: false,
                    expr: ExprKind::Const {
                        value: crate::core::Literal::UInt(9),
                    },
                }],
                sends: vec![],
            })
    }

    #[test]
    fn scenario_json_roundtrips_and_runs_on_rust_interpreter() {
        let scenario = Scenario {
            contract: simple_contract(),
            initial_balances: vec![SeedBalance {
                map: "data".to_string(),
                key: Value::Bytes(vec![1, 2]),
                amount: 3,
            }],
            calls: vec![CallRequest {
                handler: "put".to_string(),
                args: vec![Value::Bytes(vec![0xaa])],
                caller: CallerJson::default(),
            }],
        };
        let json = serde_json::to_string(&scenario).unwrap();
        let decoded: Scenario = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, scenario);

        let outcome = run_scenario(&scenario).unwrap();
        assert_eq!(outcome.results.len(), 1);
        assert!(outcome.results[0].ok);
        assert_eq!(outcome.storage[0].map, "data");
        assert_eq!(outcome.storage[0].entries.len(), 1);
        assert_eq!(outcome.storage[0].entries[0].key_hex, "030102");
        assert_eq!(outcome.storage[0].entries[0].value, Value::UInt(3));
    }
}
