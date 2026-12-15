//! CCL text syntax: the text view of CoreIR.
//!
//! The design (`docs/plan/LANGUAGE_CORE_DESIGN.md`) makes the text file the
//! source of truth and the canvas a live view of the same tree. This module is
//! the first slice of that front end:
//!
//! - [`lexer`] + [`parser`] turn CCL source into the [`ast::Contract`] tree;
//! - [`printer`] prints one canonical style (comments and whitespace do not
//!   affect the text hash);
//! - [`lower`] lowers the tree to [`crate::core::CoreContract`] (CoreIR v1),
//!   refusing dropped/reused linear assets, missing capabilities, undeclared
//!   storage maps/states/roles and effects not declared in `uses`;
//! - [`from_core`] prints CoreIR back to canonical CCL text;
//! - [`migrate`] converts legacy `canvas.graph.v1` graphs to canonical CCL.
//!
//! `when` guards, `requires` preconditions, `ensures` postconditions (including
//! pre-body `old(...)` snapshots), contract-level storage `invariant` clauses,
//! `limit ... per call|day` clauses, the linear `payment` call value and
//! capability-gated `Asset.burn` lower to CoreIR checks/counters/expressions
//! (with generated daily counters for per-day limits). [`spec`] adds a
//! conservative linear-arithmetic symbolic checker for requires/ensures and
//! invariant clauses. `docs/reference/ccl-text.md` documents the accepted
//! grammar.

pub mod ast;
pub mod from_core;
pub mod lexer;
pub mod lower;
pub mod migrate;
pub mod parser;
pub mod printer;
pub mod spec;
pub mod value_flow;

pub use ast::Contract;
pub use from_core::{core_to_contract, core_to_text, CoreToTextError};
pub use lower::lower;
pub use migrate::{contract_identifier, graph_to_ccl, GraphToCclError, MigratedGraph};
pub use parser::parse;
pub use printer::format_contract;
pub use spec::{analyze_specs, CclSpecReport, SpecCheck, SpecCounterexample, SpecStatus};
pub use value_flow::{analyze_value_flow, CclValueFlowReport, LimitStatus};

use crate::core::CoreContract;
use sha2::{Digest, Sha256};
use std::fmt;

/// Error produced by any CCL front-end stage. `line`/`col` are 1-based for
/// lexer and parser errors and `0` for semantic errors (which have no span).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CclError {
    pub line: usize,
    pub col: usize,
    pub message: String,
}

impl CclError {
    pub fn new(line: usize, col: usize, message: impl Into<String>) -> Self {
        Self {
            line,
            col,
            message: message.into(),
        }
    }
}

impl fmt::Display for CclError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line == 0 {
            write!(f, "{}", self.message)
        } else {
            write!(f, "line {}:{}: {}", self.line, self.col, self.message)
        }
    }
}

impl std::error::Error for CclError {}

/// Parses CCL source text into a syntax tree.
pub fn parse_contract(source: &str) -> Result<Contract, CclError> {
    parser::parse(source)
}

/// Parses CCL source text and lowers it to CoreIR.
pub fn compile_text(source: &str) -> Result<(Contract, CoreContract), CclError> {
    let contract = parser::parse(source)?;
    let core = lower::lower(&contract)?;
    Ok((contract, core))
}

impl Contract {
    /// One canonical formatting of the contract; comments and whitespace are
    /// not part of the AST so they never change the text.
    pub fn canonical_text(&self) -> String {
        printer::format_contract(self)
    }

    /// SHA-256 of the canonical text, as `sha256:<hex>`.
    pub fn text_hash(&self) -> String {
        let digest = Sha256::digest(self.canonical_text().as_bytes());
        format!("sha256:{}", hex::encode(digest))
    }

    /// Lowers the syntax tree to CoreIR, enforcing the source-level rules for
    /// linear assets, capabilities and declared effects.
    pub fn to_core(&self) -> Result<CoreContract, CclError> {
        lower::lower(self)
    }
}
