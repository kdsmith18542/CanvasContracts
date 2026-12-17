//! Prints CoreIR v1 back to CCL text.
//!
//! CCL text is the source-of-truth view of the same contract
//! (`docs/plan/LANGUAGE_CORE_DESIGN.md`). [`core_to_text`] reconstructs a
//! [`super::ast::Contract`] from a [`CoreContract`] and verifies that parsing
//! and lowering the printed text returns exactly the original CoreIR. Forms
//! the text front end cannot express faithfully are refused with a message
//! instead of being approximated.

use super::ast::*;
use super::printer::format_contract;
use super::{lower, parser};
use crate::core::{
    AssetKind, BinaryOp as CoreBinaryOp, CallerSpec, CompareOp as CoreCompareOp, CoreContract,
    CoreType, Effect, ExprKind, Handler as CoreHandler, Literal, Operand, Stmt as CoreStmt,
    ValueId, CORE_IR_SCHEMA,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Error raised when a CoreIR contract cannot be printed faithfully as CCL
/// text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreToTextError {
    pub message: String,
}

impl CoreToTextError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for CoreToTextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for CoreToTextError {}

fn unsupported<T>(message: impl Into<String>) -> Result<T, CoreToTextError> {
    Err(CoreToTextError::new(message))
}

const INTEGER_WIDTHS: &[u16] = &[8, 16, 32, 64, 128, 256];

fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn ensure_identifier(kind: &str, name: &str) -> Result<(), CoreToTextError> {
    if is_identifier(name) {
        Ok(())
    } else {
        unsupported(format!("{kind} `{name}` is not a CCL identifier"))
    }
}

fn is_reserved_expr_word(name: &str) -> bool {
    matches!(
        name,
        "true" | "false" | "sender" | "contract_id" | "block_height" | "now" | "payment" | "cap"
    )
}

fn ensure_expr_identifier(kind: &str, name: &str) -> Result<(), CoreToTextError> {
    ensure_identifier(kind, name)?;
    if is_reserved_expr_word(name) {
        return unsupported(format!("{kind} `{name}` is a reserved CCL expression word"));
    }
    Ok(())
}

fn type_expr(ty: &CoreType) -> Result<TypeExpr, CoreToTextError> {
    Ok(match ty {
        CoreType::Unit => TypeExpr::Named("unit".to_string()),
        CoreType::Bool => TypeExpr::Named("bool".to_string()),
        CoreType::UInt { bits } => {
            if !INTEGER_WIDTHS.contains(bits) {
                return unsupported(format!(
                    "unsigned integer type `u{bits}` is not a CCL integer width"
                ));
            }
            TypeExpr::Named(format!("u{bits}"))
        }
        CoreType::Int { bits } => {
            if !INTEGER_WIDTHS.contains(bits) {
                return unsupported(format!(
                    "signed integer type `i{bits}` is not a CCL integer width"
                ));
            }
            TypeExpr::Named(format!("i{bits}"))
        }
        CoreType::Decimal { digits } => TypeExpr::Generic {
            name: "Decimal".to_string(),
            args: vec![TypeArg::Nat(*digits as u32)],
        },
        CoreType::Bytes => TypeExpr::Named("bytes".to_string()),
        CoreType::Text => TypeExpr::Named("text".to_string()),
        CoreType::Address { chain } => TypeExpr::Address {
            chain: chain.clone(),
        },
        CoreType::Asset(name) => {
            ensure_expr_identifier("asset type", name)?;
            TypeExpr::Named(name.clone())
        }
        CoreType::Vault(inner) => TypeExpr::Generic {
            name: "Vault".to_string(),
            args: vec![TypeArg::Type(type_expr(inner)?)],
        },
        CoreType::Cap(role) => TypeExpr::Generic {
            name: "Cap".to_string(),
            args: vec![TypeArg::Type(TypeExpr::Named(role.clone()))],
        },
        CoreType::Map {
            key,
            value,
            max_entries,
        } => {
            let mut args = vec![
                TypeArg::Type(type_expr(key)?),
                TypeArg::Type(type_expr(value)?),
            ];
            if let Some(max) = max_entries {
                args.push(TypeArg::Nat(*max));
            }
            TypeExpr::Generic {
                name: "Map".to_string(),
                args,
            }
        }
        CoreType::BoundedVec { element, max_len } => TypeExpr::Generic {
            name: "BoundedVec".to_string(),
            args: vec![TypeArg::Type(type_expr(element)?), TypeArg::Nat(*max_len)],
        },
        CoreType::Option(inner) => TypeExpr::Generic {
            name: "Option".to_string(),
            args: vec![TypeArg::Type(type_expr(inner)?)],
        },
        CoreType::Result(ok, err) => TypeExpr::Generic {
            name: "Result".to_string(),
            args: vec![
                TypeArg::Type(type_expr(ok)?),
                TypeArg::Type(type_expr(err)?),
            ],
        },
    })
}

