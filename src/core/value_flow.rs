//! Conservative static value-flow analysis for CoreIR handlers.
//!
//! The language design (`docs/plan/LANGUAGE_CORE_DESIGN.md`) calls for an
//! abstract interpretation that bounds how much value can leave a handler per
//! call and compares it with declared limits. This module implements the
//! CoreIR half: per handler, every outgoing `SendMessage` gets a conservative
//! interval bound, and value-bearing sends are summed per asset into a
//! per-call total bound.
//!
//! The abstract domain is deliberately small and sound (over-approximating):
//! - unsigned integer bindings carry an inclusive `[min, max]` interval;
//! - handler parameters and storage reads are arbitrary `u128` values
//!   (`[0, u128::MAX]`) because the reference interpreter does not constrain
//!   parameter widths at run time;
//! - checked arithmetic uses saturating interval operations, so overflow or
//!   underflow aborts only make the bound looser, never tighter;
//! - `if` branches are joined (or one branch is chosen when the condition is a
//!   constant boolean), and branch-local bindings do not leak values;
//! - `StorageTake` and `AssetMint` yield the interval of their `amount`
//!   operand (the taken/minted value equals the requested amount);
//!   `AssetMerge` adds both operand intervals.
//!
//! An interval upper bound of `u128::MAX` is not treated as proof of a small
//! limit: CCL limit comparisons use `min`/`max` to distinguish proven-within,
//! statically-exceeding and unproven cases.

use super::{
    BinaryOp, CompareOp, CoreContract, CoreType, ExprKind, Handler, Literal, Operand, Stmt, ValueId,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const VALUE_FLOW_SCHEMA: &str = "canvas.value-flow.v1";

/// Inclusive conservative bound for an unsigned 128-bit value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Interval {
    #[serde(with = "crate::core::serde_decimal::u128_decimal")]
    pub min: u128,
    #[serde(with = "crate::core::serde_decimal::u128_decimal")]
    pub max: u128,
}

impl Interval {
    pub const fn exact(value: u128) -> Self {
        Self {
            min: value,
            max: value,
        }
    }

    pub const fn top() -> Self {
        Self {
            min: 0,
            max: u128::MAX,
        }
    }

    pub const fn is_exact(self) -> bool {
        self.min == self.max
    }

    pub fn union(self, other: Self) -> Self {
        Self {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
        }
    }

    /// Checked unsigned addition. On overflow the successful result (if any)
    /// cannot exceed `u128::MAX`; saturating the upper bound is conservative.
    pub fn checked_add(self, other: Self) -> Self {
        Self {
            min: self.min.saturating_add(other.min),
            max: self.max.saturating_add(other.max),
        }
    }

    /// Checked unsigned subtraction; underflow aborts, so the upper bound is
    /// `max - other.min` when non-negative, else `0`.
    pub fn checked_sub(self, other: Self) -> Self {
        let min = if self.min > other.max {
            self.min.saturating_sub(other.max)
        } else {
            0
        };
        let max = self.max.saturating_sub(other.min);
        Self {
            min: min.min(max),
            max,
        }
    }

    pub fn checked_mul(self, other: Self) -> Self {
        Self {
            min: self.min.saturating_mul(other.min),
            max: self.max.saturating_mul(other.max),
        }
    }

    /// Checked division. Division by zero aborts; when the divisor interval
    /// includes zero, successful executions use a positive divisor, so `1` is
    /// the conservative lower denominator for the upper bound.
    pub fn checked_div(self, other: Self) -> Self {
        if other.max == 0 {
            // Every execution divides by zero and aborts; no successful result.
            return Self::exact(0);
        }
        let denom_low = other.min.max(1);
        let min = self.min / other.max;
        let max = self.max / denom_low;
        Self {
            min: min.min(max),
            max,
        }
    }

