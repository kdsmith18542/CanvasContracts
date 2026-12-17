//! Canonical formatter for the CCL text syntax.
//!
//! Exactly one style per tree: two-space indentation, no comments or blank
//! noise, canonical type and expression spacing, decimal integers without
//! separators and lowercase hex bytes. Parsing the printed text yields the
//! same AST, so `text_hash()` is stable across formatting passes.

use super::ast::*;
use crate::core::ChronoOp;
use std::fmt::Write;

/// Prints the contract in canonical CCL style.
pub fn format_contract(contract: &Contract) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "contract {} {{", contract.name);
    for asset in &contract.assets {
        let _ = writeln!(out, "  asset {}: {}", asset.name, format_type(&asset.unit));
    }
    if !contract.roles.is_empty() {
        let _ = writeln!(out, "  role {}", contract.roles.join(", "));
    }
    if !contract.states.is_empty() {
        let _ = writeln!(out, "  states {}", contract.states.join(" | "));
    }
    if let Some(initial) = &contract.initial_state {
        let _ = writeln!(out, "  initial {initial}");
    }
    let has_declarations = !contract.assets.is_empty()
        || !contract.roles.is_empty()
        || !contract.states.is_empty()
        || contract.initial_state.is_some();
    if !contract.storage.is_empty() {
        if has_declarations {
            out.push('\n');
        }
        let _ = writeln!(out, "  storage {{");
        for field in &contract.storage {
            let _ = writeln!(out, "    {}: {}", field.name, format_type(&field.ty));
        }
        let _ = writeln!(out, "  }}");
    }
    if !contract.invariants.is_empty() {
        if has_declarations || !contract.storage.is_empty() {
            out.push('\n');
        }
        for invariant in &contract.invariants {
            let _ = writeln!(out, "  invariant {}", format_expr(invariant, 0));
        }
    }
    let has_contract_items =
        has_declarations || !contract.storage.is_empty() || !contract.invariants.is_empty();
    for (index, handler) in contract.handlers.iter().enumerate() {
        if index > 0 || has_contract_items {
            out.push('\n');
        }
        let params: Vec<String> = handler
            .params
            .iter()
            .map(|param| format!("{}: {}", param.name, format_type(&param.ty)))
            .collect();
        let mut header = format!("  handler {}({})", handler.name, params.join(", "));
        if let Some(in_state) = &handler.in_state {
            let _ = write!(header, " in {in_state}");
            if let Some(next_state) = &handler.next_state {
                let _ = write!(header, " -> {next_state}");
            }
        }
        let _ = writeln!(out, "{header}");
        let by = match &handler.by {
            CallerClause::Anyone => "anyone".to_string(),
            CallerClause::Role(role) => format!("role {role}"),
            CallerClause::Actor(actor) => format!("actor {actor}"),
        };
        let _ = writeln!(out, "    by {by}");
        let uses: Vec<String> = handler.uses.iter().map(format_effect).collect();
        if uses.is_empty() {
            let _ = writeln!(out, "    uses");
        } else {
            let _ = writeln!(out, "    uses {}", uses.join(", "));
        }
        if let Some(guard) = &handler.when_guard {
            let _ = writeln!(out, "    when {}", format_expr(guard, 0));
        }
        for requirement in &handler.requires {
            let _ = writeln!(out, "    requires {}", format_expr(requirement, 0));
        }
        for guarantee in &handler.ensures {
            let _ = writeln!(out, "    ensures {}", format_expr(guarantee, 0));
        }
        for limit in &handler.limits {
            let period = match limit.period {
                LimitPeriod::Call => "call",
                LimitPeriod::Day => "day",
            };
            let _ = writeln!(
                out,
                "    limit {} <= {} per {period}",
                format_expr(&limit.value, 4),
                format_expr(&limit.bound, 4)
            );
        }
        let _ = writeln!(out, "  {{");
        write_statements(&mut out, &handler.body, 4);
        let _ = writeln!(out, "  }}");
    }
    out.push_str("}\n");
    out
}