fn literal_expr(literal: &Literal) -> Result<Expr, CoreToTextError> {
    match literal {
        Literal::Unit => Ok(Expr::Unit),
        Literal::Bool(value) => Ok(Expr::Bool(*value)),
        Literal::UInt(value) => Ok(Expr::UInt(*value)),
        Literal::Int(value) => Ok(Expr::Int(*value)),
        Literal::Text(text) => Ok(Expr::Text(text.clone())),
        Literal::Bytes(bytes) => Ok(Expr::Bytes(bytes.clone())),
    }
}

fn caller_clause(by: &CallerSpec) -> Result<CallerClause, CoreToTextError> {
    match by {
        CallerSpec::Anyone => Ok(CallerClause::Anyone),
        CallerSpec::Role(role) => {
            ensure_identifier("role", role)?;
            Ok(CallerClause::Role(role.clone()))
        }
        CallerSpec::Actor(actor) => {
            ensure_identifier("actor", actor)?;
            Ok(CallerClause::Actor(actor.clone()))
        }
    }
}

fn effect_clause(effect: &Effect) -> Result<EffectClause, CoreToTextError> {
    match effect {
        Effect::Read(field) => {
            ensure_expr_identifier("storage field", field)?;
            Ok(EffectClause::Read(field.clone()))
        }
        Effect::Write(field) => {
            ensure_expr_identifier("storage field", field)?;
            Ok(EffectClause::Write(field.clone()))
        }
        Effect::Send(route) => {
            ensure_identifier("route", route)?;
            Ok(EffectClause::Send(route.clone()))
        }
        Effect::Emit(event) => {
            ensure_identifier("event", event)?;
            Ok(EffectClause::Emit(event.clone()))
        }
        Effect::Now => Ok(EffectClause::Now),
    }
}

fn binary_op(op: CoreBinaryOp) -> BinOp {
    match op {
        CoreBinaryOp::Add => BinOp::Add,
        CoreBinaryOp::Sub => BinOp::Sub,
        CoreBinaryOp::Mul => BinOp::Mul,
        CoreBinaryOp::Div => BinOp::Div,
        CoreBinaryOp::Rem => BinOp::Rem,
    }
}

fn compare_op(op: CoreCompareOp) -> CmpOp {
    match op {
        CoreCompareOp::Eq => CmpOp::Eq,
        CoreCompareOp::Ne => CmpOp::Ne,
        CoreCompareOp::Lt => CmpOp::Lt,
        CoreCompareOp::Le => CmpOp::Le,
        CoreCompareOp::Gt => CmpOp::Gt,
        CoreCompareOp::Ge => CmpOp::Ge,
    }
}

#[derive(Debug, Clone)]
struct LinearBinding {
    name: String,
    asset: String,
}

struct HandlerConverter<'a> {
    contract: &'a CoreContract,
    storage_types: &'a BTreeMap<String, CoreType>,
    handler: &'a CoreHandler,
    param_names: Vec<String>,
    bind_names: BTreeMap<ValueId, String>,
    linear_bindings: BTreeMap<ValueId, LinearBinding>,
    consumed_linear: BTreeSet<ValueId>,
    next_expected: u32,
    statements: Vec<Stmt>,
}

