// SPDX-License-Identifier: GPL-3.0-only
//! Abstract syntax tree for MountyOS sh.
use alloc::{boxed::Box, string::String, vec::Vec};

#[derive(Debug, Clone)]
pub(super) enum FSeg {
    Lit(String),
    Expr(Expr),
}

#[derive(Debug, Clone)]
pub(super) enum CallTarget {
    Name(String),
    Path(String),
}

#[derive(Debug, Clone, Copy)]
pub(super) enum UnaryOp {
    Neg,
    Not,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum BinOp {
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
pub(super) enum Expr {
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
    Pipe {
        input: Box<Expr>,
        target: CallTarget,
        args: Vec<Expr>,
        kwargs: Vec<(String, Expr)>,
    },
}

#[derive(Debug, Clone)]
pub(super) enum Stmt {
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
