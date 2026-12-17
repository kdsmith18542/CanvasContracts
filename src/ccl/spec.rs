//! Conservative linear-arithmetic spec checking for CCL contracts.
//!
//! This module is a small solver-backed check for CCL `requires`, `ensures`
//! and contract-level `invariant` clauses. It symbolically executes each
//! handler body over a bounded, loop-free fragment (matching CoreIR v1),
//! keeps storage reads/writes and locals as exact linear expressions where
//! possible, and uses a Fourier-Motzkin linear-arithmetic satisfiability
//! procedure over rationals to prove implications.
//!
//! The checker is deliberately sound and incomplete:
//!
//! - `proven`: the negation of the goal is unsatisfiable under the current
//!   assumptions (linear arithmetic over rationals, which also holds for
//!   integers);
//! - `refuted`: the goal formula itself is unsatisfiable (always false);
//! - `unproven`: the expression is outside the supported linear fragment,
//!   the solver hit an arithmetic/constraint cap, or a counterexample cannot be
//!   ruled out.
//!
//! The only non-linear fragment is a sign abstraction for products of known
//! unsigned nonnegative expressions, which decides comparisons of such a
//! product against a constant (`amount * amount >= 0` is proven,
//! `amount * amount >= amount` stays unproven). It is not a full SMT solver:
//! general non-linear arithmetic, bit-vectors, dynamic storage keys,
//! hashing/signature predicates, overflow-abort reasoning and model generation
//! are outside the fragment and reported as `unproven`.

use super::ast::{BinOp, CallerClause, CmpOp, Contract, Expr, Handler, Stmt, TypeArg, TypeExpr};
use super::lower;
use super::printer::format_expr;
use super::CclError;
use crate::core::interp::{AbortReason, Caller, Interpreter, Value};
use crate::core::CoreContract;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const CCL_SPEC_SCHEMA: &str = "canvas.ccl-spec.v1";
const MAX_DNF_CLAUSES: usize = 128;
const MAX_LINEAR_CONSTRAINTS: usize = 256;
const MAX_PATHS: usize = 16;
const MAX_BMC_SAMPLES: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpecStatus {
    Proven,
    Refuted,
    Unproven,
}

