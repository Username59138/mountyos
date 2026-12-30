// SPDX-License-Identifier: MIT
//! OS helpers for reading/writing `/cfg/passwd`, building user namespaces,
//! interactive prompts (with single-character parity password feedback),
//! `/srv/tuid` calls, and `/srv/log`.
#![forbid(unsafe_code)]

use crate::{
    mount_cfg::{parse_each, Rule},
    passwd::{DEFAULT_PASSWD, MAX_PASSWORD_LEN, ORIG_HOME, ORIG_USER, PASSWD_PATH},
    sha256::zeroize_bytes,
    tuid::{parse_response, TuidReply, TUID_SRV},
};
use alloc::{format, string::String, vec::Vec};
use core::fmt::Write as _;
use libmounty::{
    abi,
    io::{self, ensure_dir, Fd, Ns},
    sys, MountMode,
};
use libmpm::{
    resolve::{resolve, Kind, Probe, Resolved},
    run::{read_fd_all, read_fd_limit},
};

pub const LOG_SRV: &str = "/srv/log";
const CONFIG_READ_LIMIT: usize = 64 * 1024;

pub fn read_file_text(path: &str) -> Result<String, isize> {
    let fd = Fd::open(path, false)?;
    let raw = read_fd_limit(&fd, CONFIG_READ_LIMIT)?;
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

pub fn write_file_text(path: &str, text: &str) -> Result<(), isize> {
    let prev = read_file_text(path).ok();
    // When the replacement is at least as long as the existing file, overwrite
    // in place so concurrent readers never observe a transient ENOENT window.
    if let Some(ref old) = prev {
        if text.len() >= old.len() {
            if let Ok(fd) = Fd::open(path, false) {
                if fd.write_all(text.as_bytes()).is_ok() {
                    return Ok(());
                }
            }
        }
    }
    let _ = sys::remove(path);
    let write_res = Fd::open(path, true).and_then(|fd| fd.write_all(text.as_bytes()));
    if let Err(err) = write_res {
        if let Some(old) = prev {
            let _ = sys::remove(path);
            if let Ok(fd) = Fd::open(path, true) {
                let _ = fd.write_all(old.as_bytes());
            }
        }
        return Err(err);
    }
    Ok(())
}

/// Read `/cfg/passwd` strictly without creating directories or files.
/// Fails with `ENOENT` inside unprivileged user namespaces.
pub fn read_passwd() -> Result<String, isize> {
    read_file_text(PASSWD_PATH)
}

/// Bootstrap `/cfg`, `/orig`, and `/cfg/passwd` (for `login` and `tuidd` only).
/// Never overwrites an existing `/cfg/passwd` file.
pub fn init_passwd() -> Result<String, isize> {
    let _ = ensure_dir("/cfg");
    let _ = ensure_dir(ORIG_HOME);
    match read_file_text(PASSWD_PATH) {
        Ok(text) => Ok(text),
        Err(abi::ENOENT) => {
            write_file_text(PASSWD_PATH, DEFAULT_PASSWD)?;
            Ok(String::from(DEFAULT_PASSWD))
        }
        Err(e) => Err(e),
    }
}

/// Overwrite a heap `String`'s entire backing allocation (including spare capacity)
/// with zeros before freeing.
pub fn zeroize_string(s: &mut String) {
    let mut bytes = core::mem::take(s).into_bytes();
    let cap = bytes.capacity();
    bytes.resize(cap, 0);
    zeroize_bytes(&mut bytes);
}

/// Sanitize untrusted input before writing it into `/srv/log` to prevent
/// newline / ANSI control-sequence log injection.
pub fn sanitize_log_field(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes().take(64) {
        if (b'!'..=b'~').contains(&b) {
            out.push(b as char);
        } else {
            out.push('?');
        }
    }
    out
}

pub fn log_event(msg: &str) {
    if let Ok(fd) = Fd::open(LOG_SRV, false) {
        let _ = fd.write_all(msg.as_bytes());
        if !msg.ends_with('\n') {
            let _ = fd.write_all(b"\n");
        }
    }
}

pub fn wait_pid(pid: u64) -> i32 {
    let path = format!("/proc/sys/{pid}/wait");
    let Ok(fd) = Fd::open(&path, false) else {
        return -1;
    };
    let Ok(raw) = read_fd_all(&fd) else {
        return -1;
    };
    let text = core::str::from_utf8(&raw).unwrap_or("").trim();
    if let Some(rest) = text.strip_prefix("exit ") {
        rest.parse::<i32>().unwrap_or(-1)
    } else {
        -1
    }
}

pub fn encode_args(args: &[String]) -> Result<Vec<u8>, &'static str> {
    let mut out = Vec::new();
    for a in args {
        if a.as_bytes().contains(&0) {
            return Err("argument contains NUL byte");
        }
        out.extend_from_slice(a.as_bytes());
        out.push(0);
    }
    if out.len() > 4096 {
        return Err("arguments exceed 4096 bytes");
    }
    Ok(out)
}

