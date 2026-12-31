// SPDX-License-Identifier: GPL-3.0-only
//! Interactive non-POSIX shell for MountyOS.
#![no_std]
#![no_main]

extern crate alloc;

mod lang;

use alloc::{format, string::String, vec::Vec};
use core::fmt::Write as _;
use lang::{complete_line, Completion, ExecOptions, ExecResult, Host, OutputMode, Shell, StatInfo};
use libmounty::{
    abi,
    args::Args,
    io::{self, Fd},
    sys, Heap, MountMode,
};
use libmpm::{self, run::read_fd_all, OutputMode as MpmOutput, RunOptions};

#[global_allocator]
static ALLOC: Heap = Heap::new();

struct OsHost {
    stdout: Fd,
}

impl OsHost {
    fn new(stdout: Fd) -> Self {
        Self { stdout }
    }
}

fn fmt_err(op: &str, code: isize) -> String {
    format!("{op}: {} ({code})", io::err_name(code))
}

impl Host for OsHost {
    fn write_out(&mut self, text: &str) {
        let _ = self.stdout.write_all(text.as_bytes());
    }

    fn ls(&mut self, path: &str) -> Result<Vec<String>, String> {
        let st = sys::stat(path).map_err(|e| fmt_err("stat", e))?;
        if st.kind != abi::DIR {
            return Err(format!("not a directory: {path}"));
        }
        let fd = Fd::open(path, false).map_err(|e| fmt_err("open", e))?;
        let raw = read_fd_all(&fd).map_err(|e| fmt_err("read", e))?;
        let mut names = Vec::new();
        for part in raw.split(|&b| b == 0) {
            if part.is_empty() {
                continue;
            }
            names.push(String::from_utf8_lossy(part).into_owned());
        }
        Ok(names)
    }

    fn read_file(&mut self, path: &str) -> Result<String, String> {
        let st = sys::stat(path).map_err(|e| fmt_err("stat", e))?;
        if st.kind == abi::DIR {
            return Err(fmt_err("read", abi::EISDIR));
        }
        let fd = Fd::open(path, false).map_err(|e| fmt_err("open", e))?;
        let raw = read_fd_all(&fd).map_err(|e| fmt_err("read", e))?;
        Ok(String::from_utf8_lossy(&raw).into_owned())
    }

    fn write_file(&mut self, path: &str, data: &str) -> Result<(), String> {
        let fd = match sys::remove(path) {
            Ok(()) | Err(abi::ENOENT) => Fd::open(path, true),
            Err(abi::EBUSY | abi::EACCES) => {
                if let Ok(st) = sys::stat(path) {
                    if st.mode == 0 {
                        return Err(fmt_err("open", abi::EACCES));
                    }
                }
                Fd::open(path, false)
            }
            Err(e) => return Err(fmt_err("remove", e)),
        }
        .map_err(|e| fmt_err("open", e))?;
        fd.write_all(data.as_bytes())
            .map_err(|e| fmt_err("write", e))
    }

    fn stat(&mut self, path: &str) -> Result<StatInfo, String> {
        let st = sys::stat(path).map_err(|e| fmt_err("stat", e))?;
        Ok(StatInfo {
            size: st.size,
            is_dir: st.kind == abi::DIR,
            mode: st.mode,
        })
    }

    fn mkdir(&mut self, path: &str) -> Result<(), String> {
        sys::mkdir(path).map_err(|e| fmt_err("mkdir", e))
    }

    fn remove(&mut self, path: &str) -> Result<(), String> {
        sys::remove(path).map_err(|e| fmt_err("remove", e))
    }

    fn ns_create(&mut self) -> Result<u64, String> {
        sys::ns_create().map_err(|e| fmt_err("ns_create", e))
    }

    fn ns_clone(&mut self) -> Result<u64, String> {
        sys::ns_clone().map_err(|e| fmt_err("ns_clone", e))
    }

