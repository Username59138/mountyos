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
        let mut capture_path: Option<String> = None;

        let owned_ns = if opts.ns.is_none() {
            Some(Ns::clone_self().map_err(|e| fmt_err("ns_clone", e))?)
        } else {
            None
        };
        let target_ns = opts
            .ns
            .unwrap_or_else(|| owned_ns.as_ref().expect("cloned ns").id());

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

fn read_line(stdin: &Fd, stdout: &mut Fd, out: &mut String, prev_cr: &mut bool) -> bool {
    out.clear();
    let mut byte = [0u8; 1];
    loop {
        match stdin.read(&mut byte) {
            Ok(0) | Err(_) => return false,
            Ok(_) => (),
        }
        let b = byte[0];
        if b == b'\n' && *prev_cr {
            *prev_cr = false;
            continue;
        }
        *prev_cr = b == b'\r';
        match b {
            b'\r' | b'\n' => {
                let _ = stdout.write_all(b"\n");
                return true;
            }
            3 => {
                out.clear();
                let _ = stdout.write_all(b"^C\n");
                return true;
            }
            4 => {
                if out.is_empty() {
                    let _ = stdout.write_all(b"\n");
                    return false;
                }
            }
            8 | 127 => {
                if out.pop().is_some() {
                    let _ = stdout.write_all(b"\x08 \x08");
                }
            }
            b' '..=b'~' | b'\t' => {
                out.push(b as char);
                let _ = stdout.write_all(&[b]);
            }
            _ => (),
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
    let mut pending = String::new();
    let mut line = String::new();
    let mut prev_cr = false;

    loop {
        if pending.is_empty() {
            let prompt = format!("{}> ", shell.cwd());
            shell.host.write_out(&prompt);
        } else {
            shell.host.write_out(".. ");
        }
        if !read_line(&stdin, &mut shell.host.stdout, &mut line, &mut prev_cr) {
            sys::exit(0);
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
