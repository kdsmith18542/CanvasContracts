//! CoreIR: the shared, typed core form every Canvas Contracts front end lowers to.
//!
//! The design lives in `docs/plan/LANGUAGE_CORE_DESIGN.md`:
//! - handlers are guards (caller, typestate) plus a straight-line atomic state
//!   change and a list of outgoing messages;
//! - bodies are first-order and in A-normal form: every intermediate value is
//!   named by a [`ValueId`];
//! - every operation names its effect and storage key;
//! - linear values are marked so the checker can count uses;
//! - canonical bytes are deterministic CBOR hashed with SHA-256.
//!
//! This module is the Rust side of the core. The Lean reference semantics and
//! the per-build Lean checker are specified separately; [`interp`] is the
//! executable Rust reference interpreter used for differential tests until the
//! Lean toolchain is wired in.

pub mod cbor;
pub mod chrono;
pub mod differential;
pub mod graph_lowering;
pub mod interp;
pub mod lean_checker;
pub mod schema;
#[doc(hidden)]
pub mod serde_decimal;
pub mod value_flow;
pub mod wasm_backend;

pub use cbor::{Cbor, CborError};
pub use interp::{
    AbortReason, Caller, EmittedEvent, HandlerOutcome, Interpreter, OutgoingMessage, Value,
    ViewResult, VIEW_FAILED,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Schema identifier stored in every CoreIR contract and included in its hash.
pub const CORE_IR_SCHEMA: &str = "canvas.core.v1";

/// A whole contract in CoreIR.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreContract {
    pub schema: String,
    pub name: String,
    #[serde(default)]
    pub assets: Vec<AssetDecl>,
    #[serde(default)]
    pub roles: Vec<String>,
    #[serde(default)]
    pub states: Vec<String>,
    /// Initial typestate. Defaults to the first entry of `states` when omitted.
    #[serde(default)]
    pub initial_state: Option<String>,
    #[serde(default)]
    pub storage: Vec<StorageField>,
    #[serde(default)]
    pub handlers: Vec<Handler>,
}