    fn mount(&mut self, ns: u64, src: &str, dst: &str, mode: u8) -> Result<(), String> {
        let mode = match mode {
            0 => MountMode::Read,
            1 => MountMode::Write,
            2 => MountMode::Ram,
            _ => return Err(String::from("invalid mount mode")),
        };
        sys::mount(ns, src, dst, mode).map_err(|e| fmt_err("mount", e))
    }

    fn unmount(&mut self, ns: u64, dst: &str) -> Result<(), String> {
        sys::unmount(ns, dst).map_err(|e| fmt_err("unmount", e))
    }

    fn restrict(&mut self, ns: u64, dst: &str) -> Result<(), String> {
        sys::restrict(ns, dst).map_err(|e| fmt_err("restrict", e))
    }

    fn close(&mut self, id: u64) -> Result<(), String> {
        if id == 0 || id >= abi::FD_BASE {
            return Err(String::from("close: invalid namespace ID"));
        }
        sys::close(id).map_err(|e| fmt_err("close", e))
    }

    fn ps(&mut self) -> Result<String, String> {
        let pids = self.ls("/proc/sys")?;
        let mut out = String::new();
        for pid in pids {
            let Ok(status) = self.read_file(&format!("/proc/sys/{pid}/status")) else {
                continue;
            };
            let Ok(mem) = self.read_file(&format!("/proc/sys/{pid}/memory")) else {
                continue;
            };
            let Ok(prio) = self.read_file(&format!("/proc/sys/{pid}/priority")) else {
                continue;
            };
            let parent = status
                .lines()
                .find_map(|l| l.strip_prefix("parent "))
                .unwrap_or("?");
            let _ = writeln!(
                out,
                "pid={pid} parent={parent} prio={} mem={}",
                prio.trim(),
                mem.trim()
            );
        }
        Ok(out)
    }

    fn kill(&mut self, pid: u64) -> Result<(), String> {
        let path = format!("/proc/sys/{pid}");
        sys::remove(&path).map_err(|e| fmt_err("kill", e))
    }

    fn prio(&mut self, pid: u64, level: u8) -> Result<(), String> {
        let path = format!("/proc/sys/{pid}/priority");
        let fd = Fd::open(&path, false).map_err(|e| fmt_err("open", e))?;
        let bytes = [b'0' + level, b'\n'];
        fd.write_all(&bytes).map_err(|e| fmt_err("write", e))
    }

    fn resolve_command(&mut self, name: &str, dirs: &[String]) -> Option<String> {
        let dir_refs: Vec<&str> = dirs.iter().map(String::as_str).collect();
        let resolved = libmpm::resolve(&mut libmpm::OsProbe, name, &dir_refs).ok()?;
        Some(match resolved {
            libmpm::Resolved::App { app_dir, .. } => app_dir,
            libmpm::Resolved::File(path) => path,
        })
    }

    fn exec(
        &mut self,
        path: &str,
        args: &[String],
        opts: &ExecOptions,
    ) -> Result<ExecResult, String> {
        let output = match opts.output {
            OutputMode::Stream => MpmOutput::Stream,
            OutputMode::Text => MpmOutput::Text,
            OutputMode::ExitCode => MpmOutput::ExitCode,
            OutputMode::Both => MpmOutput::Both,
        };
        let run_opts = RunOptions {
            search_dirs: &["/apps"],
            output,
            ns: opts.ns,
            stdin: opts.stdin.as_deref(),
            input: opts.input.as_deref(),
            stdout: opts.stdout.as_deref(),
            data: libmpm::DataMode::None,
        };
        let res = libmpm::run(path, args, &run_opts)?;
        Ok(ExecResult {
            code: res.code,
            text: res.text,
        })
    }

    fn exit(&mut self, code: i32) {
        sys::exit(code)
    }
}