impl HandlerConverter<'_> {
    fn error<T>(&self, message: impl Into<String>) -> Result<T, CoreToTextError> {
        unsupported(format!(
            "handler `{}`: {}",
            self.handler.name,
            message.into()
        ))
    }

    fn fresh_local(&self, id: u32) -> String {
        let mut name = format!("v{id}");
        while self.param_names.iter().any(|param| param == &name)
            || self.bind_names.values().any(|local| local == &name)
        {
            name.push('_');
        }
        name
    }

    fn param_name(&self, index: u32) -> Result<String, CoreToTextError> {
        self.param_names
            .get(index as usize)
            .cloned()
            .ok_or_else(|| {
                CoreToTextError::new(format!(
                    "handler `{}`: parameter index {index} is out of range ({} parameter(s))",
                    self.handler.name,
                    self.param_names.len()
                ))
            })
    }

    fn operand_expr(&self, operand: &Operand) -> Result<Expr, CoreToTextError> {
        match operand {
            Operand::Var(id) => self
                .bind_names
                .get(id)
                .cloned()
                .map(Expr::Ident)
                .ok_or_else(|| {
                    CoreToTextError::new(format!(
                        "handler `{}`: value v{} is used before it is bound",
                        self.handler.name, id.0
                    ))
                }),
            Operand::Param(index) => Ok(Expr::Ident(self.param_name(*index)?)),
            Operand::Lit(literal) => literal_expr(literal),
        }
    }

    fn consume_operand(
        &mut self,
        operand: &Operand,
        context: &str,
    ) -> Result<Option<LinearBinding>, CoreToTextError> {
        if let Operand::Var(id) = operand {
            if let Some(binding) = self.linear_bindings.get(id).cloned() {
                if !self.consumed_linear.insert(*id) {
                    return self.error(format!(
                        "linear value `{}` is used more than once ({context})",
                        binding.name
                    ));
                }
                return Ok(Some(binding));
            }
        }
        Ok(None)
    }

    fn lower_expr_kind(
        &mut self,
        _result: ValueId,
        expr: &ExprKind,
    ) -> Result<(Expr, bool, Option<String>), CoreToTextError> {
        match expr {
            ExprKind::Const { value } => Ok((literal_expr(value)?, false, None)),
            ExprKind::Param { index } => Ok((Expr::Ident(self.param_name(*index)?), false, None)),
            ExprKind::CallerAddress => Ok((Expr::Sender, false, None)),
            ExprKind::ContractId => Ok((Expr::ContractId, false, None)),
            ExprKind::BlockHeight => Ok((Expr::BlockHeight, false, None)),
            ExprKind::Now => Ok((Expr::Now, false, None)),
            ExprKind::Payment => Ok((Expr::Payment, true, Some("Native".to_string()))),
            ExprKind::CheckedBinOp { op, left, right } => {
                let left_expr = self.operand_expr(left)?;
                self.consume_operand(left, "arithmetic operand")?;
                let right_expr = self.operand_expr(right)?;
                self.consume_operand(right, "arithmetic operand")?;
                Ok((
                    Expr::Binary {
                        op: binary_op(*op),
                        left: Box::new(left_expr),
                        right: Box::new(right_expr),
                    },
                    false,
                    None,
                ))
            }
            ExprKind::Compare { op, left, right } => {
                let left_expr = self.operand_expr(left)?;
                self.consume_operand(left, "comparison operand")?;
                let right_expr = self.operand_expr(right)?;
                self.consume_operand(right, "comparison operand")?;
                Ok((
                    Expr::Compare {
                        op: compare_op(*op),
                        left: Box::new(left_expr),
                        right: Box::new(right_expr),
                    },
                    false,
                    None,
                ))
            }
            ExprKind::And { left, right } => {
                let left_expr = self.operand_expr(left)?;
                self.consume_operand(left, "`&&` operand")?;
                let right_expr = self.operand_expr(right)?;
                self.consume_operand(right, "`&&` operand")?;
                Ok((
                    Expr::And {
                        left: Box::new(left_expr),
                        right: Box::new(right_expr),
                    },
                    false,
                    None,
                ))
            }
            ExprKind::Or { left, right } => {
                let left_expr = self.operand_expr(left)?;
                self.consume_operand(left, "`||` operand")?;
                let right_expr = self.operand_expr(right)?;
                self.consume_operand(right, "`||` operand")?;
                Ok((
                    Expr::Or {
                        left: Box::new(left_expr),
                        right: Box::new(right_expr),
                    },
                    false,
                    None,
                ))
            }
            ExprKind::Not { operand } => {
                let inner = self.operand_expr(operand)?;
                self.consume_operand(operand, "`!` operand")?;
                Ok((Expr::Not(Box::new(inner)), false, None))
            }
            ExprKind::HashSha256 { input } => {
                let inner = self.operand_expr(input)?;
                self.consume_operand(input, "`sha256` input")?;
                Ok((Expr::Sha256(Box::new(inner)), false, None))
            }
            ExprKind::VerifySignature {
                message,
                signature,
                public_key,
            } => {
                let message_expr = self.operand_expr(message)?;
                self.consume_operand(message, "`verify_signature` message")?;
                let signature_expr = self.operand_expr(signature)?;
                self.consume_operand(signature, "`verify_signature` signature")?;
                let public_key_expr = self.operand_expr(public_key)?;
                self.consume_operand(public_key, "`verify_signature` public_key")?;
                Ok((
                    Expr::VerifySignature {
                        message: Box::new(message_expr),
                        signature: Box::new(signature_expr),
                        public_key: Box::new(public_key_expr),
                    },
                    false,
                    None,
                ))
            }
            ExprKind::ContractView {
                contract,
                method,
                args,
                returns,
            } => {
                let returns = match returns {
                    CoreType::UInt { bits: 128 } => ViewReturn::UInt,
                    CoreType::Int { bits: 128 } => ViewReturn::Int,
                    CoreType::Bool => ViewReturn::Bool,
                    other => {
                        return self.error(format!(
                            "ContractView returning {other:?} has no CCL syntax (only u128, i128 and bool)"
                        ))
                    }
                };
                let contract_expr = self.operand_expr(contract)?;
                self.consume_operand(contract, "view contract")?;
                let mut arg_exprs = Vec::with_capacity(args.len());
                for arg in args {
                    arg_exprs.push(self.operand_expr(arg)?);
                    self.consume_operand(arg, "view argument")?;
                }
                Ok((
                    Expr::View {
                        returns,
                        contract: Box::new(contract_expr),
                        method: method.clone(),
                        args: arg_exprs,
                    },
                    false,
                    None,
                ))
            }
            ExprKind::ChronoQuery { op, inputs } => {
                let mut args = Vec::with_capacity(inputs.len());
                for input in inputs {
                    args.push(self.operand_expr(input)?);
                    self.consume_operand(input, "ChronoNode query operand")?;
                }
                Ok((
                    Expr::Chrono {
                        op: op.clone(),
                        args,
                    },
                    false,
                    None,
                ))
            }
            ExprKind::StorageGet { map, key } => {
                ensure_expr_identifier("storage map", map)?;
                if !self.storage_types.contains_key(map) {
                    return self.error(format!("storage map `{map}` is not declared"));
                }
                let key_expr = self.operand_expr(key)?;
                self.consume_operand(key, "storage key")?;
                Ok((
                    Expr::Call {
                        target: map.clone(),
                        method: "get".to_string(),
                        args: vec![key_expr],
                    },
                    false,
                    None,
                ))
            }
            ExprKind::StorageTake { map, key, amount } => {
                ensure_expr_identifier("storage map", map)?;
                let asset = match self.storage_types.get(map) {
                    Some(CoreType::Map { value, .. }) => match value.as_ref() {
                        CoreType::Asset(asset) => asset.clone(),
                        _ => {
                            return self.error(format!(
                                "`{map}.take` requires Map<K, Asset>, found a non-asset map"
                            ))
                        }
                    },
                    Some(_) => {
                        return self.error(format!(
                            "`{map}.take` requires a storage map, found a non-map field"
                        ))
                    }
                    None => return self.error(format!("storage map `{map}` is not declared")),
                };
                let key_expr = self.operand_expr(key)?;
                self.consume_operand(key, "`take` key")?;
                let amount_expr = self.operand_expr(amount)?;
                self.consume_operand(amount, "`take` amount")?;
                Ok((
                    Expr::Call {
                        target: map.clone(),
                        method: "take".to_string(),
                        args: vec![key_expr, amount_expr],
                    },
                    true,
                    Some(asset),
                ))
            }
            ExprKind::AssetMint { asset, cap, amount } => {
                ensure_expr_identifier("asset", asset)?;
                if !self
                    .contract
                    .assets
                    .iter()
                    .any(|declared| declared.name == *asset)
                {
                    return self.error(format!("asset `{asset}` is not declared"));
                }
                match &self.handler.by {
                    CallerSpec::Role(role) if role == cap => {}
                    CallerSpec::Role(role) => {
                        return self.error(format!(
                            "`{asset}.mint` uses capability `{cap}` but the handler is `by role {role}`"
                        ))
                    }
                    _ => {
                        return self.error(format!(
                            "`{asset}.mint` requires the handler to be `by role {cap}` so `cap` is in scope"
                        ))
                    }
                }
                let amount_expr = self.operand_expr(amount)?;
                self.consume_operand(amount, "`mint` amount")?;
                Ok((
                    Expr::Call {
                        target: asset.clone(),
                        method: "mint".to_string(),
                        args: vec![Expr::Ident("cap".to_string()), amount_expr],
                    },
                    true,
                    Some(asset.clone()),
                ))
            }
            ExprKind::AssetMerge { asset, left, right } => {
                ensure_expr_identifier("asset", asset)?;
                if !self
                    .contract
                    .assets
                    .iter()
                    .any(|declared| declared.name == *asset)
                {
                    return self.error(format!("asset `{asset}` is not declared"));
                }
                let left_expr = self.operand_expr(left)?;
                self.consume_operand(left, "`merge` operand")?;
                let right_expr = self.operand_expr(right)?;
                self.consume_operand(right, "`merge` operand")?;
                Ok((
                    Expr::Call {
                        target: asset.clone(),
                        method: "merge".to_string(),
                        args: vec![left_expr, right_expr],
                    },
                    true,
                    Some(asset.clone()),
                ))
            }
            ExprKind::AssetBurn { asset, cap, value } => {
                ensure_expr_identifier("asset", asset)?;
                if !self
                    .contract
                    .assets
                    .iter()
                    .any(|declared| declared.name == *asset)
                {
                    return self.error(format!("asset `{asset}` is not declared"));
                }
                match &self.handler.by {
                    CallerSpec::Role(role) if role == cap => {}
                    CallerSpec::Role(role) => {
                        return self.error(format!(
                            "`{asset}.burn` uses capability `{cap}` but the handler is `by role {role}`"
                        ))
                    }
                    _ => {
                        return self.error(format!(
                            "`{asset}.burn` requires the handler to be `by role {cap}` so `cap` is in scope"
                        ))
                    }
                }
                let binding = match value {
                    Operand::Var(id) => self.linear_bindings.get(id).cloned(),
                    _ => None,
                };
                let Some(binding) = binding else {
                    return self.error(format!(
                        "`{asset}.burn` value must be a linear asset binding"
                    ));
                };
                if binding.asset != *asset {
                    return self.error(format!(
                        "`{asset}.burn` cannot burn a `{}` value",
                        binding.asset
                    ));
                }
                let value_expr = self.operand_expr(value)?;
                self.consume_operand(value, "`burn` value")?;
                Ok((
                    Expr::Call {
                        target: asset.clone(),
                        method: "burn".to_string(),
                        args: vec![Expr::Ident("cap".to_string()), value_expr],
                    },
                    false,
                    None,
                ))
            }
        }
    }

    fn lower_bind(
        &mut self,
        result: ValueId,
        linear: bool,
        expr: &ExprKind,
    ) -> Result<(), CoreToTextError> {
        if result.0 != self.next_expected {
            return self.error(format!(
                "bind result v{} is out of order (expected v{})",
                result.0, self.next_expected
            ));
        }
        self.next_expected += 1;
        let (ast_expr, expected_linear, asset) = self.lower_expr_kind(result, expr)?;
        if linear != expected_linear {
            return self.error(format!(
                "bind v{} has linear={} but its expression form produces a {} value",
                result.0,
                linear,
                if expected_linear {
                    "linear"
                } else {
                    "non-linear"
                }
            ));
        }
        let name = self.fresh_local(result.0);
        self.bind_names.insert(result, name.clone());
        if let Some(asset) = asset {
            self.linear_bindings.insert(
                result,
                LinearBinding {
                    name: name.clone(),
                    asset,
                },
            );
        }
        self.statements.push(Stmt::Let {
            name,
            expr: ast_expr,
        });
        Ok(())
    }

    fn lower_put(
        &mut self,
        map: &str,
        key: &Operand,
        value: &Operand,
    ) -> Result<(), CoreToTextError> {
        ensure_expr_identifier("storage map", map)?;
        if !self.storage_types.contains_key(map) {
            return self.error(format!("storage map `{map}` is not declared"));
        }
        let key_expr = self.operand_expr(key)?;
        self.consume_operand(key, "storage key")?;
        let value_expr = self.operand_expr(value)?;
        self.consume_operand(value, "storage value")?;
        self.statements.push(Stmt::Put {
            map: map.to_string(),
            key: key_expr,
            value: value_expr,
        });
        Ok(())
    }

    fn lower_emit(&mut self, event: &str, data: &[Operand]) -> Result<(), CoreToTextError> {
        ensure_identifier("event", event)?;
        let mut args = Vec::with_capacity(data.len());
        for operand in data {
            args.push(self.operand_expr(operand)?);
            self.consume_operand(operand, "emitted event argument")?;
        }
        self.statements.push(Stmt::Emit {
            event: event.to_string(),
            args,
        });
        Ok(())
    }

    fn lower_statements(&mut self, statements: &[CoreStmt]) -> Result<(), CoreToTextError> {
        for stmt in statements {
            match stmt {
                CoreStmt::Bind {
                    result,
                    linear,
                    expr,
                } => self.lower_bind(*result, *linear, expr)?,
                CoreStmt::PutStorage { map, key, value } => self.lower_put(map, key, value)?,
                CoreStmt::SetState { state } => {
                    ensure_identifier("state", state)?;
                    self.statements.push(Stmt::SetState {
                        state: state.clone(),
                    });
                }
                CoreStmt::Emit { event, data } => self.lower_emit(event, data)?,
                CoreStmt::Revert { reason } => {
                    self.statements.push(Stmt::Revert {
                        reason: reason.clone(),
                    });
                }
                CoreStmt::If {
                    condition,
                    then_body,
                    else_body,
                } => self.lower_if(condition, then_body, else_body)?,
            }
        }
        Ok(())
    }

    fn lower_if(
        &mut self,
        condition: &Operand,
        then_body: &[CoreStmt],
        else_body: &[CoreStmt],
    ) -> Result<(), CoreToTextError> {
        let condition_expr = self.operand_expr(condition)?;
        self.consume_operand(condition, "`if` condition")?;
        let outer_statements = std::mem::take(&mut self.statements);
        let outer_bind_names = self.bind_names.clone();
        let outer_linear = self.linear_bindings.clone();
        let outer_consumed = self.consumed_linear.clone();

        self.bind_names = outer_bind_names.clone();
        self.linear_bindings = outer_linear.clone();
        self.consumed_linear = outer_consumed.clone();
        let then_result = self.lower_statements(then_body);
        let then_ast = if then_result.is_ok() {
            std::mem::take(&mut self.statements)
        } else {
            Vec::new()
        };

        self.bind_names = outer_bind_names.clone();
        self.linear_bindings = outer_linear.clone();
        self.consumed_linear = outer_consumed.clone();
        self.statements.clear();
        let else_result = if then_result.is_ok() {
            self.lower_statements(else_body)
        } else {
            Ok(())
        };
        let else_ast = if else_result.is_ok() {
            std::mem::take(&mut self.statements)
        } else {
            Vec::new()
        };

        self.statements = outer_statements;
        self.bind_names = outer_bind_names;
        self.linear_bindings = outer_linear;
        self.consumed_linear = outer_consumed;
        then_result?;
        else_result?;
        self.statements.push(Stmt::If {
            condition: condition_expr,
            then_body: then_ast,
            else_body: else_ast,
        });
        Ok(())
    }

    fn lower_sends(&mut self) -> Result<(), CoreToTextError> {
        for send in &self.handler.sends {
            ensure_identifier("route", &send.route)?;
            let recipient = match &send.recipient {
                Operand::Var(id) => self
                    .bind_names
                    .get(id)
                    .cloned()
                    .map(Expr::Ident)
                    .ok_or_else(|| {
                        CoreToTextError::new(format!(
                            "handler `{}`: send recipient v{} is used before it is bound",
                            self.handler.name, id.0
                        ))
                    })?,
                Operand::Param(index) => Expr::Ident(self.param_name(*index)?),
                Operand::Lit(Literal::Text(text)) => Expr::Text(text.clone()),
                Operand::Lit(_) => {
                    return self.error(
                        "send recipient must be a binding, parameter or text literal; other literal recipients are not expressible in CCL text",
                    )
                }
            };
            self.consume_operand(&send.recipient, "send recipient")?;
            let value = match &send.value {
                None => SendValue::NoValue,
                Some(transfer) => {
                    if let Operand::Var(id) = &transfer.amount {
                        if let Some(binding) = self.linear_bindings.get(id).cloned() {
                            if binding.asset == transfer.asset && !self.consumed_linear.contains(id)
                            {
                                self.consume_operand(&Operand::Var(*id), "send value")?;
                                SendValue::Linear(Expr::Ident(binding.name))
                            } else {
                                ensure_identifier("asset", &transfer.asset)?;
                                if !self
                                    .contract
                                    .assets
                                    .iter()
                                    .any(|asset| asset.name == transfer.asset)
                                {
                                    return self.error(format!(
                                        "send declares asset `{}` which is not declared by the contract",
                                        transfer.asset
                                    ));
                                }
                                let amount = self.operand_expr(&transfer.amount)?;
                                self.consume_operand(&transfer.amount, "send value")?;
                                SendValue::Asset {
                                    asset: transfer.asset.clone(),
                                    amount,
                                }
                            }
                        } else {
                            ensure_identifier("asset", &transfer.asset)?;
                            if !self
                                .contract
                                .assets
                                .iter()
                                .any(|asset| asset.name == transfer.asset)
                            {
                                return self.error(format!(
                                    "send declares asset `{}` which is not declared by the contract",
                                    transfer.asset
                                ));
                            }
                            let amount = self.operand_expr(&transfer.amount)?;
                            self.consume_operand(&transfer.amount, "send value")?;
                            SendValue::Asset {
                                asset: transfer.asset.clone(),
                                amount,
                            }
                        }
                    } else {
                        ensure_identifier("asset", &transfer.asset)?;
                        if !self
                            .contract
                            .assets
                            .iter()
                            .any(|asset| asset.name == transfer.asset)
                        {
                            return self.error(format!(
                                "send declares asset `{}` which is not declared by the contract",
                                transfer.asset
                            ));
                        }
                        let amount = self.operand_expr(&transfer.amount)?;
                        self.consume_operand(&transfer.amount, "send value")?;
                        SendValue::Asset {
                            asset: transfer.asset.clone(),
                            amount,
                        }
                    }
                }
            };
            let mut args = Vec::with_capacity(send.args.len());
            for arg in &send.args {
                let expr = self.operand_expr(arg)?;
                self.consume_operand(arg, "send argument")?;
                args.push(expr);
            }
            self.statements.push(Stmt::Send {
                route: send.route.clone(),
                args,
                recipient,
                value,
            });
        }
        for (id, binding) in &self.linear_bindings {
            if !self.consumed_linear.contains(id) {
                return self.error(format!(
                    "linear value `{}` is never used; CCL text requires every linear value to be consumed",
                    binding.name
                ));
            }
        }
        Ok(())
    }
}