pub fn apply_mount_config(ns: &Ns, text: &str) -> Result<(), String> {
    let id = ns.id();
    let mut err_msg: Option<String> = None;
    let parsed = parse_each(text, |rule| {
        if err_msg.is_some() {
            return Ok(());
        }
        match rule {
            Rule::Mkdir(dst) => {
                let full = format!("/ns/{id}{dst}");
                if let Err(e) = ensure_dir(&full) {
                    err_msg = Some(format!("mkdir {dst}: {} ({e})", io::err_name(e)));
                }
            }
            Rule::Mount { src, dst, mode } => {
                if let Err(e) = ns.mount(src, dst, mode) {
                    err_msg = Some(format!("mount {src} -> {dst}: {} ({e})", io::err_name(e)));
                }
            }
            Rule::Unmount(dst) => {
                if let Err(e) = ns.unmount(dst) {
                    err_msg = Some(format!("unmount {dst}: {} ({e})", io::err_name(e)));
                }
            }
            Rule::Restrict(dst) => {
                if let Err(e) = ns.restrict(dst) {
                    err_msg = Some(format!("restrict {dst}: {} ({e})", io::err_name(e)));
                }
            }
        }
        Ok(())
    });
    if let Err(pe) = parsed {
        return Err(format!("mount config syntax error at line {}", pe.line));
    }
    if let Some(msg) = err_msg {
        return Err(msg);
    }
    Ok(())
}

/// Build the session namespace for `user` (`orig` gets the full namespace without `/cons`;
/// regular users get an empty namespace populated strictly from `{home}/mount`).
pub fn build_user_ns(user: &str, home: &str) -> Result<Ns, String> {
    if user == ORIG_USER {
        let ns = Ns::clone_self().map_err(|e| format!("ns_clone: {} ({e})", io::err_name(e)))?;
        let _ = ns.unmount("/cons");
        ensure_io_mounts(&ns);
        return Ok(ns);
    }
    let mount_path = format!("{home}/mount");
    let cfg = read_file_text(&mount_path)
        .map_err(|e| format!("read {mount_path}: {} ({e})", io::err_name(e)))?;
    let ns = Ns::create().map_err(|e| format!("ns_create: {} ({e})", io::err_name(e)))?;
    apply_mount_config(&ns, &cfg)?;
    ensure_io_mounts(&ns);
    Ok(ns)
}

fn ensure_io_mounts(ns: &Ns) {
    let io_dir = format!("/ns/{}/io", ns.id());
    let _ = ensure_dir(&io_dir);
    let stdin_check = format!("/ns/{}{}", ns.id(), io::STDIN_PATH);
    if sys::stat(&stdin_check).is_err() {
        let src = if sys::stat(io::STDIN_PATH).is_ok() {
            io::STDIN_PATH
        } else {
            "/cons"
        };
        let _ = ns.mount(src, io::STDIN_PATH, MountMode::Read);
    }
    let stdout_check = format!("/ns/{}{}", ns.id(), io::STDOUT_PATH);
    if sys::stat(&stdout_check).is_err() {
        let src = if sys::stat(io::STDOUT_PATH).is_ok() {
            io::STDOUT_PATH
        } else {
            "/cons"
        };
        let _ = ns.mount(src, io::STDOUT_PATH, MountMode::Write);
    }
}