const MAX_HISTORY: usize = 32;
const MAX_LINE_LEN: usize = 4096;
const MAX_PENDING_LEN: usize = 16 * 1024;

fn read_byte(stdin: &Fd) -> Option<u8> {
    let mut byte = [0u8; 1];
    match stdin.read(&mut byte) {
        Ok(1) => Some(byte[0]),
        _ => None,
    }
}

fn move_left(stdout: &mut Fd, n: usize) {
    if n == 1 {
        let _ = stdout.write_all(b"\x1b[D");
    } else if n > 1 {
        let seq = format!("\x1b[{n}D");
        let _ = stdout.write_all(seq.as_bytes());
    }
}

fn move_right(stdout: &mut Fd, n: usize) {
    if n == 1 {
        let _ = stdout.write_all(b"\x1b[C");
    } else if n > 1 {
        let seq = format!("\x1b[{n}C");
        let _ = stdout.write_all(seq.as_bytes());
    }
}

fn flatten_history(code: &str) -> String {
    let mut out = String::new();
    for raw in code.lines() {
        let part = raw.trim();
        if part.is_empty() {
            continue;
        }
        if !out.is_empty() {
            let needs_semi = !out.ends_with('{') && !out.ends_with(';') && !part.starts_with('}');
            if needs_semi {
                out.push_str("; ");
            } else {
                out.push(' ');
            }
        }
        out.push_str(part);
    }
    out
}

fn replace_line(stdout: &mut Fd, buf: &mut Vec<u8>, cursor: &mut usize, text: &str) {
    move_left(stdout, *cursor);
    buf.clear();
    for &b in text.as_bytes() {
        if b != b'\n' && b != b'\r' {
            buf.push(b);
        }
    }
    let _ = stdout.write_all(buf);
    let _ = stdout.write_all(b"\x1b[K");
    *cursor = buf.len();
}

enum Key {
    Char(u8),
    Tab,
    Enter,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    CtrlC,
    CtrlD,
    CtrlL,
    Ignore,
}

fn read_key(stdin: &Fd, prev_cr: &mut bool) -> Option<Key> {
    loop {
        let b = read_byte(stdin)?;
        if b == b'\n' && *prev_cr {
            *prev_cr = false;
            continue;
        }
        *prev_cr = b == b'\r';
        return Some(match b {
            b'\r' | b'\n' => Key::Enter,
            1 => Key::Home,
            2 => Key::Left,
            3 => Key::CtrlC,
            4 => Key::CtrlD,
            5 => Key::End,
            6 => Key::Right,
            8 | 127 => Key::Backspace,
            12 => Key::CtrlL,
            0x1b => match read_byte(stdin)? {
                b'[' => {
                    let mut seq = [0u8; 8];
                    let mut len = 0usize;
                    let mut overflow = false;
                    for _ in 0..64 {
                        let c = read_byte(stdin)?;
                        if len < seq.len() {
                            seq[len] = c;
                            len += 1;
                        } else {
                            overflow = true;
                        }
                        if (0x40..=0x7e).contains(&c) {
                            break;
                        }
                    }
                    if overflow {
                        Key::Ignore
                    } else {
                        match &seq[..len] {
                            b"A" => Key::Up,
                            b"B" => Key::Down,
                            b"C" => Key::Right,
                            b"D" => Key::Left,
                            b"H" | b"1~" => Key::Home,
                            b"F" | b"4~" => Key::End,
                            b"3~" => Key::Delete,
                            _ => Key::Ignore,
                        }
                    }
                }
                b'O' => match read_byte(stdin)? {
                    b'A' => Key::Up,
                    b'B' => Key::Down,
                    b'C' => Key::Right,
                    b'D' => Key::Left,
                    b'H' => Key::Home,
                    b'F' => Key::End,
                    _ => Key::Ignore,
                },
                _ => Key::Ignore,
            },
            b'\t' => Key::Tab,
            b' '..=b'~' => Key::Char(b),
            _ => Key::Ignore,
        });
    }
}

