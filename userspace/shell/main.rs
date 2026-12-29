// SPDX-License-Identifier: GPL-3.0-only
//! Interactive non-POSIX shell for MountyOS.
#![no_std]
#![no_main]

extern crate alloc;

mod lang;

use alloc::{format, string::String, vec::Vec};
use core::fmt::Write as _;
use lang::{ExecOptions, ExecResult, Host, OutputMode, Shell, StatInfo};
use libmounty::{
    abi,
    io::{self, Fd, Ns},
    sys, Heap, MountMode,
};

#[global_allocator]
static ALLOC: Heap = Heap::new();

struct OsHost {
    stdout: Fd,
    capture_seq: u64,
}

impl OsHost {
    fn new(stdout: Fd) -> Self {
        Self {
            stdout,
            capture_seq: 0,
        }
    }

    fn read_fd_all(fd: &Fd) -> Result<Vec<u8>, isize> {
        let mut out = Vec::new();
        let mut buf = [0u8; 512];
        loop {
            let n = fd.read(&mut buf)?;
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n]);
        }
        Ok(out)
    }

    fn wait_status(pid: u64) -> i64 {
        let path = format!("/proc/sys/{pid}/wait");
        let Ok(fd) = Fd::open(&path, false) else {
            return -1;
        };
        let Ok(bytes) = Self::read_fd_all(&fd) else {
            return -1;
        };
        let text = core::str::from_utf8(&bytes).unwrap_or("").trim();
        if let Some(rest) = text.strip_prefix("exit ") {
            rest.parse::<i64>().unwrap_or(-1)
        } else {
            -1
        }
    }
}

fn fmt_err(op: &str, code: isize) -> String {
    let name = match code {
        abi::ENOENT => "ENOENT",
        abi::EIO => "EIO",
        abi::EBADF => "EBADF",
        abi::EAGAIN => "EAGAIN",
        abi::ENOMEM => "ENOMEM",
        abi::EACCES => "EACCES",
        abi::EFAULT => "EFAULT",
        abi::EBUSY => "EBUSY",
        abi::EEXIST => "EEXIST",
        abi::EISDIR => "EISDIR",
        abi::EINVAL => "EINVAL",
        abi::EMFILE => "EMFILE",
        abi::EPIPE => "EPIPE",
        abi::ENOSYS => "ENOSYS",
        abi::ENOTEMPTY => "ENOTEMPTY",
        _ => "ERR",
    };
    format!("{op}: {name} ({code})")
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
        let raw = Self::read_fd_all(&fd).map_err(|e| fmt_err("read", e))?;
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
        let fd = Fd::open(path, false).map_err(|e| fmt_err("open", e))?;
        let raw = Self::read_fd_all(&fd).map_err(|e| fmt_err("read", e))?;
        Ok(String::from_utf8_lossy(&raw).into_owned())
    }

    fn write_file(&mut self, path: &str, data: &str) -> Result<(), String> {
        let _ = sys::remove(path);
        let fd = Fd::open(path, true).map_err(|e| fmt_err("open", e))?;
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
        sys::close(id).map_err(|e| fmt_err("close", e))
    }

    fn ps(&mut self) -> Result<String, String> {
        let pids = self.ls("/proc/sys")?;
        let mut out = String::new();
        for pid in pids {
            let status = self
                .read_file(&format!("/proc/sys/{pid}/status"))
                .unwrap_or_default();
            let mem = self
                .read_file(&format!("/proc/sys/{pid}/memory"))
                .unwrap_or_default();
            let prio = self
                .read_file(&format!("/proc/sys/{pid}/priority"))
                .unwrap_or_default();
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

    fn exec(
        &mut self,
        path: &str,
        args: &[String],
        opts: &ExecOptions,
    ) -> Result<ExecResult, String> {
        let capture = matches!(opts.output, OutputMode::Text | OutputMode::Both);
        let needs_io_edit = capture || opts.stdin.is_some() || opts.stdout.is_some();
        let custom_ns = opts.ns.filter(|&id| id != abi::NS_SELF);
        if custom_ns.is_some() && needs_io_edit {
            return Err(String::from(
                "cannot capture or redirect stdin/stdout on a custom ns; mount /io/* in that ns or use output=\"exit-code\"/\"stream\"",
            ));
        }

        let mut capture_path: Option<String> = None;
        let owned_ns = if custom_ns.is_none() {
            Some(Ns::clone_self().map_err(|e| fmt_err("ns_clone", e))?)
        } else {
            None
        };
        let target_ns = custom_ns.unwrap_or_else(|| owned_ns.as_ref().expect("cloned ns").id());

        if let Some(stdin_src) = &opts.stdin {
            let _ = sys::unmount(target_ns, io::STDIN_PATH);
            sys::mount(target_ns, stdin_src, io::STDIN_PATH, MountMode::Read)
                .map_err(|e| fmt_err("mount stdin", e))?;
        }

        if let Some(stdout_dst) = &opts.stdout {
            let _ = sys::remove(stdout_dst);
            let _ = Fd::open(stdout_dst, true).map_err(|e| fmt_err("create stdout", e))?;
            let _ = sys::unmount(target_ns, io::STDOUT_PATH);
            sys::mount(target_ns, stdout_dst, io::STDOUT_PATH, MountMode::Write)
                .map_err(|e| fmt_err("mount stdout", e))?;
        } else if capture {
            self.capture_seq += 1;
            let tmp = format!("/tmp/.sh_out_{}", self.capture_seq);
            let _ = sys::remove(&tmp);
            let _ = Fd::open(&tmp, true).map_err(|e| fmt_err("create capture", e))?;
            let _ = sys::unmount(target_ns, io::STDOUT_PATH);
            if let Err(e) = sys::mount(target_ns, &tmp, io::STDOUT_PATH, MountMode::Write) {
                let _ = sys::remove(&tmp);
                return Err(fmt_err("mount capture", e));
            }
            capture_path = Some(tmp);
        }

        let mut arg_bytes = Vec::new();
        for arg in args {
            if arg.as_bytes().contains(&0) {
                if let Some(tmp) = &capture_path {
                    let _ = sys::remove(tmp);
                }
                return Err(String::from("argument contains NUL byte"));
            }
            arg_bytes.extend_from_slice(arg.as_bytes());
            arg_bytes.push(0);
        }
        if arg_bytes.len() > 4096 {
            if let Some(tmp) = &capture_path {
                let _ = sys::remove(tmp);
            }
            return Err(String::from("arguments exceed 4096 bytes"));
        }

        let spawn_res = sys::spawn(path, target_ns, &arg_bytes);
        drop(owned_ns);
        let pid = match spawn_res {
            Ok(pid) => pid,
            Err(e) => {
                if let Some(tmp) = &capture_path {
                    let _ = sys::remove(tmp);
                }
                return Err(fmt_err("spawn", e));
            }
        };

        let code = Self::wait_status(pid);
        let text = if let Some(tmp) = capture_path {
            let mut content = self.read_file(&tmp).unwrap_or_default();
            let _ = sys::remove(&tmp);
            if content.ends_with('\n') {
                content.pop();
                if content.ends_with('\r') {
                    content.pop();
                }
            }
            content
        } else {
            String::new()
        };

        Ok(ExecResult { code, text })
    }

    fn exit(&mut self, code: i32) {
        sys::exit(code)
    }
}

const MAX_HISTORY: usize = 32;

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

fn replace_line(stdout: &mut Fd, buf: &mut Vec<u8>, cursor: &mut usize, text: &str) {
    move_left(stdout, *cursor);
    buf.clear();
    buf.extend_from_slice(text.as_bytes());
    let _ = stdout.write_all(buf);
    let _ = stdout.write_all(b"\x1b[K");
    *cursor = buf.len();
}

enum Key {
    Char(u8),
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
                    while len < seq.len() {
                        let c = read_byte(stdin)?;
                        seq[len] = c;
                        len += 1;
                        if (0x40..=0x7e).contains(&c) {
                            break;
                        }
                    }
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
            b' '..=b'~' | b'\t' => Key::Char(b),
            _ => Key::Ignore,
        });
    }
}

