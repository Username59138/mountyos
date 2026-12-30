// SPDX-License-Identifier: GPL-3.0-only
//! `tuid` ("That User Is Doing"): run a command in another user's namespace
//! (defaults to `orig`) via `/srv/tuid`, or directly when already `orig`.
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
use libuser::{
    passwd::{find_user, valid_username, ORIG_USER, PASSWD_PATH},
    session::{
        build_user_ns, call_tuid, encode_args, log_event, read_line_prompt, read_passwd,
        sanitize_log_field, spawn_command, wait_pid, zeroize_string,
    },
    sha256::zeroize_bytes,
    tuid::encode_exec,
};

#[global_allocator]
static ALLOC: Heap = Heap::new();

fn run_direct_if_privileged(
    out: &mut Fd,
    target: &str,
    cmd: &str,
    cmd_args: &[String],
) -> Option<i32> {
    let st = sys::stat(PASSWD_PATH).ok()?;
    if st.mode != MountMode::Write as u8 {
        return None;
    }
    let mut table = read_passwd().ok()?;
    let entry_owned =
        find_user(&table, target).map(|e| (String::from(e.name), String::from(e.home)));
    zeroize_string(&mut table);
    let Some((name, home)) = entry_owned else {
        let _ = writeln!(out, "tuid: unknown user '{target}'");
        return Some(1);
    };
    let arg_bytes = match encode_args(cmd_args) {
        Ok(b) => b,
        Err(e) => {
            let _ = writeln!(out, "tuid: {e}");
            return Some(2);
        }
    };
    let ns = match build_user_ns(&name, &home) {
        Ok(ns) => ns,
        Err(err) => {
            let _ = writeln!(out, "tuid: {err}");
            return Some(1);
        }
    };
    let pid = match spawn_command(&ns, &name, cmd, &arg_bytes) {
        Ok(pid) => pid,
        Err(err) => {
            let _ = writeln!(out, "tuid: {err}");
            return Some(1);
        }
    };
    drop(ns);
    log_event(&format!(
        "[tuid] direct -> {}: {}",
        sanitize_log_field(target),
        sanitize_log_field(cmd)
    ));
    Some(wait_pid(pid))
}

#[no_mangle]
pub extern "C" fn _start(argc: usize, ptr: *const u8, len: usize) -> ! {
    let Ok(mut out) = io::open_stdout() else {
        sys::exit(1);
    };
    // SAFETY: kernel passes a valid NUL-separated argument block on the stack.
    let mut raw_args = unsafe { Args::from_raw(argc, ptr, len) };
    let mut args = Vec::new();
    while let Some(res) = raw_args.next_str() {
        let Ok(s) = res else {
            let _ = writeln!(out, "tuid: invalid UTF-8 argument");
            sys::exit(2);
        };
        args.push(String::from(s));
    }

    let mut target = String::from(ORIG_USER);
    let mut i = 0usize;
    if args.get(i).map(String::as_str) == Some("-u") {
        let Some(u) = args.get(i + 1) else {
            let _ = writeln!(out, "usage: tuid [-u <user>] [--] <cmd> [args...]");
            sys::exit(2);
        };
        target = u.clone();
        i += 2;
    }
    if args.get(i).map(String::as_str) == Some("--") {
        i += 1;
    }
    if i >= args.len() {
        let _ = writeln!(out, "usage: tuid [-u <user>] [--] <cmd> [args...]");
        sys::exit(2);
    }
    if !valid_username(&target) {
        let _ = writeln!(out, "tuid: invalid username '{target}'");
        sys::exit(2);
    }
    let cmd = &args[i];
    let cmd_args = &args[i + 1..];

    if let Some(code) = run_direct_if_privileged(&mut out, &target, cmd, cmd_args) {
        sys::exit(code);
    }

    let Ok(stdin) = io::open_stdin() else {
        sys::exit(1);
    };
    let prompt = format!("tuid password for {target}: ");
    let Some(mut password) = read_line_prompt(&stdin, &mut out, &prompt, false) else {
        sys::exit(1);
    };
    let res = encode_exec(&target, &password, cmd, cmd_args);
    zeroize_string(&mut password);
    let mut packet = match res {
        Ok(p) => p,
        Err(e) => {
            let _ = writeln!(out, "tuid: {e}");
            sys::exit(2);
        }
    };
    let call_res = call_tuid(&packet);
    zeroize_bytes(&mut packet);
    match call_res {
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
