// SPDX-License-Identifier: GPL-3.0-only
//! Recursive-descent parser for MountyOS sh.
use super::ast::{BinOp, CallTarget, Expr, FSeg, Stmt, UnaryOp};
use super::lex::{lex, FTokenPart, Token};
use alloc::{boxed::Box, format, string::String, vec, vec::Vec};

const MAX_PARSE_DEPTH: usize = 32;

pub(super) struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    depth: usize,
}

impl Parser {
    pub(super) fn new(tokens: Vec<Token>) -> Self {
        Self::with_depth(tokens, 0)
    }

    fn with_depth(tokens: Vec<Token>, depth: usize) -> Self {
        Self {
            tokens,
            pos: 0,
            depth,
        }
    }

    fn enter(&mut self) -> Result<(), String> {
        if self.depth >= MAX_PARSE_DEPTH {
            return Err(String::from("expression nesting too deep"));
        }
        self.depth += 1;
        Ok(())
    }

    fn leave(&mut self) {
        self.depth -= 1;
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

    pub(super) fn parse_program(&mut self) -> Result<Vec<Stmt>, String> {
        let mut stmts = Vec::new();
        self.skip_seps();
        while self.peek().is_some() {
            stmts.push(self.parse_stmt()?);
            self.skip_seps();
        }
        Ok(stmts)
    }

    fn parse_block(&mut self) -> Result<Vec<Stmt>, String> {
        self.enter()?;
        self.skip_newlines();
        let res = (|| {
            self.expect(&Token::LBrace)?;
            let mut stmts = Vec::new();
            self.skip_seps();
            while !matches!(self.peek(), Some(Token::RBrace) | None) {
                stmts.push(self.parse_stmt()?);
                self.skip_seps();
            }
            self.expect(&Token::RBrace)?;
            Ok(stmts)
        })();
        self.leave();
        res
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
                        let param = self.expect_ident()?;
                        if params.iter().any(|p| p == &param) {
                            return Err(format!("duplicate parameter '{param}' in def '{name}'"));
                        }
                        params.push(param);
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
                        self.enter()?;
                        let nested = self.parse_stmt();
                        self.leave();
                        vec![nested?]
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
        self.parse_pipe()
    }

    fn parse_pipe(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_or()?;
        let mut stages = 0usize;
        while matches!(self.peek(), Some(Token::PipeGt)) {
            stages += 1;
            if self.depth + stages >= MAX_PARSE_DEPTH {
                return Err(String::from("expression nesting too deep"));
            }
            self.next();
            self.skip_newlines();
            let right = self.parse_or()?;
            match right {
                Expr::Call {
                    target,
                    args,
                    kwargs,
                } => {
                    left = Expr::Pipe {
                        input: Box::new(left),
                        target,
                        args,
                        kwargs,
                    };
                }
                _ => return Err(String::from("right-hand side of '|>' must be a call")),
            }
        }
        Ok(left)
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
        let mut count = 0usize;
        while matches!(self.peek(), Some(Token::Not)) {
            if self.depth + count >= MAX_PARSE_DEPTH {
                return Err(String::from("expression nesting too deep"));
            }
            self.next();
            count += 1;
        }
        let mut expr = self.parse_cmp()?;
        for _ in 0..count {
            expr = Expr::Unary(UnaryOp::Not, Box::new(expr));
        }
        Ok(expr)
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
        let mut count = 0usize;
        while matches!(self.peek(), Some(Token::Minus)) {
            if self.depth + count >= MAX_PARSE_DEPTH {
                return Err(String::from("expression nesting too deep"));
            }
            self.next();
            count += 1;
        }
        let mut expr = self.parse_postfix()?;
        for _ in 0..count {
            expr = Expr::Unary(UnaryOp::Neg, Box::new(expr));
        }
        Ok(expr)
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
                    if kwargs.iter().any(|(k, _)| k == &key) {
                        return Err(format!("duplicate keyword argument '{key}'"));
                    }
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
        self.enter()?;
        let res = match self.next() {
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
                            let mut sub = Parser::with_depth(toks, self.depth);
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
        };
        self.leave();
        res
    }
}
