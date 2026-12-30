// SPDX-License-Identifier: MIT
//! OS helpers for reading/writing `/cfg/passwd`, building user namespaces,
//! interactive prompts (with silent password entry), and logging to `/srv/log`.
#![forbid(unsafe_code)]

use crate::{
    mount_cfg::{parse_each, Rule},
    passwd::{DEFAULT_PASSWD, ORIG_HOME, ORIG_USER, PASSWD_PATH},
};
use alloc::{format, string::String, vec::Vec};
use libmounty::{
    abi,
    io::{self, Fd, Ns},
    sys, MountMode,
};

pub const LOG_SRV: &str = "/srv/log";

pub fn read_fd_all(fd: &Fd) -> Result<Vec<u8>, isize> {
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

pub fn read_file_text(path: &str) -> Result<String, isize> {
    let fd = Fd::open(path, false)?;
    let raw = read_fd_all(&fd)?;
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

pub fn write_file_text(path: &str, text: &str) -> Result<(), isize> {
    let _ = sys::remove(path);
    let fd = Fd::open(path, true)?;
    fd.write_all(text.as_bytes())
}

pub fn ensure_dir(path: &str) -> Result<(), isize> {
    match sys::mkdir(path) {
        Ok(()) | Err(abi::EEXIST) => Ok(()),
        Err(e) => Err(e),
    }
}

pub fn load_or_init_passwd() -> Result<String, isize> {
    let _ = ensure_dir("/cfg");
    let _ = ensure_dir(ORIG_HOME);
    match read_file_text(PASSWD_PATH) {
        Ok(text) if !text.trim().is_empty() => Ok(text),
        Ok(_) | Err(abi::ENOENT) => {
            write_file_text(PASSWD_PATH, DEFAULT_PASSWD)?;
            Ok(String::from(DEFAULT_PASSWD))
        }
        Err(e) => Err(e),
    }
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

/// Interactive line prompt supporting Backspace and optional silent mode (`echo = false`).
pub fn read_line_prompt(stdin: &Fd, stdout: &mut Fd, prompt: &str, echo: bool) -> Option<String> {
    let _ = stdout.write_all(prompt.as_bytes());
    let mut buf: Vec<u8> = Vec::new();
    let mut byte = [0u8; 1];
    let mut prev_cr = false;
    loop {
        match stdin.read(&mut byte) {
            Ok(1) => {
                let b = byte[0];
                if b == b'\n' && prev_cr {
                    prev_cr = false;
                    continue;
                }
                prev_cr = b == b'\r';
                match b {
                    b'\r' | b'\n' => {
                        let _ = stdout.write_all(b"\n");
                        return Some(String::from_utf8_lossy(&buf).into_owned());
                    }
                    3 => {
                        let _ = stdout.write_all(b"^C\n");
                        return None;
                    }
                    4 if buf.is_empty() => {
                        let _ = stdout.write_all(b"\n");
                        return None;
                    }
                    8 | 127 => {
                        if buf.pop().is_some() && echo {
                            let _ = stdout.write_all(b"\x08 \x08");
                        }
                    }
                    b' '..=b'~' => {
                        if buf.len() < 128 {
                            buf.push(b);
                            if echo {
                                let _ = stdout.write_all(&[b]);
                            }
                        }
                    }
                    _ => (),
                }
            }
            _ => return None,
        }
    }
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
