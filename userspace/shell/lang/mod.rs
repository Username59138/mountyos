// SPDX-License-Identifier: GPL-3.0-only
//! Minimal expression-oriented shell language for MountyOS.
//! Host-testable with zero OS dependencies via the `Host` trait.
#![forbid(unsafe_code)]

mod ast;
mod builtins;
mod complete;
mod lex;
mod parse;

pub use complete::{complete_line, Completion};

use alloc::{
    collections::BTreeMap,
    format,
    string::{String, ToString},
    vec,
    vec::Vec,
};
use ast::{BinOp, CallTarget, Expr, FSeg, Stmt, UnaryOp};
use lex::lex;
use parse::Parser;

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
    pub input: Option<String>,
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
    fn resolve_command(&mut self, name: &str, dirs: &[String]) -> Option<String>;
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
    pub(super) cwd: String,
    pub(super) home: String,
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
            home: String::from("/"),
            depth: 0,
        }
    }

    pub fn cwd(&self) -> &str {
        &self.cwd
    }

    pub fn set_home_and_cwd(&mut self, dir: &str) {
        if dir.starts_with('/') {
            self.cwd = String::from(dir);
            self.home = String::from(dir);
        }
    }

    pub fn set_args(&mut self, args: Vec<String>) {
        self.globals.insert(
            String::from("args"),
            Value::List(args.into_iter().map(Value::Str).collect()),
        );
    }

    pub(super) fn func_names(&self) -> Vec<String> {
        self.funcs.keys().cloned().collect()
    }

    pub(super) fn var_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.globals.keys().cloned().collect();
        if let Some(frame) = self.locals.last() {
            names.extend(frame.keys().cloned());
        }
        names
    }

    pub(super) fn path_dirs(&self) -> Vec<String> {
        match self.get_var("path") {
            Some(Value::List(items)) => items
                .into_iter()
                .filter_map(|v| match v {
                    Value::Str(s) => Some(s),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    pub fn eval_script(&mut self, input: &str) -> Result<Value, String> {
        if self.depth >= MAX_CALL_DEPTH {
            return Err(String::from("maximum call depth exceeded"));
        }
        self.depth += 1;
        let res = self.eval_line(input, false);
        self.depth -= 1;
        res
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

    pub fn resolve_path(&self, raw: &str) -> Result<String, String> {
        let mut parts: Vec<&str> = Vec::new();
        let rest = if raw == "~" {
            for p in self.home.split('/').filter(|s| !s.is_empty()) {
                parts.push(p);
            }
            ""
        } else if let Some(tail) = raw.strip_prefix("~/") {
            for p in self.home.split('/').filter(|s| !s.is_empty()) {
                parts.push(p);
            }
            tail
        } else if raw.starts_with('/') {
            raw
        } else {
            for p in self.cwd.split('/').filter(|s| !s.is_empty()) {
                parts.push(p);
            }
            raw
        };
        for p in rest.split('/') {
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
            Expr::Pipe {
                input,
                target,
                args,
                kwargs,
            } => self.eval_pipe(input, target, args, kwargs, in_stmt),
        }
    }

    fn eval_pipe(
        &mut self,
        input: &Expr,
        target: &CallTarget,
        raw_args: &[Expr],
        raw_kwargs: &[(String, Expr)],
        in_stmt: bool,
    ) -> Result<Value, String> {
        let piped = self.eval_expr(input, false)?;
        let mut args = Vec::with_capacity(raw_args.len() + 1);
        for a in raw_args {
            args.push(self.eval_expr(a, false)?);
        }
        let mut kwargs = Vec::with_capacity(raw_kwargs.len() + 1);
        for (k, v) in raw_kwargs {
            kwargs.push((k.clone(), self.eval_expr(v, false)?));
        }

        match target {
            CallTarget::Name(name) if self.funcs.contains_key(name) => {
                let func = self.funcs.get(name).cloned().unwrap();
                args.insert(0, piped);
                self.call_user_func(name, &func, args, &kwargs)
            }
            CallTarget::Name(name) if builtins::is_builtin(name) => {
                args.insert(0, piped);
                self.try_builtin(name, &args, &kwargs, in_stmt)?
                    .ok_or_else(|| format!("unknown command or function '{name}'"))
            }
            CallTarget::Path(path) => {
                let resolved = self.resolve_path(path)?;
                self.run_piped_external(&resolved, piped, &args, kwargs, in_stmt)
            }
            CallTarget::Name(name) => {
                if let Some(bin_path) = self.find_in_path(name) {
                    self.run_piped_external(&bin_path, piped, &args, kwargs, in_stmt)
                } else {
                    Err(format!("unknown command or function '{name}'"))
                }
            }
        }
    }

    fn run_piped_external(
        &mut self,
        path: &str,
        piped: Value,
        args: &[Value],
        mut kwargs: Vec<(String, Value)>,
        in_stmt: bool,
    ) -> Result<Value, String> {
        if kwargs.iter().any(|(k, _)| k == "input" || k == "stdin") {
            return Err(String::from(
                "piped call cannot also specify 'input' or 'stdin'",
            ));
        }
        let mut text = piped.display_string();
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        kwargs.push((String::from("input"), Value::Str(text)));
        self.run_external(path, args, &kwargs, in_stmt)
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
            if frame.contains_key(k) {
                return Err(format!("{name}() got multiple values for argument '{k}'"));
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
        let dirs = self.path_dirs();
        if dirs.is_empty() {
            return None;
        }
        self.host.resolve_command(name, &dirs)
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
        let mut input = None;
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
                "input" => input = Some(v.display_string()),
                "stdout" => match v {
                    Value::Str(p) => stdout = Some(self.resolve_path(p)?),
                    _ => return Err(String::from("stdout must be a path string")),
                },
                other => return Err(format!("unknown keyword argument '{other}'")),
            }
        }
        if stdin.is_some() && input.is_some() {
            return Err(String::from("cannot specify both stdin and input"));
        }
        Ok(ExecOptions {
            output,
            ns,
            stdin,
            input,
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
