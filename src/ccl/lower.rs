//! Lowers a CCL syntax tree to CoreIR v1.
//!
//! This is the source-level rule enforcement: before the Lean per-build checker
//! sees the canonical CoreIR, the text front end refuses dropped or reused
//! linear assets, copied linear values, missing role capabilities, undeclared
//! storage maps/states/roles, effect-free storage or message operations and
//! unknown names, with messages that name the handler and the rule.

use super::ast::*;
use super::CclError;
use crate::core::graph_lowering::RESULT_EVENT;
use crate::core::{
    AssetDecl as CoreAssetDecl, AssetKind, AssetTransfer, BinaryOp, CallerSpec, CompareOp,
    CoreContract, CoreType, Effect, ExprKind, Handler as CoreHandler, Literal, Operand,
    Param as CoreParam, SendMessage, Stmt as CoreStmt, StorageField, ValueId, CORE_IR_SCHEMA,
};
use std::collections::{BTreeMap, BTreeSet};

const RESERVED_EXPR_NAMES: &[&str] = &[
    "sender",
    "cap",
    "contract_id",
    "block_height",
    "now",
    "payment",
];
const WHEN_GUARD_REASON: &str = "when guard failed";
const REQUIRES_REASON: &str = "requires failed";
const ENSURES_REASON: &str = "ensures failed";
const INVARIANT_REASON: &str = "invariant failed";
const LIMIT_REASON: &str = "limit exceeded";
const SECONDS_PER_DAY: u128 = 86_400;

fn semantic<T>(message: impl Into<String>) -> Result<T, CclError> {
    Err(CclError::new(0, 0, message))
}

fn first_identifier(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Ident(name) => Some(name.as_str()),
        Expr::Call { args, .. } => args.iter().find_map(first_identifier),
        Expr::Binary { left, right, .. }
        | Expr::Compare { left, right, .. }
        | Expr::And { left, right }
        | Expr::Or { left, right } => first_identifier(left).or_else(|| first_identifier(right)),
        Expr::Not(inner) | Expr::Sha256(inner) | Expr::Old(inner) => first_identifier(inner),
        Expr::VerifySignature {
            message,
            signature,
            public_key,
        } => first_identifier(message)
            .or_else(|| first_identifier(signature))
            .or_else(|| first_identifier(public_key)),
        Expr::View { contract, args, .. } => {
            first_identifier(contract).or_else(|| args.iter().find_map(first_identifier))
        }
        Expr::Chrono { args, .. } => args.iter().find_map(first_identifier),
        Expr::UInt(_)
        | Expr::Int(_)
        | Expr::Unit
        | Expr::Bool(_)
        | Expr::Text(_)
        | Expr::Bytes(_)
        | Expr::Sender
        | Expr::ContractId
        | Expr::BlockHeight
        | Expr::Now
        | Expr::Payment => None,
    }
}

fn contains_old(expr: &Expr) -> bool {
    match expr {
        Expr::Old(_) => true,
        Expr::Call { args, .. } => args.iter().any(contains_old),
        Expr::Binary { left, right, .. }
        | Expr::Compare { left, right, .. }
        | Expr::And { left, right }
        | Expr::Or { left, right } => contains_old(left) || contains_old(right),
        Expr::Not(inner) | Expr::Sha256(inner) => contains_old(inner),
        Expr::VerifySignature {
            message,
            signature,
            public_key,
        } => contains_old(message) || contains_old(signature) || contains_old(public_key),
        Expr::Chrono { args, .. } => args.iter().any(contains_old),
        _ => false,
    }
}

fn rewrite_old(expr: &Expr, old_exprs: &mut Vec<Expr>) -> Result<Expr, CclError> {
    match expr {
        Expr::Old(inner) => {
            if contains_old(inner) {
                return semantic("nested `old(...)` is not supported");
            }
            let placeholder = format!("\0old_{}", old_exprs.len());
            old_exprs.push((**inner).clone());
            Ok(Expr::Ident(placeholder))
        }
        Expr::Call {
            target,
            method,
            args,
        } => Ok(Expr::Call {
            target: target.clone(),
            method: method.clone(),
            args: args
                .iter()
                .map(|arg| rewrite_old(arg, old_exprs))
                .collect::<Result<Vec<_>, _>>()?,
        }),
        Expr::Binary { op, left, right } => Ok(Expr::Binary {
            op: *op,
            left: Box::new(rewrite_old(left, old_exprs)?),
            right: Box::new(rewrite_old(right, old_exprs)?),
        }),
        Expr::Compare { op, left, right } => Ok(Expr::Compare {
            op: *op,
            left: Box::new(rewrite_old(left, old_exprs)?),
            right: Box::new(rewrite_old(right, old_exprs)?),
        }),
        Expr::And { left, right } => Ok(Expr::And {
            left: Box::new(rewrite_old(left, old_exprs)?),
            right: Box::new(rewrite_old(right, old_exprs)?),
        }),
        Expr::Or { left, right } => Ok(Expr::Or {
            left: Box::new(rewrite_old(left, old_exprs)?),
            right: Box::new(rewrite_old(right, old_exprs)?),
        }),
        Expr::Not(inner) => Ok(Expr::Not(Box::new(rewrite_old(inner, old_exprs)?))),
        Expr::Sha256(inner) => Ok(Expr::Sha256(Box::new(rewrite_old(inner, old_exprs)?))),
        Expr::VerifySignature {
            message,
            signature,
            public_key,
        } => Ok(Expr::VerifySignature {
            message: Box::new(rewrite_old(message, old_exprs)?),
            signature: Box::new(rewrite_old(signature, old_exprs)?),
            public_key: Box::new(rewrite_old(public_key, old_exprs)?),
        }),
        Expr::Chrono { op, args } => Ok(Expr::Chrono {
            op: op.clone(),
            args: args
                .iter()
                .map(|arg| rewrite_old(arg, old_exprs))
                .collect::<Result<Vec<_>, _>>()?,
        }),
        other => Ok(other.clone()),
    }
}