enum ReadStatus {
    Line,
    Cancel,
    Eof,
}

fn apply_completion(
    stdout: &mut Fd,
    buf: &mut Vec<u8>,
    cursor: &mut usize,
    replace_len: usize,
    replacement: &str,
) {
    let rep = replacement.as_bytes();
    if !rep.iter().all(|b| (b' '..=b'~').contains(b)) {
        return;
    }
    let start = cursor.saturating_sub(replace_len);
    let new_len = buf.len() - (*cursor - start) + rep.len();
    if new_len > MAX_LINE_LEN {
        return;
    }
    move_left(stdout, *cursor - start);
    buf.splice(start..*cursor, rep.iter().copied());
    *cursor = start + rep.len();
    let _ = stdout.write_all(&buf[start..]);
    let _ = stdout.write_all(b"\x1b[K");
    move_left(stdout, buf.len() - *cursor);
}

fn read_line(
    stdin: &Fd,
    shell: &mut Shell<OsHost>,
    prompt: &str,
    history: &[String],
    out: &mut String,
    prev_cr: &mut bool,
) -> ReadStatus {
    out.clear();
    let mut buf: Vec<u8> = Vec::new();
    let mut cursor = 0usize;
    let mut hist_idx = history.len();
    let mut saved = String::new();

    loop {
        let Some(key) = read_key(stdin, prev_cr) else {
            return ReadStatus::Eof;
        };
        match key {
            Key::Tab => {
                if let Ok(before) = core::str::from_utf8(&buf[..cursor]) {
                    match complete_line(before, shell) {
                        Completion::None => (),
                        Completion::Unique {
                            replace_len,
                            mut text,
                            is_dir,
                        } => {
                            if is_dir && !text.ends_with('/') {
                                text.push('/');
                            }
                            apply_completion(
                                &mut shell.host.stdout,
                                &mut buf,
                                &mut cursor,
                                replace_len,
                                &text,
                            );
                        }
                        Completion::Common {
                            replace_len,
                            prefix,
                            matches,
                        } => {
                            if prefix.len() > replace_len {
                                apply_completion(
                                    &mut shell.host.stdout,
                                    &mut buf,
                                    &mut cursor,
                                    replace_len,
                                    &prefix,
                                );
                            } else {
                                let stdout = &mut shell.host.stdout;
                                let _ = stdout.write_all(b"\n");
                                for (i, m) in matches.iter().enumerate() {
                                    if i > 0 {
                                        let _ = stdout.write_all(b"  ");
                                    }
                                    let safe = lang::sanitize_display(m);
                                    let _ = stdout.write_all(safe.as_bytes());
                                }
                                let _ = stdout.write_all(b"\n");
                                let _ = stdout.write_all(prompt.as_bytes());
                                let _ = stdout.write_all(&buf);
                                move_left(stdout, buf.len() - cursor);
                            }
                        }
                    }
                }
            }
            Key::Enter => {
                let _ = shell.host.stdout.write_all(b"\n");
                if let Ok(s) = core::str::from_utf8(&buf) {
                    out.push_str(s);
                }
                return ReadStatus::Line;
            }
            Key::CtrlC => {
                let _ = shell.host.stdout.write_all(b"^C\n");
                return ReadStatus::Cancel;
            }
            Key::CtrlD => {
                if buf.is_empty() {
                    let _ = shell.host.stdout.write_all(b"\n");
                    return ReadStatus::Eof;
                }
            }
            Key::CtrlL => {
                let stdout = &mut shell.host.stdout;
                let _ = stdout.write_all(b"\x1b[2J\x1b[H");
                let _ = stdout.write_all(prompt.as_bytes());
                let _ = stdout.write_all(&buf);
                move_left(stdout, buf.len() - cursor);
            }
            Key::Left => {
                if cursor > 0 {
                    cursor -= 1;
                    move_left(&mut shell.host.stdout, 1);
                }
            }
            Key::Right => {
                if cursor < buf.len() {
                    cursor += 1;
                    move_right(&mut shell.host.stdout, 1);
                }
            }
            Key::Home => {
                if cursor > 0 {
                    move_left(&mut shell.host.stdout, cursor);
                    cursor = 0;
                }
            }
            Key::End => {
                if cursor < buf.len() {
                    move_right(&mut shell.host.stdout, buf.len() - cursor);
                    cursor = buf.len();
                }
            }
            Key::Up => {
                if hist_idx > 0 {
                    if hist_idx == history.len() {
                        saved.clear();
                        if let Ok(s) = core::str::from_utf8(&buf) {
                            saved.push_str(s);
                        }
                    }
                    hist_idx -= 1;
                    replace_line(
                        &mut shell.host.stdout,
                        &mut buf,
                        &mut cursor,
                        &history[hist_idx],
                    );
                }
            }
            Key::Down => {
                if hist_idx < history.len() {
                    hist_idx += 1;
                    let next = if hist_idx == history.len() {
                        saved.as_str()
                    } else {
                        history[hist_idx].as_str()
                    };
                    replace_line(&mut shell.host.stdout, &mut buf, &mut cursor, next);
                }
            }
            Key::Backspace => {
                if cursor > 0 {
                    let stdout = &mut shell.host.stdout;
                    cursor -= 1;
                    buf.remove(cursor);
                    move_left(stdout, 1);
                    let _ = stdout.write_all(&buf[cursor..]);
                    let _ = stdout.write_all(b"\x1b[K");
                    move_left(stdout, buf.len() - cursor);
                }
            }
            Key::Delete => {
                if cursor < buf.len() {
                    let stdout = &mut shell.host.stdout;
                    buf.remove(cursor);
                    let _ = stdout.write_all(&buf[cursor..]);
                    let _ = stdout.write_all(b"\x1b[K");
                    move_left(stdout, buf.len() - cursor);
                }
            }
            Key::Char(b) => {
                if buf.len() >= MAX_LINE_LEN {
                    continue;
                }
                let stdout = &mut shell.host.stdout;
                if cursor == buf.len() {
                    buf.push(b);
                    cursor += 1;
                    let _ = stdout.write_all(&[b]);
                } else {
                    buf.insert(cursor, b);
                    cursor += 1;
                    let _ = stdout.write_all(&buf[cursor - 1..]);
                    move_left(stdout, buf.len() - cursor);
                }
            }
            Key::Ignore => (),
        }
    }
}

