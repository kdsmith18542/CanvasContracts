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
//! It is not a full SMT solver: non-linear arithmetic, dynamic storage keys,
//! hashing/signature predicates, overflow-abort reasoning and model generation
//! are outside the fragment and reported as `unproven`.

use super::ast::{BinOp, CmpOp, Contract, Expr, Handler, Stmt, TypeArg, TypeExpr};
use super::lower;
use super::printer::format_expr;
use super::CclError;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const CCL_SPEC_SCHEMA: &str = "canvas.ccl-spec.v1";
const MAX_DNF_CLAUSES: usize = 128;
const MAX_LINEAR_CONSTRAINTS: usize = 256;
const MAX_PATHS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpecStatus {
    Proven,
    Refuted,
    Unproven,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecCheck {
    pub kind: String,
    pub handler: Option<String>,
    pub index: usize,
    pub expression: String,
    pub status: SpecStatus,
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
    Bool(Formula),
    Text(String),
    Unknown,
}

#[derive(Debug, Clone)]
struct SymState {
    locals: BTreeMap<String, SymValue>,
    storage: BTreeMap<(String, String), SymValue>,
    unknown_maps: BTreeSet<String>,
    assumptions: Vec<Formula>,
}

impl SymState {
    fn new() -> Self {
        Self {
            locals: BTreeMap::new(),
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
            Expr::Binary { op, left, right } => {
                let left = self.eval_value(left, state, old_values);
                let right = self.eval_value(right, state, old_values);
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
                        state.locals.insert(name.clone(), value);
                        next.push(state);
                    }
                    Stmt::Put { map, key, value } => {
                        self.store_put(&mut state, map, key, value, old_values);
                        next.push(state);
                    }
                    Stmt::Emit { .. } | Stmt::SetState { .. } | Stmt::Send { .. } => {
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

    fn analyze_contract(&self) -> CclSpecReport {
        let core = match lower::lower(self.contract) {
            Ok(core) => core,
            Err(error) => {
                return CclSpecReport {
                    schema: CCL_SPEC_SCHEMA.to_string(),
                    contract: self.contract.name.clone(),
                    text_hash: self.contract.text_hash(),
                    core_ir_hash: String::new(),
                    checks: vec![SpecCheck {
                        kind: "error".to_string(),
                        handler: None,
                        index: 0,
                        expression: error.to_string(),
                        status: SpecStatus::Unproven,
                    }],
                };
            }
        };
        let core_ir_hash = core.core_ir_hash().unwrap_or_default();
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
            });
        }
        CclSpecReport {
            schema: CCL_SPEC_SCHEMA.to_string(),
            contract: self.contract.name.clone(),
            text_hash: self.contract.text_hash(),
            core_ir_hash,
            checks,
        }
    }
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
    let mut report = analyzer.analyze_contract();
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
    fn requires_without_assumption_is_unproven_and_false_spec_is_refuted() {
        let statuses = check_statuses(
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
        );
        let ensures: Vec<_> = statuses
            .iter()
            .filter(|(kind, _, _)| kind == "ensures")
            .collect();
        assert_eq!(ensures[0].2, SpecStatus::Unproven, "{statuses:?}");
        assert_eq!(ensures[1].2, SpecStatus::Refuted, "{statuses:?}");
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