/// Lowers a parsed CCL contract to CoreIR.
pub fn lower(contract: &Contract) -> Result<CoreContract, CclError> {
    let mut asset_names = Vec::new();
    let mut assets = Vec::new();
    for asset in &contract.assets {
        if asset_names.contains(&asset.name) {
            return semantic(format!("asset `{}` is declared more than once", asset.name));
        }
        let unit = resolve_type(&asset.unit, &[], &contract.roles)?;
        if !matches!(unit, CoreType::UInt { bits: 128 }) {
            return semantic(format!(
                "asset `{}` must declare unit type `u128` (CoreIR v1 asset amounts are u128)",
                asset.name
            ));
        }
        asset_names.push(asset.name.clone());
        assets.push(CoreAssetDecl {
            name: asset.name.clone(),
            kind: AssetKind::Coin,
        });
    }

    let mut seen_roles = BTreeSet::new();
    for role in &contract.roles {
        if !seen_roles.insert(role.as_str()) {
            return semantic(format!("role `{role}` is declared more than once"));
        }
    }
    let mut seen_states = BTreeSet::new();
    for state in &contract.states {
        if !seen_states.insert(state.as_str()) {
            return semantic(format!("state `{state}` is declared more than once"));
        }
    }
    if let Some(initial) = &contract.initial_state {
        if !seen_states.contains(initial.as_str()) {
            return semantic(format!(
                "initial state `{initial}` is not declared in `states`"
            ));
        }
    }

    let mut storage = Vec::new();
    let mut storage_types: BTreeMap<String, CoreType> = BTreeMap::new();
    for field in &contract.storage {
        if storage_types.contains_key(&field.name) {
            return semantic(format!(
                "storage field `{}` is declared more than once",
                field.name
            ));
        }
        let ty = resolve_type(&field.ty, &asset_names, &contract.roles)?;
        storage_types.insert(field.name.clone(), ty.clone());
        storage.push(StorageField {
            name: field.name.clone(),
            ty,
        });
    }

    for invariant in &contract.invariants {
        if let Some(name) = first_identifier(invariant) {
            return semantic(format!(
                "contract invariant cannot reference handler parameter or local `{name}`; invariants may only use literals, storage reads and environment expressions"
            ));
        }
    }

    let mut limit_maps: Vec<Vec<Option<String>>> = Vec::with_capacity(contract.handlers.len());
    for (handler_index, handler) in contract.handlers.iter().enumerate() {
        let mut maps = Vec::with_capacity(handler.limits.len());
        for (limit_index, limit) in handler.limits.iter().enumerate() {
            if matches!(limit.period, LimitPeriod::Day) {
                let mut name = format!("__limit_{handler_index}_{limit_index}");
                while storage_types.contains_key(&name) {
                    name.push('_');
                }
                let ty = CoreType::Map {
                    key: Box::new(CoreType::UInt { bits: 128 }),
                    value: Box::new(CoreType::UInt { bits: 128 }),
                    max_entries: None,
                };
                storage_types.insert(name.clone(), ty.clone());
                storage.push(StorageField {
                    name: name.clone(),
                    ty,
                });
                maps.push(Some(name));
            } else {
                maps.push(None);
            }
        }
        limit_maps.push(maps);
    }

    let mut handlers = Vec::new();
    let mut seen_handlers = BTreeSet::new();
    for (handler_index, handler) in contract.handlers.iter().enumerate() {
        if !seen_handlers.insert(handler.name.as_str()) {
            return semantic(format!(
                "handler `{}` is declared more than once",
                handler.name
            ));
        }
        handlers.push(lower_handler(
            handler,
            &contract.roles,
            &contract.states,
            &asset_names,
            &storage_types,
            &contract.invariants,
            &limit_maps[handler_index],
        )?);
    }

    Ok(CoreContract {
        schema: CORE_IR_SCHEMA.to_string(),
        name: contract.name.clone(),
        assets,
        roles: contract.roles.clone(),
        states: contract.states.clone(),
        initial_state: contract.initial_state.clone(),
        storage,
        handlers,
    })
}

fn builtin_int_type(name: &str) -> Option<Result<CoreType, CclError>> {
    for (prefix, signed) in [('u', false), ('i', true)] {
        if let Some(rest) = name.strip_prefix(prefix) {
            if !rest.is_empty() && rest.chars().all(|ch| ch.is_ascii_digit()) {
                let Ok(bits) = rest.parse::<u16>() else {
                    return Some(semantic(format!("invalid integer width in type `{name}`")));
                };
                if !matches!(bits, 8 | 16 | 32 | 64 | 128 | 256) {
                    return Some(semantic(format!(
                        "integer type `{name}` must use 8, 16, 32, 64, 128 or 256 bits"
                    )));
                }
                return Some(Ok(if signed {
                    CoreType::Int { bits }
                } else {
                    CoreType::UInt { bits }
                }));
            }
        }
    }
    None
}

fn resolve_type(ty: &TypeExpr, assets: &[String], roles: &[String]) -> Result<CoreType, CclError> {
    match ty {
        TypeExpr::Address { chain } => Ok(CoreType::Address {
            chain: chain.clone(),
        }),
        TypeExpr::Named(name) => {
            if let Some(result) = builtin_int_type(name) {
                return result;
            }
            match name.as_str() {
                "unit" => Ok(CoreType::Unit),
                "bool" => Ok(CoreType::Bool),
                "bytes" => Ok(CoreType::Bytes),
                "text" => Ok(CoreType::Text),
                _ if assets.iter().any(|asset| asset == name) => Ok(CoreType::Asset(name.clone())),
                other => semantic(format!(
                    "unknown type `{other}` (expected a builtin type such as `u128`, `i64`, `bool`, `bytes`, `text`, `Address`, `Map<K, V>`, `Vault<T>`, `Cap<Role>`, `BoundedVec<T, N>`, `Option<T>`, `Result<T, E>`, `Decimal<D>`, or a declared asset)"
                )),
            }
        }
        TypeExpr::Generic { name, args } => match name.as_str() {
            "Map" => {
                let (key, value, max_entries) = match args.as_slice() {
                    [TypeArg::Type(key), TypeArg::Type(value)] => (key, value, None),
                    [TypeArg::Type(key), TypeArg::Type(value), TypeArg::Nat(max)] => {
                        (key, value, Some(*max))
                    }
                    _ => {
                        return semantic(
                            "`Map` expects `Map<Key, Value>` or `Map<Key, Value, MaxEntries>`",
                        );
                    }
                };
                Ok(CoreType::Map {
                    key: Box::new(resolve_type(key, assets, roles)?),
                    value: Box::new(resolve_type(value, assets, roles)?),
                    max_entries,
                })
            }
            "Vault" => {
                let [TypeArg::Type(inner)] = args.as_slice() else {
                    return semantic("`Vault` expects one type argument: `Vault<T>`");
                };
                Ok(CoreType::Vault(Box::new(resolve_type(inner, assets, roles)?)))
            }
            "Option" => {
                let [TypeArg::Type(inner)] = args.as_slice() else {
                    return semantic("`Option` expects one type argument: `Option<T>`");
                };
                Ok(CoreType::Option(Box::new(resolve_type(
                    inner, assets, roles,
                )?)))
            }
            "Result" => {
                let [TypeArg::Type(ok), TypeArg::Type(err)] = args.as_slice() else {
                    return semantic(
                        "`Result` expects two type arguments: `Result<Ok, Err>`",
                    );
                };
                Ok(CoreType::Result(
                    Box::new(resolve_type(ok, assets, roles)?),
                    Box::new(resolve_type(err, assets, roles)?),
                ))
            }
            "Cap" => {
                let [TypeArg::Type(TypeExpr::Named(role))] = args.as_slice() else {
                    return semantic("`Cap` expects one role name: `Cap<Role>`");
                };
                if !roles.iter().any(|declared| declared == role) {
                    return semantic(format!("unknown role `{role}` in `Cap<{role}>`"));
                }
                Ok(CoreType::Cap(role.clone()))
            }
            "BoundedVec" => {
                let [TypeArg::Type(element), TypeArg::Nat(max_len)] = args.as_slice() else {
                    return semantic(
                        "`BoundedVec` expects `BoundedVec<Element, MaxLen>`",
                    );
                };
                Ok(CoreType::BoundedVec {
                    element: Box::new(resolve_type(element, assets, roles)?),
                    max_len: *max_len,
                })
            }
            "Decimal" => {
                let [TypeArg::Nat(digits)] = args.as_slice() else {
                    return semantic("`Decimal` expects one digit count: `Decimal<D>`");
                };
                let digits = u8::try_from(*digits)
                    .map_err(|_| CclError::new(0, 0, "`Decimal` digits must fit in u8"))?;
                Ok(CoreType::Decimal { digits })
            }
            other => semantic(format!(
                "unknown generic type `{other}` (expected Map, Vault, Option, Result, Cap, BoundedVec or Decimal)"
            )),
        },
    }
}