fn handler_to_contract(
    core: &CoreContract,
    handler: &CoreHandler,
    storage_types: &BTreeMap<String, CoreType>,
) -> Result<Handler, CoreToTextError> {
    ensure_identifier("handler", &handler.name)?;
    let mut params = Vec::with_capacity(handler.params.len());
    let mut param_names = Vec::with_capacity(handler.params.len());
    let mut seen_params = BTreeSet::new();
    for param in &handler.params {
        ensure_expr_identifier("parameter", &param.name)?;
        if !seen_params.insert(param.name.as_str()) {
            return unsupported(format!(
                "handler `{}`: parameter `{}` is declared more than once",
                handler.name, param.name
            ));
        }
        param_names.push(param.name.clone());
        params.push(Param {
            name: param.name.clone(),
            ty: type_expr(&param.ty)?,
        });
    }
    if let Some(state) = &handler.in_state {
        ensure_identifier("state", state)?;
    }
    if let Some(state) = &handler.next_state {
        ensure_identifier("state", state)?;
    }
    let uses = handler
        .uses
        .iter()
        .map(effect_clause)
        .collect::<Result<Vec<_>, _>>()?;
    let mut converter = HandlerConverter {
        contract: core,
        storage_types,
        handler,
        param_names,
        bind_names: BTreeMap::new(),
        linear_bindings: BTreeMap::new(),
        consumed_linear: BTreeSet::new(),
        next_expected: 0,
        statements: Vec::new(),
    };
    converter.lower_statements(&handler.body)?;
    converter.lower_sends()?;
    Ok(Handler {
        name: handler.name.clone(),
        params,
        in_state: handler.in_state.clone(),
        next_state: handler.next_state.clone(),
        by: caller_clause(&handler.by)?,
        uses,
        when_guard: None,
        requires: Vec::new(),
        ensures: Vec::new(),
        limits: Vec::new(),
        body: converter.statements,
    })
}