pub fn format_type(ty: &TypeExpr) -> String {
    match ty {
        TypeExpr::Named(name) => name.clone(),
        TypeExpr::Address { chain: None } => "Address".to_string(),
        TypeExpr::Address { chain: Some(chain) } => format!("Address@{chain}"),
        TypeExpr::Generic { name, args } => {
            let args: Vec<String> = args
                .iter()
                .map(|arg| match arg {
                    TypeArg::Type(inner) => format_type(inner),
                    TypeArg::Nat(value) => value.to_string(),
                })
                .collect();
            format!("{name}<{}>", args.join(", "))
        }
    }
}

fn format_effect(effect: &EffectClause) -> String {
    match effect {
        EffectClause::Read(name) => format!("read({name})"),
        EffectClause::Write(name) => format!("write({name})"),
        EffectClause::Send(route) => format!("send({route})"),
        EffectClause::Emit(event) => format!("emit({event})"),
        EffectClause::Now => "now".to_string(),
    }
}

fn format_string(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn expr_precedence(expr: &Expr) -> u8 {
    match expr {
        Expr::Or { .. } => 1,
        Expr::And { .. } => 2,
        Expr::Compare { .. } => 3,
        Expr::Binary {
            op: BinOp::Add | BinOp::Sub,
            ..
        } => 4,
        Expr::Binary { .. } => 5,
        Expr::Not(_) => 6,
        _ => 7,
    }
}

/// Formats an expression; `context` is the minimum precedence that does not
/// need parentheses (higher binds tighter).
pub fn format_expr(expr: &Expr, context: u8) -> String {
    let precedence = expr_precedence(expr);
    let text = match expr {
        Expr::UInt(value) => value.to_string(),
        Expr::Int(value) if *value >= 0 => format!("int({value})"),
        Expr::Int(value) => value.to_string(),
        Expr::Unit => "()".to_string(),
        Expr::Bool(value) => value.to_string(),
        Expr::Text(text) => format_string(text),
        Expr::Bytes(bytes) => format!("b\"{}\"", hex::encode(bytes)),
        Expr::Sender => "sender".to_string(),
        Expr::ContractId => "contract_id".to_string(),
        Expr::BlockHeight => "block_height".to_string(),
        Expr::Now => "now".to_string(),
        Expr::Payment => "payment".to_string(),
        Expr::Ident(name) => name.clone(),
        Expr::Call {
            target,
            method,
            args,
        } => {
            let args: Vec<String> = args.iter().map(|arg| format_expr(arg, 0)).collect();
            format!("{target}.{method}({})", args.join(", "))
        }
        Expr::Binary { op, left, right } => {
            let symbol = match op {
                BinOp::Add => "+",
                BinOp::Sub => "-",
                BinOp::Mul => "*",
                BinOp::Div => "/",
                BinOp::Rem => "%",
            };
            format!(
                "{} {} {}",
                format_expr(left, precedence),
                symbol,
                format_expr(right, precedence + 1)
            )
        }
        Expr::Compare { op, left, right } => {
            let symbol = match op {
                CmpOp::Eq => "==",
                CmpOp::Ne => "!=",
                CmpOp::Lt => "<",
                CmpOp::Le => "<=",
                CmpOp::Gt => ">",
                CmpOp::Ge => ">=",
            };
            format!(
                "{} {} {}",
                format_expr(left, 4),
                symbol,
                format_expr(right, 4)
            )
        }
        Expr::And { left, right } => format!(
            "{} && {}",
            format_expr(left, precedence),
            format_expr(right, precedence + 1)
        ),
        Expr::Or { left, right } => format!(
            "{} || {}",
            format_expr(left, precedence),
            format_expr(right, precedence + 1)
        ),
        Expr::Not(operand) => format!("!{}", format_expr(operand, 6)),
        Expr::Sha256(inner) => format!("sha256({})", format_expr(inner, 0)),
        Expr::VerifySignature {
            message,
            signature,
            public_key,
        } => format!(
            "verify_signature({}, {}, {})",
            format_expr(message, 0),
            format_expr(signature, 0),
            format_expr(public_key, 0)
        ),
        Expr::Old(inner) => format!("old({})", format_expr(inner, 0)),
        Expr::View {
            returns,
            contract,
            method,
            args,
        } => {
            let mut parts = vec![format_expr(contract, 0), format_string(method)];
            parts.extend(args.iter().map(|arg| format_expr(arg, 0)));
            format!("{}({})", returns.builtin(), parts.join(", "))
        }
        Expr::Chrono { op, args } => {
            let mut parts: Vec<String> = args.iter().map(|arg| format_expr(arg, 0)).collect();
            match op {
                ChronoOp::VerifyProof { signer } | ChronoOp::VerifyRange { signer } => {
                    parts.insert(0, format_string(signer))
                }
                ChronoOp::StringField { field } | ChronoOp::U64Field { field } => {
                    parts.push(format_string(field))
                }
                ChronoOp::FindEvent | ChronoOp::TxBySender | ChronoOp::TxByRecipient => {}
            }
            format!("{}({})", chrono_builtin(op), parts.join(", "))
        }
    };
    if precedence < context {
        format!("({text})")
    } else {
        text
    }
}

fn write_statements(out: &mut String, statements: &[Stmt], indent: usize) {
    let pad = " ".repeat(indent);
    for stmt in statements {
        match stmt {
            Stmt::If {
                condition,
                then_body,
                else_body,
            } => {
                let _ = writeln!(out, "{pad}if {} {{", format_expr(condition, 0));
                write_statements(out, then_body, indent + 2);
                let _ = writeln!(out, "{pad}}} else {{");
                write_statements(out, else_body, indent + 2);
                let _ = writeln!(out, "{pad}}}");
            }
            other => {
                let _ = writeln!(out, "{pad}{}", format_stmt(other));
            }
        }
    }
}

pub fn format_stmt(stmt: &Stmt) -> String {
    match stmt {
        Stmt::Let { name, expr } => format!("let {name} = {}", format_expr(expr, 0)),
        Stmt::Put { map, key, value } => format!(
            "{map}.put({}, {})",
            format_expr(key, 0),
            format_expr(value, 0)
        ),
        Stmt::Emit { event, args } => {
            let args: Vec<String> = args.iter().map(|arg| format_expr(arg, 0)).collect();
            format!("emit {event}({})", args.join(", "))
        }
        Stmt::Return { value } => format!("return {}", format_expr(value, 0)),
        Stmt::Revert { reason } => format!("revert {}", format_string(reason)),
        Stmt::SetState { state } => format!("state <- {state}"),
        Stmt::Send {
            route,
            args,
            recipient,
            value,
        } => {
            let recipient = match recipient {
                Expr::Sender => "sender".to_string(),
                Expr::Ident(name) => name.clone(),
                other => format_expr(other, 0),
            };
            let args = if args.is_empty() {
                String::new()
            } else {
                let args: Vec<String> = args.iter().map(|arg| format_expr(arg, 0)).collect();
                format!("({})", args.join(", "))
            };
            match value {
                SendValue::NoValue => format!("send {route}{args} to {recipient}"),
                SendValue::Linear(expr) => format!(
                    "send {route}{args} to {recipient} <- {}",
                    format_expr(expr, 0)
                ),
                SendValue::Asset { asset, amount } => format!(
                    "send {route}{args} to {recipient} asset {asset}({})",
                    format_expr(amount, 0)
                ),
            }
        }
        Stmt::If { .. } => {
            let mut out = String::new();
            write_statements(&mut out, std::slice::from_ref(stmt), 0);
            out.trim_end().to_string()
        }
    }
}