#[no_mangle]
pub extern "C" fn _start(argc: usize, ptr: *const u8, len: usize) -> ! {
    // SAFETY: kernel passes a valid NUL-separated argument block on the stack.
    let mut args = unsafe { Args::from_raw(argc, ptr, len) };
    let mut start_cwd: Option<String> = None;
    let mut user_name: Option<String> = None;
    let mut eval_code: Option<String> = None;
    let mut script_path: Option<String> = None;
    let mut script_args: Vec<String> = Vec::new();
    let mut parse_flags = true;
    let mut usage_err: Option<&'static str> = None;

    while let Some(arg) = args.next() {
        if script_path.is_some() || eval_code.is_some() {
            script_args.push(String::from(arg));
            continue;
        }
        if parse_flags {
            match arg {
                "--" => {
                    parse_flags = false;
                    continue;
                }
                "--cwd" => {
                    let Some(d) = args.next() else {
                        usage_err = Some("sh: --cwd requires a directory");
                        break;
                    };
                    start_cwd = Some(String::from(d));
                    continue;
                }
                "--user" => {
                    let Some(u) = args.next() else {
                        usage_err = Some("sh: --user requires a username");
                        break;
                    };
                    user_name = Some(String::from(u));
                    continue;
                }
                "-c" => {
                    let Some(code) = args.next() else {
                        usage_err = Some("sh: -c requires a command string");
                        break;
                    };
                    eval_code = Some(String::from(code));
                    continue;
                }
                other if other.starts_with('-') => {
                    usage_err = Some(
                        "usage: sh [--cwd dir] [--user name] [-c code [args...] | script [args...]]",
                    );
                    break;
                }
                _ => (),
            }
        }
        script_path = Some(String::from(arg));
    }

    let Ok(mut stdout) = io::open_stdout() else {
        sys::exit(2);
    };
    if let Some(err) = usage_err {
        let _ = writeln!(stdout, "{err}");
        sys::exit(1);
    }

    let mut shell = Shell::new(OsHost::new(stdout));
    if let Some(dir) = &start_cwd {
        if sys::stat(dir).is_ok_and(|st| st.kind == abi::DIR) {
            shell.set_home_and_cwd(dir);
        }
    }

    if let Some(code) = eval_code {
        shell.set_args(script_args);
        match shell.eval_line(&code, false) {
            Ok(_) => sys::exit(0),
            Err(err) => {
                let msg = format!("sh: {err}\n");
                shell.host.write_out(&msg);
                sys::exit(1);
            }
        }
    }

    if let Some(path) = script_path {
        let resolved = match shell.resolve_path(&path) {
            Ok(p) => p,
            Err(err) => {
                let msg = format!("sh: {err}\n");
                shell.host.write_out(&msg);
                sys::exit(1);
            }
        };
        let src = match shell.host.read_file(&resolved) {
            Ok(s) => s,
            Err(err) => {
                let msg = format!("sh: {path}: {err}\n");
                shell.host.write_out(&msg);
                sys::exit(1);
            }
        };
        shell.set_args(script_args);
        match shell.eval_script(&src) {
            Ok(_) => sys::exit(0),
            Err(err) => {
                let msg = format!("sh: {err}\n");
                shell.host.write_out(&msg);
                sys::exit(1);
            }
        }
    }

    let Ok(stdin) = io::open_stdin() else {
        sys::exit(1);
    };
    shell
        .host
        .write_out("MountyOS sh (type help() for commands)\n");

    let mut history: Vec<String> = Vec::new();
    let mut pending = String::new();
    let mut line = String::new();
    let mut prev_cr = false;

    loop {
        let prompt = if pending.is_empty() {
            if let Some(u) = &user_name {
                format!("{u}:{}> ", shell.cwd())
            } else {
                format!("{}> ", shell.cwd())
            }
        } else {
            String::from(".. ")
        };
        shell.host.write_out(&prompt);
        match read_line(
            &stdin,
            &mut shell,
            &prompt,
            &history,
            &mut line,
            &mut prev_cr,
        ) {
            ReadStatus::Eof => sys::exit(0),
            ReadStatus::Cancel => {
                pending.clear();
                continue;
            }
            ReadStatus::Line => (),
        }
        if line.is_empty() && pending.is_empty() {
            continue;
        }
        if pending.len() + line.len() + 1 > MAX_PENDING_LEN {
            pending.clear();
            shell
                .host
                .write_out("error: input exceeds maximum length\n");
            continue;
        }
        if !pending.is_empty() {
            pending.push('\n');
        }
        pending.push_str(&line);
        if lang::needs_more_input(&pending) {
            continue;
        }
        let code = core::mem::take(&mut pending);
        let hist_entry = flatten_history(&code);
        if !hist_entry.is_empty() && history.last().map(String::as_str) != Some(hist_entry.as_str())
        {
            if history.len() >= MAX_HISTORY {
                history.remove(0);
            }
            history.push(hist_entry);
        }
        if let Err(err) = shell.eval_line(&code, true) {
            let msg = format!("error: {err}\n");
            shell.host.write_out(&msg);
        }
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    sys::exit(99)
}
