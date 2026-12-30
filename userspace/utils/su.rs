// SPDX-License-Identifier: GPL-3.0-only
//! `su` ("Switch User"): open an interactive `/apps/sh` session as another user
//! (defaults to `orig`) via `/srv/tuid`, or directly when already `orig`.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::{format, string::String, vec::Vec};
use core::fmt::Write as _;
use libmounty::{
    args::Args,
    io::{self, Fd},
    sys, Heap,
};
use libuser::{
    passwd::{find_user, ORIG_USER},
    session::{
        build_user_ns, call_tuid, log_event, read_line_prompt, read_passwd, sanitize_log_field,
        spawn_shell, wait_pid, zeroize_string,
    },
    sha256::zeroize_bytes,
    tuid::encode_su,
};

#[global_allocator]
static ALLOC: Heap = Heap::new();

fn run_direct_if_privileged(out: &mut Fd, target: &str) -> Option<i32> {
    let table = read_passwd().ok()?;
    let Some(entry) = find_user(&table, target) else {
        let _ = writeln!(out, "su: unknown user '{target}'");
        return Some(1);
    };
    let ns = match build_user_ns(entry.name, entry.home) {
        Ok(ns) => ns,
        Err(err) => {
            let _ = writeln!(out, "su: {err}");
            return Some(1);
        }
    };
    log_event(&format!("[su] direct -> {}", sanitize_log_field(target)));
    let pid = match spawn_shell(&ns, entry.name, entry.home) {
        Ok(pid) => pid,
        Err(err) => {
            let _ = writeln!(out, "su: {err}");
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
    let target = match args.as_slice() {
        [] => ORIG_USER,
        [u] => u.as_str(),
        _ => {
            let _ = writeln!(out, "usage: su [user]");
            sys::exit(2);
        }
    };

    if let Some(code) = run_direct_if_privileged(&mut out, target) {
        sys::exit(code);
    }

    let Ok(stdin) = io::open_stdin() else {
        sys::exit(1);
    };
    let prompt = format!("password for {target}: ");
    let Some(mut password) = read_line_prompt(&stdin, &mut out, &prompt, false) else {
        sys::exit(1);
    };
    let res = encode_su(target, &password);
    zeroize_string(&mut password);
    let mut packet = match res {
        Ok(p) => p,
        Err(e) => {
            let _ = writeln!(out, "su: {e}");
            sys::exit(2);
        }
    };
    let call_res = call_tuid(&packet);
    zeroize_bytes(&mut packet);
    match call_res {
        Ok(code) => sys::exit(code),
        Err(msg) => {
            let _ = writeln!(out, "su: {msg}");
            sys::exit(1);
        }
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    sys::exit(99)
}
