//! One-time graph migration from `canvas.graph.v1` to canonical CCL text.
//!
//! The design (`docs/plan/LANGUAGE_CORE_DESIGN.md`) turns today's graph files
//! into text, refusing graphs that rely on behaviour the new rules forbid and
//! reporting migration decisions instead of silently changing them.
//! [`graph_to_ccl`] composes [`lower_graph`] and [`core_to_text`], keeps the
//! lowering notes, and turns the contract name into a CCL identifier.

use super::from_core::{core_to_text, CoreToTextError};
use super::parser;
use crate::core::graph_lowering::{lower_graph, GraphLoweringError};
use crate::core::CoreContract;
use crate::types::VisualGraph;
use std::fmt;

/// Result of migrating one graph to CCL text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigratedGraph {
    /// The lowered CoreIR contract (with a CCL-identifier contract name).
    pub contract: CoreContract,
    /// Canonical CCL text that parses and lowers back to `contract`.
    pub text: String,
    /// `sha256:<hex>` of `text` (stable across comments/whitespace).
    pub text_hash: String,
    /// Handler name (`main`) that carries the migrated graph body.
    pub handler_name: String,
    /// Lowering decisions and renames for the safety report / human reviewer.
    pub notes: Vec<String>,
}

/// Error raised when a graph cannot be migrated to CCL text faithfully.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphToCclError {
    Lowering(GraphLoweringError),
    Printing(CoreToTextError),
}

impl fmt::Display for GraphToCclError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GraphToCclError::Lowering(error) => {
                write!(f, "cannot migrate graph to CCL: {error}")
            }
            GraphToCclError::Printing(error) => {
                write!(f, "cannot print lowered graph as CCL text: {error}")
            }
        }
    }
}

impl std::error::Error for GraphToCclError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            GraphToCclError::Lowering(error) => Some(error),
            GraphToCclError::Printing(error) => Some(error),
        }
    }
}

/// Turns a graph name into a valid CCL contract identifier.
///
/// Non-ASCII-alphanumeric characters become `_`, an empty name becomes
/// `Contract`, and names starting with a digit get a leading `_`.
pub fn contract_identifier(name: &str) -> String {
    let mut ident: String = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if ident.is_empty() {
        return "Contract".to_string();
    }
    if ident
        .chars()
        .next()
        .is_some_and(|first| first.is_ascii_digit())
    {
        ident.insert(0, '_');
    }
    ident
}

/// Migrates a legacy visual graph to canonical CCL text.
///
/// The graph is first lowered with [`lower_graph`] (which refuses unsupported
/// nodes and semantics with a reason), then printed with [`core_to_text`]
/// (which verifies the printed text lowers back to the same CoreIR). A graph
/// name that is not a CCL identifier is rewritten with [`contract_identifier`]
/// and recorded in `notes`.
pub fn graph_to_ccl(graph: &VisualGraph) -> Result<MigratedGraph, GraphToCclError> {
    let lowered = lower_graph(graph).map_err(GraphToCclError::Lowering)?;
    let mut notes = lowered.notes;
    let mut contract = lowered.contract;
    let sanitized = contract_identifier(&graph.name);
    if sanitized != contract.name {
        notes.push(format!(
            "contract name `{}` is not a CCL identifier; written as `{sanitized}` (handler names and behaviour are unchanged)",
            contract.name
        ));
        contract.name = sanitized;
    }
    let text = core_to_text(&contract).map_err(GraphToCclError::Printing)?;
    let tree = parser::parse(&text).map_err(|error| {
        GraphToCclError::Printing(CoreToTextError::new(format!(
            "printed CCL text does not parse back: {error}"
        )))
    })?;
    let text_hash = tree.text_hash();
    Ok(MigratedGraph {
        contract,
        text,
        text_hash,
        handler_name: lowered.handler_name,
        notes,
    })
}
