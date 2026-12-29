// SPDX-License-Identifier: GPL-3.0-only
//! Minimal expression-oriented shell language for MountyOS.
//! Host-testable with zero OS dependencies via the `Host` trait.
#![forbid(unsafe_code)]

use alloc::{
    boxed::Box,
    collections::BTreeMap,
    format,
    string::{String, ToString},
    vec,
    vec::Vec,
};
use core::fmt::Write as _;

const MAX_CALL_DEPTH: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputMode {
    Stream,
    Text,
    ExitCode,
    Both,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecOptions {
    pub output: OutputMode,
    pub ns: Option<u64>,
    pub stdin: Option<String>,
    pub stdout: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecResult {
    pub code: i64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatInfo {
    pub size: u64,
    pub is_dir: bool,
    pub mode: u8,
}

pub trait Host {
    fn write_out(&mut self, text: &str);
    fn ls(&mut self, path: &str) -> Result<Vec<String>, String>;
    fn read_file(&mut self, path: &str) -> Result<String, String>;
    fn write_file(&mut self, path: &str, data: &str) -> Result<(), String>;
    fn stat(&mut self, path: &str) -> Result<StatInfo, String>;
    fn mkdir(&mut self, path: &str) -> Result<(), String>;
    fn remove(&mut self, path: &str) -> Result<(), String>;
    fn ns_create(&mut self) -> Result<u64, String>;
    fn ns_clone(&mut self) -> Result<u64, String>;
    fn mount(&mut self, ns: u64, src: &str, dst: &str, mode: u8) -> Result<(), String>;
    fn unmount(&mut self, ns: u64, dst: &str) -> Result<(), String>;
    fn restrict(&mut self, ns: u64, dst: &str) -> Result<(), String>;
    fn close(&mut self, id: u64) -> Result<(), String>;
    fn ps(&mut self) -> Result<String, String>;
    fn kill(&mut self, pid: u64) -> Result<(), String>;
    fn prio(&mut self, pid: u64, level: u8) -> Result<(), String>;
    fn exec(
        &mut self,
        path: &str,
        args: &[String],
        opts: &ExecOptions,
    ) -> Result<ExecResult, String>;
    fn exit(&mut self, code: i32);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    None,
    Bool(bool),
    Int(i64),
    Str(String),
    List(Vec<Value>),
}

impl Value {
    pub fn truthy(&self) -> bool {
        match self {
            Value::None => false,
            Value::Bool(b) => *b,
            Value::Int(n) => *n != 0,
            Value::Str(s) => !s.is_empty(),
            Value::List(v) => !v.is_empty(),
        }
    }

    pub fn display_string(&self) -> String {
        match self {
            Value::None => String::from("none"),
            Value::Bool(b) => String::from(if *b { "true" } else { "false" }),
            Value::Int(n) => format!("{n}"),
            Value::Str(s) => s.clone(),
            Value::List(items) => {
                let mut out = String::from("[");
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    out.push_str(&item.repr_string());
                }
                out.push(']');
                out
            }
        }
    }

    pub fn repr_string(&self) -> String {
        match self {
            Value::Str(s) => {
                let mut out = String::from("\"");
                for c in s.chars() {
                    match c {
                        '\\' => out.push_str("\\\\"),
                        '"' => out.push_str("\\\""),
                        '\n' => out.push_str("\\n"),
                        '\r' => out.push_str("\\r"),
                        '\t' => out.push_str("\\t"),
                        other => out.push(other),
                    }
                }
                out.push('"');
                out
            }
            _ => self.display_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum FTokenPart {
    Lit(String),
    Expr(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Int(i64),
    Str(String),
    FStr(Vec<FTokenPart>),
    Ident(String),
    Path(String),
    Def,
    Return,
    If,
    Else,
    For,
    In,
    While,
    Loop,
    Break,
    Continue,
    True,
    False,
    None,
    And,
    Or,
    Not,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Eq,
    EqEq,
    BangEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Comma,
    Semi,
    Newline,
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn is_path_char(c: char) -> bool {
    !c.is_whitespace()
        && !matches!(
            c,
            '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';' | '"' | '#' | '='
        )
}

fn parse_string_escape(
    chars: &mut core::iter::Peekable<core::str::Chars<'_>>,
) -> Result<char, String> {
    match chars.next() {
        Some('n') => Ok('\n'),
        Some('r') => Ok('\r'),
        Some('t') => Ok('\t'),
        Some('\\') => Ok('\\'),
        Some('"') => Ok('"'),
        Some('0') => Ok('\0'),
        Some(c) => Err(format!("unknown escape \\{c}")),
        None => Err(String::from("unterminated string escape")),
    }
}

fn lex_string(chars: &mut core::iter::Peekable<core::str::Chars<'_>>) -> Result<String, String> {
    let mut out = String::new();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Ok(out),
            '\\' => out.push(parse_string_escape(chars)?),
            other => out.push(other),
        }
    }
    Err(String::from("unterminated string"))
}

fn lex_fstring(
    chars: &mut core::iter::Peekable<core::str::Chars<'_>>,
) -> Result<Vec<FTokenPart>, String> {
    let mut parts = Vec::new();
    let mut lit = String::new();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                if !lit.is_empty() {
                    parts.push(FTokenPart::Lit(lit));
                }
                return Ok(parts);
            }
            '\\' => lit.push(parse_string_escape(chars)?),
            '{' => {
                if chars.peek() == Some(&'{') {
                    chars.next();
                    lit.push('{');
                    continue;
                }
                if !lit.is_empty() {
                    parts.push(FTokenPart::Lit(core::mem::take(&mut lit)));
                }
                let mut expr = String::new();
                let mut depth = 1usize;
                let mut in_str = false;
                let mut esc = false;
                while let Some(ec) = chars.next() {
                    if in_str {
                        expr.push(ec);
                        if esc {
                            esc = false;
                        } else if ec == '\\' {
                            esc = true;
                        } else if ec == '"' {
                            in_str = false;
                        }
                        continue;
                    }
                    match ec {
                        '"' => {
                            in_str = true;
                            expr.push(ec);
                        }
                        '{' => {
                            depth += 1;
                            expr.push(ec);
                        }
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                            expr.push(ec);
                        }
                        other => expr.push(other),
                    }
                }
                if depth != 0 {
                    return Err(String::from("unterminated {expr} in f-string"));
                }
                parts.push(FTokenPart::Expr(expr));
            }
            '}' => {
                if chars.peek() == Some(&'}') {
                    chars.next();
                    lit.push('}');
                } else {
                    return Err(String::from("unmatched '}' in f-string"));
                }
            }
            other => lit.push(other),
        }
    }
    Err(String::from("unterminated f-string"))
}

fn lex(input: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let mut chars = input.chars().peekable();
    let mut prev_value = false;

    while let Some(&c) = chars.peek() {
        match c {
            ' ' | '\t' | '\r' => {
                chars.next();
            }
            '#' => {
                while let Some(ch) = chars.next() {
                    if ch == '\n' {
                        tokens.push(Token::Newline);
                        prev_value = false;
                        break;
                    }
                }
            }
            '\n' => {
                chars.next();
                tokens.push(Token::Newline);
                prev_value = false;
            }
            '"' => {
                chars.next();
                tokens.push(Token::Str(lex_string(&mut chars)?));
                prev_value = true;
            }
            '/' if !prev_value => {
                let mut path = String::new();
                while let Some(&pc) = chars.peek() {
                    if is_path_char(pc) {
                        path.push(pc);
                        chars.next();
                    } else {
                        break;
                    }
                }
                tokens.push(Token::Path(path));
                prev_value = true;
            }
            '/' => {
                chars.next();
                tokens.push(Token::Slash);
                prev_value = false;
            }
            '+' => {
                chars.next();
                tokens.push(Token::Plus);
                prev_value = false;
            }
            '-' => {
                chars.next();
                tokens.push(Token::Minus);
                prev_value = false;
            }
            '*' => {
                chars.next();
                tokens.push(Token::Star);
                prev_value = false;
            }
            '%' => {
                chars.next();
                tokens.push(Token::Percent);
                prev_value = false;
            }
            '(' => {
                chars.next();
                tokens.push(Token::LParen);
                prev_value = false;
            }
            ')' => {
                chars.next();
                tokens.push(Token::RParen);
                prev_value = true;
            }
            '[' => {
                chars.next();
                tokens.push(Token::LBracket);
                prev_value = false;
            }
            ']' => {
                chars.next();
                tokens.push(Token::RBracket);
                prev_value = true;
            }
            '{' => {
                chars.next();
                tokens.push(Token::LBrace);
                prev_value = false;
            }
            '}' => {
                chars.next();
                tokens.push(Token::RBrace);
                prev_value = false;
            }
            ',' => {
                chars.next();
                tokens.push(Token::Comma);
                prev_value = false;
            }
            ';' => {
                chars.next();
                tokens.push(Token::Semi);
                prev_value = false;
            }
            '=' => {
                chars.next();
                if chars.peek() == Some(&'=') {
                    chars.next();
                    tokens.push(Token::EqEq);
                } else {
                    tokens.push(Token::Eq);
                }
                prev_value = false;
            }
            '!' => {
                chars.next();
                if chars.peek() == Some(&'=') {
                    chars.next();
                    tokens.push(Token::BangEq);
                    prev_value = false;
                } else {
                    return Err(String::from("unexpected '!', use 'not' or '!='"));
                }
            }
            '<' => {
                chars.next();
                if chars.peek() == Some(&'=') {
                    chars.next();
                    tokens.push(Token::LtEq);
                } else {
                    tokens.push(Token::Lt);
                }
                prev_value = false;
            }
            '>' => {
                chars.next();
                if chars.peek() == Some(&'=') {
                    chars.next();
                    tokens.push(Token::GtEq);
                } else {
                    tokens.push(Token::Gt);
                }
                prev_value = false;
            }
            d if d.is_ascii_digit() => {
                let mut text = String::new();
                while let Some(&ch) = chars.peek() {
                    if ch.is_ascii_digit() {
                        text.push(ch);
                        chars.next();
                    } else {
                        break;
                    }
                }
                let value = text
                    .parse::<i64>()
                    .map_err(|_| format!("integer overflow: {text}"))?;
                tokens.push(Token::Int(value));
                prev_value = true;
            }
            ch if is_ident_start(ch) => {
                let mut ident = String::new();
                while let Some(&ic) = chars.peek() {
                    if is_ident_char(ic) {
                        ident.push(ic);
                        chars.next();
                    } else {
                        break;
                    }
                }
                if ident == "f" && chars.peek() == Some(&'"') {
                    chars.next();
                    tokens.push(Token::FStr(lex_fstring(&mut chars)?));
                    prev_value = true;
                    continue;
                }
                let (tok, is_val) = match ident.as_str() {
                    "def" => (Token::Def, false),
                    "return" => (Token::Return, false),
                    "if" => (Token::If, false),
                    "else" => (Token::Else, false),
                    "for" => (Token::For, false),
                    "in" => (Token::In, false),
                    "while" => (Token::While, false),
                    "loop" => (Token::Loop, false),
                    "break" => (Token::Break, false),
                    "continue" => (Token::Continue, false),
                    "true" => (Token::True, true),
                    "false" => (Token::False, true),
                    "none" => (Token::None, true),
                    "and" => (Token::And, false),
                    "or" => (Token::Or, false),
                    "not" => (Token::Not, false),
                    _ => (Token::Ident(ident), true),
                };
                tokens.push(tok);
                prev_value = is_val;
            }
            other => return Err(format!("unexpected character '{other}'")),
        }
    }
    Ok(tokens)
}

#[derive(Debug, Clone)]
enum FSeg {
    Lit(String),
    Expr(Expr),
}

#[derive(Debug, Clone)]
enum CallTarget {
    Name(String),
    Path(String),
}

#[derive(Debug, Clone, Copy)]
enum UnaryOp {
    Neg,
    Not,
}

#[derive(Debug, Clone, Copy)]
enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

#[derive(Debug, Clone)]
enum Expr {
    None,
    Bool(bool),
    Int(i64),
    Str(String),
    FStr(Vec<FSeg>),
    List(Vec<Expr>),
    Var(String),
    Index(Box<Expr>, Box<Expr>),
    Unary(UnaryOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Call {
        target: CallTarget,
        args: Vec<Expr>,
        kwargs: Vec<(String, Expr)>,
    },
}

#[derive(Debug, Clone)]
enum Stmt {
    Assign(String, Expr),
    Def {
        name: String,
        params: Vec<String>,
        body: Vec<Stmt>,
    },
    If {
        cond: Expr,
        then_branch: Vec<Stmt>,
        else_branch: Vec<Stmt>,
    },
    While {
        cond: Expr,
        body: Vec<Stmt>,
    },
    Loop {
        body: Vec<Stmt>,
    },
    For {
        var: String,
        iter: Expr,
        body: Vec<Stmt>,
    },
    Return(Option<Expr>),
    Break,
    Continue,
    Expr(Expr),
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn new(tokens: Vec<Token>) -> Self {
        Self { tokens, pos: 0 }
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn peek_at(&self, offset: usize) -> Option<&Token> {
        self.tokens.get(self.pos + offset)
    }

    fn next(&mut self) -> Option<Token> {
        let tok = self.tokens.get(self.pos)?.clone();
        self.pos += 1;
        Some(tok)
    }

    fn skip_seps(&mut self) {
        while matches!(self.peek(), Some(Token::Newline | Token::Semi)) {
            self.pos += 1;
        }
    }

    fn skip_newlines(&mut self) {
        while matches!(self.peek(), Some(Token::Newline)) {
            self.pos += 1;
        }
    }

    fn expect(&mut self, expected: &Token) -> Result<(), String> {
        match self.next() {
            Some(ref tok) if tok == expected => Ok(()),
            Some(other) => Err(format!("expected {expected:?}, got {other:?}")),
            None => Err(format!("expected {expected:?}, got end of input")),
        }
    }

    fn expect_ident(&mut self) -> Result<String, String> {
        match self.next() {
            Some(Token::Ident(name)) => Ok(name),
            Some(other) => Err(format!("expected identifier, got {other:?}")),
            None => Err(String::from("expected identifier, got end of input")),
        }
    }

    fn parse_program(&mut self) -> Result<Vec<Stmt>, String> {
        let mut stmts = Vec::new();
        self.skip_seps();
        while self.peek().is_some() {
            stmts.push(self.parse_stmt()?);
            self.skip_seps();
        }
        Ok(stmts)
    }

    fn parse_block(&mut self) -> Result<Vec<Stmt>, String> {
        self.skip_newlines();
        self.expect(&Token::LBrace)?;
        let mut stmts = Vec::new();
        self.skip_seps();
        while !matches!(self.peek(), Some(Token::RBrace) | None) {
            stmts.push(self.parse_stmt()?);
            self.skip_seps();
        }
        self.expect(&Token::RBrace)?;
        Ok(stmts)
    }

    fn parse_stmt(&mut self) -> Result<Stmt, String> {
        match self.peek() {
            Some(Token::Def) => {
                self.next();
                let name = self.expect_ident()?;
                self.expect(&Token::LParen)?;
                let mut params = Vec::new();
                self.skip_newlines();
                if !matches!(self.peek(), Some(Token::RParen)) {
                    loop {
                        params.push(self.expect_ident()?);
                        self.skip_newlines();
                        if matches!(self.peek(), Some(Token::Comma)) {
                            self.next();
                            self.skip_newlines();
                            if matches!(self.peek(), Some(Token::RParen)) {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                }
                self.expect(&Token::RParen)?;
                let body = self.parse_block()?;
                Ok(Stmt::Def { name, params, body })
            }
            Some(Token::If) => {
                self.next();
                let cond = self.parse_expr()?;
                let then_branch = self.parse_block()?;
                self.skip_newlines();
                let else_branch = if matches!(self.peek(), Some(Token::Else)) {
                    self.next();
                    if matches!(self.peek(), Some(Token::If)) {
                        vec![self.parse_stmt()?]
                    } else {
                        self.parse_block()?
                    }
                } else {
                    Vec::new()
                };
                Ok(Stmt::If {
                    cond,
                    then_branch,
                    else_branch,
                })
            }
            Some(Token::While) => {
                self.next();
                let cond = self.parse_expr()?;
                let body = self.parse_block()?;
                Ok(Stmt::While { cond, body })
            }
            Some(Token::Loop) => {
                self.next();
                let body = self.parse_block()?;
                Ok(Stmt::Loop { body })
            }
            Some(Token::For) => {
                self.next();
                let var = self.expect_ident()?;
                self.expect(&Token::In)?;
                let iter = self.parse_expr()?;
                let body = self.parse_block()?;
                Ok(Stmt::For { var, iter, body })
            }
            Some(Token::Return) => {
                self.next();
                if matches!(
                    self.peek(),
                    None | Some(Token::Newline | Token::Semi | Token::RBrace)
                ) {
                    Ok(Stmt::Return(None))
                } else {
                    Ok(Stmt::Return(Some(self.parse_expr()?)))
                }
            }
            Some(Token::Break) => {
                self.next();
                Ok(Stmt::Break)
            }
            Some(Token::Continue) => {
                self.next();
                Ok(Stmt::Continue)
            }
            Some(Token::Ident(_)) if matches!(self.peek_at(1), Some(Token::Eq)) => {
                let name = self.expect_ident()?;
                self.next();
                let expr = self.parse_expr()?;
                Ok(Stmt::Assign(name, expr))
            }
            _ => Ok(Stmt::Expr(self.parse_expr()?)),
        }
    }

    fn parse_expr(&mut self) -> Result<Expr, String> {
        self.parse_or()
    }

    fn parse_or(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_and()?;
        while matches!(self.peek(), Some(Token::Or)) {
            self.next();
            let right = self.parse_and()?;
            left = Expr::Binary(BinOp::Or, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_not()?;
        while matches!(self.peek(), Some(Token::And)) {
            self.next();
            let right = self.parse_not()?;
            left = Expr::Binary(BinOp::And, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_not(&mut self) -> Result<Expr, String> {
        if matches!(self.peek(), Some(Token::Not)) {
            self.next();
            let expr = self.parse_not()?;
            return Ok(Expr::Unary(UnaryOp::Not, Box::new(expr)));
        }
        self.parse_cmp()
    }

    fn parse_cmp(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_add()?;
        loop {
            let op = match self.peek() {
                Some(Token::EqEq) => BinOp::Eq,
                Some(Token::BangEq) => BinOp::Ne,
                Some(Token::Lt) => BinOp::Lt,
                Some(Token::LtEq) => BinOp::Le,
                Some(Token::Gt) => BinOp::Gt,
                Some(Token::GtEq) => BinOp::Ge,
                _ => break,
            };
            self.next();
            let right = self.parse_add()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_add(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_mul()?;
        loop {
            let op = match self.peek() {
                Some(Token::Plus) => BinOp::Add,
                Some(Token::Minus) => BinOp::Sub,
                _ => break,
            };
            self.next();
            let right = self.parse_mul()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_mul(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_unary()?;
        loop {
            let op = match self.peek() {
                Some(Token::Star) => BinOp::Mul,
                Some(Token::Slash) => BinOp::Div,
                Some(Token::Percent) => BinOp::Mod,
                _ => break,
            };
            self.next();
            let right = self.parse_unary()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr, String> {
        if matches!(self.peek(), Some(Token::Minus)) {
            self.next();
            let expr = self.parse_unary()?;
            return Ok(Expr::Unary(UnaryOp::Neg, Box::new(expr)));
        }
        self.parse_postfix()
    }

    fn parse_call_args(&mut self) -> Result<(Vec<Expr>, Vec<(String, Expr)>), String> {
        self.expect(&Token::LParen)?;
        let mut args = Vec::new();
        let mut kwargs = Vec::new();
        self.skip_newlines();
        if !matches!(self.peek(), Some(Token::RParen)) {
            loop {
                if matches!(self.peek(), Some(Token::Ident(_)))
                    && matches!(self.peek_at(1), Some(Token::Eq))
                {
                    let key = self.expect_ident()?;
                    self.next();
                    let val = self.parse_expr()?;
                    kwargs.push((key, val));
                } else {
                    if !kwargs.is_empty() {
                        return Err(String::from(
                            "positional argument cannot follow keyword argument",
                        ));
                    }
                    args.push(self.parse_expr()?);
                }
                self.skip_newlines();
                if matches!(self.peek(), Some(Token::Comma)) {
                    self.next();
                    self.skip_newlines();
                    if matches!(self.peek(), Some(Token::RParen)) {
                        break;
                    }
                } else {
                    break;
                }
            }
        }
        self.expect(&Token::RParen)?;
        Ok((args, kwargs))
    }

    fn parse_postfix(&mut self) -> Result<Expr, String> {
        let mut expr = self.parse_primary()?;
        while matches!(self.peek(), Some(Token::LBracket)) {
            self.next();
            let idx = self.parse_expr()?;
            self.expect(&Token::RBracket)?;
            expr = Expr::Index(Box::new(expr), Box::new(idx));
        }
        Ok(expr)
    }

    fn parse_primary(&mut self) -> Result<Expr, String> {
        match self.next() {
            Some(Token::None) => Ok(Expr::None),
            Some(Token::True) => Ok(Expr::Bool(true)),
            Some(Token::False) => Ok(Expr::Bool(false)),
            Some(Token::Int(n)) => Ok(Expr::Int(n)),
            Some(Token::Str(s)) => Ok(Expr::Str(s)),
            Some(Token::FStr(parts)) => {
                let mut segs = Vec::with_capacity(parts.len());
                for part in parts {
                    match part {
                        FTokenPart::Lit(s) => segs.push(FSeg::Lit(s)),
                        FTokenPart::Expr(src) => {
                            let toks = lex(&src)?;
                            let mut sub = Parser::new(toks);
                            let expr = sub.parse_expr()?;
                            sub.skip_seps();
                            if sub.peek().is_some() {
                                return Err(format!("trailing tokens in f-string: {src}"));
                            }
                            segs.push(FSeg::Expr(expr));
                        }
                    }
                }
                Ok(Expr::FStr(segs))
            }
            Some(Token::Path(p)) => {
                if matches!(self.peek(), Some(Token::LParen)) {
                    let (args, kwargs) = self.parse_call_args()?;
                    Ok(Expr::Call {
                        target: CallTarget::Path(p),
                        args,
                        kwargs,
                    })
                } else {
                    Ok(Expr::Str(p))
                }
            }
            Some(Token::Ident(name)) => {
                if matches!(self.peek(), Some(Token::LParen)) {
                    let (args, kwargs) = self.parse_call_args()?;
                    Ok(Expr::Call {
                        target: CallTarget::Name(name),
                        args,
                        kwargs,
                    })
                } else {
                    Ok(Expr::Var(name))
                }
            }
            Some(Token::LParen) => {
                let expr = self.parse_expr()?;
                self.expect(&Token::RParen)?;
                Ok(expr)
            }
            Some(Token::LBracket) => {
                let mut items = Vec::new();
                self.skip_newlines();
                if !matches!(self.peek(), Some(Token::RBracket)) {
                    loop {
                        items.push(self.parse_expr()?);
                        self.skip_newlines();
                        if matches!(self.peek(), Some(Token::Comma)) {
                            self.next();
                            self.skip_newlines();
                            if matches!(self.peek(), Some(Token::RBracket)) {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                }
                self.expect(&Token::RBracket)?;
                Ok(Expr::List(items))
            }
            Some(other) => Err(format!("unexpected token {other:?}")),
            None => Err(String::from("unexpected end of input")),
        }
    }
}

#[derive(Clone)]
struct Function {
    params: Vec<String>,
    body: Vec<Stmt>,
}

enum Flow {
    Normal(Value),
    Return(Value),
    Break,
    Continue,
}

pub fn needs_more_input(src: &str) -> bool {
    let mut brace = 0i32;
    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut in_str = false;
    let mut esc = false;
    let mut comment = false;
    for c in src.chars() {
        if comment {
            if c == '\n' {
                comment = false;
            }
            continue;
        }
        if in_str {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        match c {
            '#' => comment = true,
            '"' => in_str = true,
            '{' => brace += 1,
            '}' => brace -= 1,
            '(' => paren += 1,
            ')' => paren -= 1,
            '[' => bracket += 1,
            ']' => bracket -= 1,
            _ => (),
        }
    }
    brace > 0 || paren > 0 || bracket > 0
}

pub struct Shell<H: Host> {
    pub host: H,
    globals: BTreeMap<String, Value>,
    locals: Vec<BTreeMap<String, Value>>,
    funcs: BTreeMap<String, Function>,
    cwd: String,
    depth: usize,
}

impl<H: Host> Shell<H> {
    pub fn new(host: H) -> Self {
        let mut globals = BTreeMap::new();
        globals.insert(
            String::from("path"),
            Value::List(vec![Value::Str(String::from("/apps"))]),
        );
        Self {
            host,
            globals,
            locals: Vec::new(),
            funcs: BTreeMap::new(),
            cwd: String::from("/"),
            depth: 0,
        }
    }

    pub fn cwd(&self) -> &str {
        &self.cwd
    }

    pub fn eval_line(&mut self, input: &str, interactive: bool) -> Result<Value, String> {
        let tokens = lex(input)?;
        if tokens.is_empty() {
            return Ok(Value::None);
        }
        let mut parser = Parser::new(tokens);
        let stmts = parser.parse_program()?;
        let mut last = Value::None;
        for stmt in &stmts {
            let show_repl = interactive && matches!(stmt, Stmt::Expr(_));
            match self.exec_stmt(stmt)? {
                Flow::Normal(val) => {
                    if show_repl && val != Value::None {
                        let line = format!("{}\n", val.repr_string());
                        self.host.write_out(&line);
                    }
                    last = val;
                }
                Flow::Return(_) => return Err(String::from("'return' outside function")),
                Flow::Break => return Err(String::from("'break' outside loop")),
                Flow::Continue => return Err(String::from("'continue' outside loop")),
            }
        }
        Ok(last)
    }

    fn get_var(&self, name: &str) -> Option<Value> {
        if let Some(frame) = self.locals.last() {
            if let Some(v) = frame.get(name) {
                return Some(v.clone());
            }
        }
        self.globals.get(name).cloned()
    }

    fn set_var(&mut self, name: String, value: Value) {
        if let Some(frame) = self.locals.last_mut() {
            frame.insert(name, value);
        } else {
            self.globals.insert(name, value);
        }
    }

    fn resolve_path(&self, raw: &str) -> Result<String, String> {
        let mut parts: Vec<&str> = Vec::new();
        if !raw.starts_with('/') {
            for p in self.cwd.split('/').filter(|s| !s.is_empty()) {
                parts.push(p);
            }
        }
        for p in raw.split('/') {
            match p {
                "" | "." => (),
                ".." => {
                    parts.pop();
                }
                other => {
                    if other.contains('\0') {
                        return Err(String::from("invalid NUL in path"));
                    }
                    parts.push(other);
                }
            }
        }
        if parts.is_empty() {
            return Ok(String::from("/"));
        }
        let mut out = String::new();
        for p in parts {
            out.push('/');
            out.push_str(p);
        }
        Ok(out)
    }

    fn exec_block(&mut self, stmts: &[Stmt]) -> Result<Flow, String> {
        let mut last = Value::None;
        for stmt in stmts {
            match self.exec_stmt(stmt)? {
                Flow::Normal(v) => last = v,
                other => return Ok(other),
            }
        }
        Ok(Flow::Normal(last))
    }

    fn exec_stmt(&mut self, stmt: &Stmt) -> Result<Flow, String> {
        match stmt {
            Stmt::Assign(name, expr) => {
                let val = self.eval_expr(expr, false)?;
                self.set_var(name.clone(), val);
                Ok(Flow::Normal(Value::None))
            }
            Stmt::Def { name, params, body } => {
                self.funcs.insert(
                    name.clone(),
                    Function {
                        params: params.clone(),
                        body: body.clone(),
                    },
                );
                Ok(Flow::Normal(Value::None))
            }
            Stmt::If {
                cond,
                then_branch,
                else_branch,
            } => {
                if self.eval_expr(cond, false)?.truthy() {
                    self.exec_block(then_branch)
                } else {
                    self.exec_block(else_branch)
                }
            }
            Stmt::While { cond, body } => {
                while self.eval_expr(cond, false)?.truthy() {
                    match self.exec_block(body)? {
                        Flow::Normal(_) | Flow::Continue => (),
                        Flow::Break => break,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                    }
                }
                Ok(Flow::Normal(Value::None))
            }
            Stmt::Loop { body } => {
                loop {
                    match self.exec_block(body)? {
                        Flow::Normal(_) | Flow::Continue => (),
                        Flow::Break => break,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                    }
                }
                Ok(Flow::Normal(Value::None))
            }
            Stmt::For { var, iter, body } => {
                let items = match self.eval_expr(iter, false)? {
                    Value::List(items) => items,
                    Value::Str(s) => s.chars().map(|c| Value::Str(c.to_string())).collect(),
                    _ => return Err(String::from("for-loop expects a list or string")),
                };
                for item in items {
                    self.set_var(var.clone(), item);
                    match self.exec_block(body)? {
                        Flow::Normal(_) | Flow::Continue => (),
                        Flow::Break => break,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                    }
                }
                Ok(Flow::Normal(Value::None))
            }
            Stmt::Return(expr) => {
                let val = match expr {
                    Some(e) => self.eval_expr(e, false)?,
                    None => Value::None,
                };
                Ok(Flow::Return(val))
            }
            Stmt::Break => Ok(Flow::Break),
            Stmt::Continue => Ok(Flow::Continue),
            Stmt::Expr(expr) => Ok(Flow::Normal(self.eval_expr(expr, true)?)),
        }
    }

    fn eval_expr(&mut self, expr: &Expr, in_stmt: bool) -> Result<Value, String> {
        match expr {
            Expr::None => Ok(Value::None),
            Expr::Bool(b) => Ok(Value::Bool(*b)),
            Expr::Int(n) => Ok(Value::Int(*n)),
            Expr::Str(s) => Ok(Value::Str(s.clone())),
            Expr::FStr(segs) => {
                let mut out = String::new();
                for seg in segs {
                    match seg {
                        FSeg::Lit(s) => out.push_str(s),
                        FSeg::Expr(e) => {
                            let v = self.eval_expr(e, false)?;
                            out.push_str(&v.display_string());
                        }
                    }
                }
                Ok(Value::Str(out))
            }
            Expr::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(self.eval_expr(item, false)?);
                }
                Ok(Value::List(out))
            }
            Expr::Var(name) => self
                .get_var(name)
                .ok_or_else(|| format!("undefined variable '{name}'")),
            Expr::Index(base, idx) => {
                let container = self.eval_expr(base, false)?;
                let index = match self.eval_expr(idx, false)? {
                    Value::Int(n) => n,
                    _ => return Err(String::from("index must be an integer")),
                };
                match container {
                    Value::List(items) => {
                        let i = resolve_index(index, items.len())?;
                        Ok(items[i].clone())
                    }
                    Value::Str(s) => {
                        let chars: Vec<char> = s.chars().collect();
                        let i = resolve_index(index, chars.len())?;
                        Ok(Value::Str(chars[i].to_string()))
                    }
                    _ => Err(String::from("cannot index this value")),
                }
            }
            Expr::Unary(op, inner) => {
                let val = self.eval_expr(inner, false)?;
                match op {
                    UnaryOp::Neg => match val {
                        Value::Int(n) => n
                            .checked_neg()
                            .map(Value::Int)
                            .ok_or_else(|| String::from("integer overflow")),
                        _ => Err(String::from("unary '-' requires an integer")),
                    },
                    UnaryOp::Not => Ok(Value::Bool(!val.truthy())),
                }
            }
            Expr::Binary(op, lhs, rhs) => match op {
                BinOp::And => {
                    let left = self.eval_expr(lhs, false)?;
                    if !left.truthy() {
                        Ok(Value::Bool(false))
                    } else {
                        Ok(Value::Bool(self.eval_expr(rhs, false)?.truthy()))
                    }
                }
                BinOp::Or => {
                    let left = self.eval_expr(lhs, false)?;
                    if left.truthy() {
                        Ok(Value::Bool(true))
                    } else {
                        Ok(Value::Bool(self.eval_expr(rhs, false)?.truthy()))
                    }
                }
                _ => {
                    let left = self.eval_expr(lhs, false)?;
                    let right = self.eval_expr(rhs, false)?;
                    eval_binary(*op, left, right)
                }
            },
            Expr::Call {
                target,
                args,
                kwargs,
            } => self.eval_call(target, args, kwargs, in_stmt),
        }
    }

    fn eval_call(
        &mut self,
        target: &CallTarget,
        raw_args: &[Expr],
        raw_kwargs: &[(String, Expr)],
        in_stmt: bool,
    ) -> Result<Value, String> {
        let mut args = Vec::with_capacity(raw_args.len());
        for a in raw_args {
            args.push(self.eval_expr(a, false)?);
        }
        let mut kwargs = Vec::with_capacity(raw_kwargs.len());
        for (k, v) in raw_kwargs {
            kwargs.push((k.clone(), self.eval_expr(v, false)?));
        }

        match target {
            CallTarget::Path(path) => {
                let resolved = self.resolve_path(path)?;
                self.run_external(&resolved, &args, &kwargs, in_stmt)
            }
            CallTarget::Name(name) => {
                if let Some(func) = self.funcs.get(name).cloned() {
                    return self.call_user_func(name, &func, args, &kwargs);
                }
                if let Some(res) = self.try_builtin(name, &args, &kwargs, in_stmt)? {
                    return Ok(res);
                }
                if let Some(bin_path) = self.find_in_path(name) {
                    return self.run_external(&bin_path, &args, &kwargs, in_stmt);
                }
                Err(format!("unknown command or function '{name}'"))
            }
        }
    }

    fn call_user_func(
        &mut self,
        name: &str,
        func: &Function,
        args: Vec<Value>,
        kwargs: &[(String, Value)],
    ) -> Result<Value, String> {
        if self.depth >= MAX_CALL_DEPTH {
            return Err(String::from("maximum call depth exceeded"));
        }
        if args.len() > func.params.len() {
            return Err(format!(
                "{name}() takes at most {} argument(s), got {}",
                func.params.len(),
                args.len()
            ));
        }
        let mut frame = BTreeMap::new();
        for (param, val) in func.params.iter().zip(args) {
            frame.insert(param.clone(), val);
        }
        for (k, v) in kwargs {
            if !func.params.iter().any(|p| p == k) {
                return Err(format!("{name}() got unexpected keyword argument '{k}'"));
            }
            frame.insert(k.clone(), v.clone());
        }
        for param in &func.params {
            if !frame.contains_key(param) {
                return Err(format!("{name}() missing required argument '{param}'"));
            }
        }
        self.depth += 1;
        self.locals.push(frame);
        let flow = self.exec_block(&func.body);
        self.locals.pop();
        self.depth -= 1;
        match flow? {
            Flow::Normal(_) => Ok(Value::None),
            Flow::Return(v) => Ok(v),
            Flow::Break => Err(String::from("'break' outside loop")),
            Flow::Continue => Err(String::from("'continue' outside loop")),
        }
    }

    fn find_in_path(&mut self, name: &str) -> Option<String> {
        let dirs = match self.get_var("path") {
            Some(Value::List(items)) => items,
            _ => return None,
        };
        for item in dirs {
            let Value::Str(dir) = item else { continue };
            let base = dir.trim_end_matches('/');
            for candidate in [
                if base.is_empty() {
                    format!("/{name}")
                } else {
                    format!("{base}/{name}")
                },
                if base.is_empty() {
                    format!("/{name}/base/main")
                } else {
                    format!("{base}/{name}/base/main")
                },
            ] {
                if let Ok(st) = self.host.stat(&candidate) {
                    if !st.is_dir {
                        return Some(candidate);
                    }
                }
            }
        }
        None
    }

    fn parse_exec_options(
        &self,
        kwargs: &[(String, Value)],
        in_stmt: bool,
    ) -> Result<ExecOptions, String> {
        let mut output = if in_stmt {
            OutputMode::Stream
        } else {
            OutputMode::Text
        };
        let mut ns = None;
        let mut stdin = None;
        let mut stdout = None;
        for (k, v) in kwargs {
            match k.as_str() {
                "output" => match v {
                    Value::Str(s) if s == "exit-code" => output = OutputMode::ExitCode,
                    Value::Str(s) if s == "text" => output = OutputMode::Text,
                    Value::Str(s) if s == "both" => output = OutputMode::Both,
                    Value::Str(s) if s == "stream" => output = OutputMode::Stream,
                    _ => {
                        return Err(String::from(
                            "output must be \"exit-code\", \"text\", \"both\", or \"stream\"",
                        ))
                    }
                },
                "ns" => match v {
                    Value::Int(n) if *n >= 0 => ns = Some(*n as u64),
                    _ => return Err(String::from("ns must be a non-negative integer")),
                },
                "stdin" => match v {
                    Value::Str(p) => stdin = Some(self.resolve_path(p)?),
                    _ => return Err(String::from("stdin must be a path string")),
                },
                "stdout" => match v {
                    Value::Str(p) => stdout = Some(self.resolve_path(p)?),
                    _ => return Err(String::from("stdout must be a path string")),
                },
                other => return Err(format!("unknown keyword argument '{other}'")),
            }
        }
        Ok(ExecOptions {
            output,
            ns,
            stdin,
            stdout,
        })
    }

    fn run_external(
        &mut self,
        path: &str,
        args: &[Value],
        kwargs: &[(String, Value)],
        in_stmt: bool,
    ) -> Result<Value, String> {
        let opts = self.parse_exec_options(kwargs, in_stmt)?;
        let str_args: Vec<String> = args.iter().map(Value::display_string).collect();
        let res = self.host.exec(path, &str_args, &opts)?;
        Ok(match opts.output {
            OutputMode::Stream => Value::None,
            OutputMode::ExitCode => Value::Int(res.code),
            OutputMode::Text => Value::Str(res.text),
            OutputMode::Both => Value::List(vec![Value::Int(res.code), Value::Str(res.text)]),
        })
    }

    fn try_builtin(
        &mut self,
        name: &str,
        args: &[Value],
        kwargs: &[(String, Value)],
        in_stmt: bool,
    ) -> Result<Option<Value>, String> {
        let val = match name {
            "echo" | "print" => {
                let mut text = String::new();
                for arg in args {
                    text.push_str(&arg.display_string());
                }
                let mut output = OutputMode::Stream;
                for (k, v) in kwargs {
                    if k == "output" {
                        match v {
                            Value::Str(s) if s == "exit-code" => output = OutputMode::ExitCode,
                            Value::Str(s) if s == "text" => output = OutputMode::Text,
                            Value::Str(s) if s == "both" => output = OutputMode::Both,
                            Value::Str(s) if s == "stream" => output = OutputMode::Stream,
                            _ => return Err(String::from("invalid output mode")),
                        }
                    } else {
                        return Err(format!("{name}() unknown keyword '{k}'"));
                    }
                }
                match output {
                    OutputMode::Stream => {
                        text.push('\n');
                        self.host.write_out(&text);
                        Value::None
                    }
                    OutputMode::ExitCode => {
                        text.push('\n');
                        self.host.write_out(&text);
                        Value::Int(0)
                    }
                    OutputMode::Text => Value::Str(text),
                    OutputMode::Both => Value::List(vec![Value::Int(0), Value::Str(text)]),
                }
            }
            "len" => {
                check_no_kwargs(name, kwargs)?;
                if args.len() != 1 {
                    return Err(String::from("len() expects 1 argument"));
                }
                match &args[0] {
                    Value::List(v) => Value::Int(v.len() as i64),
                    Value::Str(s) => Value::Int(s.chars().count() as i64),
                    _ => return Err(String::from("len() expects a list or string")),
                }
            }
            "str" => {
                check_no_kwargs(name, kwargs)?;
                if args.len() != 1 {
                    return Err(String::from("str() expects 1 argument"));
                }
                Value::Str(args[0].display_string())
            }
            "int" => {
                check_no_kwargs(name, kwargs)?;
                if args.len() != 1 {
                    return Err(String::from("int() expects 1 argument"));
                }
                match &args[0] {
                    Value::Int(n) => Value::Int(*n),
                    Value::Bool(b) => Value::Int(i64::from(*b)),
                    Value::Str(s) => s
                        .trim()
                        .parse::<i64>()
                        .map(Value::Int)
                        .map_err(|_| format!("cannot parse integer '{s}'"))?,
                    _ => return Err(String::from("int() cannot convert this value")),
                }
            }
            "range" => {
                check_no_kwargs(name, kwargs)?;
                let (start, end) = match args {
                    [Value::Int(n)] => (0, *n),
                    [Value::Int(a), Value::Int(b)] => (*a, *b),
                    _ => return Err(String::from("range() expects (end) or (start, end)")),
                };
                let mut out = Vec::new();
                let mut cur = start;
                while cur < end {
                    out.push(Value::Int(cur));
                    cur += 1;
                }
                Value::List(out)
            }
            "pwd" => {
                check_no_kwargs(name, kwargs)?;
                Value::Str(self.cwd.clone())
            }
            "cd" => {
                check_no_kwargs(name, kwargs)?;
                let target = match args {
                    [] => String::from("/"),
                    [Value::Str(p)] => self.resolve_path(p)?,
                    _ => return Err(String::from("cd() expects 0 or 1 path string")),
                };
                let st = self.host.stat(&target)?;
                if !st.is_dir {
                    return Err(format!("not a directory: {target}"));
                }
                self.cwd = target;
                Value::None
            }
            "ls" => {
                check_no_kwargs(name, kwargs)?;
                let target = match args {
                    [] => self.cwd.clone(),
                    [Value::Str(p)] => self.resolve_path(p)?,
                    _ => return Err(String::from("ls() expects 0 or 1 path string")),
                };
                let names = self.host.ls(&target)?;
                Value::List(names.into_iter().map(Value::Str).collect())
            }
            "cat" | "read" => {
                check_no_kwargs(name, kwargs)?;
                let [Value::Str(p)] = args else {
                    return Err(format!("{name}() expects 1 path string"));
                };
                let path = self.resolve_path(p)?;
                let content = self.host.read_file(&path)?;
                if name == "cat" && in_stmt {
                    self.host.write_out(&content);
                    if !content.ends_with('\n') {
                        self.host.write_out("\n");
                    }
                    Value::None
                } else {
                    Value::Str(content)
                }
            }
            "write" => {
                check_no_kwargs(name, kwargs)?;
                let [Value::Str(p), data] = args else {
                    return Err(String::from("write() expects (path, data)"));
                };
                let path = self.resolve_path(p)?;
                self.host.write_file(&path, &data.display_string())?;
                Value::None
            }
            "stat" => {
                check_no_kwargs(name, kwargs)?;
                let [Value::Str(p)] = args else {
                    return Err(String::from("stat() expects 1 path string"));
                };
                let path = self.resolve_path(p)?;
                let st = self.host.stat(&path)?;
                let kind = if st.is_dir { "dir" } else { "file" };
                let mode = match st.mode {
                    0 => "read",
                    1 => "write",
                    2 => "ram",
                    _ => "?",
                };
                Value::Str(format!("{kind} size={} mode={mode}", st.size))
            }
            "mkdir" => {
                check_no_kwargs(name, kwargs)?;
                let [Value::Str(p)] = args else {
                    return Err(String::from("mkdir() expects 1 path string"));
                };
                let path = self.resolve_path(p)?;
                self.host.mkdir(&path)?;
                Value::None
            }
            "rm" => {
                check_no_kwargs(name, kwargs)?;
                let [Value::Str(p)] = args else {
                    return Err(String::from("rm() expects 1 path string"));
                };
                let path = self.resolve_path(p)?;
                self.host.remove(&path)?;
                Value::None
            }
            "ns_create" => {
                check_no_kwargs(name, kwargs)?;
                if !args.is_empty() {
                    return Err(String::from("ns_create() takes no arguments"));
                }
                Value::Int(self.host.ns_create()? as i64)
            }
            "ns_clone" => {
                check_no_kwargs(name, kwargs)?;
                if !args.is_empty() {
                    return Err(String::from("ns_clone() takes no arguments"));
                }
                Value::Int(self.host.ns_clone()? as i64)
            }
            "mount" => {
                let (src, dst, mut mode, mut ns) = match args {
                    [Value::Str(s), Value::Str(d)] => (s.as_str(), d.as_str(), 0u8, 0u64),
                    [Value::Str(s), Value::Str(d), m] => {
                        (s.as_str(), d.as_str(), parse_mode(m)?, 0)
                    }
                    _ => {
                        return Err(String::from(
                            "mount() expects (src, dst, [mode], mode=..., ns=...)",
                        ))
                    }
                };
                for (k, v) in kwargs {
                    match k.as_str() {
                        "mode" => mode = parse_mode(v)?,
                        "ns" => match v {
                            Value::Int(n) if *n >= 0 => ns = *n as u64,
                            _ => return Err(String::from("ns must be a non-negative integer")),
                        },
                        other => return Err(format!("mount() unknown keyword '{other}'")),
                    }
                }
                let src = self.resolve_path(src)?;
                let dst = self.resolve_path(dst)?;
                self.host.mount(ns, &src, &dst, mode)?;
                Value::None
            }
            "unmount" | "restrict" => {
                let [Value::Str(d)] = args else {
                    return Err(format!("{name}() expects (dst, ns=...)"));
                };
                let mut ns = 0u64;
                for (k, v) in kwargs {
                    if k == "ns" {
                        match v {
                            Value::Int(n) if *n >= 0 => ns = *n as u64,
                            _ => return Err(String::from("ns must be a non-negative integer")),
                        }
                    } else {
                        return Err(format!("{name}() unknown keyword '{k}'"));
                    }
                }
                let dst = self.resolve_path(d)?;
                if name == "unmount" {
                    self.host.unmount(ns, &dst)?;
                } else {
                    self.host.restrict(ns, &dst)?;
                }
                Value::None
            }
            "close" => {
                check_no_kwargs(name, kwargs)?;
                let [Value::Int(id)] = args else {
                    return Err(String::from("close() expects an integer namespace ID"));
                };
                if *id <= 0 {
                    return Err(String::from("close() expects a positive namespace ID"));
                }
                self.host.close(*id as u64)?;
                Value::None
            }
            "ps" => {
                check_no_kwargs(name, kwargs)?;
                let text = self.host.ps()?;
                if in_stmt {
                    self.host.write_out(&text);
                    Value::None
                } else {
                    Value::Str(text)
                }
            }
            "kill" => {
                check_no_kwargs(name, kwargs)?;
                let [Value::Int(pid)] = args else {
                    return Err(String::from("kill() expects an integer PID"));
                };
                if *pid <= 0 {
                    return Err(String::from("kill() expects a positive PID"));
                }
                self.host.kill(*pid as u64)?;
                Value::None
            }
            "prio" => {
                check_no_kwargs(name, kwargs)?;
                let [Value::Int(pid), Value::Int(level)] = args else {
                    return Err(String::from("prio() expects (pid, 1..8)"));
                };
                if *pid <= 0 || !(1..=8).contains(level) {
                    return Err(String::from("prio() expects positive pid and level 1..8"));
                }
                self.host.prio(*pid as u64, *level as u8)?;
                Value::None
            }
            "clear" => {
                check_no_kwargs(name, kwargs)?;
                if !args.is_empty() {
                    return Err(String::from("clear() takes no arguments"));
                }
                self.host.write_out("\x1b[2J\x1b[H");
                Value::None
            }
            "help" => {
                check_no_kwargs(name, kwargs)?;
                let mut msg = String::new();
                let _ = writeln!(msg, "MountyOS sh:");
                let _ = writeln!(
                    msg,
                    "  syntax: x = 1, def f(x) {{ return f\"hi {{x}}\" }}, if/else, for, while, loop"
                );
                let _ = writeln!(
                    msg,
                    "  calls:  echo(\"hi\"), /apps/echo(\"hi\", output=\"exit-code\")"
                );
                let _ = writeln!(
                    msg,
                    "  fs/ns:  ls, cd, pwd, cat, read, write, stat, mkdir, rm"
                );
                let _ = writeln!(
                    msg,
                    "          ns_create, ns_clone, mount, unmount, restrict, close"
                );
                let _ = writeln!(
                    msg,
                    "  proc:   ps, kill, prio, len, str, int, range, clear, exit"
                );
                self.host.write_out(&msg);
                Value::None
            }
            "exit" => {
                check_no_kwargs(name, kwargs)?;
                let code = match args {
                    [] => 0,
                    [Value::Int(n)] => *n as i32,
                    _ => return Err(String::from("exit() expects 0 or 1 integer")),
                };
                self.host.exit(code);
                Value::None
            }
            _ => return Ok(None),
        };
        Ok(Some(val))
    }
}

fn check_no_kwargs(name: &str, kwargs: &[(String, Value)]) -> Result<(), String> {
    if let Some((k, _)) = kwargs.first() {
        return Err(format!("{name}() got unexpected keyword argument '{k}'"));
    }
    Ok(())
}

fn parse_mode(val: &Value) -> Result<u8, String> {
    match val {
        Value::Int(0) | Value::Str(_) if matches!(val, Value::Int(0)) => Ok(0),
        Value::Int(1) => Ok(1),
        Value::Int(2) => Ok(2),
        Value::Str(s) if s == "read" || s == "r" => Ok(0),
        Value::Str(s) if s == "write" || s == "w" => Ok(1),
        Value::Str(s) if s == "ram" || s == "cow" => Ok(2),
        _ => Err(String::from(
            "mode must be \"read\", \"write\", \"ram\", or 0..2",
        )),
    }
}

fn resolve_index(index: i64, len: usize) -> Result<usize, String> {
    let i = if index < 0 {
        (len as i64) + index
    } else {
        index
    };
    if i < 0 || i as usize >= len {
        Err(format!("index {index} out of bounds for length {len}"))
    } else {
        Ok(i as usize)
    }
}

fn eval_binary(op: BinOp, left: Value, right: Value) -> Result<Value, String> {
    match op {
        BinOp::Eq => Ok(Value::Bool(left == right)),
        BinOp::Ne => Ok(Value::Bool(left != right)),
        BinOp::Add => match (left, right) {
            (Value::Int(a), Value::Int(b)) => a
                .checked_add(b)
                .map(Value::Int)
                .ok_or_else(|| String::from("integer overflow")),
            (Value::Str(mut a), Value::Str(b)) => {
                a.push_str(&b);
                Ok(Value::Str(a))
            }
            (Value::List(mut a), Value::List(mut b)) => {
                a.append(&mut b);
                Ok(Value::List(a))
            }
            _ => Err(String::from("unsupported operand types for '+'")),
        },
        BinOp::Sub => match (left, right) {
            (Value::Int(a), Value::Int(b)) => a
                .checked_sub(b)
                .map(Value::Int)
                .ok_or_else(|| String::from("integer overflow")),
            _ => Err(String::from("'-' requires integers")),
        },
        BinOp::Mul => match (left, right) {
            (Value::Int(a), Value::Int(b)) => a
                .checked_mul(b)
                .map(Value::Int)
                .ok_or_else(|| String::from("integer overflow")),
            _ => Err(String::from("'*' requires integers")),
        },
        BinOp::Div => match (left, right) {
            (Value::Int(_), Value::Int(0)) => Err(String::from("division by zero")),
            (Value::Int(a), Value::Int(b)) => a
                .checked_div(b)
                .map(Value::Int)
                .ok_or_else(|| String::from("integer overflow")),
            _ => Err(String::from("'/' requires integers")),
        },
        BinOp::Mod => match (left, right) {
            (Value::Int(_), Value::Int(0)) => Err(String::from("modulo by zero")),
            (Value::Int(a), Value::Int(b)) => a
                .checked_rem(b)
                .map(Value::Int)
                .ok_or_else(|| String::from("integer overflow")),
            _ => Err(String::from("'%' requires integers")),
        },
        BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => match (left, right) {
            (Value::Int(a), Value::Int(b)) => Ok(Value::Bool(match op {
                BinOp::Lt => a < b,
                BinOp::Le => a <= b,
                BinOp::Gt => a > b,
                BinOp::Ge => a >= b,
                _ => unreachable!(),
            })),
            (Value::Str(a), Value::Str(b)) => Ok(Value::Bool(match op {
                BinOp::Lt => a < b,
                BinOp::Le => a <= b,
                BinOp::Gt => a > b,
                BinOp::Ge => a >= b,
                _ => unreachable!(),
            })),
            _ => Err(String::from(
                "comparison requires two integers or two strings",
            )),
        },
        BinOp::And | BinOp::Or => unreachable!(),
    }
}