/// Converts a CoreIR contract to the CCL syntax tree that prints it.
///
/// Returns [`CoreToTextError`] for CoreIR forms the text front end cannot
/// express faithfully (for example asset kind `vault`, literal send
/// recipients, or sends with an undeclared asset).
pub fn core_to_contract(core: &CoreContract) -> Result<Contract, CoreToTextError> {
    if core.schema != CORE_IR_SCHEMA {
        return unsupported(format!(
            "CoreIR schema `{}` is not `{CORE_IR_SCHEMA}`",
            core.schema
        ));
    }
    ensure_identifier("contract name", &core.name)?;
    let mut assets = Vec::with_capacity(core.assets.len());
    let mut seen_assets = BTreeSet::new();
    for asset in &core.assets {
        ensure_expr_identifier("asset", &asset.name)?;
        if !seen_assets.insert(asset.name.as_str()) {
            return unsupported(format!("asset `{}` is declared more than once", asset.name));
        }
        match asset.kind {
            AssetKind::Coin => {}
            AssetKind::Vault => {
                return unsupported(format!(
                    "asset `{}` has kind vault, which CCL text cannot represent yet (CCL assets are coins)",
                    asset.name
                ))
            }
        }
        assets.push(AssetDecl {
            name: asset.name.clone(),
            unit: TypeExpr::Named("u128".to_string()),
        });
    }
    for role in &core.roles {
        ensure_identifier("role", role)?;
    }
    for state in &core.states {
        ensure_identifier("state", state)?;
    }
    if let Some(initial) = &core.initial_state {
        ensure_identifier("initial state", initial)?;
    }
    let mut storage = Vec::with_capacity(core.storage.len());
    let mut storage_types = BTreeMap::new();
    for field in &core.storage {
        ensure_expr_identifier("storage field", &field.name)?;
        let ty = type_expr(&field.ty)?;
        storage_types.insert(field.name.clone(), field.ty.clone());
        storage.push(StorageDecl {
            name: field.name.clone(),
            ty,
        });
    }
    let mut handlers = Vec::with_capacity(core.handlers.len());
    for handler in &core.handlers {
        handlers.push(handler_to_contract(core, handler, &storage_types)?);
    }
    Ok(Contract {
        name: core.name.clone(),
        assets,
        roles: core.roles.clone(),
        states: core.states.clone(),
        initial_state: core.initial_state.clone(),
        storage,
        invariants: Vec::new(),
        handlers,
    })
}

/// Prints a CoreIR contract as canonical CCL text.
///
/// The printed text is self-checked: parsing and lowering it must produce
/// exactly `core`, otherwise an error is returned instead of text that would
/// change the contract's meaning or CoreIR hash.
pub fn core_to_text(core: &CoreContract) -> Result<String, CoreToTextError> {
    let contract = core_to_contract(core)?;
    let text = format_contract(&contract);
    let reparsed = parser::parse(&text).map_err(|error| {
        CoreToTextError::new(format!(
            "CCL printer produced text that does not parse: {error}"
        ))
    })?;
    let lowered = lower::lower(&reparsed).map_err(|error| {
        CoreToTextError::new(format!(
            "CCL printer produced text that does not lower: {error}"
        ))
    })?;
    if lowered != *core {
        return Err(CoreToTextError::new(
            "printed CCL text lowers to a different CoreIR contract (the contract uses a form CCL text cannot represent faithfully)",
        ));
    }
    Ok(text)
}