/// Concrete interpreter witness found by the bounded model-checking pass for
/// a previously unproven clause.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecCounterexample {
    pub handler: String,
    pub args: Vec<Value>,
    pub caller_roles: Vec<String>,
    pub abort_reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecCheck {
    pub kind: String,
    pub handler: Option<String>,
    pub index: usize,
    pub expression: String,
    pub status: SpecStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counterexample: Option<SpecCounterexample>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CclSpecReport {
    pub schema: String,
    pub contract: String,
    pub text_hash: String,
    pub core_ir_hash: String,
    pub checks: Vec<SpecCheck>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LinExpr {
    constant: i128,
    terms: BTreeMap<String, i128>,
}

impl LinExpr {
    fn constant(value: i128) -> Self {
        Self {
            constant: value,
            terms: BTreeMap::new(),
        }
    }

    fn var(name: impl Into<String>) -> Self {
        let mut terms = BTreeMap::new();
        terms.insert(name.into(), 1);
        Self { constant: 0, terms }
    }

    fn is_constant(&self) -> bool {
        self.terms.is_empty()
    }

    fn add_checked(&self, other: &Self) -> Option<Self> {
        let constant = self.constant.checked_add(other.constant)?;
        let mut terms = self.terms.clone();
        for (name, coeff) in &other.terms {
            let next = terms.get(name).copied().unwrap_or(0).checked_add(*coeff)?;
            if next == 0 {
                terms.remove(name);
            } else {
                terms.insert(name.clone(), next);
            }
        }
        Some(Self { constant, terms })
    }

    fn sub_checked(&self, other: &Self) -> Option<Self> {
        let constant = self.constant.checked_sub(other.constant)?;
        let mut terms = self.terms.clone();
        for (name, coeff) in &other.terms {
            let next = terms.get(name).copied().unwrap_or(0).checked_sub(*coeff)?;
            if next == 0 {
                terms.remove(name);
            } else {
                terms.insert(name.clone(), next);
            }
        }
        Some(Self { constant, terms })
    }

    fn scale_checked(&self, factor: i128) -> Option<Self> {
        let constant = self.constant.checked_mul(factor)?;
        let mut terms = BTreeMap::new();
        for (name, coeff) in &self.terms {
            let next = coeff.checked_mul(factor)?;
            if next != 0 {
                terms.insert(name.clone(), next);
            }
        }
        Some(Self { constant, terms })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Formula {
    True,
    False,
    Cmp {
        op: CmpOp,
        left: LinExpr,
        right: LinExpr,
    },
    BoolAtom {
        name: String,
        positive: bool,
    },
    And(Box<Formula>, Box<Formula>),
    Or(Box<Formula>, Box<Formula>),
}

fn negate_cmp(op: CmpOp) -> CmpOp {
    match op {
        CmpOp::Eq => CmpOp::Ne,
        CmpOp::Ne => CmpOp::Eq,
        CmpOp::Lt => CmpOp::Ge,
        CmpOp::Le => CmpOp::Gt,
        CmpOp::Gt => CmpOp::Le,
        CmpOp::Ge => CmpOp::Lt,
    }
}

fn f_not(formula: Formula) -> Formula {
    match formula {
        Formula::True => Formula::False,
        Formula::False => Formula::True,
        Formula::Cmp { op, left, right } => Formula::Cmp {
            op: negate_cmp(op),
            left,
            right,
        },
        Formula::BoolAtom { name, positive } => Formula::BoolAtom {
            name,
            positive: !positive,
        },
        Formula::And(left, right) => f_or(f_not(*left), f_not(*right)),
        Formula::Or(left, right) => f_and(f_not(*left), f_not(*right)),
    }
}

fn f_and(left: Formula, right: Formula) -> Formula {
    match (left, right) {
        (Formula::False, _) | (_, Formula::False) => Formula::False,
        (Formula::True, other) | (other, Formula::True) => other,
        (left, right) => Formula::And(Box::new(left), Box::new(right)),
    }
}

fn f_or(left: Formula, right: Formula) -> Formula {
    match (left, right) {
        (Formula::True, _) | (_, Formula::True) => Formula::True,
        (Formula::False, other) | (other, Formula::False) => other,
        (left, right) => Formula::Or(Box::new(left), Box::new(right)),
    }
}

fn and_all(formulas: impl IntoIterator<Item = Formula>) -> Formula {
    formulas.into_iter().fold(Formula::True, f_and)
}

#[derive(Debug, Clone)]
enum ClauseLit {
    Linear { expr: LinExpr, strict: bool },
    Bool { name: String, positive: bool },
}

fn dnf(formula: &Formula) -> Option<Vec<Vec<ClauseLit>>> {
    let result = match formula {
        Formula::True => vec![Vec::new()],
        Formula::False => Vec::new(),
        Formula::BoolAtom { name, positive } => vec![vec![ClauseLit::Bool {
            name: name.clone(),
            positive: *positive,
        }]],
        Formula::Cmp { op, left, right } => {
            let diff = left.sub_checked(right)?;
            match op {
                CmpOp::Le => vec![vec![ClauseLit::Linear {
                    expr: diff,
                    strict: false,
                }]],
                CmpOp::Lt => vec![vec![ClauseLit::Linear {
                    expr: diff,
                    strict: true,
                }]],
                CmpOp::Ge => vec![vec![ClauseLit::Linear {
                    expr: left
                        .scale_checked(-1)?
                        .sub_checked(&right.scale_checked(-1)?)?,
                    strict: false,
                }]],
                CmpOp::Gt => vec![vec![ClauseLit::Linear {
                    expr: left
                        .scale_checked(-1)?
                        .sub_checked(&right.scale_checked(-1)?)?,
                    strict: true,
                }]],
                CmpOp::Eq => vec![vec![
                    ClauseLit::Linear {
                        expr: left.sub_checked(right)?,
                        strict: false,
                    },
                    ClauseLit::Linear {
                        expr: right.sub_checked(left)?,
                        strict: false,
                    },
                ]],
                CmpOp::Ne => vec![
                    vec![ClauseLit::Linear {
                        expr: left.sub_checked(right)?,
                        strict: true,
                    }],
                    vec![ClauseLit::Linear {
                        expr: right.sub_checked(left)?,
                        strict: true,
                    }],
                ],
            }
        }
        Formula::And(left, right) => {
            let left = dnf(left)?;
            let right = dnf(right)?;
            let mut combined = Vec::new();
            for l in &left {
                for r in &right {
                    if combined.len() >= MAX_DNF_CLAUSES {
                        return None;
                    }
                    let mut clause = l.clone();
                    clause.extend(r.iter().cloned());
                    combined.push(clause);
                }
            }
            combined
        }
        Formula::Or(left, right) => {
            let mut combined = dnf(left)?;
            combined.extend(dnf(right)?);
            if combined.len() > MAX_DNF_CLAUSES {
                return None;
            }
            combined
        }
    };
    if result.len() > MAX_DNF_CLAUSES {
        None
    } else {
        Some(result)
    }
}

#[derive(Debug, Clone)]
struct Constraint {
    expr: LinExpr,
    strict: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SolveResult {
    Sat,
    Unsat,
    Unknown,
}

fn linear_feasible(mut constraints: Vec<Constraint>) -> SolveResult {
    let mut variables = BTreeSet::new();
    for constraint in &constraints {
        variables.extend(constraint.expr.terms.keys().cloned());
    }
    for variable in variables {
        let mut positive = Vec::new();
        let mut negative = Vec::new();
        let mut zero = Vec::new();
        for constraint in constraints {
            let coeff = constraint.expr.terms.get(&variable).copied().unwrap_or(0);
            if coeff > 0 {
                positive.push((coeff, constraint));
            } else if coeff < 0 {
                negative.push((coeff, constraint));
            } else {
                zero.push(constraint);
            }
        }
        if positive.is_empty() || negative.is_empty() {
            constraints = zero;
            continue;
        }
        let mut next = zero;
        for (pos_coeff, pos) in &positive {
            for (neg_coeff, neg) in &negative {
                if next.len() >= MAX_LINEAR_CONSTRAINTS {
                    return SolveResult::Unknown;
                }
                let Some(pos_scaled) = pos.expr.scale_checked(-*neg_coeff) else {
                    return SolveResult::Unknown;
                };
                let Some(neg_scaled) = neg.expr.scale_checked(*pos_coeff) else {
                    return SolveResult::Unknown;
                };
                let Some(mut combined) = pos_scaled.add_checked(&neg_scaled) else {
                    return SolveResult::Unknown;
                };
                combined.terms.remove(&variable);
                next.push(Constraint {
                    expr: combined,
                    strict: pos.strict || neg.strict,
                });
            }
        }
        constraints = next;
    }
    for constraint in constraints {
        if !constraint.expr.is_constant() {
            return SolveResult::Unknown;
        }
        let value = constraint.expr.constant;
        let violated = if constraint.strict {
            value >= 0
        } else {
            value > 0
        };
        if violated {
            return SolveResult::Unsat;
        }
    }
    SolveResult::Sat
}

fn clause_feasible(clause: &[ClauseLit]) -> SolveResult {
    let mut bools: BTreeMap<&str, bool> = BTreeMap::new();
    let mut constraints = Vec::new();
    for literal in clause {
        match literal {
            ClauseLit::Bool { name, positive } => {
                if let Some(existing) = bools.get(name.as_str()) {
                    if *existing != *positive {
                        return SolveResult::Unsat;
                    }
                } else {
                    bools.insert(name.as_str(), *positive);
                }
            }
            ClauseLit::Linear { expr, strict } => constraints.push(Constraint {
                expr: expr.clone(),
                strict: *strict,
            }),
        }
    }
    linear_feasible(constraints)
}

fn formula_satisfiable(formula: &Formula) -> SolveResult {
    let Some(clauses) = dnf(formula) else {
        return SolveResult::Unknown;
    };
    for clause in &clauses {
        match clause_feasible(clause) {
            SolveResult::Sat => return SolveResult::Sat,
            SolveResult::Unknown => return SolveResult::Unknown,
            SolveResult::Unsat => {}
        }
    }
    SolveResult::Unsat
}

fn assumptions_imply(assumptions: &[Formula], goal: &Formula) -> SolveResult {
    let mut combined = Vec::with_capacity(assumptions.len() + 1);
    combined.extend(assumptions.iter().cloned());
    combined.push(f_not(goal.clone()));
    formula_satisfiable(&and_all(combined))
}

fn is_integer_type(name: &str) -> bool {
    let rest = name
        .strip_prefix('u')
        .or_else(|| name.strip_prefix('i'))
        .unwrap_or("");
    !rest.is_empty() && rest.chars().all(|ch| ch.is_ascii_digit())
}

#[derive(Debug, Clone)]
struct StorageInfo {
    amount_map: bool,
    value_is_bool: bool,
}

#[derive(Debug, Clone)]
enum SymValue {
    Num(LinExpr),
    /// A symbolic integer known to be nonnegative (for example a product of
    /// two unsigned expressions). Its magnitude is not linearized, so only
    /// comparisons against constants are decidable.
    NonNegative,
    Bool(Formula),
    Text(String),
    Unknown,
}

#[derive(Debug, Clone)]
struct SymState {
    locals: BTreeMap<String, SymValue>,
    nonnegative_locals: BTreeSet<String>,
    storage: BTreeMap<(String, String), SymValue>,
    unknown_maps: BTreeSet<String>,
    assumptions: Vec<Formula>,
}

impl SymState {
    fn new() -> Self {
        Self {
            locals: BTreeMap::new(),
            nonnegative_locals: BTreeSet::new(),
            storage: BTreeMap::new(),
            unknown_maps: BTreeSet::new(),
            assumptions: Vec::new(),
        }
    }
}

struct SpecAnalyzer<'a> {
    contract: &'a Contract,
    storage: BTreeMap<String, StorageInfo>,
}

impl<'a> SpecAnalyzer<'a> {
    fn new(contract: &'a Contract) -> Self {
        let mut storage = BTreeMap::new();
        for field in &contract.storage {
            if let TypeExpr::Generic { name, args } = &field.ty {
                if name == "Map" {
                    if let Some(TypeArg::Type(value_ty)) = args.get(1) {
                        let (amount_map, value_is_bool) = match value_ty {
                            TypeExpr::Named(name) => {
                                let is_asset =
                                    contract.assets.iter().any(|asset| &asset.name == name);
                                (
                                    (is_integer_type(name) && name.starts_with('u')) || is_asset,
                                    name == "bool",
                                )
                            }
                            _ => (false, false),
                        };
                        storage.insert(
                            field.name.clone(),
                            StorageInfo {
                                amount_map,
                                value_is_bool,
                            },
                        );
                    }
                }
            }
        }
        Self { contract, storage }
    }

    fn initial_state(&self, handler: &Handler) -> SymState {
        let mut state = SymState::new();
        for param in &handler.params {
            let value = match &param.ty {
                TypeExpr::Named(name) if is_integer_type(name) => {
                    if name.starts_with('u') {
                        state.nonnegative_locals.insert(param.name.clone());
                    }
                    SymValue::Num(LinExpr::var(format!("param:{}", param.name)))
                }
                TypeExpr::Named(name) if name == "bool" => SymValue::Bool(Formula::BoolAtom {
                    name: format!("param:{}", param.name),
                    positive: true,
                }),
                _ => SymValue::Unknown,
            };
            state.locals.insert(param.name.clone(), value);
        }
        state
    }

    fn compare_nonnegative_to_constant(op: CmpOp, constant: i128) -> Option<Formula> {
        let result = match op {
            CmpOp::Eq if constant < 0 => false,
            CmpOp::Ne if constant < 0 => true,
            CmpOp::Lt if constant <= 0 => false,
            CmpOp::Le if constant < 0 => false,
            CmpOp::Gt if constant < 0 => true,
            CmpOp::Ge if constant <= 0 => true,
            _ => return None,
        };
        Some(if result {
            Formula::True
        } else {
            Formula::False
        })
    }

    fn flip_cmp(op: CmpOp) -> CmpOp {
        match op {
            CmpOp::Eq => CmpOp::Eq,
            CmpOp::Ne => CmpOp::Ne,
            CmpOp::Lt => CmpOp::Gt,
            CmpOp::Le => CmpOp::Ge,
            CmpOp::Gt => CmpOp::Lt,
            CmpOp::Ge => CmpOp::Le,
        }
    }

    fn expr_nonnegative(
        &self,
        expr: &Expr,
        state: &SymState,
        old_values: &[(Expr, SymValue)],
    ) -> bool {
        match expr {
            Expr::UInt(_) | Expr::BlockHeight | Expr::Now => true,
            Expr::Ident(name) => {
                state.nonnegative_locals.contains(name)
                    || matches!(state.locals.get(name), Some(SymValue::NonNegative))
            }
            Expr::Call {
                target,
                method,
                args,
                ..
            } if method == "get" && args.len() == 1 => {
                self.storage.get(target).is_some_and(|info| info.amount_map)
            }
            Expr::Binary {
                op: BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem,
                left,
                right,
            } => {
                self.expr_nonnegative(left, state, old_values)
                    && self.expr_nonnegative(right, state, old_values)
            }
            Expr::Old(inner) => old_values
                .iter()
                .find(|(candidate, _)| candidate == inner.as_ref())
                .is_some_and(|(_, value)| matches!(value, SymValue::NonNegative)),
            _ => false,
        }
    }

    fn eval_compare(
        &self,
        op: CmpOp,
        left: &Expr,
        right: &Expr,
        state: &SymState,
        old_values: &[(Expr, SymValue)],
    ) -> Option<Formula> {
        let left = self.eval_value(left, state, old_values);
        let right = self.eval_value(right, state, old_values);
        match (left, right) {
            (SymValue::NonNegative, SymValue::Num(right)) if right.is_constant() => {
                Self::compare_nonnegative_to_constant(op, right.constant)
            }
            (SymValue::Num(left), SymValue::NonNegative) if left.is_constant() => {
                Self::compare_nonnegative_to_constant(Self::flip_cmp(op), left.constant)
            }
            (SymValue::Num(left), SymValue::Num(right)) => {
                if op == CmpOp::Eq && left == right {
                    return Some(Formula::True);
                }
                if op == CmpOp::Ne && left == right {
                    return Some(Formula::False);
                }
                if left.is_constant() && right.is_constant() {
                    let result = match op {
                        CmpOp::Eq => left.constant == right.constant,
                        CmpOp::Ne => left.constant != right.constant,
                        CmpOp::Lt => left.constant < right.constant,
                        CmpOp::Le => left.constant <= right.constant,
                        CmpOp::Gt => left.constant > right.constant,
                        CmpOp::Ge => left.constant >= right.constant,
                    };
                    return Some(if result {
                        Formula::True
                    } else {
                        Formula::False
                    });
                }
                Some(Formula::Cmp { op, left, right })
            }
            (SymValue::Text(left), SymValue::Text(right)) => {
                let result = match op {
                    CmpOp::Eq => left == right,
                    CmpOp::Ne => left != right,
                    CmpOp::Lt => left < right,
                    CmpOp::Le => left <= right,
                    CmpOp::Gt => left > right,
                    CmpOp::Ge => left >= right,
                };
                Some(if result {
                    Formula::True
                } else {
                    Formula::False
                })
            }
            _ => None,
        }
    }

    fn eval_formula(
        &self,
        expr: &Expr,
        state: &SymState,
        old_values: &[(Expr, SymValue)],
    ) -> Option<Formula> {
        match expr {
            Expr::Bool(value) => Some(if *value {
                Formula::True
            } else {
                Formula::False
            }),
            Expr::Compare { op, left, right } => {
                self.eval_compare(*op, left, right, state, old_values)
            }
            Expr::And { left, right } => {
                let left = self.eval_formula(left, state, old_values)?;
                let right = self.eval_formula(right, state, old_values)?;
                Some(f_and(left, right))
            }
            Expr::Or { left, right } => {
                let left = self.eval_formula(left, state, old_values)?;
                let right = self.eval_formula(right, state, old_values)?;
                Some(f_or(left, right))
            }
            Expr::Not(inner) => Some(f_not(self.eval_formula(inner, state, old_values)?)),
            Expr::Old(inner) => match old_values
                .iter()
                .find(|(candidate, _)| candidate == inner.as_ref())
                .map(|(_, value)| value)
            {
                Some(SymValue::Bool(formula)) => Some(formula.clone()),
                _ => None,
            },
            Expr::Ident(name) => match state.locals.get(name) {
                Some(SymValue::Bool(formula)) => Some(formula.clone()),
                _ => None,
            },
            Expr::Call {
                target,
                method,
                args,
            } if method == "get" && args.len() == 1 => {
                let value = self.eval_value(expr, state, old_values);
                let _ = (target, method);
                match value {
                    SymValue::Bool(formula) => Some(formula),
                    _ => None,
                }
            }
            _ => match self.eval_value(expr, state, old_values) {
                SymValue::Bool(formula) => Some(formula),
                _ => None,
            },
        }
    }

    fn eval_value(
        &self,
        expr: &Expr,
        state: &SymState,
        old_values: &[(Expr, SymValue)],
    ) -> SymValue {
        match expr {
            Expr::UInt(value) => i128::try_from(*value)
                .map(|value| SymValue::Num(LinExpr::constant(value)))
                .unwrap_or(SymValue::Unknown),
            Expr::Int(value) => SymValue::Num(LinExpr::constant(*value)),
            Expr::Bool(value) => SymValue::Bool(if *value {
                Formula::True
            } else {
                Formula::False
            }),
            Expr::Text(value) => SymValue::Text(value.clone()),
            Expr::BlockHeight => SymValue::Num(LinExpr::var("env:block_height")),
            Expr::Now => SymValue::Num(LinExpr::var("env:now")),
            Expr::Ident(name) => state.locals.get(name).cloned().unwrap_or(SymValue::Unknown),
            Expr::Call {
                target,
                method,
                args,
            } if method == "get" && args.len() == 1 => {
                let Some(key) = self.eval_key(&args[0], state, old_values) else {
                    return SymValue::Unknown;
                };
                self.storage_lookup(state, target, &key)
            }
            Expr::Binary {
                op,
                left: left_expr,
                right: right_expr,
            } => {
                let left = self.eval_value(left_expr, state, old_values);
                let right = self.eval_value(right_expr, state, old_values);
                if matches!(op, BinOp::Mul)
                    && self.expr_nonnegative(left_expr, state, old_values)
                    && self.expr_nonnegative(right_expr, state, old_values)
                    && !matches!(left, SymValue::Num(ref value) if value.is_constant())
                    && !matches!(right, SymValue::Num(ref value) if value.is_constant())
                {
                    return SymValue::NonNegative;
                }
                let (SymValue::Num(left), SymValue::Num(right)) = (left, right) else {
                    return SymValue::Unknown;
                };
                let result = match op {
                    BinOp::Add => left.add_checked(&right),
                    BinOp::Sub => left.sub_checked(&right),
                    BinOp::Mul if left.is_constant() => right.scale_checked(left.constant),
                    BinOp::Mul if right.is_constant() => left.scale_checked(right.constant),
                    BinOp::Div if left.is_constant() && right.is_constant() => {
                        if right.constant == 0 {
                            None
                        } else {
                            left.constant
                                .checked_div(right.constant)
                                .map(LinExpr::constant)
                        }
                    }
                    BinOp::Rem if left.is_constant() && right.is_constant() => {
                        if right.constant == 0 {
                            None
                        } else {
                            left.constant
                                .checked_rem(right.constant)
                                .map(LinExpr::constant)
                        }
                    }
                    _ => None,
                };
                result.map(SymValue::Num).unwrap_or(SymValue::Unknown)
            }
            Expr::Old(inner) => old_values
                .iter()
                .find(|(candidate, _)| candidate == inner.as_ref())
                .map(|(_, value)| value.clone())
                .unwrap_or(SymValue::Unknown),
            Expr::And { .. } | Expr::Or { .. } | Expr::Not(_) | Expr::Compare { .. } => self
                .eval_formula(expr, state, old_values)
                .map(SymValue::Bool)
                .unwrap_or(SymValue::Unknown),
            Expr::Sender
            | Expr::ContractId
            | Expr::Payment
            | Expr::Unit
            | Expr::Bytes(_)
            | Expr::Sha256(_)
            | Expr::VerifySignature { .. }
            | Expr::View { .. }
            | Expr::Chrono { .. }
            | Expr::Call { .. } => SymValue::Unknown,
        }
    }

    fn eval_key(
        &self,
        expr: &Expr,
        state: &SymState,
        old_values: &[(Expr, SymValue)],
    ) -> Option<String> {
        match self.eval_value(expr, state, old_values) {
            SymValue::Text(value) => Some(format!("text:{value}")),
            SymValue::Num(value) if value.is_constant() => Some(format!("num:{}", value.constant)),
            _ => None,
        }
    }

    fn storage_lookup(&self, state: &SymState, map: &str, key: &str) -> SymValue {
        if let Some(value) = state.storage.get(&(map.to_string(), key.to_string())) {
            return value.clone();
        }
        if state.unknown_maps.contains(map) {
            return SymValue::Unknown;
        }
        let Some(info) = self.storage.get(map) else {
            return SymValue::Unknown;
        };
        if info.amount_map {
            SymValue::Num(LinExpr::var(format!("storage:{map}:{key}")))
        } else if info.value_is_bool {
            SymValue::Bool(Formula::BoolAtom {
                name: format!("storage:{map}:{key}"),
                positive: true,
            })
        } else {
            SymValue::Unknown
        }
    }

    fn store_put(
        &self,
        state: &mut SymState,
        map: &str,
        key_expr: &Expr,
        value_expr: &Expr,
        old_values: &[(Expr, SymValue)],
    ) {
        let Some(key) = self.eval_key(key_expr, state, old_values) else {
            state.unknown_maps.insert(map.to_string());
            state
                .storage
                .retain(|(existing_map, _), _| existing_map != map);
            return;
        };
        let value = self.eval_value(value_expr, state, old_values);
        let info = self.storage.get(map);
        let amount_map = info.is_some_and(|info| info.amount_map);
        let entry = if amount_map {
            if state.unknown_maps.contains(map) {
                SymValue::Unknown
            } else {
                let current = self.storage_lookup(state, map, &key);
                match (current, value) {
                    (SymValue::Num(current), SymValue::Num(value)) => current
                        .add_checked(&value)
                        .map(SymValue::Num)
                        .unwrap_or(SymValue::Unknown),
                    _ => SymValue::Unknown,
                }
            }
        } else {
            value
        };
        state.storage.insert((map.to_string(), key), entry);
    }

    fn exec_stmts(
        &self,
        stmts: &[Stmt],
        mut states: Vec<SymState>,
        old_values: &[(Expr, SymValue)],
    ) -> Option<Vec<SymState>> {
        for stmt in stmts {
            let mut next = Vec::new();
            for mut state in states {
                match stmt {
                    Stmt::Let { name, expr } => {
                        let value = self.eval_value(expr, &state, old_values);
                        if matches!(value, SymValue::NonNegative)
                            || self.expr_nonnegative(expr, &state, old_values)
                        {
                            state.nonnegative_locals.insert(name.clone());
                        } else {
                            state.nonnegative_locals.remove(name);
                        }
                        state.locals.insert(name.clone(), value);
                        next.push(state);
                    }
                    Stmt::Put { map, key, value } => {
                        self.store_put(&mut state, map, key, value, old_values);
                        next.push(state);
                    }
                    Stmt::Emit { .. }
                    | Stmt::Return { .. }
                    | Stmt::SetState { .. }
                    | Stmt::Send { .. } => {
                        next.push(state);
                    }
                    Stmt::Revert { .. } => {}
                    Stmt::If {
                        condition,
                        then_body,
                        else_body,
                    } => {
                        let cond = self.eval_formula(condition, &state, old_values)?;
                        match cond {
                            Formula::True => {
                                next.extend(self.exec_stmts(then_body, vec![state], old_values)?);
                            }
                            Formula::False => {
                                next.extend(self.exec_stmts(else_body, vec![state], old_values)?);
                            }
                            other => {
                                let mut then_state = state.clone();
                                then_state.assumptions.push(other.clone());
                                let mut else_state = state;
                                else_state.assumptions.push(f_not(other));
                                next.extend(self.exec_stmts(
                                    then_body,
                                    vec![then_state],
                                    old_values,
                                )?);
                                next.extend(self.exec_stmts(
                                    else_body,
                                    vec![else_state],
                                    old_values,
                                )?);
                            }
                        }
                    }
                }
                if next.len() > MAX_PATHS {
                    return None;
                }
            }
            states = next;
            if states.is_empty() {
                break;
            }
        }
        Some(states)
    }

    fn goal_status(&self, assumptions: &[Formula], goal: Option<Formula>) -> SpecStatus {
        let Some(goal) = goal else {
            return SpecStatus::Unproven;
        };
        if matches!(formula_satisfiable(&goal), SolveResult::Unsat) {
            return SpecStatus::Refuted;
        }
        match assumptions_imply(assumptions, &goal) {
            SolveResult::Unsat => SpecStatus::Proven,
            SolveResult::Sat => SpecStatus::Unproven,
            SolveResult::Unknown => SpecStatus::Unproven,
        }
    }

    fn check_precondition(&self, expr: &Expr, state: &SymState) -> SpecStatus {
        let Some(formula) = self.eval_formula(expr, state, &[]) else {
            return SpecStatus::Unproven;
        };
        if matches!(formula_satisfiable(&formula), SolveResult::Unsat) {
            return SpecStatus::Refuted;
        }
        match assumptions_imply(&[], &formula) {
            SolveResult::Unsat => SpecStatus::Proven,
            SolveResult::Sat | SolveResult::Unknown => SpecStatus::Unproven,
        }
    }

    fn check_postcondition(
        &self,
        expr: &Expr,
        paths: Option<&[SymState]>,
        old_values: &[(Expr, SymValue)],
    ) -> SpecStatus {
        let Some(paths) = paths else {
            return SpecStatus::Unproven;
        };
        if paths.is_empty() {
            // Every path reverts before the postcondition is checked.
            return SpecStatus::Proven;
        }
        let mut all_proven = true;
        let mut any_refuted = false;
        for path in paths {
            let assumption_formula = and_all(path.assumptions.iter().cloned());
            match formula_satisfiable(&assumption_formula) {
                SolveResult::Unsat => continue,
                SolveResult::Sat | SolveResult::Unknown => {}
            }
            let status =
                self.goal_status(&path.assumptions, self.eval_formula(expr, path, old_values));
            match status {
                SpecStatus::Proven => {}
                SpecStatus::Refuted => {
                    any_refuted = true;
                    all_proven = false;
                }
                SpecStatus::Unproven => all_proven = false,
            }
        }
        if all_proven {
            SpecStatus::Proven
        } else if any_refuted {
            SpecStatus::Refuted
        } else {
            SpecStatus::Unproven
        }
    }

    fn contract_reverts_with(&self, reason: &str) -> bool {
        self.contract
            .handlers
            .iter()
            .any(|handler| stmts_revert_with(&handler.body, reason))
    }

    fn bmc_ensures(&self, handler_name: &str, target_index: usize) -> Option<SpecCounterexample> {
        if self.contract_reverts_with("ensures failed") {
            return None;
        }
        let mut modified = self.contract.clone();
        let handler = modified
            .handlers
            .iter_mut()
            .find(|handler| handler.name == handler_name)?;
        let target = handler.ensures.get(target_index)?.clone();
        handler.ensures = vec![target];
        let core = lower::lower(&modified).ok()?;
        let handler = modified
            .handlers
            .iter()
            .find(|handler| handler.name == handler_name)?;
        self.search_handler_witness(&core, handler, "ensures failed")
    }

    fn bmc_invariant(&self, target_index: usize) -> Option<SpecCounterexample> {
        if self.contract_reverts_with("invariant failed") {
            return None;
        }
        let mut modified = self.contract.clone();
        let target = modified.invariants.get(target_index)?.clone();
        modified.invariants = vec![target];
        let core = lower::lower(&modified).ok()?;
        for handler in &modified.handlers {
            if let Some(witness) = self.search_handler_witness(&core, handler, "invariant failed") {
                return Some(witness);
            }
        }
        None
    }

    fn search_handler_witness(
        &self,
        core: &CoreContract,
        handler: &Handler,
        expected_abort: &str,
    ) -> Option<SpecCounterexample> {
        let caller_roles = match &handler.by {
            CallerClause::Anyone => Vec::new(),
            CallerClause::Role(role) => vec![role.clone()],
            CallerClause::Actor(_) => return None,
        };
        let samples = sample_arg_vectors(handler, self.contract)?;
        let caller = {
            let mut caller = Caller::anyone()
                .with_address("0xcaller")
                .with_contract_id("contract")
                .with_block_height(1)
                .with_block_timestamp(1_000_000)
                .with_payment(0);
            for role in &caller_roles {
                caller = caller.with_role(role);
            }
            caller
        };
        for args in samples {
            let mut interpreter = Interpreter::new(core.clone());
            if let Err(AbortReason::Reverted(reason)) =
                interpreter.call(&handler.name, &args, &caller)
            {
                if reason == expected_abort {
                    return Some(SpecCounterexample {
                        handler: handler.name.clone(),
                        args,
                        caller_roles: caller_roles.clone(),
                        abort_reason: reason,
                    });
                }
            }
        }
        None
    }

    fn analyze_contract(&self, core: &CoreContract) -> CclSpecReport {
        let mut checks = Vec::new();
        let mut invariant_statuses = vec![SpecStatus::Proven; self.contract.invariants.len()];
        if self.contract.handlers.is_empty() {
            invariant_statuses.fill(SpecStatus::Unproven);
        }
        for handler in &self.contract.handlers {
            let base = self.initial_state(handler);
            let mut entry_assumptions = Vec::new();
            if let Some(guard) = &handler.when_guard {
                if let Some(formula) = self.eval_formula(guard, &base, &[]) {
                    entry_assumptions.push(formula);
                }
            }
            for (index, requirement) in handler.requires.iter().enumerate() {
                let status = self.check_precondition(requirement, &base);
                checks.push(SpecCheck {
                    kind: "requires".to_string(),
                    handler: Some(handler.name.clone()),
                    index,
                    expression: format_expr(requirement, 0),
                    status,
                    counterexample: None,
                });
                if let Some(formula) = self.eval_formula(requirement, &base, &[]) {
                    entry_assumptions.push(formula);
                }
            }
            let mut old_exprs = Vec::new();
            for guarantee in &handler.ensures {
                collect_old(guarantee, &mut old_exprs);
            }
            let mut old_values = Vec::new();
            for inner in &old_exprs {
                let value = self.eval_value(inner, &base, &[]);
                if !old_values.iter().any(|(existing, _)| existing == inner) {
                    old_values.push((inner.clone(), value));
                }
            }
            let mut initial = base;
            initial.assumptions = entry_assumptions.clone();
            let paths = self.exec_stmts(&handler.body, vec![initial], &old_values);
            for (index, guarantee) in handler.ensures.iter().enumerate() {
                let status = self.check_postcondition(guarantee, paths.as_deref(), &old_values);
                checks.push(SpecCheck {
                    kind: "ensures".to_string(),
                    handler: Some(handler.name.clone()),
                    index,
                    expression: format_expr(guarantee, 0),
                    status,
                    counterexample: None,
                });
            }
            for (index, invariant) in self.contract.invariants.iter().enumerate() {
                let status = match &paths {
                    Some(paths) if paths.is_empty() => SpecStatus::Proven,
                    None => SpecStatus::Unproven,
                    Some(paths) => {
                        let mut combined = SpecStatus::Proven;
                        for path in paths {
                            let assumption_formula = and_all(path.assumptions.iter().cloned());
                            if matches!(
                                formula_satisfiable(&assumption_formula),
                                SolveResult::Unsat
                            ) {
                                continue;
                            }
                            let formula = self.eval_formula(invariant, path, &[]);
                            let status = self.goal_status(&path.assumptions, formula);
                            combined = merge_handler_status(combined, status);
                        }
                        combined
                    }
                };
                invariant_statuses[index] = merge_handler_status(invariant_statuses[index], status);
            }
        }
        for (index, invariant) in self.contract.invariants.iter().enumerate() {
            checks.push(SpecCheck {
                kind: "invariant".to_string(),
                handler: None,
                index,
                expression: format_expr(invariant, 0),
                status: invariant_statuses[index],
                counterexample: None,
            });
        }
        for check in &mut checks {
            if check.status != SpecStatus::Unproven {
                continue;
            }
            match check.kind.as_str() {
                "ensures" => {
                    if let Some(handler_name) = &check.handler {
                        if let Some(witness) = self.bmc_ensures(handler_name, check.index) {
                            check.status = SpecStatus::Refuted;
                            check.counterexample = Some(witness);
                        }
                    }
                }
                "invariant" => {
                    if let Some(witness) = self.bmc_invariant(check.index) {
                        check.status = SpecStatus::Refuted;
                        check.counterexample = Some(witness);
                    }
                }
                _ => {}
            }
        }
        let core_ir_hash = core.core_ir_hash().unwrap_or_default();
        CclSpecReport {
            schema: CCL_SPEC_SCHEMA.to_string(),
            contract: self.contract.name.clone(),
            text_hash: self.contract.text_hash(),
            core_ir_hash,
            checks,
        }
    }
}

fn stmts_revert_with(stmts: &[Stmt], reason: &str) -> bool {
    stmts.iter().any(|stmt| match stmt {
        Stmt::Revert { reason: actual } => actual == reason,
        Stmt::If {
            then_body,
            else_body,
            ..
        } => stmts_revert_with(then_body, reason) || stmts_revert_with(else_body, reason),
        _ => false,
    })
}

fn candidate_values(ty: &TypeExpr, contract: &Contract) -> Option<Vec<Value>> {
    match ty {
        TypeExpr::Address { .. } => Some(vec![
            Value::Text(String::new()),
            Value::Text("0x1".to_string()),
        ]),
        TypeExpr::Named(name) if is_integer_type(name) => {
            if name.starts_with('u') {
                Some(vec![
                    Value::UInt(0),
                    Value::UInt(1),
                    Value::UInt(2),
                    Value::UInt(3),
                    Value::UInt(5),
                    Value::UInt(10),
                    Value::UInt(11),
                ])
            } else {
                Some(vec![
                    Value::Int(-2),
                    Value::Int(-1),
                    Value::Int(0),
                    Value::Int(1),
                    Value::Int(2),
                    Value::Int(3),
                    Value::Int(5),
                    Value::Int(10),
                    Value::Int(11),
                ])
            }
        }
        TypeExpr::Named(name) if name == "bool" => {
            Some(vec![Value::Bool(false), Value::Bool(true)])
        }
        TypeExpr::Named(name) if name == "text" => Some(vec![
            Value::Text(String::new()),
            Value::Text("a".to_string()),
            Value::Text("total".to_string()),
            Value::Text("ready".to_string()),
        ]),
        TypeExpr::Named(name) if name == "bytes" => {
            Some(vec![Value::Bytes(Vec::new()), Value::Bytes(vec![1])])
        }
        TypeExpr::Named(name) if name == "unit" => Some(vec![Value::Unit]),
        TypeExpr::Named(name) if contract.assets.iter().any(|asset| &asset.name == name) => {
            Some(vec![Value::UInt(0), Value::UInt(1), Value::UInt(10)])
        }
        _ => None,
    }
}

fn sample_arg_vectors(handler: &Handler, contract: &Contract) -> Option<Vec<Vec<Value>>> {
    let mut samples = vec![Vec::new()];
    for param in &handler.params {
        let values = candidate_values(&param.ty, contract)?;
        let mut next = Vec::new();
        'outer: for prefix in &samples {
            for value in &values {
                if next.len() >= MAX_BMC_SAMPLES {
                    break 'outer;
                }
                let mut args = prefix.clone();
                args.push(value.clone());
                next.push(args);
            }
        }
        samples = next;
    }
    Some(samples)
}

fn merge_handler_status(current: SpecStatus, next: SpecStatus) -> SpecStatus {
    match (current, next) {
        (SpecStatus::Refuted, _) | (_, SpecStatus::Refuted) => SpecStatus::Refuted,
        (SpecStatus::Proven, SpecStatus::Proven) => SpecStatus::Proven,
        _ => SpecStatus::Unproven,
    }
}

fn collect_old(expr: &Expr, out: &mut Vec<Expr>) {
    match expr {
        Expr::Old(inner) => {
            if !out.iter().any(|existing| existing == inner.as_ref()) {
                out.push(inner.as_ref().clone());
            }
            collect_old(inner, out);
        }
        Expr::Call { args, .. } => {
            for arg in args {
                collect_old(arg, out);
            }
        }
        Expr::Binary { left, right, .. }
        | Expr::Compare { left, right, .. }
        | Expr::And { left, right }
        | Expr::Or { left, right } => {
            collect_old(left, out);
            collect_old(right, out);
        }
        Expr::Not(inner) | Expr::Sha256(inner) => collect_old(inner, out),
        Expr::VerifySignature {
            message,
            signature,
            public_key,
        } => {
            collect_old(message, out);
            collect_old(signature, out);
            collect_old(public_key, out);
        }
        Expr::Chrono { args, .. } => {
            for arg in args {
                collect_old(arg, out);
            }
        }
        _ => {}
    }
}

/// Checks the CCL contract's `requires`, `ensures` and `invariant` clauses
/// with the conservative linear-arithmetic symbolic checker.
pub fn analyze_specs(contract: &Contract) -> Result<CclSpecReport, CclError> {
    // Re-use lowering to validate the contract and obtain its CoreIR hash.
    let core = lower::lower(contract)?;
    let core_ir_hash = core
        .core_ir_hash()
        .map_err(|error| CclError::new(0, 0, format!("CoreIR hashing failed: {error}")))?;
    let analyzer = SpecAnalyzer::new(contract);
    let mut report = analyzer.analyze_contract(&core);
    report.core_ir_hash = core_ir_hash;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ccl::parse_contract;

    fn check_statuses(source: &str) -> Vec<(String, Option<String>, SpecStatus)> {
        let contract = parse_contract(source).unwrap();
        let report = analyze_specs(&contract).unwrap();
        report
            .checks
            .into_iter()
            .map(|check| (check.kind, check.handler, check.status))
            .collect()
    }

    #[test]
    fn linear_solver_proves_implications_and_detects_contradictions() {
        let x = LinExpr::var("x");
        let le10 = Formula::Cmp {
            op: CmpOp::Le,
            left: x.clone(),
            right: LinExpr::constant(10),
        };
        let le5 = Formula::Cmp {
            op: CmpOp::Le,
            left: x.clone(),
            right: LinExpr::constant(5),
        };
        assert_eq!(
            assumptions_imply(std::slice::from_ref(&le10), &le10),
            SolveResult::Unsat
        );
        assert_eq!(
            assumptions_imply(std::slice::from_ref(&le10), &le5),
            SolveResult::Sat
        );
        assert_eq!(formula_satisfiable(&Formula::False), SolveResult::Unsat);
        let contradiction = f_and(
            Formula::Cmp {
                op: CmpOp::Lt,
                left: x.clone(),
                right: LinExpr::constant(0),
            },
            Formula::Cmp {
                op: CmpOp::Ge,
                left: x,
                right: LinExpr::constant(0),
            },
        );
        assert_eq!(formula_satisfiable(&contradiction), SolveResult::Unsat);
    }

    #[test]
    fn proves_postcondition_from_requires_and_storage_effect() {
        let statuses = check_statuses(
            r#"
contract SpecProve {
  storage {
    balances: Map<text, u128>
  }
  handler add(amount: u128)
    by anyone
    uses write(balances)
    requires amount <= 10
    ensures balances.get("total") <= old(balances.get("total")) + 10
  {
    balances.put("total", amount)
  }
}
"#,
        );
        assert!(
            statuses
                .iter()
                .any(|(kind, handler, status)| kind == "ensures"
                    && handler.as_deref() == Some("add")
                    && *status == SpecStatus::Proven),
            "{statuses:?}"
        );
    }

    #[test]
    fn bounded_model_check_finds_concrete_ensures_counterexample() {
        let contract = parse_contract(
            r#"
contract SpecStatuses {
  storage {
    value: Map<text, u128>
  }
  handler h(amount: u128)
    by anyone
    uses write(value)
    ensures amount <= 10
    ensures 1 == 2
  {
    value.put("v", amount)
  }
}
"#,
        )
        .unwrap();
        let report = analyze_specs(&contract).unwrap();
        let ensures: Vec<_> = report
            .checks
            .iter()
            .filter(|check| check.kind == "ensures")
            .collect();
        assert_eq!(ensures[0].status, SpecStatus::Refuted);
        let witness = ensures[0]
            .counterexample
            .as_ref()
            .expect("bounded model check must attach a concrete witness");
        assert_eq!(witness.handler, "h");
        assert_eq!(witness.args, vec![Value::UInt(11)]);
        assert_eq!(witness.abort_reason, "ensures failed");
        assert_eq!(ensures[1].status, SpecStatus::Refuted);
        assert!(ensures[1].counterexample.is_none());
    }

    #[test]
    fn nonlinear_unfalsified_clause_stays_unproven() {
        let statuses = check_statuses(
            r#"
contract NonlinearSpec {
  handler h(amount: u128)
    by anyone
    uses
    ensures amount * amount >= amount
  {
  }
}
"#,
        );
        assert_eq!(statuses.len(), 1);
        assert_eq!(statuses[0].2, SpecStatus::Unproven, "{statuses:?}");
    }

    fn single_ensures_status(params: &str, clause: &str) -> SpecStatus {
        let source = format!(
            "contract ProductSpec {{\n  handler h({params})\n    by anyone\n    uses\n    ensures {clause}\n  {{\n  }}\n}}\n"
        );
        let statuses = check_statuses(&source);
        assert_eq!(statuses.len(), 1, "{statuses:?}");
        statuses[0].2
    }

    #[test]
    fn nonnegative_unsigned_products_prove_constant_bounds_conservatively() {
        assert_eq!(
            single_ensures_status("amount: u128", "amount * amount >= 0"),
            SpecStatus::Proven
        );
        assert_eq!(
            single_ensures_status("a: u128, b: u128", "a * b >= 0"),
            SpecStatus::Proven
        );
        assert_eq!(
            single_ensures_status("a: u128, b: u128", "0 <= a * b"),
            SpecStatus::Proven
        );
        assert_eq!(
            single_ensures_status("amount: u128", "amount * amount < 0"),
            SpecStatus::Refuted
        );
        assert_eq!(
            single_ensures_status("amount: u128", "amount * amount >= amount"),
            SpecStatus::Unproven
        );
        assert_eq!(
            single_ensures_status("delta: i64", "delta * delta >= 0"),
            SpecStatus::Unproven,
            "signed operands are not assumed nonnegative"
        );

        let local = check_statuses(
            r#"
contract LocalProduct {
  handler h(amount: u128)
    by anyone
    uses
    ensures squared >= 0
  {
    let squared = amount * amount
  }
}
"#,
        );
        assert_eq!(local[0].2, SpecStatus::Proven, "{local:?}");
    }

    #[test]
    fn bounded_model_check_finds_concrete_invariant_counterexample() {
        let contract = parse_contract(
            r#"
contract InvariantBmc {
  storage {
    flags: Map<text, bool>
  }
  invariant flags.get("ready")
  handler h()
    by anyone
    uses read(flags)
  {
  }
}
"#,
        )
        .unwrap();
        let report = analyze_specs(&contract).unwrap();
        let invariant = report
            .checks
            .iter()
            .find(|check| check.kind == "invariant")
            .expect("invariant check");
        assert_eq!(invariant.status, SpecStatus::Refuted);
        let witness = invariant
            .counterexample
            .as_ref()
            .expect("bounded model check must attach an invariant witness");
        assert_eq!(witness.handler, "h");
        assert_eq!(witness.abort_reason, "invariant failed");
    }

    #[test]
    fn proves_old_equality_and_contract_invariant() {
        let statuses = check_statuses(
            r#"
contract SpecOldAndInvariant {
  storage {
    balances: Map<text, u128>
    flags: Map<text, bool>
  }
  invariant flags.get("ready")
  handler add(amount: u128)
    by anyone
    uses write(balances), write(flags)
    ensures balances.get("total") == old(balances.get("total")) + amount
  {
    balances.put("total", amount)
    flags.put("ready", true)
  }
}
"#,
        );
        assert!(
            statuses
                .iter()
                .any(|(kind, _, status)| kind == "ensures" && *status == SpecStatus::Proven),
            "{statuses:?}"
        );
        assert!(
            statuses
                .iter()
                .any(|(kind, _, status)| kind == "invariant" && *status == SpecStatus::Proven),
            "{statuses:?}"
        );
    }
}
