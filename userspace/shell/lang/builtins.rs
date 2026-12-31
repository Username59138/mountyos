// SPDX-License-Identifier: GPL-3.0-only
//! Built-in shell commands for VFS, namespaces and processes.
use super::{Host, OutputMode, Shell, Value};
use alloc::{format, string::String, vec, vec::Vec};
use core::fmt::Write as _;

pub(super) const BUILTIN_NAMES: &[&str] = &[
    "cat",
    "cd",
    "clear",
    "close",
    "echo",
    "exit",
    "help",
    "int",
    "kill",
    "len",
    "ls",
    "mkdir",
    "mount",
    "ns_clone",
    "ns_create",
    "print",
    "prio",
    "ps",
    "pwd",
    "range",
    "read",
    "restrict",
    "rm",
    "source",
    "stat",
    "str",
    "unmount",
    "write",
];

pub(super) fn is_builtin(name: &str) -> bool {
    BUILTIN_NAMES.binary_search(&name).is_ok()
}

impl<H: Host> Shell<H> {
    pub(super) fn try_builtin(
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
                let mut output = if in_stmt {
                    OutputMode::Stream
                } else {
                    OutputMode::Text
                };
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
                const MAX_RANGE: i64 = 10_000;
                if end > start {
                    let count = end
                        .checked_sub(start)
                        .ok_or_else(|| String::from("range() size overflow"))?;
                    if count > MAX_RANGE {
                        return Err(format!("range() exceeds maximum of {MAX_RANGE} items"));
                    }
                }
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
                if !args.is_empty() {
                    return Err(String::from("pwd() takes no arguments"));
                }
                Value::Str(self.cwd.clone())
            }
            "cd" => {
                check_no_kwargs(name, kwargs)?;
                let target = match args {
                    [] => self.home.clone(),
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
            "source" => {
                check_no_kwargs(name, kwargs)?;
                let [Value::Str(p)] = args else {
                    return Err(String::from("source() expects 1 path string"));
                };
                let path = self.resolve_path(p)?;
                let content = self.host.read_file(&path)?;
                self.eval_script(&content)?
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
                if *id <= 0 || (*id as u64) >= (1u64 << 32) {
                    return Err(String::from(
                        "close() expects a valid positive namespace ID",
                    ));
                }
                self.host.close(*id as u64)?;
                Value::None
            }
            "ps" => {
                check_no_kwargs(name, kwargs)?;
                if !args.is_empty() {
                    return Err(String::from("ps() takes no arguments"));
                }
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
                if !args.is_empty() {
                    return Err(String::from("help() takes no arguments"));
                }
                let mut msg = String::new();
                let _ = writeln!(msg, "MountyOS sh:");
                let _ = writeln!(
                    msg,
                    "  syntax: x = 1, def f(x) {{ return f\"hi {{x}}\" }}, if/else, for, while, loop"
                );
                let _ = writeln!(
                    msg,
                    "  calls:  echo(\"hi\"), /apps/echo(\"hi\", output=\"exit-code\"), a() |> b()"
                );
                let _ = writeln!(
                    msg,
                    "  fs/ns:  ls, cd, pwd, cat, read, write, stat, mkdir, rm, source (~ = home)"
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
        Value::Int(0) => Ok(0),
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
