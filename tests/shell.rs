// SPDX-License-Identifier: GPL-3.0-only
extern crate alloc;

#[path = "../userspace/shell/lang/mod.rs"]
mod lang;

use lang::{needs_more_input, ExecOptions, ExecResult, Host, OutputMode, Shell, StatInfo, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct MockHost {
    out: String,
    dirs: BTreeSet<String>,
    files: BTreeMap<String, String>,
    execs: Vec<(String, Vec<String>, ExecOptions)>,
    exited: Option<i32>,
}

impl MockHost {
    fn new() -> Self {
        let mut h = Self::default();
        h.dirs.insert(String::from("/"));
        h.dirs.insert(String::from("/apps"));
        h.dirs.insert(String::from("/tmp"));
        h.files
            .insert(String::from("/apps/tool"), String::from("ELF"));
        h.files
            .insert(String::from("/apps/greet"), String::from("ELF"));
        h
    }
}

impl Host for MockHost {
    fn write_out(&mut self, text: &str) {
        self.out.push_str(text);
    }

    fn ls(&mut self, path: &str) -> Result<Vec<String>, String> {
        if !self.dirs.contains(path) {
            return Err(format!("not a dir: {path}"));
        }
        let prefix = if path == "/" {
            String::from("/")
        } else {
            format!("{path}/")
        };
        let mut out = BTreeSet::new();
        for p in self.dirs.iter().chain(self.files.keys()) {
            if let Some(rest) = p.strip_prefix(&prefix) {
                if !rest.is_empty() && !rest.contains('/') {
                    out.insert(rest.to_string());
                }
            }
        }
        Ok(out.into_iter().collect())
    }

    fn read_file(&mut self, path: &str) -> Result<String, String> {
        self.files
            .get(path)
            .cloned()
            .ok_or_else(|| format!("missing {path}"))
    }

    fn write_file(&mut self, path: &str, data: &str) -> Result<(), String> {
        self.files.insert(path.into(), data.into());
        Ok(())
    }

    fn stat(&mut self, path: &str) -> Result<StatInfo, String> {
        if self.dirs.contains(path) {
            return Ok(StatInfo {
                size: 0,
                is_dir: true,
                mode: 1,
            });
        }
        if let Some(f) = self.files.get(path) {
            return Ok(StatInfo {
                size: f.len() as u64,
                is_dir: false,
                mode: 1,
            });
        }
        Err(format!("ENOENT {path}"))
    }

    fn mkdir(&mut self, path: &str) -> Result<(), String> {
        self.dirs.insert(path.into());
        Ok(())
    }

    fn remove(&mut self, path: &str) -> Result<(), String> {
        self.files.remove(path);
        self.dirs.remove(path);
        Ok(())
    }

    fn ns_create(&mut self) -> Result<u64, String> {
        Ok(1)
    }

    fn ns_clone(&mut self) -> Result<u64, String> {
        Ok(2)
    }

    fn mount(&mut self, _: u64, _: &str, _: &str, _: u8) -> Result<(), String> {
        Ok(())
    }

    fn unmount(&mut self, _: u64, _: &str) -> Result<(), String> {
        Ok(())
    }

    fn restrict(&mut self, _: u64, _: &str) -> Result<(), String> {
        Ok(())
    }

    fn close(&mut self, _: u64) -> Result<(), String> {
        Ok(())
    }

    fn ps(&mut self) -> Result<String, String> {
        Ok(String::from("pid=1 parent=0\n"))
    }

    fn kill(&mut self, _: u64) -> Result<(), String> {
        Ok(())
    }

    fn prio(&mut self, _: u64, _: u8) -> Result<(), String> {
        Ok(())
    }

    fn resolve_command(&mut self, name: &str, dirs: &[String]) -> Option<String> {
        for dir in dirs {
            let base = dir.trim_end_matches('/');
            let candidate = format!("{base}/{name}");
            if self.files.contains_key(&candidate) || self.dirs.contains(&candidate) {
                return Some(candidate);
            }
        }
        None
    }

    fn exec(
        &mut self,
        path: &str,
        args: &[String],
        opts: &ExecOptions,
    ) -> Result<ExecResult, String> {
        self.execs.push((path.into(), args.to_vec(), opts.clone()));
        let joined = args.join("");
        if opts.output == OutputMode::Stream {
            self.out.push_str(&joined);
            self.out.push('\n');
        }
        let code = if args.first().map(String::as_str) == Some("--fail") {
            7
        } else {
            0
        };
        Ok(ExecResult { code, text: joined })
    }

    fn exit(&mut self, code: i32) {
        self.exited = Some(code);
    }
}

#[test]
fn variables_echo_fstrings_and_def_functions() {
    let mut sh = Shell::new(MockHost::new());
    sh.eval_line(
        r#"
        to_hello = "world"
        echo("Hello, ", to_hello, "!")
        def hello(x) { return f"Hello, {x}!" }
        echo(hello("MountyOS"))
        a = 2
        b = 3
        echo(f"{a} + {b} = {a + b} {{ok}}")
        "#,
        false,
    )
    .unwrap();
    assert_eq!(
        sh.host.out,
        "Hello, world!\nHello, MountyOS!\n2 + 3 = 5 {ok}\n"
    );
}

#[test]
fn loops_for_while_loop_break_continue_and_recursion() {
    let mut sh = Shell::new(MockHost::new());
    let val = sh
        .eval_line(
            r#"
            total = 0
            for x in [1, 2, 3, 4] {
                total = total + x
            }
            i = 0
            while i < 5 {
                i = i + 1
                if i == 3 { continue }
                total = total + i
            }
            k = 0
            loop {
                k = k + 1
                if k == 4 { break }
            }
            def fact(n) {
                if n <= 1 { return 1 }
                return n * fact(n - 1)
            }
            total + k + fact(5)
            "#,
            false,
        )
        .unwrap();
    // total: (1+2+3+4)=10 + (1+2+4+5)=12 => 22; k=4; fact(5)=120 => 146
    assert_eq!(val, Value::Int(146));
}

#[test]
fn path_calls_versus_division_and_output_modes() {
    let mut sh = Shell::new(MockHost::new());
    let val = sh
        .eval_line(
            r#"
            q = 20 / 4
            /apps/greet("Hi")
            s = /apps/greet("A", "B")
            rc = tool("--fail", output="exit-code")
            both = /apps/tool("--fail", output="both", ns=1, stdout="/tmp/out")
            [q, s, rc, both]
            "#,
            false,
        )
        .unwrap();
    assert_eq!(
        val,
        Value::List(vec![
            Value::Int(5),
            Value::Str(String::from("AB")),
            Value::Int(7),
            Value::List(vec![Value::Int(7), Value::Str(String::from("--fail"))]),
        ])
    );
    assert_eq!(sh.host.out, "Hi\n");
    assert_eq!(sh.host.execs.len(), 4);
    assert_eq!(sh.host.execs[0].0, "/apps/greet");
    assert_eq!(sh.host.execs[0].2.output, OutputMode::Stream);
    assert_eq!(sh.host.execs[1].2.output, OutputMode::Text);
    assert_eq!(sh.host.execs[2].0, "/apps/tool");
    assert_eq!(sh.host.execs[2].2.output, OutputMode::ExitCode);
    assert_eq!(sh.host.execs[3].2.ns, Some(1));
    assert_eq!(sh.host.execs[3].2.stdout.as_deref(), Some("/tmp/out"));

    sh.eval_line(r#"tool("pat", input="line1\nline2")"#, false)
        .unwrap();
    assert_eq!(sh.host.execs[4].2.input.as_deref(), Some("line1\nline2"));
    assert!(sh
        .eval_line(r#"tool("pat", stdin="/tmp/a", input="x")"#, false)
        .is_err());
}

#[test]
fn repl_autoprints_expressions_and_detects_multiline() {
    assert!(needs_more_input("def f(x) {"));
    assert!(!needs_more_input("def f(x) { return x }"));
    assert!(!needs_more_input("echo(\"{\")"));

    let mut sh = Shell::new(MockHost::new());
    sh.set_home_and_cwd("/tmp");
    assert_eq!(sh.cwd(), "/tmp");
    sh.eval_line("2 + 2", true).unwrap();
    sh.eval_line("ls(\"/\")", true).unwrap();
    sh.eval_line("x = 10", true).unwrap();
    sh.eval_line("cd(\"/apps\")", false).unwrap();
    assert_eq!(sh.cwd(), "/apps");
    sh.eval_line("cd()", false).unwrap();
    assert_eq!(sh.cwd(), "/tmp");
    assert_eq!(sh.host.out, "4\n[\"apps\", \"tmp\"]\n");
    sh.host.out.clear();
    sh.eval_line("clear()", false).unwrap();
    assert_eq!(sh.host.out, "\x1b[2J\x1b[H");
}

#[test]
fn rejects_deep_nesting_huge_range_and_extra_builtin_args() {
    let mut sh = Shell::new(MockHost::new());
    let deep = format!("{}1{}", "(".repeat(40), ")".repeat(40));
    assert!(sh.eval_line(&deep, false).is_err());

    let deep_blocks = format!("{}{}", "if true { ".repeat(40), "}".repeat(40));
    assert!(sh.eval_line(&deep_blocks, false).is_err());

    assert!(sh.eval_line("range(0, 1000000)", false).is_err());
    assert!(sh.eval_line("pwd(1)", false).is_err());
    assert!(sh.eval_line("ps(1)", false).is_err());
    assert!(sh.eval_line("help(1)", false).is_err());

    // Deep unary/not/else-if chains must fail cleanly instead of overflowing the stack.
    let deep_not = format!("{}true", "not ".repeat(40));
    assert!(sh.eval_line(&deep_not, false).is_err());
    let deep_neg = format!("{}1", "-".repeat(40));
    assert!(sh.eval_line(&deep_neg, false).is_err());
    let mut deep_elif = String::from("if false { 1 }");
    for _ in 0..40 {
        deep_elif.push_str(" else if false { 1 }");
    }
    assert!(sh.eval_line(&deep_elif, false).is_err());

    // Duplicate parameters/kwargs and closing FD_BASE descriptors must be rejected.
    assert!(sh.eval_line("def dup(x, x) { return x }", false).is_err());
    assert!(sh
        .eval_line("def f(x) { return x }; f(1, x=2)", false)
        .is_err());
    assert!(sh
        .eval_line("echo(\"a\", output=\"text\", output=\"stream\")", false)
        .is_err());
    assert!(sh.eval_line("close(4294967296)", false).is_err());
}