#[derive(Clone)]
struct LinearEntry {
    name: String,
    asset: String,
}

struct LowerCtx<'a> {
    handler: &'a Handler,
    asset_names: &'a [String],
    states: &'a [String],
    storage_types: &'a BTreeMap<String, CoreType>,
    params: BTreeMap<String, u32>,
    locals: BTreeMap<String, Operand>,
    linear_live: BTreeMap<ValueId, LinearEntry>,
    linear_consumed: BTreeMap<ValueId, String>,
    payment_binding: Option<Operand>,
    capabilities: Vec<String>,
    next_id: u32,
    statements: Vec<CoreStmt>,
    sends: Vec<SendMessage>,
    seen_send: bool,
    seen_revert: bool,
    branch_depth: usize,
}

impl LowerCtx<'_> {
    fn error<T>(&self, message: impl Into<String>) -> Result<T, CclError> {
        semantic(message)
    }

    fn fresh(&mut self) -> ValueId {
        let id = ValueId(self.next_id);
        self.next_id += 1;
        id
    }

    fn bind(&mut self, linear: bool, expr: ExprKind) -> ValueId {
        let id = self.fresh();
        self.statements.push(CoreStmt::Bind {
            result: id,
            linear,
            expr,
        });
        id
    }

    fn consume(&mut self, operand: &Operand) -> Result<(), CclError> {
        if let Operand::Var(id) = operand {
            if let Some(entry) = self.linear_live.remove(id) {
                self.linear_consumed.insert(*id, entry.name);
            } else if let Some(name) = self.linear_consumed.get(id).cloned() {
                return self.error(format!(
                    "handler `{}`: linear value `{name}` is used more than once",
                    self.handler.name
                ));
            }
        }
        Ok(())
    }

    fn require_read_or_write(&self, map: &str) -> Result<(), CclError> {
        let declared = self.handler.uses.iter().any(|effect| match effect {
            EffectClause::Read(field) | EffectClause::Write(field) => field == map,
            _ => false,
        });
        if declared {
            Ok(())
        } else {
            self.error(format!(
                "handler `{}` must declare `read({map})` or `write({map})` in `uses`",
                self.handler.name
            ))
        }
    }

    fn require_write(&self, map: &str) -> Result<(), CclError> {
        let declared = self
            .handler
            .uses
            .iter()
            .any(|effect| matches!(effect, EffectClause::Write(field) if field == map));
        if declared {
            Ok(())
        } else {
            self.error(format!(
                "handler `{}` must declare `write({map})` in `uses`",
                self.handler.name
            ))
        }
    }

    fn require_now(&self) -> Result<(), CclError> {
        let declared = self
            .handler
            .uses
            .iter()
            .any(|effect| matches!(effect, EffectClause::Now));
        if declared {
            Ok(())
        } else {
            self.error(format!(
                "handler `{}` must declare `now` in `uses`",
                self.handler.name
            ))
        }
    }

    fn require_send(&self, route: &str) -> Result<(), CclError> {
        let declared = self
            .handler
            .uses
            .iter()
            .any(|effect| matches!(effect, EffectClause::Send(name) if name == route));
        if declared {
            Ok(())
        } else {
            self.error(format!(
                "handler `{}` must declare `send({route})` in `uses`",
                self.handler.name
            ))
        }
    }

    fn require_emit(&self, event: &str) -> Result<(), CclError> {
        let declared = self
            .handler
            .uses
            .iter()
            .any(|effect| matches!(effect, EffectClause::Emit(name) if name == event));
        if declared {
            Ok(())
        } else {
            self.error(format!(
                "handler `{}` must declare `emit({event})` in `uses`",
                self.handler.name
            ))
        }
    }

    fn ensure_map(&self, name: &str) -> Result<(), CclError> {
        match self.storage_types.get(name) {
            None => self.error(format!(
                "handler `{}`: storage map `{name}` is not declared",
                self.handler.name
            )),
            Some(CoreType::Map { .. }) => Ok(()),
            Some(_) => self.error(format!(
                "handler `{}`: storage field `{name}` is not a `Map`; only maps support get/take/put",
                self.handler.name
            )),
        }
    }

    fn map_asset(&self, name: &str) -> Result<String, CclError> {
        self.ensure_map(name)?;
        match self.storage_types.get(name) {
            Some(CoreType::Map { value, .. }) => match value.as_ref() {
                CoreType::Asset(asset) => Ok(asset.clone()),
                _ => self.error(format!(
                    "handler `{}`: `{name}` is not an asset map; `take` needs `Map<K, Asset>`",
                    self.handler.name
                )),
            },
            _ => unreachable!("ensure_map checked the field"),
        }
    }

    fn is_asset(&self, name: &str) -> bool {
        self.asset_names.iter().any(|asset| asset == name)
    }

    fn lower_spec_operand(&mut self, expr: &Expr, clause: &str) -> Result<Operand, CclError> {
        let live_before = self.linear_live.clone();
        let consumed_before = self.linear_consumed.clone();
        let operand = self.lower_expr(expr)?;
        let mut linear_used = self
            .linear_live
            .iter()
            .find(|(id, _)| !live_before.contains_key(id))
            .map(|(_, entry)| entry.name.clone())
            .or_else(|| {
                self.linear_consumed
                    .iter()
                    .find(|(id, _)| !consumed_before.contains_key(id))
                    .map(|(_, name)| name.clone())
            });
        if let Operand::Var(id) = &operand {
            if let Some(entry) = self.linear_live.get(id) {
                linear_used = Some(entry.name.clone());
            }
            if let Some(name) = self.linear_consumed.get(id) {
                linear_used = Some(name.clone());
            }
        }
        if let Some(name) = linear_used {
            return self.error(format!(
                "handler `{}`: `{clause}` cannot use linear value `{name}`",
                self.handler.name
            ));
        }
        self.consume(&operand)?;
        Ok(operand)
    }

    fn lower_guard_check(
        &mut self,
        expr: &Expr,
        clause: &str,
        reason: &str,
    ) -> Result<(), CclError> {
        let operand = self.lower_spec_operand(expr, clause)?;
        let negated = self.bind(false, ExprKind::Not { operand });
        self.statements.push(CoreStmt::If {
            condition: Operand::Var(negated),
            then_body: vec![CoreStmt::Revert {
                reason: reason.to_string(),
            }],
            else_body: Vec::new(),
        });
        Ok(())
    }

    fn lower_when_guard(&mut self, guard: &Expr) -> Result<(), CclError> {
        self.lower_guard_check(guard, "when", WHEN_GUARD_REASON)
    }

    fn lower_limit(&mut self, limit: &Limit, hidden_map: Option<&str>) -> Result<(), CclError> {
        if matches!(&limit.value, Expr::Int(_)) || matches!(&limit.bound, Expr::Int(_)) {
            return self.error(format!(
                "handler `{}`: `limit` value and bound must be u128 (signed int literals are not supported)",
                self.handler.name
            ));
        }
        if let (Expr::UInt(value), Expr::UInt(bound)) = (&limit.value, &limit.bound) {
            if value > bound {
                return self.error(format!(
                    "handler `{}`: `limit` is statically exceeded: {value} > {bound}",
                    self.handler.name
                ));
            }
        }
        let value = self.lower_spec_operand(&limit.value, "limit")?;
        let bound = self.lower_spec_operand(&limit.bound, "limit")?;
        let checked = match limit.period {
            LimitPeriod::Call => value,
            LimitPeriod::Day => {
                let Some(map) = hidden_map else {
                    return self.error(format!(
                        "handler `{}`: internal error: missing per-day limit storage map",
                        self.handler.name
                    ));
                };
                let now = self.lower_spec_operand(&Expr::Now, "limit")?;
                let day = self.bind(
                    false,
                    ExprKind::CheckedBinOp {
                        op: BinaryOp::Div,
                        left: now,
                        right: Operand::Lit(Literal::UInt(SECONDS_PER_DAY)),
                    },
                );
                let day_key = Operand::Var(day);
                let current = self.bind(
                    false,
                    ExprKind::StorageGet {
                        map: map.to_string(),
                        key: day_key.clone(),
                    },
                );
                let total = self.bind(
                    false,
                    ExprKind::CheckedBinOp {
                        op: BinaryOp::Add,
                        left: Operand::Var(current),
                        right: value.clone(),
                    },
                );
                self.push_limit_check(Operand::Var(total), bound);
                self.statements.push(CoreStmt::PutStorage {
                    map: map.to_string(),
                    key: day_key,
                    value,
                });
                return Ok(());
            }
        };
        self.push_limit_check(checked, bound);
        Ok(())
    }

    fn push_limit_check(&mut self, value: Operand, bound: Operand) {
        let check = self.bind(
            false,
            ExprKind::Compare {
                op: CompareOp::Le,
                left: value,
                right: bound,
            },
        );
        let failed = self.bind(
            false,
            ExprKind::Not {
                operand: Operand::Var(check),
            },
        );
        self.statements.push(CoreStmt::If {
            condition: Operand::Var(failed),
            then_body: vec![CoreStmt::Revert {
                reason: LIMIT_REASON.to_string(),
            }],
            else_body: Vec::new(),
        });
    }

    fn lower_stmt(&mut self, stmt: &Stmt) -> Result<(), CclError> {
        if self.seen_revert {
            return self.error(format!(
                "handler `{}`: statements cannot follow a `revert`",
                self.handler.name
            ));
        }
        if self.seen_send && !matches!(stmt, Stmt::Send { .. }) {
            return self.error(format!(
                "handler `{}`: statements cannot follow a `send` (messages are queued after the handler body)",
                self.handler.name
            ));
        }
        match stmt {
            Stmt::Let { name, expr } => {
                if RESERVED_EXPR_NAMES.contains(&name.as_str()) {
                    return self.error(format!(
                        "handler `{}`: `{name}` is reserved and cannot be a local name",
                        self.handler.name
                    ));
                }
                if self.params.contains_key(name) || self.locals.contains_key(name) {
                    return self.error(format!(
                        "handler `{}`: name `{name}` is already defined",
                        self.handler.name
                    ));
                }
                let simple_bind = match expr {
                    Expr::UInt(value) => Some(ExprKind::Const {
                        value: Literal::UInt(*value),
                    }),
                    Expr::Int(value) => Some(ExprKind::Const {
                        value: Literal::Int(*value),
                    }),
                    Expr::Unit => Some(ExprKind::Const {
                        value: Literal::Unit,
                    }),
                    Expr::Bool(value) => Some(ExprKind::Const {
                        value: Literal::Bool(*value),
                    }),
                    Expr::Text(value) => Some(ExprKind::Const {
                        value: Literal::Text(value.clone()),
                    }),
                    Expr::Bytes(value) => Some(ExprKind::Const {
                        value: Literal::Bytes(value.clone()),
                    }),
                    Expr::Ident(name) => self
                        .params
                        .get(name)
                        .copied()
                        .map(|index| ExprKind::Param { index }),
                    _ => None,
                };
                if let Some(expr_kind) = simple_bind {
                    let id = self.fresh();
                    self.statements.push(CoreStmt::Bind {
                        result: id,
                        linear: false,
                        expr: expr_kind,
                    });
                    self.locals.insert(name.clone(), Operand::Var(id));
                    return Ok(());
                }
                let live_before: BTreeSet<ValueId> = self.linear_live.keys().copied().collect();
                let operand = self.lower_expr(expr)?;
                if let Operand::Var(id) = &operand {
                    if live_before.contains(id) {
                        let existing = self
                            .linear_live
                            .get(id)
                            .map(|entry| entry.name.clone())
                            .unwrap_or_else(|| "linear value".to_string());
                        return self.error(format!(
                            "handler `{}`: linear value `{existing}` cannot be copied with `let`; use it directly",
                            self.handler.name
                        ));
                    }
                    if let Some(existing) = self.linear_consumed.get(id).cloned() {
                        return self.error(format!(
                            "handler `{}`: linear value `{existing}` is used more than once",
                            self.handler.name
                        ));
                    }
                    if let Some(entry) = self.linear_live.get_mut(id) {
                        entry.name = name.clone();
                        self.locals.insert(name.clone(), operand);
                        return Ok(());
                    }
                }
                self.locals.insert(name.clone(), operand);
                Ok(())
            }
            Stmt::Put { map, key, value } => {
                self.ensure_map(map)?;
                self.require_write(map)?;
                let key_operand = self.lower_expr(key)?;
                self.consume(&key_operand)?;
                let value_operand = self.lower_expr(value)?;
                self.consume(&value_operand)?;
                self.statements.push(CoreStmt::PutStorage {
                    map: map.clone(),
                    key: key_operand,
                    value: value_operand,
                });
                Ok(())
            }
            Stmt::Return { value } => {
                if self.branch_depth > 0 {
                    return self.error(format!(
                        "handler `{}`: `return` is only allowed as the last statement of the handler body, not inside `if`",
                        self.handler.name
                    ));
                }
                let operand = self.lower_expr(value)?;
                self.consume(&operand)?;
                self.statements.push(CoreStmt::Emit {
                    event: RESULT_EVENT.to_string(),
                    data: vec![operand],
                });
                Ok(())
            }
            Stmt::Emit { event, args } => {
                self.require_emit(event)?;
                let mut data = Vec::with_capacity(args.len());
                for arg in args {
                    let operand = self.lower_expr(arg)?;
                    self.consume(&operand)?;
                    data.push(operand);
                }
                self.statements.push(CoreStmt::Emit {
                    event: event.clone(),
                    data,
                });
                Ok(())
            }
            Stmt::Revert { reason } => {
                self.statements.push(CoreStmt::Revert {
                    reason: reason.clone(),
                });
                self.seen_revert = true;
                Ok(())
            }
            Stmt::SetState { state } => {
                if !self.states.iter().any(|declared| declared == state) {
                    return self.error(format!(
                        "handler `{}`: state `{state}` is not declared in `states`",
                        self.handler.name
                    ));
                }
                self.statements.push(CoreStmt::SetState {
                    state: state.clone(),
                });
                Ok(())
            }
            Stmt::If {
                condition,
                then_body,
                else_body,
            } => {
                let condition_operand = self.lower_expr(condition)?;
                self.consume(&condition_operand)?;
                let then_body = self.lower_branch_body(then_body)?;
                let else_body = self.lower_branch_body(else_body)?;
                self.statements.push(CoreStmt::If {
                    condition: condition_operand,
                    then_body,
                    else_body,
                });
                Ok(())
            }
            Stmt::Send {
                route,
                args,
                recipient,
                value,
            } => {
                if self.branch_depth > 0 {
                    return self.error(format!(
                        "handler `{}`: `send` inside an `if` branch is not supported (CoreIR sends run after the handler body)",
                        self.handler.name
                    ));
                }
                self.require_send(route)?;
                self.seen_send = true;
                let recipient_operand = self.lower_expr(recipient)?;
                self.consume(&recipient_operand)?;
                let value = match value {
                    SendValue::NoValue => None,
                    SendValue::Linear(expr) => {
                        let value_operand = self.lower_expr(expr)?;
                        let Operand::Var(id) = &value_operand else {
                            return self.error(format!(
                                "handler `{}`: `send` value must be a linear asset value (from `take`, `mint` or `merge`)",
                                self.handler.name
                            ));
                        };
                        let id = *id;
                        let Some(entry) = self.linear_live.remove(&id) else {
                            if let Some(existing) = self.linear_consumed.get(&id).cloned() {
                                return self.error(format!(
                                    "handler `{}`: linear value `{existing}` is used more than once",
                                    self.handler.name
                                ));
                            }
                            return self.error(format!(
                                "handler `{}`: `send` value must be a linear asset value (from `take`, `mint` or `merge`)",
                                self.handler.name
                            ));
                        };
                        self.linear_consumed.insert(id, entry.name);
                        Some(AssetTransfer {
                            asset: entry.asset,
                            amount: Operand::Var(id),
                        })
                    }
                    SendValue::Asset { asset, amount } => {
                        if !self.is_asset(asset) {
                            return self.error(format!(
                                "handler `{}`: `send` asset `{asset}` is not a declared asset",
                                self.handler.name
                            ));
                        }
                        let amount_operand = self.lower_expr(amount)?;
                        self.consume(&amount_operand)?;
                        Some(AssetTransfer {
                            asset: asset.clone(),
                            amount: amount_operand,
                        })
                    }
                };
                let mut send_args = Vec::with_capacity(args.len());
                for arg in args {
                    let operand = self.lower_expr(arg)?;
                    self.consume(&operand)?;
                    send_args.push(operand);
                }
                self.sends.push(SendMessage {
                    args: send_args,
                    route: route.clone(),
                    recipient: recipient_operand,
                    value,
                });
                Ok(())
            }
        }
    }

    fn lower_branch_body(&mut self, body: &[Stmt]) -> Result<Vec<CoreStmt>, CclError> {
        let saved_locals = self.locals.clone();
        let saved_live = self.linear_live.clone();
        let saved_consumed = self.linear_consumed.clone();
        let saved_payment = self.payment_binding.clone();
        let saved_statements = std::mem::take(&mut self.statements);
        let saved_seen_send = self.seen_send;
        let saved_seen_revert = self.seen_revert;
        let saved_sends_len = self.sends.len();
        self.branch_depth += 1;
        self.seen_send = false;
        self.seen_revert = false;
        let result = (|| -> Result<Vec<CoreStmt>, CclError> {
            for stmt in body {
                self.lower_stmt(stmt)?;
            }
            for (id, entry) in &self.linear_live {
                if !saved_live.contains_key(id) {
                    return self.error(format!(
                        "handler `{}`: linear value `{}` is never used (dropped) inside an `if` branch; store it, send it or merge it",
                        self.handler.name, entry.name
                    ));
                }
            }
            for (id, entry) in &saved_live {
                if !self.linear_live.contains_key(id) {
                    return self.error(format!(
                        "handler `{}`: outer linear value `{}` cannot be consumed inside an `if` branch",
                        self.handler.name, entry.name
                    ));
                }
            }
            Ok(std::mem::take(&mut self.statements))
        })();
        self.branch_depth -= 1;
        self.locals = saved_locals;
        self.linear_live = saved_live;
        self.linear_consumed = saved_consumed;
        self.payment_binding = saved_payment;
        self.statements = saved_statements;
        self.seen_send = saved_seen_send;
        self.seen_revert = saved_seen_revert;
        self.sends.truncate(saved_sends_len);
        result
    }

    fn lower_expr(&mut self, expr: &Expr) -> Result<Operand, CclError> {
        match expr {
            Expr::UInt(value) => Ok(Operand::Lit(Literal::UInt(*value))),
            Expr::Int(value) => Ok(Operand::Lit(Literal::Int(*value))),
            Expr::Unit => Ok(Operand::Lit(Literal::Unit)),
            Expr::Bool(value) => Ok(Operand::Lit(Literal::Bool(*value))),
            Expr::Text(value) => Ok(Operand::Lit(Literal::Text(value.clone()))),
            Expr::Bytes(value) => Ok(Operand::Lit(Literal::Bytes(value.clone()))),
            Expr::Sender => {
                let id = self.bind(false, ExprKind::CallerAddress);
                Ok(Operand::Var(id))
            }
            Expr::ContractId => {
                let id = self.bind(false, ExprKind::ContractId);
                Ok(Operand::Var(id))
            }
            Expr::BlockHeight => {
                let id = self.bind(false, ExprKind::BlockHeight);
                Ok(Operand::Var(id))
            }
            Expr::Now => {
                self.require_now()?;
                let id = self.bind(false, ExprKind::Now);
                Ok(Operand::Var(id))
            }
            Expr::Ident(name) => {
                if let Some(index) = self.params.get(name) {
                    return Ok(Operand::Param(*index));
                }
                if let Some(operand) = self.locals.get(name) {
                    return Ok(operand.clone());
                }
                if name == "cap" {
                    return self.error(format!(
                        "handler `{}`: `cap` is only valid as the first argument of `Asset.mint(cap, amount)` or `Asset.burn(cap, value)`",
                        self.handler.name
                    ));
                }
                self.error(format!(
                    "handler `{}`: unknown name `{name}`",
                    self.handler.name
                ))
            }
            Expr::Binary { op, left, right } => {
                let left_operand = self.lower_expr(left)?;
                self.consume(&left_operand)?;
                let right_operand = self.lower_expr(right)?;
                self.consume(&right_operand)?;
                let op = match op {
                    BinOp::Add => BinaryOp::Add,
                    BinOp::Sub => BinaryOp::Sub,
                    BinOp::Mul => BinaryOp::Mul,
                    BinOp::Div => BinaryOp::Div,
                    BinOp::Rem => BinaryOp::Rem,
                };
                let id = self.bind(
                    false,
                    ExprKind::CheckedBinOp {
                        op,
                        left: left_operand,
                        right: right_operand,
                    },
                );
                Ok(Operand::Var(id))
            }
            Expr::Compare { op, left, right } => {
                let left_operand = self.lower_expr(left)?;
                self.consume(&left_operand)?;
                let right_operand = self.lower_expr(right)?;
                self.consume(&right_operand)?;
                let op = match op {
                    CmpOp::Eq => CompareOp::Eq,
                    CmpOp::Ne => CompareOp::Ne,
                    CmpOp::Lt => CompareOp::Lt,
                    CmpOp::Le => CompareOp::Le,
                    CmpOp::Gt => CompareOp::Gt,
                    CmpOp::Ge => CompareOp::Ge,
                };
                let id = self.bind(
                    false,
                    ExprKind::Compare {
                        op,
                        left: left_operand,
                        right: right_operand,
                    },
                );
                Ok(Operand::Var(id))
            }
            Expr::And { left, right } => {
                let left_operand = self.lower_expr(left)?;
                self.consume(&left_operand)?;
                let right_operand = self.lower_expr(right)?;
                self.consume(&right_operand)?;
                let id = self.bind(
                    false,
                    ExprKind::And {
                        left: left_operand,
                        right: right_operand,
                    },
                );
                Ok(Operand::Var(id))
            }
            Expr::Or { left, right } => {
                let left_operand = self.lower_expr(left)?;
                self.consume(&left_operand)?;
                let right_operand = self.lower_expr(right)?;
                self.consume(&right_operand)?;
                let id = self.bind(
                    false,
                    ExprKind::Or {
                        left: left_operand,
                        right: right_operand,
                    },
                );
                Ok(Operand::Var(id))
            }
            Expr::Not(operand) => {
                let operand = self.lower_expr(operand)?;
                self.consume(&operand)?;
                let id = self.bind(false, ExprKind::Not { operand });
                Ok(Operand::Var(id))
            }
            Expr::Sha256(inner) => {
                let input = self.lower_expr(inner)?;
                self.consume(&input)?;
                let id = self.bind(false, ExprKind::HashSha256 { input });
                Ok(Operand::Var(id))
            }
            Expr::VerifySignature {
                message,
                signature,
                public_key,
            } => {
                let message = self.lower_expr(message)?;
                self.consume(&message)?;
                let signature = self.lower_expr(signature)?;
                self.consume(&signature)?;
                let public_key = self.lower_expr(public_key)?;
                self.consume(&public_key)?;
                let id = self.bind(
                    false,
                    ExprKind::VerifySignature {
                        message,
                        signature,
                        public_key,
                    },
                );
                Ok(Operand::Var(id))
            }
            Expr::View {
                returns,
                contract,
                method,
                args,
            } => {
                let contract = self.lower_expr(contract)?;
                self.consume(&contract)?;
                let mut lowered = Vec::with_capacity(args.len());
                for arg in args {
                    let arg = self.lower_expr(arg)?;
                    self.consume(&arg)?;
                    lowered.push(arg);
                }
                let returns = match returns {
                    ViewReturn::UInt => CoreType::UInt { bits: 128 },
                    ViewReturn::Int => CoreType::Int { bits: 128 },
                    ViewReturn::Bool => CoreType::Bool,
                };
                let id = self.bind(
                    false,
                    ExprKind::ContractView {
                        contract,
                        method: method.clone(),
                        args: lowered,
                        returns,
                    },
                );
                Ok(Operand::Var(id))
            }
            Expr::Chrono { op, args } => {
                if args.len() != op.arity() {
                    return self.error(format!(
                        "handler `{}`: `{}` expects {} operand(s), got {}",
                        self.handler.name,
                        chrono_builtin(op),
                        op.arity(),
                        args.len()
                    ));
                }
                let mut inputs = Vec::with_capacity(args.len());
                for arg in args {
                    let arg = self.lower_expr(arg)?;
                    self.consume(&arg)?;
                    inputs.push(arg);
                }
                let id = self.bind(
                    false,
                    ExprKind::ChronoQuery {
                        op: op.clone(),
                        inputs,
                    },
                );
                Ok(Operand::Var(id))
            }
            Expr::Old(_) => self.error(format!(
                "handler `{}`: `old(...)` is only allowed inside `ensures` postconditions",
                self.handler.name
            )),
            Expr::Payment => {
                if let Some(existing) = &self.payment_binding {
                    return Ok(existing.clone());
                }
                let id = self.bind(true, ExprKind::Payment);
                let operand = Operand::Var(id);
                self.linear_live.insert(
                    id,
                    LinearEntry {
                        name: "payment".to_string(),
                        asset: "Native".to_string(),
                    },
                );
                self.payment_binding = Some(operand.clone());
                Ok(operand)
            }
            Expr::Call {
                target,
                method,
                args,
            } => self.lower_call(target, method, args),
        }
    }

    fn lower_call(
        &mut self,
        target: &str,
        method: &str,
        args: &[Expr],
    ) -> Result<Operand, CclError> {
        match method {
            "get" => {
                self.ensure_map(target)?;
                self.require_read_or_write(target)?;
                if args.len() != 1 {
                    return self.error(format!(
                        "handler `{}`: `{target}.get` expects 1 argument (key)",
                        self.handler.name
                    ));
                }
                let key = self.lower_expr(&args[0])?;
                self.consume(&key)?;
                let id = self.bind(
                    false,
                    ExprKind::StorageGet {
                        map: target.to_string(),
                        key,
                    },
                );
                Ok(Operand::Var(id))
            }
            "take" => {
                let asset = self.map_asset(target)?;
                self.require_read_or_write(target)?;
                if args.len() != 2 {
                    return self.error(format!(
                        "handler `{}`: `{target}.take` expects 2 arguments (key, amount)",
                        self.handler.name
                    ));
                }
                let key = self.lower_expr(&args[0])?;
                self.consume(&key)?;
                let amount = self.lower_expr(&args[1])?;
                self.consume(&amount)?;
                let id = self.bind(
                    true,
                    ExprKind::StorageTake {
                        map: target.to_string(),
                        key,
                        amount,
                    },
                );
                self.linear_live.insert(
                    id,
                    LinearEntry {
                        name: format!("{target}.take(...)"),
                        asset,
                    },
                );
                Ok(Operand::Var(id))
            }
            "take_all" => {
                let asset = self.map_asset(target)?;
                self.require_read_or_write(target)?;
                if args.len() != 1 {
                    return self.error(format!(
                        "handler `{}`: `{target}.take_all` expects 1 argument (key)",
                        self.handler.name
                    ));
                }
                let key = self.lower_expr(&args[0])?;
                self.consume(&key)?;
                let current = self.bind(
                    false,
                    ExprKind::StorageGet {
                        map: target.to_string(),
                        key: key.clone(),
                    },
                );
                let id = self.bind(
                    true,
                    ExprKind::StorageTake {
                        map: target.to_string(),
                        key,
                        amount: Operand::Var(current),
                    },
                );
                self.linear_live.insert(
                    id,
                    LinearEntry {
                        name: format!("{target}.take_all(...)"),
                        asset,
                    },
                );
                Ok(Operand::Var(id))
            }
            "mint" => {
                if !self.is_asset(target) {
                    return self.error(format!(
                        "handler `{}`: `{target}` is not a declared asset (cannot call `{target}.mint`)",
                        self.handler.name
                    ));
                }
                if args.len() != 2 {
                    return self.error(format!(
                        "handler `{}`: `{target}.mint` expects 2 arguments (`cap`, amount)",
                        self.handler.name
                    ));
                }
                match &args[0] {
                    Expr::Ident(name) if name == "cap" => {}
                    _ => {
                        return self.error(format!(
                            "handler `{}`: the first argument to `{target}.mint` must be `cap`",
                            self.handler.name
                        ));
                    }
                }
                let Some(cap) = self.capabilities.first().cloned() else {
                    return self.error(format!(
                        "handler `{}`: `cap` is not in scope for `{target}.mint(cap, amount)`; declare the handler `by role <Role>`",
                        self.handler.name
                    ));
                };
                let amount = self.lower_expr(&args[1])?;
                self.consume(&amount)?;
                let id = self.bind(
                    true,
                    ExprKind::AssetMint {
                        asset: target.to_string(),
                        cap,
                        amount,
                    },
                );
                self.linear_live.insert(
                    id,
                    LinearEntry {
                        name: format!("{target}.mint(...)"),
                        asset: target.to_string(),
                    },
                );
                Ok(Operand::Var(id))
            }
            "merge" => {
                if !self.is_asset(target) {
                    return self.error(format!(
                        "handler `{}`: `{target}` is not a declared asset (cannot call `{target}.merge`)",
                        self.handler.name
                    ));
                }
                if args.len() != 2 {
                    return self.error(format!(
                        "handler `{}`: `{target}.merge` expects 2 arguments (left, right)",
                        self.handler.name
                    ));
                }
                let left = self.lower_expr(&args[0])?;
                self.consume(&left)?;
                let right = self.lower_expr(&args[1])?;
                self.consume(&right)?;
                let id = self.bind(
                    true,
                    ExprKind::AssetMerge {
                        asset: target.to_string(),
                        left,
                        right,
                    },
                );
                self.linear_live.insert(
                    id,
                    LinearEntry {
                        name: format!("{target}.merge(...)"),
                        asset: target.to_string(),
                    },
                );
                Ok(Operand::Var(id))
            }
            "burn" => {
                if !self.is_asset(target) {
                    return self.error(format!(
                        "handler `{}`: `{target}` is not a declared asset (cannot call `{target}.burn`)",
                        self.handler.name
                    ));
                }
                if args.len() != 2 {
                    return self.error(format!(
                        "handler `{}`: `{target}.burn` expects 2 arguments (`cap`, value)",
                        self.handler.name
                    ));
                }
                match &args[0] {
                    Expr::Ident(name) if name == "cap" => {}
                    _ => {
                        return self.error(format!(
                            "handler `{}`: the first argument to `{target}.burn` must be `cap`",
                            self.handler.name
                        ));
                    }
                }
                let Some(cap) = self.capabilities.first().cloned() else {
                    return self.error(format!(
                        "handler `{}`: `cap` is not in scope for `{target}.burn(cap, value)`; declare the handler `by role <Role>`",
                        self.handler.name
                    ));
                };
                let value = self.lower_expr(&args[1])?;
                let Operand::Var(id) = &value else {
                    return self.error(format!(
                        "handler `{}`: `{target}.burn` value must be a linear asset value (from `take`, `mint`, `merge` or `payment`)",
                        self.handler.name
                    ));
                };
                let asset_of_value = match self.linear_live.get(id) {
                    Some(entry) => entry.asset.clone(),
                    None => {
                        if let Some(existing) = self.linear_consumed.get(id).cloned() {
                            return self.error(format!(
                                "handler `{}`: linear value `{existing}` is used more than once",
                                self.handler.name
                            ));
                        }
                        return self.error(format!(
                            "handler `{}`: `{target}.burn` value must be a linear asset value (from `take`, `mint`, `merge` or `payment`)",
                            self.handler.name
                        ));
                    }
                };
                if asset_of_value != *target {
                    return self.error(format!(
                        "handler `{}`: cannot burn `{asset_of_value}` as `{target}`",
                        self.handler.name
                    ));
                }
                self.consume(&value)?;
                let id = self.bind(
                    false,
                    ExprKind::AssetBurn {
                        asset: target.to_string(),
                        cap,
                        value,
                    },
                );
                Ok(Operand::Var(id))
            }
            "put" => self.error(format!(
                "handler `{}`: `{target}.put` can only be used as a statement",
                self.handler.name
            )),
            other => self.error(format!(
                "handler `{}`: unknown method `{target}.{other}` (supported: map.get, map.take, Asset.mint, Asset.merge, Asset.burn)",
                self.handler.name
            )),
        }
    }
}

