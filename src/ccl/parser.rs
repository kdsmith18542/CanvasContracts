//! Recursive-descent parser for the CCL text syntax.

use super::ast::*;
use super::lexer::{lex, Token, TokenKind};
use super::CclError;

/// Parses CCL source text into a [`Contract`] syntax tree.
pub fn parse(source: &str) -> Result<Contract, CclError> {
    let tokens = lex(source)?;
    let mut parser = Parser { tokens, pos: 0 };
    let contract = parser.parse_contract()?;
    if !matches!(parser.peek_kind(), TokenKind::Eof) {
        let token = parser.peek();
        return Err(CclError::new(
            token.line,
            token.col,
            format!("unexpected text after contract: {}", token.kind.describe()),
        ));
    }
    Ok(contract)
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> &Token {
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    fn peek_kind(&self) -> &TokenKind {
        &self.peek().kind
    }

    fn bump(&mut self) -> Token {
        let token = self.peek().clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        token
    }

    fn error<T>(&self, message: impl Into<String>) -> Result<T, CclError> {
        let token = self.peek();
        Err(CclError::new(token.line, token.col, message))
    }

    fn is_ident(&self, name: &str) -> bool {
        matches!(self.peek_kind(), TokenKind::Ident(word) if word == name)
    }

    fn expect(&mut self, expected: TokenKind, label: &str) -> Result<(), CclError> {
        let token = self.bump();
        if token.kind == expected {
            Ok(())
        } else {
            Err(CclError::new(
                token.line,
                token.col,
                format!("expected {label}, found {}", token.kind.describe()),
            ))
        }
    }

    fn expect_ident(&mut self) -> Result<String, CclError> {
        let token = self.bump();
        match token.kind {
            TokenKind::Ident(name) => Ok(name),
            other => Err(CclError::new(
                token.line,
                token.col,
                format!("expected identifier, found {}", other.describe()),
            )),
        }
    }

    fn parse_contract(&mut self) -> Result<Contract, CclError> {
        let start = self.bump();
        if !matches!(&start.kind, TokenKind::Ident(word) if word == "contract") {
            return Err(CclError::new(
                start.line,
                start.col,
                format!("expected `contract`, found {}", start.kind.describe()),
            ));
        }
        let name = self.expect_ident()?;
        self.expect(TokenKind::LBrace, "`{`")?;
        let mut contract = Contract {
            name,
            assets: Vec::new(),
            roles: Vec::new(),
            states: Vec::new(),
            initial_state: None,
            storage: Vec::new(),
            invariants: Vec::new(),
            handlers: Vec::new(),
        };
        while !matches!(self.peek_kind(), TokenKind::RBrace) {
            if matches!(self.peek_kind(), TokenKind::Eof) {
                return self.error("unexpected end of file: missing `}` for contract");
            }
            let item_token = self.peek().clone();
            let keyword = self.expect_ident().map_err(|_| {
                CclError::new(
                    item_token.line,
                    item_token.col,
                    format!(
                        "expected contract item (asset, role, states, initial, storage, handler), found {}",
                        item_token.kind.describe()
                    ),
                )
            })?;
            match keyword.as_str() {
                "asset" => {
                    let asset_name = self.expect_ident()?;
                    self.expect(TokenKind::Colon, "`:`")?;
                    let unit = self.parse_type()?;
                    contract.assets.push(AssetDecl {
                        name: asset_name,
                        unit,
                    });
                }
                "role" => {
                    contract.roles.push(self.expect_ident()?);
                    while matches!(self.peek_kind(), TokenKind::Comma) {
                        self.bump();
                        contract.roles.push(self.expect_ident()?);
                    }
                }
                "states" => {
                    contract.states.push(self.expect_ident()?);
                    while matches!(self.peek_kind(), TokenKind::Pipe) {
                        self.bump();
                        contract.states.push(self.expect_ident()?);
                    }
                }
                "initial" => {
                    if contract.initial_state.is_some() {
                        return self.error("duplicate `initial` state declaration");
                    }
                    contract.initial_state = Some(self.expect_ident()?);
                }
                "storage" => {
                    self.expect(TokenKind::LBrace, "`{`")?;
                    while !matches!(self.peek_kind(), TokenKind::RBrace) {
                        if matches!(self.peek_kind(), TokenKind::Eof) {
                            return self.error("unexpected end of file: missing `}` for storage");
                        }
                        let field = self.expect_ident()?;
                        self.expect(TokenKind::Colon, "`:`")?;
                        let ty = self.parse_type()?;
                        contract.storage.push(StorageDecl { name: field, ty });
                        if matches!(self.peek_kind(), TokenKind::Comma | TokenKind::Semi) {
                            self.bump();
                        }
                    }
                    self.expect(TokenKind::RBrace, "`}`")?;
                }
                "invariant" => {
                    contract.invariants.push(self.parse_expr()?);
                }
                "handler" => {
                    contract.handlers.push(self.parse_handler()?);
                }
                other => {
                    return Err(CclError::new(
                        item_token.line,
                        item_token.col,
                        format!(
                            "unknown contract item `{other}` (expected asset, role, states, initial, storage, invariant or handler)"
                        ),
                    ));
                }
            }
        }
        self.expect(TokenKind::RBrace, "`}`")?;
        Ok(contract)
    }

    fn parse_handler(&mut self) -> Result<Handler, CclError> {
        let name = self.expect_ident()?;
        self.expect(TokenKind::LParen, "`(`")?;
        let mut params = Vec::new();
        if !matches!(self.peek_kind(), TokenKind::RParen) {
            loop {
                let param_name = self.expect_ident()?;
                self.expect(TokenKind::Colon, "`:`")?;
                let ty = self.parse_type()?;
                params.push(Param {
                    name: param_name,
                    ty,
                });
                if matches!(self.peek_kind(), TokenKind::Comma) {
                    self.bump();
                    if matches!(self.peek_kind(), TokenKind::RParen) {
                        break;
                    }
                } else {
                    break;
                }
            }
        }
        self.expect(TokenKind::RParen, "`)`")?;

        let mut in_state = None;
        let mut next_state = None;
        if self.is_ident("in") {
            self.bump();
            in_state = Some(self.expect_ident()?);
            if matches!(self.peek_kind(), TokenKind::Arrow) {
                self.bump();
                next_state = Some(self.expect_ident()?);
            }
        }

        let mut by: Option<CallerClause> = None;
        let mut uses: Option<Vec<EffectClause>> = None;
        let mut when_guard: Option<Expr> = None;
        let mut requires: Vec<Expr> = Vec::new();
        let mut ensures: Vec<Expr> = Vec::new();
        let mut limits: Vec<Limit> = Vec::new();
        loop {
            if self.is_ident("by") {
                if by.is_some() {
                    return self.error(format!("handler `{name}` has more than one `by` clause"));
                }
                self.bump();
                if self.is_ident("anyone") {
                    self.bump();
                    by = Some(CallerClause::Anyone);
                } else if self.is_ident("role") {
                    self.bump();
                    by = Some(CallerClause::Role(self.expect_ident()?));
                } else if self.is_ident("actor") {
                    self.bump();
                    by = Some(CallerClause::Actor(self.expect_ident()?));
                } else {
                    return self
                        .error("expected `anyone`, `role <Name>` or `actor <name>` after `by`");
                }
            } else if self.is_ident("uses") {
                if uses.is_some() {
                    return self.error(format!("handler `{name}` has more than one `uses` clause"));
                }
                self.bump();
                if matches!(self.peek_kind(), TokenKind::LBrace)
                    || self.is_ident("by")
                    || self.is_ident("when")
                    || self.is_ident("requires")
                    || self.is_ident("ensures")
                    || self.is_ident("limit")
                {
                    uses = Some(Vec::new());
                } else {
                    let mut effects = vec![self.parse_effect()?];
                    while matches!(self.peek_kind(), TokenKind::Comma) {
                        self.bump();
                        effects.push(self.parse_effect()?);
                    }
                    uses = Some(effects);
                }
            } else if self.is_ident("when") {
                if when_guard.is_some() {
                    return self.error(format!("handler `{name}` has more than one `when` clause"));
                }
                self.bump();
                when_guard = Some(self.parse_expr()?);
            } else if self.is_ident("requires") {
                self.bump();
                requires.push(self.parse_expr()?);
            } else if self.is_ident("ensures") {
                self.bump();
                ensures.push(self.parse_expr()?);
            } else if self.is_ident("limit") {
                self.bump();
                let clause = self.parse_expr()?;
                let Expr::Compare {
                    op: CmpOp::Le,
                    left,
                    right,
                } = clause
                else {
                    return self.error(
                        "`limit` clause must have the form `limit <expr> <= <bound> per call|day`",
                    );
                };
                if !self.is_ident("per") {
                    return self.error("`limit` clause must end with `per call` or `per day`");
                }
                self.bump();
                let period_token = self.peek().clone();
                let period_name = self.expect_ident()?;
                let period = match period_name.as_str() {
                    "call" => LimitPeriod::Call,
                    "day" => LimitPeriod::Day,
                    other => {
                        return Err(CclError::new(
                            period_token.line,
                            period_token.col,
                            format!(
                                "unknown limit period `{other}` (expected `per call` or `per day`)"
                            ),
                        ));
                    }
                };
                limits.push(Limit {
                    value: *left,
                    bound: *right,
                    period,
                });
            } else {
                break;
            }
        }

        if self.is_ident("invariant") {
            return self.error(
                "`invariant` is a contract-level storage clause; declare it outside handlers",
            );
        }

        let Some(by) = by else {
            return self.error(format!("handler `{name}` is missing a `by` clause"));
        };
        let Some(uses) = uses else {
            return self.error(format!("handler `{name}` is missing a `uses` clause"));
        };

        let body = self.parse_block()?;

        Ok(Handler {
            name,
            params,
            in_state,
            next_state,
            by,
            uses,
            when_guard,
            requires,
            ensures,
            limits,
            body,
        })
    }

    fn parse_effect(&mut self) -> Result<EffectClause, CclError> {
        let token = self.bump();
        let TokenKind::Ident(word) = token.kind else {
            return Err(CclError::new(
                token.line,
                token.col,
                format!(
                    "expected effect (read(x), write(x), send(route), emit(Event) or now), found {}",
                    token.kind.describe()
                ),
            ));
        };
        match word.as_str() {
            "now" => Ok(EffectClause::Now),
            "read" | "write" | "send" | "emit" => {
                self.expect(TokenKind::LParen, "`(`")?;
                let name = self.expect_ident()?;
                self.expect(TokenKind::RParen, "`)`")?;
                Ok(match word.as_str() {
                    "read" => EffectClause::Read(name),
                    "write" => EffectClause::Write(name),
                    "send" => EffectClause::Send(name),
                    _ => EffectClause::Emit(name),
                })
            }
            other => Err(CclError::new(
                token.line,
                token.col,
                format!(
                    "unknown effect `{other}` (expected read(x), write(x), send(route), emit(Event) or now)"
                ),
            )),
        }
    }

    fn parse_type(&mut self) -> Result<TypeExpr, CclError> {
        let token = self.bump();
        let TokenKind::Ident(name) = token.kind else {
            return Err(CclError::new(
                token.line,
                token.col,
                format!("expected type name, found {}", token.kind.describe()),
            ));
        };
        if name == "Address" {
            if matches!(self.peek_kind(), TokenKind::At) {
                self.bump();
                return Ok(TypeExpr::Address {
                    chain: Some(self.expect_ident()?),
                });
            }
            return Ok(TypeExpr::Address { chain: None });
        }
        if matches!(self.peek_kind(), TokenKind::Lt) {
            self.bump();
            let mut args = Vec::new();
            loop {
                if matches!(self.peek_kind(), TokenKind::Number(_)) {
                    let number_token = self.bump();
                    let TokenKind::Number(value) = number_token.kind else {
                        unreachable!()
                    };
                    let value = u32::try_from(value).map_err(|_| {
                        CclError::new(
                            number_token.line,
                            number_token.col,
                            "type argument does not fit in u32",
                        )
                    })?;
                    args.push(TypeArg::Nat(value));
                } else {
                    args.push(TypeArg::Type(self.parse_type()?));
                }
                if matches!(self.peek_kind(), TokenKind::Comma) {
                    self.bump();
                    continue;
                }
                break;
            }
            self.expect(TokenKind::Gt, "`>`")?;
            return Ok(TypeExpr::Generic { name, args });
        }
        Ok(TypeExpr::Named(name))
    }

    fn parse_block(&mut self) -> Result<Vec<Stmt>, CclError> {
        self.expect(TokenKind::LBrace, "`{`")?;
        let mut body = Vec::new();
        while !matches!(self.peek_kind(), TokenKind::RBrace) {
            if matches!(self.peek_kind(), TokenKind::Eof) {
                return self.error("unexpected end of file: missing `}`");
            }
            if matches!(self.peek_kind(), TokenKind::Semi) {
                self.bump();
                continue;
            }
            body.push(self.parse_stmt()?);
            if matches!(self.peek_kind(), TokenKind::Semi) {
                self.bump();
            }
        }
        self.expect(TokenKind::RBrace, "`}`")?;
        Ok(body)
    }

    fn parse_stmt(&mut self) -> Result<Stmt, CclError> {
        let token = self.peek().clone();
        let TokenKind::Ident(head) = token.kind.clone() else {
            return Err(CclError::new(
                token.line,
                token.col,
                format!(
                    "expected statement (`let`, `map.put`, `emit`, `return`, `revert`, `state <- <State>`, `if` or `send`), found {}",
                    token.kind.describe()
                ),
            ));
        };
        match head.as_str() {
            "let" => {
                self.bump();
                let name = self.expect_ident()?;
                self.expect(TokenKind::Eq, "`=`")?;
                let expr = self.parse_expr()?;
                Ok(Stmt::Let { name, expr })
            }
            "return" => {
                self.bump();
                let value = self.parse_expr()?;
                Ok(Stmt::Return { value })
            }
            "emit" => {
                self.bump();
                let event = self.expect_ident()?;
                self.expect(TokenKind::LParen, "`(`")?;
                let args = self.parse_args()?;
                Ok(Stmt::Emit { event, args })
            }
            "revert" => {
                self.bump();
                let token = self.bump();
                match token.kind {
                    TokenKind::Str(reason) => Ok(Stmt::Revert { reason }),
                    other => Err(CclError::new(
                        token.line,
                        token.col,
                        format!(
                            "revert reason must be a string literal, found {}",
                            other.describe()
                        ),
                    )),
                }
            }
            "state" => {
                // `state <- Next` sets typestate explicitly; `state.put(...)`
                // remains valid for a storage map named `state`.
                let next_is_dot = matches!(
                    self.tokens.get(self.pos + 1).map(|next| &next.kind),
                    Some(TokenKind::Dot)
                );
                if next_is_dot {
                    return self.parse_put_statement(&token);
                }
                self.bump();
                self.expect(TokenKind::LeftArrow, "`<-`")?;
                let state = self.expect_ident()?;
                Ok(Stmt::SetState { state })
            }
            "if" => {
                self.bump();
                let condition = self.parse_expr()?;
                let then_body = self.parse_block()?;
                if !self.is_ident("else") {
                    return self.error("expected `else { ... }` after `if` block");
                }
                self.bump();
                let else_body = self.parse_block()?;
                Ok(Stmt::If {
                    condition,
                    then_body,
                    else_body,
                })
            }
            "send" => {
                self.bump();
                let route = self.expect_ident()?;
                let mut args = Vec::new();
                let mut args_before_recipient = false;
                if matches!(self.peek_kind(), TokenKind::LParen) {
                    self.bump();
                    args = self.parse_args()?;
                    args_before_recipient = true;
                }
                if !self.is_ident("to") {
                    return self.error(
                        "expected `to` in `send <route>[(<args>)] to <recipient> [<- <asset expression> | asset <Asset>(<amount>)]`",
                    );
                }
                self.bump();
                let recipient = if self.is_ident("sender") {
                    self.bump();
                    Expr::Sender
                } else if let TokenKind::Str(text) = self.peek_kind().clone() {
                    self.bump();
                    Expr::Text(text)
                } else {
                    Expr::Ident(self.expect_ident()?)
                };
                if matches!(self.peek_kind(), TokenKind::LParen) {
                    if args_before_recipient {
                        return self.error(
                            "send arguments may be written either after the route or after the recipient, not both",
                        );
                    }
                    self.bump();
                    args = self.parse_args()?;
                }
                let value = if matches!(self.peek_kind(), TokenKind::LeftArrow) {
                    self.bump();
                    SendValue::Linear(self.parse_expr()?)
                } else if self.is_ident("asset") {
                    self.bump();
                    let asset = self.expect_ident()?;
                    self.expect(TokenKind::LParen, "`(`")?;
                    let amount = self.parse_expr()?;
                    self.expect(TokenKind::RParen, "`)`")?;
                    SendValue::Asset { asset, amount }
                } else {
                    SendValue::NoValue
                };
                Ok(Stmt::Send {
                    route,
                    args,
                    recipient,
                    value,
                })
            }
            _ => self.parse_put_statement(&token),
        }
    }

    fn parse_put_statement(&mut self, token: &Token) -> Result<Stmt, CclError> {
        let map = self.expect_ident()?;
        self.expect(TokenKind::Dot, "`.`")?;
        let method = self.expect_ident()?;
        if method != "put" {
            return Err(CclError::new(
                token.line,
                token.col,
                format!(
                    "unknown statement `{map}.{method}(...)`; only `map.put(key, value)` can be used as a statement"
                ),
            ));
        }
        self.expect(TokenKind::LParen, "`(`")?;
        let args = self.parse_args()?;
        if args.len() != 2 {
            return Err(CclError::new(
                token.line,
                token.col,
                format!("`{map}.put` expects 2 arguments (key, value)"),
            ));
        }
        let mut args = args.into_iter();
        let key = args.next().unwrap();
        let value = args.next().unwrap();
        Ok(Stmt::Put { map, key, value })
    }

    fn parse_args(&mut self) -> Result<Vec<Expr>, CclError> {
        let mut args = Vec::new();
        if matches!(self.peek_kind(), TokenKind::RParen) {
            self.bump();
            return Ok(args);
        }
        loop {
            args.push(self.parse_expr()?);
            if matches!(self.peek_kind(), TokenKind::Comma) {
                self.bump();
                continue;
            }
            break;
        }
        self.expect(TokenKind::RParen, "`)`")?;
        Ok(args)
    }

    fn parse_expr(&mut self) -> Result<Expr, CclError> {
        self.parse_or()
    }

    fn parse_or(&mut self) -> Result<Expr, CclError> {
        let mut left = self.parse_and()?;
        while matches!(self.peek_kind(), TokenKind::OrOr) {
            self.bump();
            let right = self.parse_and()?;
            left = Expr::Or {
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Expr, CclError> {
        let mut left = self.parse_comparison()?;
        while matches!(self.peek_kind(), TokenKind::AndAnd) {
            self.bump();
            let right = self.parse_comparison()?;
            left = Expr::And {
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_comparison(&mut self) -> Result<Expr, CclError> {
        let left = self.parse_additive()?;
        let op = match self.peek_kind() {
            TokenKind::EqEq => Some(CmpOp::Eq),
            TokenKind::NotEq => Some(CmpOp::Ne),
            TokenKind::Lt => Some(CmpOp::Lt),
            TokenKind::Le => Some(CmpOp::Le),
            TokenKind::Gt => Some(CmpOp::Gt),
            TokenKind::Ge => Some(CmpOp::Ge),
            _ => None,
        };
        let Some(op) = op else {
            return Ok(left);
        };
        self.bump();
        let right = self.parse_additive()?;
        if matches!(
            self.peek_kind(),
            TokenKind::EqEq
                | TokenKind::NotEq
                | TokenKind::Lt
                | TokenKind::Le
                | TokenKind::Gt
                | TokenKind::Ge
        ) {
            return self.error("comparison operators cannot be chained");
        }
        Ok(Expr::Compare {
            op,
            left: Box::new(left),
            right: Box::new(right),
        })
    }

    fn parse_additive(&mut self) -> Result<Expr, CclError> {
        let mut left = self.parse_multiplicative()?;
        loop {
            let op = match self.peek_kind() {
                TokenKind::Plus => BinOp::Add,
                TokenKind::Minus => BinOp::Sub,
                _ => break,
            };
            self.bump();
            let right = self.parse_multiplicative()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_multiplicative(&mut self) -> Result<Expr, CclError> {
        let mut left = self.parse_unary()?;
        loop {
            let op = match self.peek_kind() {
                TokenKind::Star => BinOp::Mul,
                TokenKind::Slash => BinOp::Div,
                TokenKind::Percent => BinOp::Rem,
                _ => break,
            };
            self.bump();
            let right = self.parse_unary()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr, CclError> {
        match self.peek_kind() {
            TokenKind::Bang => {
                self.bump();
                let operand = self.parse_unary()?;
                Ok(Expr::Not(Box::new(operand)))
            }
            TokenKind::Minus => {
                let minus = self.bump();
                let number_token = self.bump();
                let TokenKind::Number(value) = number_token.kind else {
                    return Err(CclError::new(
                        minus.line,
                        minus.col,
                        "unary `-` is only supported on integer literals",
                    ));
                };
                if value == 0 {
                    return Err(CclError::new(
                        minus.line,
                        minus.col,
                        "negative zero is not a valid literal",
                    ));
                }
                let signed = if value == (1u128 << 127) {
                    i128::MIN
                } else if value <= i128::MAX as u128 {
                    -(value as i128)
                } else {
                    return Err(CclError::new(
                        minus.line,
                        minus.col,
                        "negative integer literal does not fit in i128",
                    ));
                };
                Ok(Expr::Int(signed))
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Result<Expr, CclError> {
        let token = self.bump();
        match token.kind {
            TokenKind::Number(value) => Ok(Expr::UInt(value)),
            TokenKind::Str(text) => Ok(Expr::Text(text)),
            TokenKind::Bytes(bytes) => Ok(Expr::Bytes(bytes)),
            TokenKind::LParen => {
                if matches!(self.peek_kind(), TokenKind::RParen) {
                    self.bump();
                    return Ok(Expr::Unit);
                }
                let expr = self.parse_expr()?;
                self.expect(TokenKind::RParen, "`)`")?;
                Ok(expr)
            }
            TokenKind::Ident(name) => {
                if name == "true" {
                    return Ok(Expr::Bool(true));
                }
                if name == "false" {
                    return Ok(Expr::Bool(false));
                }
                if name == "sender" {
                    return Ok(Expr::Sender);
                }
                if name == "contract_id" {
                    return Ok(Expr::ContractId);
                }
                if name == "block_height" {
                    return Ok(Expr::BlockHeight);
                }
                if name == "now" {
                    return Ok(Expr::Now);
                }
                if name == "payment" {
                    return Ok(Expr::Payment);
                }
                if matches!(self.peek_kind(), TokenKind::Dot) {
                    self.bump();
                    let method = self.expect_ident()?;
                    self.expect(TokenKind::LParen, "`(`")?;
                    let args = self.parse_args()?;
                    return Ok(Expr::Call {
                        target: name,
                        method,
                        args,
                    });
                }
                if matches!(self.peek_kind(), TokenKind::LParen) {
                    if name == "sha256" {
                        self.bump();
                        let args = self.parse_args()?;
                        if args.len() != 1 {
                            return Err(CclError::new(
                                token.line,
                                token.col,
                                "`sha256` expects 1 argument".to_string(),
                            ));
                        }
                        let mut args = args.into_iter();
                        return Ok(Expr::Sha256(Box::new(args.next().unwrap())));
                    }
                    if name == "verify_signature" {
                        self.bump();
                        let args = self.parse_args()?;
                        if args.len() != 3 {
                            return Err(CclError::new(
                                token.line,
                                token.col,
                                "`verify_signature` expects 3 arguments (message, signature, public_key)"
                                    .to_string(),
                            ));
                        }
                        let mut args = args.into_iter();
                        return Ok(Expr::VerifySignature {
                            message: Box::new(args.next().unwrap()),
                            signature: Box::new(args.next().unwrap()),
                            public_key: Box::new(args.next().unwrap()),
                        });
                    }
                    if chrono_op_for_builtin(&name, String::new()).is_some() {
                        self.bump();
                        let mut args = self.parse_args()?;
                        let literal_last = name.starts_with("json_");
                        let takes_literal =
                            name.starts_with("json_") || name.starts_with("chrono_verify_");
                        let literal = if !takes_literal {
                            String::new()
                        } else {
                            let index = if literal_last {
                                args.len().checked_sub(1)
                            } else if args.is_empty() {
                                None
                            } else {
                                Some(0)
                            };
                            match index.map(|i| args.remove(i)) {
                                Some(Expr::Text(text)) => text,
                                _ => {
                                    let what = if literal_last {
                                        "the document and then the field name as a text literal"
                                    } else {
                                        "the trusted checkpoint signer (32-byte hex key) as a text literal first, then its operands"
                                    };
                                    return Err(CclError::new(
                                        token.line,
                                        token.col,
                                        format!("`{name}` expects {what}"),
                                    ));
                                }
                            }
                        };
                        let op =
                            chrono_op_for_builtin(&name, literal).expect("known chrono builtin");
                        if takes_literal && !literal_last && op.signer_bytes().is_none() {
                            return Err(CclError::new(
                                token.line,
                                token.col,
                                format!(
                                    "`{name}`: the signer must be a 32-byte ed25519 key in hex"
                                ),
                            ));
                        }
                        if args.len() != op.arity() {
                            return Err(CclError::new(
                                token.line,
                                token.col,
                                format!(
                                    "`{name}` expects {} operand(s), got {}",
                                    op.arity(),
                                    args.len()
                                ),
                            ));
                        }
                        return Ok(Expr::Chrono { op, args });
                    }
                    if let Some(returns) = ViewReturn::from_builtin(&name) {
                        self.bump();
                        let args = self.parse_args()?;
                        let mut args = args.into_iter();
                        let contract = args.next();
                        let method = match args.next() {
                            Some(Expr::Text(method)) if contract.is_some() => method,
                            _ => {
                                return Err(CclError::new(
                                    token.line,
                                    token.col,
                                    format!(
                                        "`{name}` expects a contract, a method name text literal and then the method's arguments"
                                    ),
                                ))
                            }
                        };
                        return Ok(Expr::View {
                            returns,
                            contract: Box::new(contract.unwrap()),
                            method,
                            args: args.collect(),
                        });
                    }
                    if name == "int" {
                        return self.parse_int_literal(token.line, token.col);
                    }
                    if name == "old" {
                        self.bump();
                        let args = self.parse_args()?;
                        if args.len() != 1 {
                            return Err(CclError::new(
                                token.line,
                                token.col,
                                "`old` expects 1 argument".to_string(),
                            ));
                        }
                        let mut args = args.into_iter();
                        return Ok(Expr::Old(Box::new(args.next().unwrap())));
                    }
                    return Err(CclError::new(
                        token.line,
                        token.col,
                        format!(
                            "bare call `{name}(...)` is not supported; use a method call such as `balances.take(...)` or `Coin.mint(cap, amount)` (only `sha256(x)`, `verify_signature(message, signature, public_key)`, `view_uint`/`view_int`/`view_bool(contract, \"method\", args...)`, `int(N)` and `old(x)` are built-in functions)"
                        ),
                    ));
                }
                Ok(Expr::Ident(name))
            }
            other => Err(CclError::new(
                token.line,
                token.col,
                format!("expected expression, found {}", other.describe()),
            )),
        }
    }

    fn parse_int_literal(&mut self, line: usize, col: usize) -> Result<Expr, CclError> {
        self.expect(TokenKind::LParen, "`(`")?;
        let negative = if matches!(self.peek_kind(), TokenKind::Minus) {
            self.bump();
            true
        } else {
            false
        };
        let number_token = self.bump();
        let TokenKind::Number(value) = number_token.kind else {
            return Err(CclError::new(
                number_token.line,
                number_token.col,
                format!(
                    "`int(...)` expects an integer literal, found {}",
                    number_token.kind.describe()
                ),
            ));
        };
        let signed = if negative {
            if value == 0 {
                return Err(CclError::new(
                    line,
                    col,
                    "negative zero is not a valid literal",
                ));
            }
            if value == (1u128 << 127) {
                i128::MIN
            } else if value <= i128::MAX as u128 {
                -(value as i128)
            } else {
                return Err(CclError::new(
                    line,
                    col,
                    "signed integer literal does not fit in i128",
                ));
            }
        } else if value <= i128::MAX as u128 {
            value as i128
        } else {
            return Err(CclError::new(
                line,
                col,
                "signed integer literal does not fit in i128",
            ));
        };
        self.expect(TokenKind::RParen, "`)`")?;
        Ok(Expr::Int(signed))
    }
}
