//! Conservative static value-flow analysis for CCL contracts.
//!
//! Lowers the CCL contract to CoreIR and attaches [`crate::core::value_flow`]
//! outgoing-send bounds to each handler's declared `limit ... per call|day`
//! clauses. The comparison is intentionally conservative:
//!
//! - `within_limit`: there are no value-bearing sends, or every outgoing asset
//!   total has a proven upper bound no larger than the limit's constant bound;
//! - `exceeds_limit`: some outgoing asset total has a lower bound larger than
//!   the limit's constant bound (a single call necessarily exceeds it);
//! - `unproven`: the bound is not a static constant, or the outgoing interval
//!   straddles/exceeds the constant bound without a proof (`u128::MAX` upper
//!   bounds are never treated as proof of a small limit).
//!
//! For `per day` limits, this compares one call's outgoing total with the
//! daily bound; the cumulative daily limit itself is enforced at run time by
//! the generated counter map. A `within_limit` result therefore means one
//! call's outgoing flow fits under the declared bound, not that the daily
//! counter is proven unnecessary.

use super::ast::{BinOp, Contract, Expr, LimitPeriod};
use super::lower;
use super::CclError;
use crate::core::value_flow::{
    analyze_value_flow as analyze_core_value_flow, AssetFlowTotal, HandlerFlow, SendFlow,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const CCL_VALUE_FLOW_SCHEMA: &str = "canvas.ccl-value-flow.v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitStatus {
    WithinLimit,
    ExceedsLimit,
    Unproven,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitFlow {
    pub period: String,
    #[serde(with = "crate::core::serde_decimal::opt_u128_decimal")]
    pub bound: Option<u128>,
    #[serde(with = "crate::core::serde_decimal::u128_decimal")]
    pub min_outgoing: u128,
    #[serde(with = "crate::core::serde_decimal::opt_u128_decimal")]
    pub max_outgoing: Option<u128>,
    pub status: LimitStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CclHandlerFlow {
    pub handler: String,
    pub sends: Vec<SendFlow>,
    pub totals: Vec<AssetFlowTotal>,
    pub limits: Vec<LimitFlow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CclValueFlowReport {
    pub schema: String,
    pub contract: String,
    pub text_hash: String,
    pub core_ir_hash: String,
    pub handlers: Vec<CclHandlerFlow>,
}

/// Evaluates a limit bound expression only when it is a constant `u128`
/// computation; dynamic bounds (parameters, storage, calls) return `None`.
pub fn constant_bound(expr: &Expr) -> Option<u128> {
    match expr {
        Expr::UInt(value) => Some(*value),
        Expr::Binary { op, left, right } => {
            let left = constant_bound(left)?;
            let right = constant_bound(right)?;
            match op {
                BinOp::Add => left.checked_add(right),
                BinOp::Sub => left.checked_sub(right),
                BinOp::Mul => left.checked_mul(right),
                BinOp::Div => (right != 0).then(|| left / right),
                BinOp::Rem => (right != 0).then(|| left % right),
            }
        }
        _ => None,
    }
}

fn compare_limit(
    has_value_sends: bool,
    bound: Option<u128>,
    min_outgoing: u128,
    max_outgoing: Option<u128>,
) -> LimitStatus {
    if !has_value_sends {
        return LimitStatus::WithinLimit;
    }
    let Some(bound) = bound else {
        return LimitStatus::Unproven;
    };
    if min_outgoing > bound {
        LimitStatus::ExceedsLimit
    } else if max_outgoing.is_some_and(|max| max <= bound) {
        LimitStatus::WithinLimit
    } else {
        LimitStatus::Unproven
    }
}

fn limit_flows(flow: &HandlerFlow, limits: &[super::ast::Limit]) -> Vec<LimitFlow> {
    let min_outgoing = flow.min_outgoing();
    let max_outgoing = flow.max_outgoing();
    let has_value_sends = !flow.totals.is_empty();
    limits
        .iter()
        .map(|limit| {
            let bound = constant_bound(&limit.bound);
            let status = compare_limit(has_value_sends, bound, min_outgoing, max_outgoing);
            LimitFlow {
                period: match limit.period {
                    LimitPeriod::Call => "call".to_string(),
                    LimitPeriod::Day => "day".to_string(),
                },
                bound,
                min_outgoing,
                max_outgoing,
                status,
            }
        })
        .collect()
}

/// Lowers a CCL contract to CoreIR, runs the CoreIR value-flow analysis, and
/// compares each handler's declared limits with the outgoing totals.
pub fn analyze_value_flow(contract: &Contract) -> Result<CclValueFlowReport, CclError> {
    let core = lower::lower(contract)?;
    let core_report = analyze_core_value_flow(&core);
    let core_ir_hash = core
        .core_ir_hash()
        .map_err(|error| CclError::new(0, 0, format!("CoreIR hashing failed: {error}")))?;
    let by_handler: BTreeMap<&str, &HandlerFlow> = core_report
        .handlers
        .iter()
        .map(|flow| (flow.handler.as_str(), flow))
        .collect();
    let mut handlers = Vec::with_capacity(contract.handlers.len());
    for handler in &contract.handlers {
        let flow = by_handler.get(handler.name.as_str()).ok_or_else(|| {
            CclError::new(
                0,
                0,
                format!(
                    "handler `{}` missing from CoreIR value-flow analysis",
                    handler.name
                ),
            )
        })?;
        handlers.push(CclHandlerFlow {
            handler: handler.name.clone(),
            sends: flow.sends.clone(),
            totals: flow.totals.clone(),
            limits: limit_flows(flow, &handler.limits),
        });
    }
    Ok(CclValueFlowReport {
        schema: CCL_VALUE_FLOW_SCHEMA.to_string(),
        contract: contract.name.clone(),
        text_hash: contract.text_hash(),
        core_ir_hash,
        handlers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ccl::ast::CmpOp;

    #[test]
    fn constant_bounds_evaluate_checked_uint_arithmetic_only() {
        let add = Expr::Binary {
            op: BinOp::Add,
            left: Box::new(Expr::UInt(5)),
            right: Box::new(Expr::Binary {
                op: BinOp::Mul,
                left: Box::new(Expr::UInt(3)),
                right: Box::new(Expr::UInt(4)),
            }),
        };
        assert_eq!(constant_bound(&add), Some(17));

        let overflow = Expr::Binary {
            op: BinOp::Add,
            left: Box::new(Expr::UInt(u128::MAX)),
            right: Box::new(Expr::UInt(1)),
        };
        assert_eq!(constant_bound(&overflow), None);
        let underflow = Expr::Binary {
            op: BinOp::Sub,
            left: Box::new(Expr::UInt(3)),
            right: Box::new(Expr::UInt(4)),
        };
        assert_eq!(constant_bound(&underflow), None);
        let divide_zero = Expr::Binary {
            op: BinOp::Div,
            left: Box::new(Expr::UInt(1)),
            right: Box::new(Expr::UInt(0)),
        };
        assert_eq!(constant_bound(&divide_zero), None);
        let rem_zero = Expr::Binary {
            op: BinOp::Rem,
            left: Box::new(Expr::UInt(1)),
            right: Box::new(Expr::UInt(0)),
        };
        assert_eq!(constant_bound(&rem_zero), None);

        assert_eq!(constant_bound(&Expr::Ident("cap".to_string())), None);
        assert_eq!(
            constant_bound(&Expr::Compare {
                op: CmpOp::Le,
                left: Box::new(Expr::UInt(1)),
                right: Box::new(Expr::UInt(2)),
            }),
            None
        );
    }

    #[test]
    fn limit_status_distinguishes_within_exceeds_and_unproven() {
        assert_eq!(
            compare_limit(false, None, 0, Some(0)),
            LimitStatus::WithinLimit
        );
        assert_eq!(
            compare_limit(true, Some(10), 5, Some(10)),
            LimitStatus::WithinLimit
        );
        assert_eq!(
            compare_limit(true, Some(10), 11, Some(11)),
            LimitStatus::ExceedsLimit
        );
        assert_eq!(
            compare_limit(true, Some(10), 5, Some(15)),
            LimitStatus::Unproven
        );
        assert_eq!(
            compare_limit(true, Some(10), 0, Some(u128::MAX)),
            LimitStatus::Unproven
        );
        assert_eq!(
            compare_limit(true, Some(10), 0, None),
            LimitStatus::Unproven
        );
        assert_eq!(compare_limit(true, None, 5, Some(5)), LimitStatus::Unproven);
        // A low lower bound that already exceeds the limit is exceeding even
        // if the upper bound is unknown.
        assert_eq!(
            compare_limit(true, Some(4), 5, None),
            LimitStatus::ExceedsLimit
        );
    }
}