fn lower_handler(
    handler: &Handler,
    roles: &[String],
    states: &[String],
    asset_names: &[String],
    storage_types: &BTreeMap<String, CoreType>,
    invariants: &[Expr],
    limit_maps: &[Option<String>],
) -> Result<CoreHandler, CclError> {
    let mut params = Vec::new();
    let mut param_index = BTreeMap::new();
    for (index, param) in handler.params.iter().enumerate() {
        if RESERVED_EXPR_NAMES.contains(&param.name.as_str()) {
            return semantic(format!(
                "`{}` is reserved and cannot be a parameter name in handler `{}`",
                param.name, handler.name
            ));
        }
        if param_index
            .insert(param.name.clone(), index as u32)
            .is_some()
        {
            return semantic(format!(
                "parameter `{}` is declared more than once in handler `{}`",
                param.name, handler.name
            ));
        }
        params.push(CoreParam {
            name: param.name.clone(),
            ty: resolve_type(&param.ty, asset_names, roles)?,
        });
    }

    let by = match &handler.by {
        CallerClause::Anyone => CallerSpec::Anyone,
        CallerClause::Role(role) => {
            if !roles.iter().any(|declared| declared == role) {
                return semantic(format!(
                    "handler `{}` is `by role {role}` but role `{role}` is not declared in `role ...`",
                    handler.name
                ));
            }
            CallerSpec::Role(role.clone())
        }
        CallerClause::Actor(actor) => CallerSpec::Actor(actor.clone()),
    };

    if handler.next_state.is_some() && handler.in_state.is_none() {
        return semantic(format!(
            "handler `{}` declares `-> <State>` without `in <State>`",
            handler.name
        ));
    }
    for state in [&handler.in_state, &handler.next_state]
        .into_iter()
        .flatten()
    {
        if !states.iter().any(|declared| declared == state) {
            return semantic(format!(
                "handler `{}` references state `{state}` which is not declared in `states`",
                handler.name
            ));
        }
    }

    let mut uses = Vec::new();
    for effect in &handler.uses {
        match effect {
            EffectClause::Read(field) => {
                if !storage_types.contains_key(field) {
                    return semantic(format!(
                        "handler `{}` uses `read({field})` but storage field `{field}` is not declared",
                        handler.name
                    ));
                }
                uses.push(Effect::Read(field.clone()));
            }
            EffectClause::Write(field) => {
                if !storage_types.contains_key(field) {
                    return semantic(format!(
                        "handler `{}` uses `write({field})` but storage field `{field}` is not declared",
                        handler.name
                    ));
                }
                uses.push(Effect::Write(field.clone()));
            }
            EffectClause::Send(route) => uses.push(Effect::Send(route.clone())),
            EffectClause::Emit(event) => uses.push(Effect::Emit(event.clone())),
            EffectClause::Now => uses.push(Effect::Now),
        }
    }
    let result_effect = Effect::Emit(RESULT_EVENT.to_string());
    if matches!(handler.body.last(), Some(Stmt::Return { .. })) && !uses.contains(&result_effect) {
        uses.push(result_effect);
    }
    for map in limit_maps.iter().flatten() {
        for effect in [Effect::Read(map.clone()), Effect::Write(map.clone())] {
            if !uses.contains(&effect) {
                uses.push(effect);
            }
        }
    }

    let mut old_exprs = Vec::new();
    let mut rewritten_ensures = Vec::with_capacity(handler.ensures.len());
    for guarantee in &handler.ensures {
        rewritten_ensures.push(rewrite_old(guarantee, &mut old_exprs)?);
    }

    let capabilities = match &by {
        CallerSpec::Role(role) => vec![role.clone()],
        _ => Vec::new(),
    };

    let mut ctx = LowerCtx {
        handler,
        asset_names,
        states,
        storage_types,
        params: param_index,
        locals: BTreeMap::new(),
        linear_live: BTreeMap::new(),
        linear_consumed: BTreeMap::new(),
        payment_binding: None,
        capabilities,
        next_id: 0,
        statements: Vec::new(),
        sends: Vec::new(),
        seen_send: false,
        seen_revert: false,
        branch_depth: 0,
    };
    if let Some(guard) = &handler.when_guard {
        ctx.lower_when_guard(guard)?;
    }
    for requirement in &handler.requires {
        ctx.lower_guard_check(requirement, "requires", REQUIRES_REASON)?;
    }
    for (limit, hidden_map) in handler.limits.iter().zip(limit_maps.iter()) {
        ctx.lower_limit(limit, hidden_map.as_deref())?;
    }
    for (index, old_expr) in old_exprs.iter().enumerate() {
        let operand = ctx.lower_spec_operand(old_expr, "old")?;
        ctx.locals.insert(format!("\0old_{index}"), operand);
    }
    for (index, stmt) in handler.body.iter().enumerate() {
        if matches!(stmt, Stmt::Return { .. }) && index + 1 != handler.body.len() {
            return semantic(format!(
                "handler `{}`: `return` must be the last statement of the handler body",
                handler.name
            ));
        }
        ctx.lower_stmt(stmt)?;
    }
    if let Some((_, entry)) = ctx.linear_live.iter().next() {
        return semantic(format!(
            "handler `{}`: linear value `{}` is never used (dropped); store it, send it or merge it",
            handler.name, entry.name
        ));
    }
    for guarantee in &rewritten_ensures {
        ctx.lower_guard_check(guarantee, "ensures", ENSURES_REASON)?;
    }
    for invariant in invariants {
        ctx.lower_guard_check(invariant, "invariant", INVARIANT_REASON)?;
    }

    Ok(CoreHandler {
        name: handler.name.clone(),
        by,
        uses,
        in_state: handler.in_state.clone(),
        next_state: handler.next_state.clone(),
        params,
        body: ctx.statements,
        sends: ctx.sends,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_core_types() {
        let assets = vec!["Coin".to_string(), "Native".to_string()];
        let roles = vec!["Minter".to_string()];
        let parse_type = |ty: TypeExpr| resolve_type(&ty, &assets, &roles);
        assert_eq!(
            parse_type(TypeExpr::Named("u128".to_string())).unwrap(),
            CoreType::UInt { bits: 128 }
        );
        assert_eq!(
            parse_type(TypeExpr::Named("i64".to_string())).unwrap(),
            CoreType::Int { bits: 64 }
        );
        assert_eq!(
            parse_type(TypeExpr::Named("Coin".to_string())).unwrap(),
            CoreType::Asset("Coin".to_string())
        );
        assert_eq!(
            parse_type(TypeExpr::Address {
                chain: Some("base".to_string())
            })
            .unwrap(),
            CoreType::Address {
                chain: Some("base".to_string())
            }
        );
        assert_eq!(
            parse_type(TypeExpr::Generic {
                name: "Cap".to_string(),
                args: vec![TypeArg::Type(TypeExpr::Named("Minter".to_string()))],
            })
            .unwrap(),
            CoreType::Cap("Minter".to_string())
        );
        assert_eq!(
            parse_type(TypeExpr::Generic {
                name: "BoundedVec".to_string(),
                args: vec![
                    TypeArg::Type(TypeExpr::Named("u8".to_string())),
                    TypeArg::Nat(32)
                ],
            })
            .unwrap(),
            CoreType::BoundedVec {
                element: Box::new(CoreType::UInt { bits: 8 }),
                max_len: 32,
            }
        );
        assert!(parse_type(TypeExpr::Named("u7".to_string()))
            .unwrap_err()
            .to_string()
            .contains("must use 8, 16, 32, 64, 128 or 256 bits"));
        assert!(parse_type(TypeExpr::Named("Unknown".to_string()))
            .unwrap_err()
            .to_string()
            .contains("unknown type `Unknown`"));
        assert!(parse_type(TypeExpr::Generic {
            name: "Cap".to_string(),
            args: vec![TypeArg::Type(TypeExpr::Named("Admin".to_string()))],
        })
        .unwrap_err()
        .to_string()
        .contains("unknown role `Admin`"));
    }
}
