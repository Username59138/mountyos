// SPDX-License-Identifier: GPL-3.0-only
extern crate alloc;

#[path = "../userspace/shell/lang/mod.rs"]
mod lang;

use lang::{
    complete_line, needs_more_input, Completion, ExecOptions, ExecResult, Host, OutputMode, Shell,
    StatInfo, Value,
};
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
        if self.dirs.contains(path) {
            return Err(format!("is a directory: {path}"));
        }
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

#[test]
fn tilde_expansion_and_source_builtin() {
    let mut host = MockHost::new();
    host.dirs.insert(String::from("/users"));
    host.dirs.insert(String::from("/users/bob"));
    host.dirs.insert(String::from("/users/bob/scripts"));
    host.files.insert(
        String::from("/users/bob/scripts/lib.msh"),
        String::from("def inc(n) { return n + 1 }\nmagic = 41\n"),
    );
    host.files.insert(
        String::from("/users/bob/self.msh"),
        String::from("source(\"~/self.msh\")\n"),
    );

    let mut sh = Shell::new(host);
    sh.set_home_and_cwd("/users/bob");
    assert_eq!(sh.resolve_path("~").unwrap(), "/users/bob");
    assert_eq!(
        sh.resolve_path("~/scripts/lib.msh").unwrap(),
        "/users/bob/scripts/lib.msh"
    );
    assert_eq!(sh.resolve_path("~/a/../b").unwrap(), "/users/bob/b");
    assert_eq!(sh.resolve_path("~other").unwrap(), "/users/bob/~other");

    sh.eval_line("cd(\"/tmp\")", false).unwrap();
    assert_eq!(sh.cwd(), "/tmp");
    sh.eval_line("cd(\"~/scripts\")", false).unwrap();
    assert_eq!(sh.cwd(), "/users/bob/scripts");

    sh.set_args(vec![String::from("arg1"), String::from("arg2")]);
    assert_eq!(
        sh.eval_script("args[0] + \":\" + args[1]").unwrap(),
        Value::Str(String::from("arg1:arg2"))
    );

    sh.eval_line("source(\"~/scripts/lib.msh\")", false)
        .unwrap();
    assert_eq!(sh.eval_line("inc(magic)", false).unwrap(), Value::Int(42));

    // Self-sourcing must hit MAX_SOURCE_DEPTH cleanly instead of overflowing the stack.
    assert!(sh.eval_line("source(\"~/self.msh\")", false).is_err());
    // Sourcing a directory must fail cleanly.
    assert!(sh.eval_line("source(\"/tmp\")", false).is_err());
}

#[test]
fn tab_completion_commands_paths_and_security() {
    let mut host = MockHost::new();
    host.dirs.insert(String::from("/users"));
    host.dirs.insert(String::from("/users/bob"));
    host.dirs.insert(String::from("/sys"));
    host.files.insert(String::from("/sys/time"), String::new());
    host.files
        .insert(String::from("/sys/uptime"), String::new());
    host.files
        .insert(String::from("/users/bob/notes.txt"), String::new());
    // Hostile filenames: quote injection, ANSI escape, multi-byte UTF-8, and bare-token break.
    host.files.insert(
        String::from("/users/bob/evil\"); orig(\"clear-password\"); #"),
        String::new(),
    );
    host.files
        .insert(String::from("/users/bob/ansi_\x1b[2K_a"), String::new());
    host.files
        .insert(String::from("/users/bob/café"), String::new());
    host.files
        .insert(String::from("/apps/bad;cmd"), String::new());

    let mut sh = Shell::new(host);
    sh.set_home_and_cwd("/users/bob");
    sh.eval_line("def my_helper() { return 1 }", false).unwrap();

    // Unique command completion (builtin, user function, /apps entry).
    assert_eq!(
        complete_line("sou", &mut sh),
        Completion::Unique {
            replace_len: 3,
            text: String::from("source"),
            is_dir: false,
        }
    );
    assert_eq!(
        complete_line("my_h", &mut sh),
        Completion::Unique {
            replace_len: 4,
            text: String::from("my_helper"),
            is_dir: false,
        }
    );
    assert_eq!(
        complete_line("gre", &mut sh),
        Completion::Unique {
            replace_len: 3,
            text: String::from("greet"),
            is_dir: false,
        }
    );
    // Malicious non-identifier filename in /apps must not be offered as a command.
    assert_eq!(complete_line("bad", &mut sh), Completion::None);

    // Common prefix completion for multiple builtins (`ns_create`, `ns_clone`).
    assert_eq!(
        complete_line("ns_", &mut sh),
        Completion::Common {
            replace_len: 3,
            prefix: String::from("ns_c"),
            matches: vec![String::from("ns_clone"), String::from("ns_create")],
        }
    );

    // Quoted path completion with `~` and directory detection.
    assert_eq!(
        complete_line("cat(\"~/not", &mut sh),
        Completion::Unique {
            replace_len: 5,
            text: String::from("~/notes.txt"),
            is_dir: false,
        }
    );
    assert_eq!(
        complete_line("ls(\"/sy", &mut sh),
        Completion::Unique {
            replace_len: 3,
            text: String::from("/sys"),
            is_dir: true,
        }
    );

    // Multiple leading slashes `//` must complete from `/`, not `cwd`.
    assert_eq!(
        complete_line("ls(\"//sy", &mut sh),
        Completion::Unique {
            replace_len: 4,
            text: String::from("//sys"),
            is_dir: true,
        }
    );

    // Quoted completion must escape `"` so untrusted filenames cannot break out of strings.
    assert_eq!(
        complete_line("cat(\"/users/bob/ev", &mut sh),
        Completion::Unique {
            replace_len: 13,
            text: String::from("/users/bob/evil\\\"); orig(\\\"clear-password\\\"); #"),
            is_dir: false,
        }
    );

    // Bare (unquoted) path completion must refuse filenames containing shell delimiters or quotes.
    assert_eq!(complete_line("/users/bob/ev", &mut sh), Completion::None);

    // Control characters (ANSI ESC) and non-ASCII filenames must not be spliced raw into ASCII buf.
    assert_eq!(
        complete_line("cat(\"/users/bob/ansi_", &mut sh),
        Completion::None
    );
    assert_eq!(
        complete_line("cat(\"/users/bob/caf", &mut sh),
        Completion::None
    );

    // Comments must suppress completion, while f-string `{...}` completes code.
    assert_eq!(complete_line("# \"/sy", &mut sh), Completion::None);
    assert_eq!(
        complete_line("f\"x={sou", &mut sh),
        Completion::Unique {
            replace_len: 3,
            text: String::from("source"),
            is_dir: false,
        }
    );

    // Bare path completion outside quotes.
    assert_eq!(
        complete_line("/apps/gr", &mut sh),
        Completion::Unique {
            replace_len: 8,
            text: String::from("/apps/greet"),
            is_dir: false,
        }
    );

    // Display sanitization strips ANSI escape sequences.
    assert_eq!(lang::sanitize_display("a\x1b[2Kb"), "a?[2Kb");
}