impl CoreContract {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            schema: CORE_IR_SCHEMA.to_string(),
            name: name.into(),
            assets: Vec::new(),
            roles: Vec::new(),
            states: Vec::new(),
            initial_state: None,
            storage: Vec::new(),
            handlers: Vec::new(),
        }
    }

    pub fn with_assets(mut self, assets: Vec<AssetDecl>) -> Self {
        self.assets = assets;
        self
    }

    pub fn with_roles(mut self, roles: &[&str]) -> Self {
        self.roles = roles.iter().map(|role| role.to_string()).collect();
        self
    }

    pub fn with_states(mut self, states: &[&str]) -> Self {
        self.states = states.iter().map(|state| state.to_string()).collect();
        self
    }

    pub fn with_storage(mut self, storage: Vec<StorageField>) -> Self {
        self.storage = storage;
        self
    }

    pub fn with_handler(mut self, handler: Handler) -> Self {
        self.handlers.push(handler);
        self
    }

    pub fn handler(&self, name: &str) -> Option<&Handler> {
        self.handlers.iter().find(|handler| handler.name == name)
    }

    /// Converts the contract to the deterministic CBOR data model.
    pub fn to_cbor(&self) -> Cbor {
        let mut entries = vec![
            ("schema", Cbor::Text(self.schema.clone())),
            ("name", Cbor::Text(self.name.clone())),
            (
                "assets",
                Cbor::Array(self.assets.iter().map(AssetDecl::to_cbor).collect()),
            ),
            (
                "roles",
                Cbor::Array(self.roles.iter().cloned().map(Cbor::Text).collect()),
            ),
            (
                "states",
                Cbor::Array(self.states.iter().cloned().map(Cbor::Text).collect()),
            ),
            (
                "storage",
                Cbor::Array(self.storage.iter().map(StorageField::to_cbor).collect()),
            ),
            (
                "handlers",
                Cbor::Array(self.handlers.iter().map(Handler::to_cbor).collect()),
            ),
        ];
        if let Some(initial_state) = &self.initial_state {
            entries.push(("initial_state", Cbor::Text(initial_state.clone())));
        }
        Cbor::text_map(entries)
    }

    /// Canonical CoreIR bytes: deterministic CBOR (RFC 8949 core deterministic
    /// encoding). Two equal contracts always produce identical bytes.
    pub fn canonical_bytes(&self) -> Result<Vec<u8>, CborError> {
        self.to_cbor().encode()
    }

    /// SHA-256 of the canonical bytes, as `sha256:<hex>`.
    pub fn core_ir_hash(&self) -> Result<String, CborError> {
        let bytes = self.canonical_bytes()?;
        let digest = Sha256::digest(&bytes);
        Ok(format!("sha256:{}", hex::encode(digest)))
    }

    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(json)
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetKind {
    /// Fungible coin that can be split and merged, never copied or dropped.
    Coin,
    /// Vault holding coin or another asset.
    Vault,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetDecl {
    pub name: String,
    pub kind: AssetKind,
}

impl AssetDecl {
    pub fn to_cbor(&self) -> Cbor {
        Cbor::text_map(vec![
            ("name", Cbor::Text(self.name.clone())),
            (
                "kind",
                Cbor::Text(
                    match self.kind {
                        AssetKind::Coin => "coin",
                        AssetKind::Vault => "vault",
                    }
                    .to_string(),
                ),
            ),
        ])
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageField {
    pub name: String,
    pub ty: CoreType,
}

impl StorageField {
    pub fn to_cbor(&self) -> Cbor {
        Cbor::text_map(vec![
            ("name", Cbor::Text(self.name.clone())),
            ("ty", self.ty.to_cbor()),
        ])
    }
}

/// Core value types. No floats, no null, no implicit casts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum CoreType {
    Unit,
    Bool,
    #[serde(rename = "uint")]
    UInt {
        bits: u16,
    },
    #[serde(rename = "int")]
    Int {
        bits: u16,
    },
    Decimal {
        digits: u8,
    },
    Bytes,
    Text,
    Address {
        chain: Option<String>,
    },
    Asset(String),
    Vault(Box<CoreType>),
    Cap(String),
    Map {
        key: Box<CoreType>,
        value: Box<CoreType>,
        max_entries: Option<u32>,
    },
    BoundedVec {
        element: Box<CoreType>,
        max_len: u32,
    },
    Option(Box<CoreType>),
    Result(Box<CoreType>, Box<CoreType>),
}

impl CoreType {
    pub fn to_cbor(&self) -> Cbor {
        match self {
            CoreType::Unit => Cbor::Text("unit".to_string()),
            CoreType::Bool => Cbor::Text("bool".to_string()),
            CoreType::Bytes => Cbor::Text("bytes".to_string()),
            CoreType::Text => Cbor::Text("text".to_string()),
            CoreType::UInt { bits } => Cbor::Array(vec![
                Cbor::Text("uint".to_string()),
                Cbor::Unsigned(*bits as u64),
            ]),
            CoreType::Int { bits } => Cbor::Array(vec![
                Cbor::Text("int".to_string()),
                Cbor::Unsigned(*bits as u64),
            ]),
            CoreType::Decimal { digits } => Cbor::Array(vec![
                Cbor::Text("decimal".to_string()),
                Cbor::Unsigned(*digits as u64),
            ]),
            CoreType::Address { chain } => Cbor::Array(vec![
                Cbor::Text("address".to_string()),
                chain
                    .as_ref()
                    .map(|chain| Cbor::Text(chain.clone()))
                    .unwrap_or(Cbor::Null),
            ]),
            CoreType::Asset(name) => Cbor::Array(vec![
                Cbor::Text("asset".to_string()),
                Cbor::Text(name.clone()),
            ]),
            CoreType::Vault(inner) => {
                Cbor::Array(vec![Cbor::Text("vault".to_string()), inner.to_cbor()])
            }
            CoreType::Cap(role) => Cbor::Array(vec![
                Cbor::Text("cap".to_string()),
                Cbor::Text(role.clone()),
            ]),
            CoreType::Map {
                key,
                value,
                max_entries,
            } => Cbor::Array(vec![
                Cbor::Text("map".to_string()),
                key.to_cbor(),
                value.to_cbor(),
                max_entries
                    .map(|max| Cbor::Unsigned(max as u64))
                    .unwrap_or(Cbor::Null),
            ]),
            CoreType::BoundedVec { element, max_len } => Cbor::Array(vec![
                Cbor::Text("bounded_vec".to_string()),
                element.to_cbor(),
                Cbor::Unsigned(*max_len as u64),
            ]),
            CoreType::Option(inner) => {
                Cbor::Array(vec![Cbor::Text("option".to_string()), inner.to_cbor()])
            }
            CoreType::Result(ok, err) => Cbor::Array(vec![
                Cbor::Text("result".to_string()),
                ok.to_cbor(),
                err.to_cbor(),
            ]),
        }
    }
}

/// What a handler is allowed to touch. Every effect in the body, sends and
/// events must be listed here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "name", rename_all = "snake_case")]
pub enum Effect {
    Read(String),
    Write(String),
    Send(String),
    Emit(String),
    Now,
}

impl Effect {
    pub fn to_cbor(&self) -> Cbor {
        match self {
            Effect::Read(field) => Cbor::Array(vec![
                Cbor::Text("read".to_string()),
                Cbor::Text(field.clone()),
            ]),
            Effect::Write(field) => Cbor::Array(vec![
                Cbor::Text("write".to_string()),
                Cbor::Text(field.clone()),
            ]),
            Effect::Send(route) => Cbor::Array(vec![
                Cbor::Text("send".to_string()),
                Cbor::Text(route.clone()),
            ]),
            Effect::Emit(event) => Cbor::Array(vec![
                Cbor::Text("emit".to_string()),
                Cbor::Text(event.clone()),
            ]),
            Effect::Now => Cbor::Text("now".to_string()),
        }
    }
}

/// Who may call a handler. `Role` brings `cap: Cap<Role>` into scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "name", rename_all = "snake_case")]
pub enum CallerSpec {
    Anyone,
    Role(String),
    Actor(String),
}

impl CallerSpec {
    pub fn to_cbor(&self) -> Cbor {
        match self {
            CallerSpec::Anyone => Cbor::Text("anyone".to_string()),
            CallerSpec::Role(role) => Cbor::Array(vec![
                Cbor::Text("role".to_string()),
                Cbor::Text(role.clone()),
            ]),
            CallerSpec::Actor(actor) => Cbor::Array(vec![
                Cbor::Text("actor".to_string()),
                Cbor::Text(actor.clone()),
            ]),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Param {
    pub name: String,
    pub ty: CoreType,
}

impl Param {
    pub fn to_cbor(&self) -> Cbor {
        Cbor::text_map(vec![
            ("name", Cbor::Text(self.name.clone())),
            ("ty", self.ty.to_cbor()),
        ])
    }
}

/// One handler: guard, atomic body, outgoing messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handler {
    pub name: String,
    pub by: CallerSpec,
    #[serde(default)]
    pub uses: Vec<Effect>,
    #[serde(default)]
    pub in_state: Option<String>,
    #[serde(default)]
    pub next_state: Option<String>,
    #[serde(default)]
    pub params: Vec<Param>,
    #[serde(default)]
    pub body: Vec<Stmt>,
    #[serde(default)]
    pub sends: Vec<SendMessage>,
}

impl Handler {
    /// The handler's result: the datum of its last top-level one-datum
    /// `GraphResult` emit (what CCL `return <expr>` lowers to), if any.
    pub fn result_operand(&self) -> Option<&Operand> {
        self.body.iter().rev().find_map(|stmt| match stmt {
            Stmt::Emit { event, data }
                if event == graph_lowering::RESULT_EVENT && data.len() == 1 =>
            {
                Some(&data[0])
            }
            _ => None,
        })
    }

    pub fn to_cbor(&self) -> Cbor {
        let mut entries = vec![
            ("name", Cbor::Text(self.name.clone())),
            ("by", self.by.to_cbor()),
            (
                "uses",
                Cbor::Array(self.uses.iter().map(Effect::to_cbor).collect()),
            ),
            (
                "params",
                Cbor::Array(self.params.iter().map(Param::to_cbor).collect()),
            ),
            (
                "body",
                Cbor::Array(self.body.iter().map(Stmt::to_cbor).collect()),
            ),
            (
                "sends",
                Cbor::Array(self.sends.iter().map(SendMessage::to_cbor).collect()),
            ),
        ];
        if let Some(state) = &self.in_state {
            entries.push(("in_state", Cbor::Text(state.clone())));
        }
        if let Some(state) = &self.next_state {
            entries.push(("next_state", Cbor::Text(state.clone())));
        }
        Cbor::text_map(entries)
    }
}

/// A named intermediate value in A-normal form.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ValueId(pub u32);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Operand {
    Var(ValueId),
    Lit(Literal),
    Param(u32),
}

impl Operand {
    pub fn to_cbor(&self) -> Cbor {
        match self {
            Operand::Var(id) => Cbor::Array(vec![
                Cbor::Text("var".to_string()),
                Cbor::Unsigned(id.0 as u64),
            ]),
            Operand::Lit(literal) => {
                Cbor::Array(vec![Cbor::Text("lit".to_string()), literal.to_cbor()])
            }
            Operand::Param(index) => Cbor::Array(vec![
                Cbor::Text("param".to_string()),
                Cbor::Unsigned(*index as u64),
            ]),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Literal {
    Unit,
    Bool(bool),
    #[serde(rename = "uint")]
    UInt(#[serde(with = "serde_decimal::u128_decimal")] u128),
    #[serde(rename = "int")]
    Int(#[serde(with = "serde_decimal::i128_decimal")] i128),
    Text(String),
    Bytes(Vec<u8>),
}

impl Literal {
    pub fn to_cbor(&self) -> Cbor {
        match self {
            Literal::Unit => Cbor::Array(vec![Cbor::Text("unit".to_string())]),
            Literal::Bool(value) => {
                Cbor::Array(vec![Cbor::Text("bool".to_string()), Cbor::Bool(*value)])
            }
            Literal::UInt(value) => Cbor::Array(vec![
                Cbor::Text("uint".to_string()),
                Cbor::Bytes(value.to_be_bytes().to_vec()),
            ]),
            Literal::Int(value) => Cbor::Array(vec![
                Cbor::Text("int".to_string()),
                Cbor::Bytes(value.to_be_bytes().to_vec()),
            ]),
            Literal::Text(value) => Cbor::Array(vec![
                Cbor::Text("text".to_string()),
                Cbor::Text(value.clone()),
            ]),
            Literal::Bytes(value) => Cbor::Array(vec![
                Cbor::Text("bytes".to_string()),
                Cbor::Bytes(value.clone()),
            ]),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

impl BinaryOp {
    fn as_str(self) -> &'static str {
        match self {
            BinaryOp::Add => "add",
            BinaryOp::Sub => "sub",
            BinaryOp::Mul => "mul",
            BinaryOp::Div => "div",
            BinaryOp::Rem => "rem",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompareOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl CompareOp {
    fn as_str(self) -> &'static str {
        match self {
            CompareOp::Eq => "eq",
            CompareOp::Ne => "ne",
            CompareOp::Lt => "lt",
            CompareOp::Le => "le",
            CompareOp::Gt => "gt",
            CompareOp::Ge => "ge",
        }
    }
}

/// One statement of a handler body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Stmt {
    Bind {
        result: ValueId,
        #[serde(default)]
        linear: bool,
        expr: ExprKind,
    },
    PutStorage {
        map: String,
        key: Operand,
        value: Operand,
    },
    SetState {
        state: String,
    },
    Emit {
        event: String,
        data: Vec<Operand>,
    },
    /// Aborts the handler call atomically with a constant reason.
    Revert {
        reason: String,
    },
    /// Conditional statement: evaluates `condition` (a bool) and executes one
    /// branch. Branch bodies are scoped: bindings inside a branch are not
    /// visible after the `If`.
    If {
        condition: Operand,
        #[serde(default)]
        then_body: Vec<Stmt>,
        #[serde(default)]
        else_body: Vec<Stmt>,
    },
}

impl Stmt {
    pub fn to_cbor(&self) -> Cbor {
        match self {
            Stmt::Bind {
                result,
                linear,
                expr,
            } => Cbor::text_map(vec![
                ("kind", Cbor::Text("bind".to_string())),
                ("result", Cbor::Unsigned(result.0 as u64)),
                ("linear", Cbor::Bool(*linear)),
                ("expr", expr.to_cbor()),
            ]),
            Stmt::PutStorage { map, key, value } => Cbor::text_map(vec![
                ("kind", Cbor::Text("put_storage".to_string())),
                ("map", Cbor::Text(map.clone())),
                ("key", key.to_cbor()),
                ("value", value.to_cbor()),
            ]),
            Stmt::SetState { state } => Cbor::text_map(vec![
                ("kind", Cbor::Text("set_state".to_string())),
                ("state", Cbor::Text(state.clone())),
            ]),
            Stmt::Emit { event, data } => Cbor::text_map(vec![
                ("kind", Cbor::Text("emit".to_string())),
                ("event", Cbor::Text(event.clone())),
                (
                    "data",
                    Cbor::Array(data.iter().map(Operand::to_cbor).collect()),
                ),
            ]),
            Stmt::Revert { reason } => Cbor::text_map(vec![
                ("kind", Cbor::Text("revert".to_string())),
                ("reason", Cbor::Text(reason.clone())),
            ]),
            Stmt::If {
                condition,
                then_body,
                else_body,
            } => Cbor::text_map(vec![
                ("kind", Cbor::Text("if".to_string())),
                ("condition", condition.to_cbor()),
                (
                    "then_body",
                    Cbor::Array(then_body.iter().map(Stmt::to_cbor).collect()),
                ),
                (
                    "else_body",
                    Cbor::Array(else_body.iter().map(Stmt::to_cbor).collect()),
                ),
            ]),
        }
    }
}

/// Right-hand side of a [`Stmt::Bind`]. Every operation names its storage key
/// or capability so the effect checker and back ends do not re-infer them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExprKind {
    Const {
        value: Literal,
    },
    Param {
        index: u32,
    },
    /// Address of the caller, as a storage key (the implicit `sender`).
    CallerAddress,
    /// Runtime contract identifier from the call environment.
    ContractId,
    /// Runtime block height from the call environment.
    BlockHeight,
    /// Runtime block timestamp from the call environment (requires `uses now`).
    Now,
    /// Incoming native payment amount sent with the call (linear in CCL).
    Payment,
    CheckedBinOp {
        op: BinaryOp,
        left: Operand,
        right: Operand,
    },
    Compare {
        op: CompareOp,
        left: Operand,
        right: Operand,
    },
    And {
        left: Operand,
        right: Operand,
    },
    Or {
        left: Operand,
        right: Operand,
    },
    Not {
        operand: Operand,
    },
    /// SHA-256 digest (32 bytes) of a `Bytes` value or the UTF-8 bytes of a
    /// `Text` value.
    HashSha256 {
        input: Operand,
    },
    /// Ed25519 signature verification over a `Bytes` or UTF-8 `Text` message
    /// with `Bytes` signature and public key; yields a `Bool`.
    VerifySignature {
        message: Operand,
        signature: Operand,
        public_key: Operand,
    },
    StorageGet {
        map: String,
        key: Operand,
    },
    /// Removes `amount` of an asset from `map[key]`; aborts if the balance is
    /// too small. Bind with `linear: true` to obtain a linear asset value.
    StorageTake {
        map: String,
        key: Operand,
        amount: Operand,
    },
    /// Mints `amount` of `asset` using the role capability `cap`.
    AssetMint {
        asset: String,
        cap: String,
        amount: Operand,
    },
    /// Merges two amounts of the same asset; checked addition.
    AssetMerge {
        asset: String,
        left: Operand,
        right: Operand,
    },
    /// Deterministic check or read of caller-supplied ChronoNode data (see
    /// [`ChronoOp`]); pure, no effects. Proof checks pin their trusted
    /// checkpoint signer in the op, never in an operand, so a caller cannot
    /// choose who vouches for the data.
    ChronoQuery {
        op: ChronoOp,
        inputs: Vec<Operand>,
    },
    /// Burns a linear amount of `asset` using the role capability `cap`,
    /// returning `unit`. The value operand is consumed like any other use of
    /// a linear binding.
    AssetBurn {
        asset: String,
        cap: String,
        value: Operand,
    },
    /// Runs `method` on another contract read-only and yields its result,
    /// typed `returns` (`uint`, `int` or `bool`). The callee cannot write
    /// storage, send messages or move value, so the call cannot reenter this
    /// handler's state. Fails, reverting `VIEW_FAILED`, when the callee
    /// reverts or returns a value of another type. On BaaLS it compiles to
    /// `env.baals_view_contract`.
    ContractView {
        contract: Operand,
        method: String,
        #[serde(default)]
        args: Vec<Operand>,
        returns: CoreType,
    },
}

impl ExprKind {
    pub fn to_cbor(&self) -> Cbor {
        match self {
            ExprKind::Const { value } => {
                Cbor::Array(vec![Cbor::Text("const".to_string()), value.to_cbor()])
            }
            ExprKind::Param { index } => Cbor::Array(vec![
                Cbor::Text("param".to_string()),
                Cbor::Unsigned(*index as u64),
            ]),
            ExprKind::CallerAddress => Cbor::Array(vec![Cbor::Text("caller_address".to_string())]),
            ExprKind::ContractId => Cbor::Array(vec![Cbor::Text("contract_id".to_string())]),
            ExprKind::BlockHeight => Cbor::Array(vec![Cbor::Text("block_height".to_string())]),
            ExprKind::Now => Cbor::Array(vec![Cbor::Text("now".to_string())]),
            ExprKind::Payment => Cbor::Array(vec![Cbor::Text("payment".to_string())]),
            ExprKind::CheckedBinOp { op, left, right } => Cbor::Array(vec![
                Cbor::Text("checked_binop".to_string()),
                Cbor::Text(op.as_str().to_string()),
                left.to_cbor(),
                right.to_cbor(),
            ]),
            ExprKind::Compare { op, left, right } => Cbor::Array(vec![
                Cbor::Text("compare".to_string()),
                Cbor::Text(op.as_str().to_string()),
                left.to_cbor(),
                right.to_cbor(),
            ]),
            ExprKind::And { left, right } => Cbor::Array(vec![
                Cbor::Text("and".to_string()),
                left.to_cbor(),
                right.to_cbor(),
            ]),
            ExprKind::Or { left, right } => Cbor::Array(vec![
                Cbor::Text("or".to_string()),
                left.to_cbor(),
                right.to_cbor(),
            ]),
            ExprKind::Not { operand } => {
                Cbor::Array(vec![Cbor::Text("not".to_string()), operand.to_cbor()])
            }
            ExprKind::HashSha256 { input } => {
                Cbor::Array(vec![Cbor::Text("hash_sha256".to_string()), input.to_cbor()])
            }
            ExprKind::VerifySignature {
                message,
                signature,
                public_key,
            } => Cbor::Array(vec![
                Cbor::Text("verify_signature".to_string()),
                message.to_cbor(),
                signature.to_cbor(),
                public_key.to_cbor(),
            ]),
            ExprKind::StorageGet { map, key } => Cbor::Array(vec![
                Cbor::Text("storage_get".to_string()),
                Cbor::Text(map.clone()),
                key.to_cbor(),
            ]),
            ExprKind::StorageTake { map, key, amount } => Cbor::Array(vec![
                Cbor::Text("storage_take".to_string()),
                Cbor::Text(map.clone()),
                key.to_cbor(),
                amount.to_cbor(),
            ]),
            ExprKind::AssetMint { asset, cap, amount } => Cbor::Array(vec![
                Cbor::Text("asset_mint".to_string()),
                Cbor::Text(asset.clone()),
                Cbor::Text(cap.clone()),
                amount.to_cbor(),
            ]),
            ExprKind::AssetMerge { asset, left, right } => Cbor::Array(vec![
                Cbor::Text("asset_merge".to_string()),
                Cbor::Text(asset.clone()),
                left.to_cbor(),
                right.to_cbor(),
            ]),
            ExprKind::ChronoQuery { op, inputs } => Cbor::Array(vec![
                Cbor::Text("chrono_query".to_string()),
                op.to_cbor(),
                Cbor::Array(inputs.iter().map(Operand::to_cbor).collect()),
            ]),
            ExprKind::AssetBurn { asset, cap, value } => Cbor::Array(vec![
                Cbor::Text("asset_burn".to_string()),
                Cbor::Text(asset.clone()),
                Cbor::Text(cap.clone()),
                value.to_cbor(),
            ]),
            ExprKind::ContractView {
                contract,
                method,
                args,
                returns,
            } => Cbor::Array(vec![
                Cbor::Text("contract_view".to_string()),
                contract.to_cbor(),
                Cbor::Text(method.clone()),
                Cbor::Array(args.iter().map(Operand::to_cbor).collect()),
                returns.to_cbor(),
            ]),
        }
    }
}

/// Operation of [`ExprKind::ChronoQuery`]. JSON inputs are `Bytes` or `Text`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ChronoOp {
    /// Inputs `[proof, data]`: the `chrononode-proof-v1` block proof is valid,
    /// its checkpoint is signed by `signer` (32-byte ed25519 key, hex) and
    /// `data` names its block. Yields `Bool`.
    VerifyProof { signer: String },
    /// Inputs `[proofs, chain_id, from, to]`: one valid `signer`-signed proof
    /// for every height of `from..=to` (at most 1000) on `chain_id`. `Bool`.
    VerifyRange { signer: String },
    /// Inputs `[block, event_type]`: the first matching event as JSON `Bytes`;
    /// aborts when none matches.
    FindEvent,
    /// Inputs `[block, address]`: matching transactions as a JSON array.
    TxBySender,
    /// Inputs `[block, address]`: matching transactions as a JSON array.
    TxByRecipient,
    /// Inputs `[document]`: top-level string `field` as `Text`; aborts if absent.
    StringField { field: String },
    /// Inputs `[document]`: top-level unsigned integer `field` (fits u64) as
    /// `UInt`; aborts if absent.
    U64Field { field: String },
}

impl ChronoOp {
    /// Number of operands the op takes.
    pub fn arity(&self) -> usize {
        match self {
            ChronoOp::VerifyProof { .. } => 2,
            ChronoOp::VerifyRange { .. } => 4,
            ChronoOp::FindEvent | ChronoOp::TxBySender | ChronoOp::TxByRecipient => 2,
            ChronoOp::StringField { .. } | ChronoOp::U64Field { .. } => 1,
        }
    }

    /// Result type of the op.
    pub fn result_type(&self) -> CoreType {
        match self {
            ChronoOp::VerifyProof { .. } | ChronoOp::VerifyRange { .. } => CoreType::Bool,
            ChronoOp::FindEvent | ChronoOp::TxBySender | ChronoOp::TxByRecipient => CoreType::Bytes,
            ChronoOp::StringField { .. } => CoreType::Text,
            ChronoOp::U64Field { .. } => CoreType::UInt { bits: 128 },
        }
    }

    /// The pinned signer of a proof check, as 32 bytes, or `None` when the
    /// op has none or the hex is not a 32-byte key encoding.
    pub fn signer_bytes(&self) -> Option<[u8; 32]> {
        match self {
            ChronoOp::VerifyProof { signer } | ChronoOp::VerifyRange { signer } => {
                hex::decode(signer).ok()?.try_into().ok()
            }
            _ => None,
        }
    }

    pub fn to_cbor(&self) -> Cbor {
        match self {
            ChronoOp::VerifyProof { signer } => Cbor::Array(vec![
                Cbor::Text("verify_proof".to_string()),
                Cbor::Text(signer.clone()),
            ]),
            ChronoOp::VerifyRange { signer } => Cbor::Array(vec![
                Cbor::Text("verify_range".to_string()),
                Cbor::Text(signer.clone()),
            ]),
            ChronoOp::FindEvent => Cbor::Array(vec![Cbor::Text("find_event".to_string())]),
            ChronoOp::TxBySender => Cbor::Array(vec![Cbor::Text("tx_by_sender".to_string())]),
            ChronoOp::TxByRecipient => Cbor::Array(vec![Cbor::Text("tx_by_recipient".to_string())]),
            ChronoOp::StringField { field } => Cbor::Array(vec![
                Cbor::Text("string_field".to_string()),
                Cbor::Text(field.clone()),
            ]),
            ChronoOp::U64Field { field } => Cbor::Array(vec![
                Cbor::Text("u64_field".to_string()),
                Cbor::Text(field.clone()),
            ]),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetTransfer {
    pub asset: String,
    pub amount: Operand,
}

impl AssetTransfer {
    pub fn to_cbor(&self) -> Cbor {
        Cbor::text_map(vec![
            ("asset", Cbor::Text(self.asset.clone())),
            ("amount", self.amount.to_cbor()),
        ])
    }
}

/// An outgoing message queued by a handler. Messages leave only after the
/// handler's state change has been saved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendMessage {
    pub route: String,
    pub recipient: Operand,
    #[serde(default)]
    pub value: Option<AssetTransfer>,
    /// Typed call arguments, encoded as the callee's handler parameters.
    /// Omitted from JSON and CBOR when empty, so existing hashes hold.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<Operand>,
}

impl SendMessage {
    pub fn to_cbor(&self) -> Cbor {
        let mut entries = vec![
            ("route", Cbor::Text(self.route.clone())),
            ("recipient", self.recipient.to_cbor()),
        ];
        if let Some(value) = &self.value {
            entries.push(("value", value.to_cbor()));
        }
        if !self.args.is_empty() {
            entries.push((
                "args",
                Cbor::Array(self.args.iter().map(Operand::to_cbor).collect()),
            ));
        }
        Cbor::text_map(entries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token_contract() -> CoreContract {
        CoreContract::new("Token")
            .with_assets(vec![AssetDecl {
                name: "Coin".to_string(),
                kind: AssetKind::Coin,
            }])
            .with_roles(&["Minter"])
            .with_storage(vec![StorageField {
                name: "balances".to_string(),
                ty: CoreType::Map {
                    key: Box::new(CoreType::Address { chain: None }),
                    value: Box::new(CoreType::Asset("Coin".to_string())),
                    max_entries: None,
                },
            }])
            .with_handler(Handler {
                name: "mint".to_string(),
                by: CallerSpec::Role("Minter".to_string()),
                uses: vec![Effect::Write("balances".to_string())],
                in_state: None,
                next_state: None,
                params: vec![
                    Param {
                        name: "to".to_string(),
                        ty: CoreType::Address { chain: None },
                    },
                    Param {
                        name: "amount".to_string(),
                        ty: CoreType::UInt { bits: 128 },
                    },
                ],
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

    #[test]
    fn core_contract_json_roundtrips() {
        let contract = token_contract();
        let json = contract.to_json().unwrap();
        let parsed = CoreContract::from_json(&json).unwrap();
        assert_eq!(parsed, contract);
        assert_eq!(parsed.schema, CORE_IR_SCHEMA);
    }

    #[test]
    fn core_ir_hash_is_stable_and_sensitive_to_the_contract() {
        let contract = token_contract();
        let hash = contract.core_ir_hash().unwrap();
        assert!(hash.starts_with("sha256:"));
        assert_eq!(hash.len(), "sha256:".len() + 64);
        assert_eq!(hash, token_contract().core_ir_hash().unwrap());

        let mut renamed = contract.clone();
        renamed.name = "TokenV2".to_string();
        assert_ne!(hash, renamed.core_ir_hash().unwrap());

        let mut weaker = contract.clone();
        weaker.roles = vec!["Anyone".to_string()];
        assert_ne!(hash, weaker.core_ir_hash().unwrap());
    }

    #[test]
    fn canonical_bytes_are_deterministic_cbor() {
        let contract = token_contract();
        let bytes = contract.canonical_bytes().unwrap();
        assert_eq!(bytes, contract.to_cbor().encode().unwrap());
        // Definite-length map of 7 entries: 0xa7.
        assert_eq!(bytes[0], 0xa7);
        // Same contract rebuilt with different asset insertion order? The
        // struct field order is fixed, so the bytes match exactly.
        assert_eq!(bytes, token_contract().canonical_bytes().unwrap());
    }

    #[test]
    fn handler_order_changes_the_hash() {
        let mut first = token_contract();
        let transfer = Handler {
            name: "transfer".to_string(),
            by: CallerSpec::Anyone,
            uses: vec![Effect::Write("balances".to_string())],
            in_state: None,
            next_state: None,
            params: vec![],
            body: vec![],
            sends: vec![],
        };
        let mut second = first.clone();
        first.handlers.push(transfer.clone());
        second.handlers.insert(0, transfer);
        assert_ne!(
            first.core_ir_hash().unwrap(),
            second.core_ir_hash().unwrap()
        );
    }
}
