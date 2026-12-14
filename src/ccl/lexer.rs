//! Lexer for the CCL text syntax.

use super::CclError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenKind {
    Ident(String),
    Number(u128),
    Str(String),
    Bytes(Vec<u8>),
    LBrace,
    RBrace,
    LParen,
    RParen,
    Comma,
    Colon,
    Pipe,
    Semi,
    Dot,
    At,
    Eq,
    Arrow,
    LeftArrow,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Bang,
    EqEq,
    NotEq,
    Lt,
    Le,
    Gt,
    Ge,
    AndAnd,
    OrOr,
    Eof,
}

impl TokenKind {
    pub fn describe(&self) -> String {
        match self {
            TokenKind::Ident(name) => format!("`{name}`"),
            TokenKind::Number(value) => format!("number `{value}`"),
            TokenKind::Str(_) => "string literal".to_string(),
            TokenKind::Bytes(_) => "bytes literal".to_string(),
            TokenKind::LBrace => "`{`".to_string(),
            TokenKind::RBrace => "`}`".to_string(),
            TokenKind::LParen => "`(`".to_string(),
            TokenKind::RParen => "`)`".to_string(),
            TokenKind::Comma => "`,`".to_string(),
            TokenKind::Colon => "`:`".to_string(),
            TokenKind::Pipe => "`|`".to_string(),
            TokenKind::Semi => "`;`".to_string(),
            TokenKind::Dot => "`.`".to_string(),
            TokenKind::At => "`@`".to_string(),
            TokenKind::Eq => "`=`".to_string(),
            TokenKind::Arrow => "`->`".to_string(),
            TokenKind::LeftArrow => "`<-`".to_string(),
            TokenKind::Plus => "`+`".to_string(),
            TokenKind::Minus => "`-`".to_string(),
            TokenKind::Star => "`*`".to_string(),
            TokenKind::Slash => "`/`".to_string(),
            TokenKind::Percent => "`%`".to_string(),
            TokenKind::Bang => "`!`".to_string(),
            TokenKind::EqEq => "`==`".to_string(),
            TokenKind::NotEq => "`!=`".to_string(),
            TokenKind::Lt => "`<`".to_string(),
            TokenKind::Le => "`<=`".to_string(),
            TokenKind::Gt => "`>`".to_string(),
            TokenKind::Ge => "`>=`".to_string(),
            TokenKind::AndAnd => "`&&`".to_string(),
            TokenKind::OrOr => "`||`".to_string(),
            TokenKind::Eof => "end of file".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub line: usize,
    pub col: usize,
}

struct Lexer<'a> {
    chars: Vec<char>,
    pos: usize,
    line: usize,
    col: usize,
    _source: &'a str,
}

impl<'a> Lexer<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            chars: source.chars().collect(),
            pos: 0,
            line: 1,
            col: 1,
            _source: source,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_next(&self) -> Option<char> {
        self.chars.get(self.pos + 1).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += 1;
        if ch == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(ch)
    }

    fn error<T>(&self, line: usize, col: usize, message: impl Into<String>) -> Result<T, CclError> {
        Err(CclError::new(line, col, message))
    }