fn skip_escape_seq(stdin: &Fd) {
    let mut b = [0u8; 1];
    if stdin.read(&mut b) != Ok(1) {
        return;
    }
    match b[0] {
        b'[' => {
            for _ in 0..64 {
                if stdin.read(&mut b) != Ok(1) {
                    break;
                }
                if (0x40..=0x7e).contains(&b[0]) {
                    break;
                }
            }
        }
        b'O' => {
            let _ = stdin.read(&mut b);
        }
        _ => (),
    }
}

/// Single-character parity indicator for password entry:
/// empty (`None`) when `len == 0`, `'*'` when odd, `'#'` when even.
pub const fn password_indicator(len: usize) -> Option<u8> {
    if len == 0 {
        None
    } else if len % 2 == 1 {
        Some(b'*')
    } else {
        Some(b'#')
    }
}

/// Terminal bytes needed to update the single-character password indicator
/// when the buffer length changes from `prev_len` to `new_len`.
pub const fn password_indicator_transition(prev_len: usize, new_len: usize) -> &'static [u8] {
    match (password_indicator(prev_len), password_indicator(new_len)) {
        (None, Some(b'*')) => b"*",
        (None, Some(b'#')) => b"#",
        (Some(_), None) => b"\x08 \x08",
        (Some(a), Some(b)) if a != b => match b {
            b'*' => b"\x08*",
            b'#' => b"\x08#",
            _ => b"",
        },
        _ => b"",
    }
}

/// Terminal bytes to finalize the password indicator on Enter:
/// always leaves a neutral `'-'` (even when the password is empty) so neither
/// length, parity, nor emptiness remains visible on screen.
pub const fn password_indicator_finish(len: usize) -> &'static [u8] {
    if len == 0 {
        b"-\n"
    } else {
        b"\x08-\n"
    }
}

/// Terminal bytes to cancel a password prompt on Ctrl+C without leaving the
/// parity indicator behind on screen.
pub const fn password_indicator_cancel(len: usize) -> &'static [u8] {
    if len == 0 {
        b"^C\n"
    } else {
        b"\x08 \x08^C\n"
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ReadEvent {
    Line(String),
    Cancel,
    Eof,
}

fn zeroize_vec_full(buf: &mut Vec<u8>) {
    let cap = buf.capacity();
    buf.resize(cap, 0);
    zeroize_bytes(buf);
    buf.clear();
}

/// Stateful interactive line reader that preserves CR/LF handling across
/// consecutive prompts (e.g. `login:` followed by `password:`).
pub struct LineReader<'a> {
    stdin: &'a Fd,
    prev_cr: bool,
}

impl<'a> LineReader<'a> {
    pub const fn new(stdin: &'a Fd) -> Self {
        Self {
            stdin,
            prev_cr: false,
        }
    }