enum ReadStatus {
    Line,
    Cancel,
    Eof,
}

fn read_line(
    stdin: &Fd,
    stdout: &mut Fd,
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
            Key::Enter => {
                let _ = stdout.write_all(b"\n");
                if let Ok(s) = core::str::from_utf8(&buf) {
                    out.push_str(s);
                }
                return ReadStatus::Line;
            }
            Key::CtrlC => {
                let _ = stdout.write_all(b"^C\n");
                return ReadStatus::Cancel;
            }
            Key::CtrlD => {
                if buf.is_empty() {
                    let _ = stdout.write_all(b"\n");
                    return ReadStatus::Eof;
                }
            }
            Key::CtrlL => {
                let _ = stdout.write_all(b"\x1b[2J\x1b[H");
                let _ = stdout.write_all(prompt.as_bytes());
                let _ = stdout.write_all(&buf);
                move_left(stdout, buf.len() - cursor);
            }
            Key::Left => {
                if cursor > 0 {
                    cursor -= 1;
                    move_left(stdout, 1);
                }
            }
            Key::Right => {
                if cursor < buf.len() {
                    cursor += 1;
                    move_right(stdout, 1);
                }
            }
            Key::Home => {
                if cursor > 0 {
                    move_left(stdout, cursor);
                    cursor = 0;
                }
            }
            Key::End => {
                if cursor < buf.len() {
                    move_right(stdout, buf.len() - cursor);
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
                    replace_line(stdout, &mut buf, &mut cursor, &history[hist_idx]);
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
                    replace_line(stdout, &mut buf, &mut cursor, next);
                }
            }
            Key::Backspace => {
                if cursor > 0 {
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
                    buf.remove(cursor);
                    let _ = stdout.write_all(&buf[cursor..]);
                    let _ = stdout.write_all(b"\x1b[K");
                    move_left(stdout, buf.len() - cursor);
                }
            }
            Key::Char(b) => {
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
pub extern "C" fn _start() -> ! {
    let Ok(stdin) = io::open_stdin() else {
        sys::exit(1);
    };
    let Ok(mut stdout) = io::open_stdout() else {
        sys::exit(2);
    };
    let _ = writeln!(stdout, "MountyOS sh (type help() for commands)");

    let mut shell = Shell::new(OsHost::new(stdout));
    let mut history: Vec<String> = Vec::new();
    let mut pending = String::new();
    let mut line = String::new();
    let mut prev_cr = false;

    loop {
        let prompt = if pending.is_empty() {
            format!("{}> ", shell.cwd())
        } else {
            String::from(".. ")
        };
        shell.host.write_out(&prompt);
        match read_line(
            &stdin,
            &mut shell.host.stdout,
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
        if !pending.is_empty() {
            pending.push('\n');
        }
        pending.push_str(&line);
        if lang::needs_more_input(&pending) {
            continue;
        }
        let code = core::mem::take(&mut pending);
        if history.last().map(String::as_str) != Some(code.as_str()) {
            if history.len() >= MAX_HISTORY {
                history.remove(0);
            }
            history.push(code.clone());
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