    fn skip_whitespace_and_comments(&mut self) -> Result<(), CclError> {
        loop {
            match self.peek() {
                Some(ch) if ch.is_whitespace() => {
                    self.bump();
                }
                Some('/') if self.peek_next() == Some('/') => {
                    while let Some(ch) = self.peek() {
                        if ch == '\n' {
                            break;
                        }
                        self.bump();
                    }
                }
                Some('/') if self.peek_next() == Some('*') => {
                    let (line, col) = (self.line, self.col);
                    self.bump();
                    self.bump();
                    let mut closed = false;
                    while let Some(ch) = self.bump() {
                        if ch == '*' && self.peek() == Some('/') {
                            self.bump();
                            closed = true;
                            break;
                        }
                    }
                    if !closed {
                        return self.error(line, col, "unterminated block comment");
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    fn lex_string(&mut self, line: usize, col: usize) -> Result<String, CclError> {
        // Opening quote already consumed.
        let mut out = String::new();
        loop {
            match self.bump() {
                None => return self.error(line, col, "unterminated string literal"),
                Some('\n') => return self.error(line, col, "newline in string literal"),
                Some('"') => return Ok(out),
                Some('\\') => match self.bump() {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some('0') => out.push('\0'),
                    Some(other) => {
                        return self.error(
                            self.line,
                            self.col,
                            format!("unsupported escape sequence `\\{other}`"),
                        )
                    }
                    None => return self.error(line, col, "unterminated string literal"),
                },
                Some(ch) => out.push(ch),
            }
        }
    }

    fn lex_bytes(&mut self, line: usize, col: usize) -> Result<Vec<u8>, CclError> {
        let mut digits = String::new();
        loop {
            match self.bump() {
                None => return self.error(line, col, "unterminated bytes literal"),
                Some('\n') => return self.error(line, col, "newline in bytes literal"),
                Some('"') => break,
                Some(ch) if ch.is_ascii_hexdigit() => digits.push(ch),
                Some(other) => {
                    return self.error(
                        self.line,
                        self.col,
                        format!("bytes literal accepts hex digits only, found `{other}`"),
                    )
                }
            }
        }
        if !digits.len().is_multiple_of(2) {
            return self.error(
                line,
                col,
                "bytes literal must have an even number of hex digits",
            );
        }
        hex::decode(&digits).map_err(|_| CclError::new(line, col, "invalid hex in bytes literal"))
    }

    fn lex_number(&mut self, line: usize, col: usize) -> Result<u128, CclError> {
        let mut digits = String::new();
        while let Some(ch) = self.peek() {
            if ch.is_ascii_digit() {
                digits.push(ch);
                self.bump();
            } else if ch == '_' && digits.chars().last().is_some_and(|c| c.is_ascii_digit()) {
                self.bump();
            } else {
                break;
            }
        }
        if digits.is_empty() {
            return self.error(line, col, "invalid number literal");
        }
        digits.parse::<u128>().map_err(|_| {
            CclError::new(
                line,
                col,
                format!("integer literal `{digits}` does not fit in u128"),
            )
        })
    }
}

/// Tokenizes CCL source text, skipping whitespace and `//` / `/* */` comments.
pub fn lex(source: &str) -> Result<Vec<Token>, CclError> {
    let mut lexer = Lexer::new(source);
    let mut tokens = Vec::new();
    loop {
        lexer.skip_whitespace_and_comments()?;
        let (line, col) = (lexer.line, lexer.col);
        let Some(ch) = lexer.peek() else {
            tokens.push(Token {
                kind: TokenKind::Eof,
                line,
                col,
            });
            return Ok(tokens);
        };
        let kind = match ch {
            '{' => {
                lexer.bump();
                TokenKind::LBrace
            }
            '}' => {
                lexer.bump();
                TokenKind::RBrace
            }
            '(' => {
                lexer.bump();
                TokenKind::LParen
            }
            ')' => {
                lexer.bump();
                TokenKind::RParen
            }
            ',' => {
                lexer.bump();
                TokenKind::Comma
            }
            ':' => {
                lexer.bump();
                TokenKind::Colon
            }
            '|' => {
                lexer.bump();
                if lexer.peek() == Some('|') {
                    lexer.bump();
                    TokenKind::OrOr
                } else {
                    TokenKind::Pipe
                }
            }
            ';' => {
                lexer.bump();
                TokenKind::Semi
            }
            '.' => {
                lexer.bump();
                TokenKind::Dot
            }
            '@' => {
                lexer.bump();
                TokenKind::At
            }
            '+' => {
                lexer.bump();
                TokenKind::Plus
            }
            '*' => {
                lexer.bump();
                TokenKind::Star
            }
            '/' => {
                lexer.bump();
                TokenKind::Slash
            }
            '%' => {
                lexer.bump();
                TokenKind::Percent
            }
            '-' => {
                lexer.bump();
                if lexer.peek() == Some('>') {
                    lexer.bump();
                    TokenKind::Arrow
                } else {
                    TokenKind::Minus
                }
            }
            '=' => {
                lexer.bump();
                if lexer.peek() == Some('=') {
                    lexer.bump();
                    TokenKind::EqEq
                } else {
                    TokenKind::Eq
                }
            }
            '!' => {
                lexer.bump();
                if lexer.peek() == Some('=') {
                    lexer.bump();
                    TokenKind::NotEq
                } else {
                    TokenKind::Bang
                }
            }
            '<' => {
                lexer.bump();
                match lexer.peek() {
                    Some('=') => {
                        lexer.bump();
                        TokenKind::Le
                    }
                    Some('-') => {
                        lexer.bump();
                        TokenKind::LeftArrow
                    }
                    _ => TokenKind::Lt,
                }
            }
            '>' => {
                lexer.bump();
                if lexer.peek() == Some('=') {
                    lexer.bump();
                    TokenKind::Ge
                } else {
                    TokenKind::Gt
                }
            }
            '&' => {
                if lexer.peek_next() == Some('&') {
                    lexer.bump();
                    lexer.bump();
                    TokenKind::AndAnd
                } else {
                    return lexer.error(line, col, "unexpected `&` (logical `&&` is written `&&`)");
                }
            }
            '"' => {
                lexer.bump();
                let text = lexer.lex_string(line, col)?;
                TokenKind::Str(text)
            }
            ch if ch.is_ascii_digit() => {
                let value = lexer.lex_number(line, col)?;
                TokenKind::Number(value)
            }
            ch if ch.is_ascii_alphabetic() || ch == '_' => {
                if ch == 'b' && lexer.peek_next() == Some('"') {
                    lexer.bump();
                    lexer.bump();
                    let bytes = lexer.lex_bytes(line, col)?;
                    TokenKind::Bytes(bytes)
                } else {
                    let mut ident = String::new();
                    while let Some(ch) = lexer.peek() {
                        if ch.is_ascii_alphanumeric() || ch == '_' {
                            ident.push(ch);
                            lexer.bump();
                        } else {
                            break;
                        }
                    }
                    TokenKind::Ident(ident)
                }
            }
            other => {
                return lexer.error(line, col, format!("unexpected character `{other}`"));
            }
        };
        tokens.push(Token { kind, line, col });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexes_keywords_operators_literals_and_comments() {
        let tokens = lex(r#"
            // line comment
            handler transfer(to: Address, amount: u128) /* block
            comment */ in Open -> Released {
                let c = balances.take(sender, 1_000) // trailing
                send native to to <- c
                x == 1 && y != 2 -> 3 <= 4 >= 5 < 6 > 7
                b"0aFF" -3 !true
            }
            "#)
        .unwrap();
        let kinds: Vec<&TokenKind> = tokens.iter().map(|token| &token.kind).collect();
        assert!(kinds.contains(&&TokenKind::Number(1_000)));
        assert!(kinds.contains(&&TokenKind::Bytes(vec![0x0a, 0xff])));
        assert!(kinds.contains(&&TokenKind::Arrow));
        assert!(kinds.contains(&&TokenKind::LeftArrow));
        assert!(kinds.contains(&&TokenKind::AndAnd));
        assert!(kinds.contains(&&TokenKind::NotEq));
        assert!(kinds.contains(&&TokenKind::Le));
        assert!(kinds.contains(&&TokenKind::Ge));
        assert!(kinds.contains(&&TokenKind::Minus));
        assert!(kinds.contains(&&TokenKind::Bang));
        assert_eq!(tokens.last().unwrap().kind, TokenKind::Eof);
    }

    #[test]
    fn rejects_bad_literals_with_positions() {
        assert!(lex("let x = 99999999999999999999999999999999999999999999")
            .unwrap_err()
            .to_string()
            .contains("does not fit in u128"));
        assert!(lex("b\"abc\"")
            .unwrap_err()
            .to_string()
            .contains("even number"));
        assert!(lex("/* never closed")
            .unwrap_err()
            .to_string()
            .contains("unterminated block comment"));
        assert!(lex("\"unterminated")
            .unwrap_err()
            .to_string()
            .contains("unterminated string"));
        let error = lex("contract X {\n  #\n}").unwrap_err();
        assert!(error.to_string().starts_with("line 2:3:"), "{error}");
    }
}
