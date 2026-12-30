// SPDX-License-Identifier: GPL-3.0-only
//! `tuid` ("That User Is Doing"): run a command in another user's namespace
//! (defaults to `orig`) via `/srv/tuid`, or directly when dropping privileges from `orig`.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::{format, string::String, vec::Vec};
use core::fmt::Write as _;
use libmounty::{
    args::Args,
    io::{self, Fd},
    sys, Heap, MountMode,
};
use libmpm::resolve::{resolve, OsProbe, Resolved};
use libuser::{
    passwd::{find_user, ORIG_USER, PASSWD_PATH},
    session::{
        build_user_ns, ensure_dir, log_event, read_fd_all, read_file_text, read_line_prompt,
        wait_pid,
    },
    tuid::{encode_exec, parse_response, TUID_SRV},
};

#[global_allocator]
static ALLOC: Heap = Heap::new();

fn run_direct_drop(out: &mut Fd, target: &str, cmd: &str, cmd_args: &[String]) -> Option<i32> {
    if target == ORIG_USER {
        return None;
    }
    let table = read_file_text(PASSWD_PATH).ok()?;
    let entry = find_user(&table, target)?;
    let ns = match build_user_ns(entry.name, entry.home) {
        Ok(ns) => ns,
        Err(err) => {
            let _ = writeln!(out, "tuid: {err}");
            return Some(1);
        }
    };
    let resolved = match resolve(&mut OsProbe, cmd, &["/apps"]) {
        Ok(r) => r,
        Err(err) => {
            let _ = writeln!(out, "tuid: resolve '{cmd}': {err:?}");
            return Some(1);
        }
    };
    match &resolved {
        Resolved::App { base_dir, .. } => {
            let self_dir = format!("/ns/{}/self", ns.id());
            let _ = ensure_dir(&self_dir);
            let _ = ns.unmount("/self/base");
            let _ = ns.mount(base_dir, "/self/base", MountMode::Read);
        }
        Resolved::File(_) => {
            let _ = ns.unmount("/self/base");
        }
    }
    let mut arg_bytes = Vec::new();
    for a in cmd_args {
        arg_bytes.extend_from_slice(a.as_bytes());
        arg_bytes.push(0);
    }
    log_event(&format!("[tuid] drop -> {target}: {cmd}"));
    let pid = match sys::spawn(resolved.binary(), ns.id(), &arg_bytes) {
        Ok(pid) => pid,
        Err(e) => {
            let _ = writeln!(out, "tuid: spawn: {} ({e})", io::err_name(e));
            return Some(1);
        }
    };
    drop(ns);
    Some(wait_pid(pid))
}

#[no_mangle]
pub extern "C" fn _start(argc: usize, ptr: *const u8, len: usize) -> ! {
    // SAFETY: kernel passes a valid NUL-separated argument block on the stack.
    let args: Vec<String> = unsafe { Args::from_raw(argc, ptr, len) }
        .map(String::from)
        .collect();
    let Ok(mut out) = io::open_stdout() else {
        sys::exit(1);
    };

    let mut target = String::from(ORIG_USER);
    let mut i = 0usize;
    if args.get(i).map(String::as_str) == Some("-u") {
        let Some(u) = args.get(i + 1) else {
            let _ = writeln!(out, "usage: tuid [-u <user>] <cmd> [args...]");
            sys::exit(2);
        };
        target = u.clone();
        i += 2;
    }
    if i >= args.len() {
        let _ = writeln!(out, "usage: tuid [-u <user>] <cmd> [args...]");
        sys::exit(2);
    }
    let cmd = &args[i];
    let cmd_args = &args[i + 1..];

    if let Some(code) = run_direct_drop(&mut out, &target, cmd, cmd_args) {
        sys::exit(code);
    }

    let Ok(stdin) = io::open_stdin() else {
        sys::exit(1);
    };
    let prompt = format!("tuid password for {target}: ");
    let Some(password) = read_line_prompt(&stdin, &mut out, &prompt, false) else {
        sys::exit(1);
    };
    let packet = match encode_exec(&target, &password, cmd, cmd_args) {
        Ok(p) => p,
        Err(e) => {
            let _ = writeln!(out, "tuid: {e}");
            sys::exit(2);
        }
    };
    let fd = match Fd::open(TUID_SRV, false) {
        Ok(fd) => fd,
        Err(e) => {
            let _ = writeln!(out, "tuid: {TUID_SRV}: {} ({e})", io::err_name(e));
            sys::exit(1);
        }
    };
    if let Err(e) = fd.write_all(&packet) {
        let _ = writeln!(out, "tuid: send failed: {} ({e})", io::err_name(e));
        sys::exit(1);
    }
    let raw = match read_fd_all(&fd) {
        Ok(r) => r,
        Err(e) => {
            let _ = writeln!(out, "tuid: read reply failed: {} ({e})", io::err_name(e));
            sys::exit(1);
        }
    };
    let text = core::str::from_utf8(&raw).unwrap_or("");
    match parse_response(text) {
        Ok(code) => sys::exit(code),
        Err(msg) => {
            let _ = writeln!(out, "tuid: {msg}");
            sys::exit(1);
        }
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    sys::exit(99)
}