    /// Checked remainder. The result is always less than a positive divisor
    /// and no larger than the dividend.
    pub fn checked_rem(self, other: Self) -> Self {
        if other.max == 0 {
            return Self::exact(0);
        }
        let max = self.max.min(other.max - 1);
        Self { min: 0, max }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AbstractValue {
    UInt(Interval),
    Bool(Option<bool>),
    Unknown,
}

impl AbstractValue {
    fn interval(self) -> Interval {
        match self {
            AbstractValue::UInt(interval) => interval,
            _ => Interval::top(),
        }
    }

    fn merge(self, other: Self) -> Self {
        match (self, other) {
            (AbstractValue::UInt(left), AbstractValue::UInt(right)) => {
                AbstractValue::UInt(left.union(right))
            }
            (AbstractValue::Bool(left), AbstractValue::Bool(right)) => {
                let value = match (left, right) {
                    (Some(a), Some(b)) => (a == b).then_some(a),
                    _ => None,
                };
                AbstractValue::Bool(value)
            }
            _ => AbstractValue::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendFlow {
    pub route: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    #[serde(with = "crate::core::serde_decimal::u128_decimal")]
    pub min: u128,
    #[serde(with = "crate::core::serde_decimal::u128_decimal")]
    pub max: u128,
}

impl SendFlow {
    pub fn interval(&self) -> Interval {
        Interval {
            min: self.min,
            max: self.max,
        }
    }
}

/// Conservative per-call total bound for one asset across all sends in a
/// handler. `max = None` means the sum can exceed `u128::MAX` (or an operand
/// had no finite upper bound), so no `u128` upper bound is claimed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetFlowTotal {
    pub asset: String,
    #[serde(with = "crate::core::serde_decimal::u128_decimal")]
    pub min: u128,
    #[serde(with = "crate::core::serde_decimal::opt_u128_decimal")]
    pub max: Option<u128>,
}

impl AssetFlowTotal {
    pub fn interval(&self) -> Option<Interval> {
        self.max.map(|max| Interval { min: self.min, max })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandlerFlow {
    pub handler: String,
    pub sends: Vec<SendFlow>,
    pub totals: Vec<AssetFlowTotal>,
}

impl HandlerFlow {
    /// Maximum lower bound across asset totals (0 when there are no value
    /// sends).
    pub fn min_outgoing(&self) -> u128 {
        self.totals.iter().map(|total| total.min).max().unwrap_or(0)
    }

    /// Maximum upper bound across asset totals: `Some(0)` when there are no
    /// value sends, `None` when any asset total has no `u128` upper bound.
    pub fn max_outgoing(&self) -> Option<u128> {
        if self.totals.is_empty() {
            return Some(0);
        }
        let mut maximum = Some(0u128);
        for total in &self.totals {
            maximum = match (maximum, total.max) {
                (Some(left), Some(right)) => Some(left.max(right)),
                _ => None,
            };
        }
        maximum
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValueFlowReport {
    pub schema: String,
    pub contract: String,
    pub handlers: Vec<HandlerFlow>,
}

pub fn analyze_value_flow(contract: &CoreContract) -> ValueFlowReport {
    ValueFlowReport {
        schema: VALUE_FLOW_SCHEMA.to_string(),
        contract: contract.name.clone(),
        handlers: contract
            .handlers
            .iter()
            .map(|handler| analyze_handler(contract, handler))
            .collect(),
    }
}

fn map_value_type<'a>(contract: &'a CoreContract, map: &str) -> Option<&'a CoreType> {
    contract.storage.iter().find_map(|field| {
        if field.name != map {
            return None;
        }
        match &field.ty {
            CoreType::Map { value, .. } => Some(value.as_ref()),
            _ => None,
        }
    })
}

fn is_uint_type(ty: &CoreType) -> bool {
    matches!(ty, CoreType::UInt { .. } | CoreType::Asset(_))
}

fn literal_value(literal: &Literal) -> AbstractValue {
    match literal {
        Literal::UInt(value) => AbstractValue::UInt(Interval::exact(*value)),
        Literal::Bool(value) => AbstractValue::Bool(Some(*value)),
        _ => AbstractValue::Unknown,
    }
}

fn param_value(handler: &Handler, index: u32) -> AbstractValue {
    match handler.params.get(index as usize).map(|param| &param.ty) {
        Some(CoreType::Bool) => AbstractValue::Bool(None),
        Some(ty) if is_uint_type(ty) => AbstractValue::UInt(Interval::top()),
        _ => AbstractValue::Unknown,
    }
}

fn operand_value(
    _contract: &CoreContract,
    handler: &Handler,
    env: &BTreeMap<ValueId, AbstractValue>,
    operand: &Operand,
) -> AbstractValue {
    match operand {
        Operand::Var(id) => env.get(id).copied().unwrap_or(AbstractValue::Unknown),
        Operand::Param(index) => param_value(handler, *index),
        Operand::Lit(literal) => literal_value(literal),
    }
}

fn operand_interval(
    contract: &CoreContract,
    handler: &Handler,
    env: &BTreeMap<ValueId, AbstractValue>,
    operand: &Operand,
) -> Interval {
    operand_value(contract, handler, env, operand).interval()
}

fn known_bool(value: AbstractValue) -> Option<bool> {
    match value {
        AbstractValue::Bool(Some(flag)) => Some(flag),
        _ => None,
    }
}

fn eval_expr(
    contract: &CoreContract,
    handler: &Handler,
    env: &BTreeMap<ValueId, AbstractValue>,
    expr: &ExprKind,
) -> AbstractValue {
    match expr {
        ExprKind::Const { value } => literal_value(value),
        ExprKind::Param { index } => param_value(handler, *index),
        ExprKind::CallerAddress | ExprKind::ContractId | ExprKind::HashSha256 { .. } => {
            AbstractValue::Unknown
        }
        ExprKind::BlockHeight | ExprKind::Now | ExprKind::Payment => {
            AbstractValue::UInt(Interval::top())
        }
        ExprKind::CheckedBinOp { op, left, right } => {
            let left = operand_interval(contract, handler, env, left);
            let right = operand_interval(contract, handler, env, right);
            let result = match op {
                BinaryOp::Add => left.checked_add(right),
                BinaryOp::Sub => left.checked_sub(right),
                BinaryOp::Mul => left.checked_mul(right),
                BinaryOp::Div => left.checked_div(right),
                BinaryOp::Rem => left.checked_rem(right),
            };
            AbstractValue::UInt(result)
        }
        ExprKind::Compare { op, left, right } => {
            let left = operand_value(contract, handler, env, left);
            let right = operand_value(contract, handler, env, right);
            let known = match (left, right) {
                (AbstractValue::UInt(a), AbstractValue::UInt(b))
                    if a.is_exact() && b.is_exact() =>
                {
                    let ordering = a.min.cmp(&b.min);
                    Some(match op {
                        CompareOp::Eq => ordering == std::cmp::Ordering::Equal,
                        CompareOp::Ne => ordering != std::cmp::Ordering::Equal,
                        CompareOp::Lt => ordering == std::cmp::Ordering::Less,
                        CompareOp::Le => ordering != std::cmp::Ordering::Greater,
                        CompareOp::Gt => ordering == std::cmp::Ordering::Greater,
                        CompareOp::Ge => ordering != std::cmp::Ordering::Less,
                    })
                }
                (AbstractValue::Bool(Some(a)), AbstractValue::Bool(Some(b))) => match op {
                    CompareOp::Eq => Some(a == b),
                    CompareOp::Ne => Some(a != b),
                    _ => None,
                },
                _ => None,
            };
            AbstractValue::Bool(known)
        }
        ExprKind::And { left, right } => {
            let left = known_bool(operand_value(contract, handler, env, left));
            let right = known_bool(operand_value(contract, handler, env, right));
            let known = match (left, right) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            };
            AbstractValue::Bool(known)
        }
        ExprKind::Or { left, right } => {
            let left = known_bool(operand_value(contract, handler, env, left));
            let right = known_bool(operand_value(contract, handler, env, right));
            let known = match (left, right) {
                (Some(true), _) | (_, Some(true)) => Some(true),
                (Some(false), Some(false)) => Some(false),
                _ => None,
            };
            AbstractValue::Bool(known)
        }
        ExprKind::Not { operand } => {
            let known =
                known_bool(operand_value(contract, handler, env, operand)).map(|flag| !flag);
            AbstractValue::Bool(known)
        }
        ExprKind::StorageGet { map, .. } => match map_value_type(contract, map) {
            Some(ty) if is_uint_type(ty) => AbstractValue::UInt(Interval::top()),
            _ => AbstractValue::Unknown,
        },
        ExprKind::StorageTake { amount, .. } => {
            AbstractValue::UInt(operand_interval(contract, handler, env, amount))
        }
        ExprKind::AssetMint { amount, .. } => {
            AbstractValue::UInt(operand_interval(contract, handler, env, amount))
        }
        ExprKind::AssetMerge { left, right, .. } => {
            let left = operand_interval(contract, handler, env, left);
            let right = operand_interval(contract, handler, env, right);
            AbstractValue::UInt(left.checked_add(right))
        }
        ExprKind::AssetBurn { .. } => AbstractValue::Unknown,
        ExprKind::VerifySignature { .. } => AbstractValue::Unknown,
        ExprKind::ChronoQuery { .. } => AbstractValue::Unknown,
        ExprKind::ContractView { .. } => AbstractValue::Unknown,
    }
}

fn merge_envs(
    then_env: &BTreeMap<ValueId, AbstractValue>,
    else_env: &BTreeMap<ValueId, AbstractValue>,
) -> BTreeMap<ValueId, AbstractValue> {
    let mut merged = BTreeMap::new();
    for id in then_env.keys().chain(else_env.keys()) {
        if merged.contains_key(id) {
            continue;
        }
        let value = match (then_env.get(id), else_env.get(id)) {
            (Some(left), Some(right)) => left.merge(*right),
            _ => AbstractValue::Unknown,
        };
        merged.insert(*id, value);
    }
    merged
}

fn exec_statements(
    contract: &CoreContract,
    handler: &Handler,
    env: &mut BTreeMap<ValueId, AbstractValue>,
    statements: &[Stmt],
) {
    for statement in statements {
        match statement {
            Stmt::Bind { result, expr, .. } => {
                let value = eval_expr(contract, handler, env, expr);
                env.insert(*result, value);
            }
            Stmt::If {
                condition,
                then_body,
                else_body,
            } => match known_bool(operand_value(contract, handler, env, condition)) {
                Some(true) => exec_statements(contract, handler, env, then_body),
                Some(false) => exec_statements(contract, handler, env, else_body),
                None => {
                    let mut then_env = env.clone();
                    let mut else_env = env.clone();
                    exec_statements(contract, handler, &mut then_env, then_body);
                    exec_statements(contract, handler, &mut else_env, else_body);
                    *env = merge_envs(&then_env, &else_env);
                }
            },
            Stmt::PutStorage { .. }
            | Stmt::SetState { .. }
            | Stmt::Emit { .. }
            | Stmt::Revert { .. } => {}
        }
    }
}

fn analyze_handler(contract: &CoreContract, handler: &Handler) -> HandlerFlow {
    let mut env = BTreeMap::new();
    exec_statements(contract, handler, &mut env, &handler.body);

    let mut sends = Vec::with_capacity(handler.sends.len());
    let mut totals: BTreeMap<String, (u128, Option<u128>)> = BTreeMap::new();
    for send in &handler.sends {
        let (asset, interval) = match &send.value {
            Some(transfer) => (
                Some(transfer.asset.clone()),
                operand_interval(contract, handler, &env, &transfer.amount),
            ),
            None => (None, Interval::exact(0)),
        };
        sends.push(SendFlow {
            route: send.route.clone(),
            asset: asset.clone(),
            min: interval.min,
            max: interval.max,
        });
        if let Some(asset) = asset {
            let entry = totals.entry(asset).or_insert((0, Some(0)));
            entry.0 = entry.0.saturating_add(interval.min);
            entry.1 = match entry.1 {
                Some(current) => current.checked_add(interval.max),
                None => None,
            };
        }
    }
    let totals = totals
        .into_iter()
        .map(|(asset, (min, max))| AssetFlowTotal { asset, min, max })
        .collect();
    HandlerFlow {
        handler: handler.name.clone(),
        sends,
        totals,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{
        AssetDecl, AssetKind, AssetTransfer, CallerSpec, Handler, Operand, Param, SendMessage,
        StorageField,
    };

    fn uint_ty() -> CoreType {
        CoreType::UInt { bits: 128 }
    }

    fn addr_ty() -> CoreType {
        CoreType::Address { chain: None }
    }

    fn param(name: &str, ty: CoreType) -> Param {
        Param {
            name: name.to_string(),
            ty,
        }
    }

    fn bind(result: u32, expr: ExprKind) -> Stmt {
        Stmt::Bind {
            result: ValueId(result),
            linear: false,
            expr,
        }
    }

    fn var(id: u32) -> Operand {
        Operand::Var(ValueId(id))
    }

    fn const_uint(result: u32, value: u128) -> Stmt {
        bind(
            result,
            ExprKind::Const {
                value: Literal::UInt(value),
            },
        )
    }

    fn send_native(route: &str, amount: Operand) -> SendMessage {
        SendMessage {
            args: vec![],
            route: route.to_string(),
            recipient: Operand::Param(0),
            value: Some(AssetTransfer {
                asset: "Native".to_string(),
                amount,
            }),
        }
    }

    fn contract_with(handler: Handler) -> CoreContract {
        CoreContract::new("Flow")
            .with_assets(vec![AssetDecl {
                name: "Native".to_string(),
                kind: AssetKind::Coin,
            }])
            .with_storage(vec![StorageField {
                name: "held".to_string(),
                ty: CoreType::Map {
                    key: Box::new(addr_ty()),
                    value: Box::new(CoreType::Asset("Native".to_string())),
                    max_entries: None,
                },
            }])
            .with_handler(handler)
    }

    fn handler(
        name: &str,
        params: Vec<Param>,
        body: Vec<Stmt>,
        sends: Vec<SendMessage>,
    ) -> Handler {
        Handler {
            name: name.to_string(),
            by: CallerSpec::Anyone,
            uses: vec![],
            in_state: None,
            next_state: None,
            params,
            body,
            sends,
        }
    }

    #[test]
    fn interval_ops_are_conservative() {
        assert_eq!(
            Interval::exact(5).checked_add(Interval::exact(7)),
            Interval::exact(12)
        );
        assert_eq!(
            Interval::exact(10).checked_sub(Interval::exact(3)),
            Interval::exact(7)
        );
        assert_eq!(
            Interval::exact(2).checked_mul(Interval::exact(4)),
            Interval::exact(8)
        );
        assert_eq!(
            Interval::exact(9).checked_div(Interval::exact(2)),
            Interval::exact(4)
        );
        assert_eq!(
            Interval::exact(9).checked_rem(Interval::exact(4)),
            Interval { min: 0, max: 3 }
        );
        assert_eq!(
            Interval::top().checked_add(Interval::exact(1)),
            Interval {
                min: 1,
                max: u128::MAX
            }
        );
        assert_eq!(
            Interval::exact(3).checked_sub(Interval::exact(5)),
            Interval::exact(0)
        );
        assert_eq!(
            Interval::exact(9).checked_div(Interval::exact(0)),
            Interval::exact(0)
        );
        assert_eq!(
            Interval::exact(9).checked_rem(Interval::exact(0)),
            Interval::exact(0)
        );
        assert_eq!(
            Interval { min: 2, max: 4 }.union(Interval { min: 10, max: 12 }),
            Interval { min: 2, max: 12 }
        );
        let mixed = Interval { min: 0, max: 10 }.checked_div(Interval { min: 0, max: 4 });
        assert_eq!(mixed, Interval { min: 0, max: 10 });
    }

    #[test]
    fn constant_arithmetic_and_linear_amount_operations_are_bounded() {
        let add = handler(
            "add",
            vec![param("to", addr_ty())],
            vec![
                const_uint(0, 5),
                const_uint(1, 7),
                bind(
                    2,
                    ExprKind::CheckedBinOp {
                        op: BinaryOp::Add,
                        left: var(0),
                        right: var(1),
                    },
                ),
            ],
            vec![send_native("native", var(2))],
        );
        let take = handler(
            "take",
            vec![param("to", addr_ty()), param("amount", uint_ty())],
            vec![bind(
                0,
                ExprKind::StorageTake {
                    map: "held".to_string(),
                    key: Operand::Lit(Literal::Text("x".to_string())),
                    amount: Operand::Lit(Literal::UInt(9)),
                },
            )],
            vec![send_native("native", var(0))],
        );
        let merge = handler(
            "merge",
            vec![param("to", addr_ty())],
            vec![
                const_uint(0, 2),
                const_uint(1, 3),
                bind(
                    2,
                    ExprKind::AssetMerge {
                        asset: "Native".to_string(),
                        left: var(0),
                        right: var(1),
                    },
                ),
            ],
            vec![send_native("native", var(2))],
        );
        let report = analyze_value_flow(&contract_with(add).with_handler(take).with_handler(merge));
        assert_eq!(report.schema, VALUE_FLOW_SCHEMA);
        assert_eq!(report.handlers.len(), 3);
        assert_eq!(report.handlers[0].sends[0].interval(), Interval::exact(12));
        assert_eq!(report.handlers[1].sends[0].interval(), Interval::exact(9));
        assert_eq!(report.handlers[2].sends[0].interval(), Interval::exact(5));
        assert_eq!(
            report.handlers[0].totals,
            vec![AssetFlowTotal {
                asset: "Native".to_string(),
                min: 12,
                max: Some(12),
            }]
        );
    }

    #[test]
    fn parameters_storage_and_assets_are_unbounded_and_totals_sum_per_asset() {
        let h = handler(
            "pay",
            vec![param("to", addr_ty()), param("amount", uint_ty())],
            vec![],
            vec![
                send_native("native", Operand::Param(1)),
                send_native("native", Operand::Lit(Literal::UInt(5))),
                SendMessage {
                    args: vec![],
                    route: "notify".to_string(),
                    recipient: Operand::Param(0),
                    value: None,
                },
            ],
        );
        let report = analyze_value_flow(&contract_with(h));
        let flow = &report.handlers[0];
        assert_eq!(flow.sends.len(), 3);
        assert_eq!(flow.sends[0].interval(), Interval::top());
        assert_eq!(flow.sends[1].interval(), Interval::exact(5));
        assert_eq!(flow.sends[2].asset, None);
        assert_eq!(flow.sends[2].interval(), Interval::exact(0));
        assert_eq!(
            flow.totals,
            vec![AssetFlowTotal {
                asset: "Native".to_string(),
                min: 5,
                max: None,
            }]
        );
        assert_eq!(flow.min_outgoing(), 5);
        assert_eq!(flow.max_outgoing(), None);
    }

    #[test]
    fn branch_conditions_and_merging_are_conservative() {
        let then_send = bind(
            0,
            ExprKind::Const {
                value: Literal::UInt(1000),
            },
        );
        let else_send = bind(
            0,
            ExprKind::Const {
                value: Literal::UInt(5),
            },
        );
        let conditional = handler(
            "choose",
            vec![param("to", addr_ty()), param("flag", CoreType::Bool)],
            vec![Stmt::If {
                condition: Operand::Param(1),
                then_body: vec![then_send],
                else_body: vec![else_send],
            }],
            vec![send_native("native", var(0))],
        );
        let constant_true = handler(
            "constant_true",
            vec![param("to", addr_ty())],
            vec![
                bind(
                    0,
                    ExprKind::Const {
                        value: Literal::Bool(true),
                    },
                ),
                Stmt::If {
                    condition: var(0),
                    then_body: vec![const_uint(1, 9)],
                    else_body: vec![const_uint(1, 99)],
                },
            ],
            vec![send_native("native", var(1))],
        );
        let report = analyze_value_flow(&contract_with(conditional).with_handler(constant_true));
        assert_eq!(
            report.handlers[0].sends[0].interval(),
            Interval { min: 5, max: 1000 }
        );
        assert_eq!(report.handlers[1].sends[0].interval(), Interval::exact(9));
    }

    #[test]
    fn reports_serialize_u128_bounds_as_decimal_strings() {
        let h = handler(
            "fixed",
            vec![param("to", addr_ty())],
            vec![const_uint(0, u128::MAX)],
            vec![send_native("native", var(0))],
        );
        let report = analyze_value_flow(&contract_with(h));
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["schema"], VALUE_FLOW_SCHEMA);
        assert_eq!(
            json["handlers"][0]["sends"][0]["max"],
            u128::MAX.to_string()
        );
        assert_eq!(
            json["handlers"][0]["totals"][0]["max"],
            u128::MAX.to_string()
        );
    }
}
