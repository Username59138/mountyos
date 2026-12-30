// SPDX-License-Identifier: MIT
//! Launch direct executables or app directories via MountyOS namespaces.
#![forbid(unsafe_code)]

use crate::resolve::{resolve, Error, OsProbe, Resolved};
use alloc::{format, string::String, vec::Vec};
use core::sync::atomic::{AtomicU64, Ordering};
use libmounty::{
    abi,
    io::{self, Fd, Ns},
    sys, MountMode,
};

static CAPTURE_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputMode {
    Stream,
    Text,
    ExitCode,
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DataMode<'a> {
    #[default]
    None,
    Direct(&'a str),
    Temp(&'a str),
    ReadOnly(&'a str),
    Empty,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOptions<'a> {
    pub search_dirs: &'a [&'a str],
    pub output: OutputMode,
    pub ns: Option<u64>,
    pub stdin: Option<&'a str>,
    pub input: Option<&'a str>,
    pub stdout: Option<&'a str>,
    pub data: DataMode<'a>,
}

impl Default for RunOptions<'_> {
    fn default() -> Self {
        Self {
            search_dirs: &["/apps"],
            output: OutputMode::Stream,
            ns: None,
            stdin: None,
            input: None,
            stdout: None,
            data: DataMode::None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunResult {
    pub pid: u64,
    pub code: i64,
    pub text: String,
}

fn fmt_err(op: &str, code: isize) -> String {
    format!("{op}: {} ({code})", io::err_name(code))
}

const DEFAULT_READ_LIMIT: usize = 1024 * 1024;

pub fn read_fd_limit(fd: &Fd, max_bytes: usize) -> Result<Vec<u8>, isize> {
    let mut out = Vec::new();
    let mut buf = [0u8; 512];
    loop {
        let n = fd.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if out.len().saturating_add(n) > max_bytes {
            return Err(abi::ENOMEM);
        }
        out.try_reserve(n).map_err(|_| abi::ENOMEM)?;
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

pub fn read_fd_all(fd: &Fd) -> Result<Vec<u8>, isize> {
    read_fd_limit(fd, DEFAULT_READ_LIMIT)
}

fn alloc_tmp_path(prefix: &str) -> Result<String, String> {
    for _ in 0..1024 {
        let seq = CAPTURE_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
        let path = format!("/tmp/{prefix}_{seq}");
        if sys::stat(&path).is_err() {
            return Ok(path);
        }
    }
    Err(String::from("no free temporary file name in /tmp"))
}

fn wait_status(pid: u64) -> i64 {
    let path = format!("/proc/sys/{pid}/wait");
    let Ok(fd) = Fd::open(&path, false) else {
        return -1;
    };
    let Ok(bytes) = read_fd_all(&fd) else {
        return -1;
    };
    let text = core::str::from_utf8(&bytes).unwrap_or("").trim();
    if let Some(rest) = text.strip_prefix("exit ") {
        rest.parse::<i64>().unwrap_or(-1)
    } else {
        -1
    }
}

fn prepare_self_dir(ns_id: u64) -> Result<(), String> {
    let self_dir = format!("/ns/{ns_id}/self");
    io::ensure_dir(&self_dir).map_err(|e| fmt_err("mkdir /self", e))
}

fn prepare_self_base(ns_id: u64, base_dir: &str) {
    // Always detach any inherited `/self/base` first so a missing `/ns` never
    // leaks the launcher's own base directory into the child.
    let _ = sys::unmount(ns_id, "/self/base");
    if prepare_self_dir(ns_id).is_err() {
        return;
    }
    let _ = sys::mount(ns_id, base_dir, "/self/base", MountMode::Read);
}

fn prepare_self_data(ns_id: u64, data: DataMode<'_>) -> Result<(), String> {
    match data {
        DataMode::None => {
            let _ = sys::unmount(ns_id, "/self/data");
            Ok(())
        }
        DataMode::Empty => {
            prepare_self_dir(ns_id)?;
            let _ = sys::unmount(ns_id, "/self/data");
            let data_dir = format!("/ns/{ns_id}/self/data");
            io::ensure_dir(&data_dir).map_err(|e| fmt_err("mkdir /self/data", e))
        }
        DataMode::Direct(src) => mount_self_data(ns_id, src, MountMode::Write),
        DataMode::Temp(src) => mount_self_data(ns_id, src, MountMode::Ram),
        DataMode::ReadOnly(src) => mount_self_data(ns_id, src, MountMode::Read),
    }
}

fn mount_self_data(ns_id: u64, src: &str, mode: MountMode) -> Result<(), String> {
    prepare_self_dir(ns_id)?;
    let _ = sys::unmount(ns_id, "/self/data");
    sys::mount(ns_id, src, "/self/data", mode).map_err(|e| fmt_err("mount /self/data", e))
}

/// Resolve `target` (direct binary path, `/apps/<Name>`, or short name) and run it.
pub fn run(target: &str, args: &[String], opts: &RunOptions<'_>) -> Result<RunResult, String> {
    let resolved = resolve(&mut OsProbe, target, opts.search_dirs).map_err(|err| match err {
        Error::NotFound => format!("not found: {target}"),
        Error::InvalidApp => format!("invalid app (missing base/main): {target}"),
        Error::InvalidManifest => format!("invalid app manifest: {target}"),
        Error::BufferTooSmall => format!("path too long: {target}"),
    })?;

    if opts.stdin.is_some() && opts.input.is_some() {
        return Err(String::from("cannot specify both stdin and input"));
    }

    let capture = matches!(opts.output, OutputMode::Text | OutputMode::Both);
    let needs_io_edit =
        capture || opts.stdin.is_some() || opts.input.is_some() || opts.stdout.is_some();
    let custom_ns = opts.ns.filter(|&id| id != abi::NS_SELF);
    if custom_ns.is_some() && (needs_io_edit || !matches!(opts.data, DataMode::None)) {
        return Err(String::from(
            "cannot capture, mount /self/data, or redirect stdin/input/stdout on a custom ns; mount them in that ns or use output=\"exit-code\"/\"stream\"",
        ));
    }

    let mut arg_bytes = Vec::new();
    for arg in args {
        if arg.as_bytes().contains(&0) {
            return Err(String::from("argument contains NUL byte"));
        }
        arg_bytes.extend_from_slice(arg.as_bytes());
        arg_bytes.push(0);
    }
    if arg_bytes.len() > 4096 {
        return Err(String::from("arguments exceed 4096 bytes"));
    }

    let mut input_path: Option<String> = None;
    let mut capture_path: Option<String> = None;
    let owned_ns = if custom_ns.is_none() {
        Some(Ns::clone_self().map_err(|e| fmt_err("ns_clone", e))?)
    } else {
        None
    };
    let target_ns = custom_ns.unwrap_or_else(|| owned_ns.as_ref().expect("cloned ns").id());

    if custom_ns.is_none() {
        match &resolved {
            Resolved::App { base_dir, .. } => prepare_self_base(target_ns, base_dir),
            Resolved::File(_) => {
                // Direct binaries must not inherit the launcher's `/self/base`.
                let _ = sys::unmount(target_ns, "/self/base");
            }
        }
        prepare_self_data(target_ns, opts.data)?;
    }

    if let Some(stdin_src) = opts.stdin {
        let _ = sys::unmount(target_ns, io::STDIN_PATH);
        sys::mount(target_ns, stdin_src, io::STDIN_PATH, MountMode::Read)
            .map_err(|e| fmt_err("mount stdin", e))?;
    } else if let Some(input_text) = opts.input {
        let tmp = alloc_tmp_path(".mpm_in")?;
        let fd = Fd::open(&tmp, true).map_err(|e| fmt_err("create input", e))?;
        if let Err(e) = fd.write_all(input_text.as_bytes()) {
            drop(fd);
            let _ = sys::remove(&tmp);
            return Err(fmt_err("write input", e));
        }
        drop(fd);
        let _ = sys::unmount(target_ns, io::STDIN_PATH);
        if let Err(e) = sys::mount(target_ns, &tmp, io::STDIN_PATH, MountMode::Read) {
            let _ = sys::remove(&tmp);
            return Err(fmt_err("mount input", e));
        }
        input_path = Some(tmp);
    }

    if let Some(stdout_dst) = opts.stdout {
        if let Ok(st) = sys::stat(stdout_dst) {
            if st.kind == abi::DIR {
                if let Some(tmp) = &input_path {
                    let _ = sys::remove(tmp);
                }
                return Err(fmt_err("create stdout", abi::EISDIR));
            }
        }
        let _ = sys::remove(stdout_dst);
        let res = Fd::open(stdout_dst, true)
            .map_err(|e| fmt_err("create stdout", e))
            .and_then(|_| {
                let _ = sys::unmount(target_ns, io::STDOUT_PATH);
                sys::mount(target_ns, stdout_dst, io::STDOUT_PATH, MountMode::Write)
                    .map_err(|e| fmt_err("mount stdout", e))
            });
        if let Err(e) = res {
            if let Some(tmp) = &input_path {
                let _ = sys::remove(tmp);
            }
            return Err(e);
        }
    } else if capture {
        let tmp = match alloc_tmp_path(".mpm_out") {
            Ok(p) => p,
            Err(e) => {
                if let Some(in_tmp) = &input_path {
                    let _ = sys::remove(in_tmp);
                }
                return Err(e);
            }
        };
        let res = Fd::open(&tmp, true)
            .map_err(|e| fmt_err("create capture", e))
            .and_then(|_| {
                let _ = sys::unmount(target_ns, io::STDOUT_PATH);
                sys::mount(target_ns, &tmp, io::STDOUT_PATH, MountMode::Write)
                    .map_err(|e| fmt_err("mount capture", e))
            });
        if let Err(e) = res {
            let _ = sys::remove(&tmp);
            if let Some(in_tmp) = &input_path {
                let _ = sys::remove(in_tmp);
            }
            return Err(e);
        }
        capture_path = Some(tmp);
    }

    let spawn_res = sys::spawn(resolved.binary(), target_ns, &arg_bytes);
    drop(owned_ns);
    let pid = match spawn_res {
        Ok(pid) => pid,
        Err(e) => {
            if let Some(tmp) = &input_path {
                let _ = sys::remove(tmp);
            }
            if let Some(tmp) = &capture_path {
                let _ = sys::remove(tmp);
            }
            return Err(fmt_err("spawn", e));
        }
    };

    let code = wait_status(pid);
    if let Some(tmp) = &input_path {
        let _ = sys::remove(tmp);
    }
    let text = if let Some(tmp) = capture_path {
        let raw = Fd::open(&tmp, false)
            .and_then(|fd| read_fd_all(&fd))
            .unwrap_or_default();
        let _ = sys::remove(&tmp);
        let mut content = String::from_utf8_lossy(&raw).into_owned();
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

    Ok(RunResult { pid, code, text })
}