    /// Read one line with Backspace editing, password parity feedback
    /// (`echo = false`: empty for 0 chars, `*` for odd, `#` for even, `-` on Enter),
    /// and ANSI CSI/SS3 escape sequence skipping, distinguishing Cancel from EOF.
    pub fn read_event(&mut self, stdout: &mut Fd, prompt: &str, echo: bool) -> ReadEvent {
        let _ = stdout.write_all(prompt.as_bytes());
        // Pre-allocate full password buffer so pushing never reallocates and leaves
        // unzeroized password prefixes in freed heap blocks.
        let mut buf: Vec<u8> = if echo {
            Vec::new()
        } else {
            Vec::with_capacity(MAX_PASSWORD_LEN)
        };
        let mut byte = [0u8; 1];
        loop {
            match self.stdin.read(&mut byte) {
                Ok(1) => {
                    let b = byte[0];
                    if b == b'\n' && self.prev_cr {
                        self.prev_cr = false;
                        continue;
                    }
                    self.prev_cr = b == b'\r';
                    match b {
                        b'\r' | b'\n' => {
                            if echo {
                                let _ = stdout.write_all(b"\n");
                            } else {
                                let _ = stdout.write_all(password_indicator_finish(buf.len()));
                            }
                            return match String::from_utf8(buf) {
                                Ok(s) => ReadEvent::Line(s),
                                Err(err) => {
                                    let mut raw = err.into_bytes();
                                    zeroize_vec_full(&mut raw);
                                    ReadEvent::Line(String::new())
                                }
                            };
                        }
                        3 => {
                            if echo {
                                let _ = stdout.write_all(b"^C\n");
                            } else {
                                let _ = stdout.write_all(password_indicator_cancel(buf.len()));
                            }
                            zeroize_vec_full(&mut buf);
                            return ReadEvent::Cancel;
                        }
                        4 if buf.is_empty() => {
                            let _ = stdout.write_all(b"\n");
                            zeroize_vec_full(&mut buf);
                            return ReadEvent::Cancel;
                        }
                        8 | 127 => {
                            let prev = buf.len();
                            if prev > 0 {
                                if !echo {
                                    zeroize_bytes(&mut buf[prev - 1..prev]);
                                }
                                buf.pop();
                                if echo {
                                    let _ = stdout.write_all(b"\x08 \x08");
                                } else {
                                    let _ = stdout
                                        .write_all(password_indicator_transition(prev, buf.len()));
                                }
                            }
                        }
                        0x1b => skip_escape_seq(self.stdin),
                        b' '..=b'~' => {
                            if buf.len() < MAX_PASSWORD_LEN {
                                let prev = buf.len();
                                buf.push(b);
                                if echo {
                                    let _ = stdout.write_all(&[b]);
                                } else {
                                    let _ = stdout
                                        .write_all(password_indicator_transition(prev, buf.len()));
                                }
                            }
                        }
                        _ => (),
                    }
                }
                _ => {
                    zeroize_vec_full(&mut buf);
                    return ReadEvent::Eof;
                }
            }
        }
    }

    pub fn read_line(&mut self, stdout: &mut Fd, prompt: &str, echo: bool) -> Option<String> {
        match self.read_event(stdout, prompt, echo) {
            ReadEvent::Line(s) => Some(s),
            ReadEvent::Cancel | ReadEvent::Eof => None,
        }
    }
}

/// Interactive line prompt supporting Backspace, password parity feedback
/// (`echo = false`: empty for 0 chars, `*` for odd, `#` for even, replaced by `-` on Enter),
/// and ignoring ANSI CSI/SS3 arrow/function escape sequences.
pub fn read_line_prompt(stdin: &Fd, stdout: &mut Fd, prompt: &str, echo: bool) -> Option<String> {
    LineReader::new(stdin).read_line(stdout, prompt, echo)
}

pub fn prompt_new_password(out: &mut Fd, prefix: &str, label: &str) -> Option<String> {
    let stdin = io::open_stdin().ok()?;
    let mut reader = LineReader::new(&stdin);
    let p1 = format!("new {label}password: ");
    let p2 = format!("confirm {label}password: ");
    let mut pw1 = reader.read_line(out, &p1, false)?;
    let mut pw2 = match reader.read_line(out, &p2, false) {
        Some(p) => p,
        None => {
            zeroize_string(&mut pw1);
            return None;
        }
    };
    let matches = pw1 == pw2;
    zeroize_string(&mut pw2);
    if !matches {
        zeroize_string(&mut pw1);
        let _ = writeln!(out, "{prefix}: passwords do not match");
        return None;
    }
    Some(pw1)
}

/// Spawn `/apps/sh` in `ns` with `/self/base` mounted and `--cwd <home> --user <user>`.
pub fn spawn_shell(ns: &Ns, user: &str, home: &str) -> Result<u64, String> {
    let self_dir = format!("/ns/{}/self", ns.id());
    let _ = ensure_dir(&self_dir);
    let _ = ns.unmount("/self/base");
    let _ = ns.mount("/apps/sh/base", "/self/base", MountMode::Read);
    let mut args = Vec::new();
    for part in ["--cwd", home, "--user", user] {
        args.extend_from_slice(part.as_bytes());
        args.push(0);
    }
    sys::spawn("/apps/sh/base/main", ns.id(), &args)
        .map_err(|e| format!("spawn /apps/sh: {} ({e})", io::err_name(e)))
}

