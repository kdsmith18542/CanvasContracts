//! Syntax tree for the CCL text form of a CoreIR contract.
//!
//! The text is the source of truth and the canvas is a view of the same tree
//! (see `docs/plan/LANGUAGE_CORE_DESIGN.md`). This AST is what the parser
//! produces, the canonical formatter prints, and [`super::lower`] lowers to
//! CoreIR.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contract {
    pub name: String,
    pub assets: Vec<AssetDecl>,
    pub roles: Vec<String>,
    pub states: Vec<String>,
    pub initial_state: Option<String>,
    pub storage: Vec<StorageDecl>,
    /// Contract-level storage invariants checked after every handler body.
    pub invariants: Vec<Expr>,
    pub handlers: Vec<Handler>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetDecl {
    pub name: String,
    /// Unit type; CoreIR v1 asset amounts are `u128`.
    pub unit: TypeExpr,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageDecl {
    pub name: String,
    pub ty: TypeExpr,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handler {
    pub name: String,
    pub params: Vec<Param>,
    pub in_state: Option<String>,
    pub next_state: Option<String>,
    pub by: CallerClause,
    pub uses: Vec<EffectClause>,
    /// Optional `when <expr>` guard evaluated before the handler body; a
    /// false (or non-boolean) guard aborts the call before any body effect.
    pub when_guard: Option<Expr>,
    /// `requires <expr>` preconditions checked before the body.
    pub requires: Vec<Expr>,
    /// `ensures <expr>` postconditions checked after the body (before
    /// `next_state`/sends commit; a failure aborts atomically).
    pub ensures: Vec<Expr>,
    /// `limit <expr> <= <bound> per call|day` value-flow limits checked before
    /// the body; `per day` accumulates in generated contract storage.
    pub limits: Vec<Limit>,
    pub body: Vec<Stmt>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limit {
    pub value: Expr,
    pub bound: Expr,
    pub period: LimitPeriod,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitPeriod {
    Call,
    Day,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    pub ty: TypeExpr,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallerClause {
    Anyone,
    Role(String),
    Actor(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectClause {
    Read(String),
    Write(String),
    Send(String),
    Emit(String),
    Now,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeExpr {
    Named(String),
    Address { chain: Option<String> },
    Generic { name: String, args: Vec<TypeArg> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeArg {
    Type(TypeExpr),
    Nat(u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stmt {
    Let {
        name: String,
        expr: Expr,
    },
    Put {
        map: String,
        key: Expr,
        value: Expr,
    },
    Emit {
        event: String,
        args: Vec<Expr>,
    },
    /// `return <expr>`: the handler's result (what a `view_*` call or a
    /// BaaLS caller receives). Only as the last top-level statement; lowers
    /// to the `GraphResult` event, whose `emit` effect it adds.
    Return {
        value: Expr,
    },
    Revert {
        reason: String,
    },
    SetState {
        state: String,
    },
    Send {
        route: String,
        /// Typed call arguments passed to the callee handler, in parameter order.
        args: Vec<Expr>,
        recipient: Expr,
        value: SendValue,
    },
    If {
        condition: Expr,
        then_body: Vec<Stmt>,
        else_body: Vec<Stmt>,
    },
}

/// Payload of a `send` statement: no value, an existing linear asset value
/// (`<- expr`), or an explicit asset amount (`asset Asset(expr)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendValue {
    NoValue,
    Linear(Expr),
    Asset { asset: String, amount: Expr },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expr {
    UInt(u128),
    /// Signed integer literal: a negative literal (`-7`) or the explicit
    /// non-negative form `int(7)` (bare non-negative literals are [`Expr::UInt`]).
    Int(i128),
    Unit,
    Bool(bool),
    Text(String),
    Bytes(Vec<u8>),
    /// Implicit caller address (`sender`).
    Sender,
    /// Runtime contract identifier (`contract_id`).
    ContractId,
    /// Runtime block height (`block_height`).
    BlockHeight,
    /// Runtime block timestamp (`now`, requires `uses now`).
    Now,
    /// Incoming native payment sent with the call (linear value).
    Payment,
    Ident(String),
    Call {
        target: String,
        method: String,
        args: Vec<Expr>,
    },
    Binary {
        op: BinOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Compare {
        op: CmpOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    And {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Or {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Not(Box<Expr>),
    /// Built-in `sha256(<expr>)` digest (bytes).
    Sha256(Box<Expr>),
    /// Built-in `verify_signature(message, signature, public_key)` Ed25519 check (bool).
    VerifySignature {
        message: Box<Expr>,
        signature: Box<Expr>,
        public_key: Box<Expr>,
    },
    /// Pre-handler snapshot `old(<expr>)`, valid only inside `ensures`.
    Old(Box<Expr>),
    /// Built-in read-only call `view_uint(contract, "method", args...)`
    /// (also `view_int`, `view_bool`): runs another contract's handler
    /// without letting it change state, and yields its typed result.
    View {
        returns: ViewReturn,
        contract: Box<Expr>,
        method: String,
        args: Vec<Expr>,
    },
    /// Built-in ChronoNode proof check or JSON read, such as
    /// `chrono_verify_proof("<signer hex>", proof, data)` or
    /// `json_u64(document, "height")` (see [`chrono_builtin`]). `args` are the
    /// operands only; the signer or field lives in `op`.
    Chrono {
        op: crate::core::ChronoOp,
        args: Vec<Expr>,
    },
}

/// ChronoNode proof check or JSON read (pure, no effects; see
/// [`crate::core::ChronoOp`]). Written as a built-in call whose pinned
/// parameter is a text literal: the trusted checkpoint signer first
/// (`chrono_verify_proof("<hex key>", proof, data)`), or the field name last
/// (`json_u64(document, "height")`).
pub fn chrono_builtin(op: &crate::core::ChronoOp) -> &'static str {
    use crate::core::ChronoOp;
    match op {
        ChronoOp::VerifyProof { .. } => "chrono_verify_proof",
        ChronoOp::VerifyRange { .. } => "chrono_verify_range",
        ChronoOp::FindEvent => "chrono_find_event",
        ChronoOp::TxBySender => "chrono_tx_by_sender",
        ChronoOp::TxByRecipient => "chrono_tx_by_recipient",
        ChronoOp::StringField { .. } => "json_text",
        ChronoOp::U64Field { .. } => "json_u64",
    }
}

/// The [`crate::core::ChronoOp`] a built-in name stands for, with its text
/// literal parameter (signer or field) still to be filled in.
pub fn chrono_op_for_builtin(name: &str, literal: String) -> Option<crate::core::ChronoOp> {
    use crate::core::ChronoOp;
    Some(match name {
        "chrono_verify_proof" => ChronoOp::VerifyProof { signer: literal },
        "chrono_verify_range" => ChronoOp::VerifyRange { signer: literal },
        "chrono_find_event" => ChronoOp::FindEvent,
        "chrono_tx_by_sender" => ChronoOp::TxBySender,
        "chrono_tx_by_recipient" => ChronoOp::TxByRecipient,
        "json_text" => ChronoOp::StringField { field: literal },
        "json_u64" => ChronoOp::U64Field { field: literal },
        _ => return None,
    })
}

/// Result type of [`Expr::View`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewReturn {
    UInt,
    Int,
    Bool,
}

impl ViewReturn {
    pub fn builtin(self) -> &'static str {
        match self {
            ViewReturn::UInt => "view_uint",
            ViewReturn::Int => "view_int",
            ViewReturn::Bool => "view_bool",
        }
    }

    pub fn from_builtin(name: &str) -> Option<Self> {
        match name {
            "view_uint" => Some(ViewReturn::UInt),
            "view_int" => Some(ViewReturn::Int),
            "view_bool" => Some(ViewReturn::Bool),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}