struct NsProbe {
    ns_id: u64,
}

impl NsProbe {
    fn scoped_path(&self, path: &str) -> Option<String> {
        if !path.starts_with('/') || path.contains('\0') {
            return None;
        }
        if path != "/"
            && path[1..]
                .split('/')
                .any(|seg| seg.is_empty() || seg == "." || seg == "..")
        {
            return None;
        }
        // Prevent portal hopping through `/ns` inside the target namespace.
        if path == "/ns" || path.starts_with("/ns/") {
            return None;
        }
        if path == "/" {
            Some(format!("/ns/{}", self.ns_id))
        } else {
            Some(format!("/ns/{}{path}", self.ns_id))
        }
    }
}

impl Probe for NsProbe {
    fn kind(&mut self, path: &str) -> Option<Kind> {
        let full = self.scoped_path(path)?;
        let st = sys::stat(&full).ok()?;
        match st.kind {
            abi::FILE => Some(Kind::File),
            abi::DIR => Some(Kind::Dir),
            _ => None,
        }
    }

    fn read_manifest(&mut self, path: &str, out: &mut [u8]) -> Option<usize> {
        let full = self.scoped_path(path)?;
        let fd = Fd::open(&full, false).ok()?;
        let mut total = 0usize;
        while total < out.len() {
            match fd.read(&mut out[total..]) {
                Ok(0) => break,
                Ok(n) => total += n,
                Err(_) => return None,
            }
        }
        Some(total)
    }
}

/// Resolve `cmd` strictly inside `ns` (never against the caller's privileged root
/// namespace) and spawn the resolved binary through `/ns/{id}`.
pub fn spawn_command(ns: &Ns, user: &str, cmd: &str, args_raw: &[u8]) -> Result<u64, String> {
    let mut probe = NsProbe { ns_id: ns.id() };
    let resolved =
        resolve(&mut probe, cmd, &["/apps"]).map_err(|err| format!("resolve '{cmd}': {err:?}"))?;
    let _ = ns.unmount("/self/base");
    if let Resolved::App { base_dir, .. } = &resolved {
        // Only mount `/self/base` from the launcher's namespace when `user` is `orig`
        // or `base_dir` is a canonical system app under `/apps/` already verified inside `ns`.
        let safe_system_app = base_dir.starts_with("/apps/")
            && !base_dir[1..]
                .split('/')
                .any(|seg| seg.is_empty() || seg == "." || seg == "..");
        if user == ORIG_USER || safe_system_app {
            let self_dir = format!("/ns/{}/self", ns.id());
            let _ = ensure_dir(&self_dir);
            let _ = ns.mount(base_dir, "/self/base", MountMode::Read);
        }
    }
    let scoped_bin = probe
        .scoped_path(resolved.binary())
        .ok_or_else(|| format!("invalid binary path for '{cmd}'"))?;
    sys::spawn(&scoped_bin, ns.id(), args_raw)
        .map_err(|e| format!("spawn '{cmd}': {} ({e})", io::err_name(e)))
}

/// Send an encoded `/srv/tuid` request and wait for the spawned process (or direct exit code).
pub fn call_tuid(packet: &[u8]) -> Result<i32, String> {
    let fd =
        Fd::open(TUID_SRV, false).map_err(|e| format!("{TUID_SRV}: {} ({e})", io::err_name(e)))?;
    let written = fd
        .write(packet)
        .map_err(|e| format!("send failed: {} ({e})", io::err_name(e)))?;
    if written != packet.len() {
        return Err(String::from("truncated request"));
    }
    let raw =
        read_fd_all(&fd).map_err(|e| format!("read reply failed: {} ({e})", io::err_name(e)))?;
    drop(fd);
    let text = core::str::from_utf8(&raw).unwrap_or("");
    match parse_response(text) {
        Ok(TuidReply::Pid(pid)) => Ok(wait_pid(pid)),
        Ok(TuidReply::Exit(code)) => Ok(code),
        Err(msg) => Err(String::from(msg)),
    }
}
