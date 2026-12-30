// SPDX-License-Identifier: GPL-3.0-only
//! `su` ("Switch User"): open an interactive `/apps/sh` session as another user
//! (defaults to `orig`) via `/srv/tuid`, or directly when dropping privileges from `orig`.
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
    passwd::{find_user, ORIG_USER, PASSWD_PATH},
    session::{
        build_user_ns, log_event, read_fd_all, read_file_text, read_line_prompt, spawn_shell,
        wait_pid,
    },
    tuid::{encode_su, parse_response, TUID_SRV},
};

#[global_allocator]
static ALLOC: Heap = Heap::new();

fn run_direct_drop(out: &mut Fd, target: &str) -> Option<i32> {
    if target == ORIG_USER {
        return None;
    }
    let table = read_file_text(PASSWD_PATH).ok()?;
    let entry = find_user(&table, target)?;
    let ns = match build_user_ns(entry.name, entry.home) {
        Ok(ns) => ns,
        Err(err) => {
            let _ = writeln!(out, "su: {err}");
            return Some(1);
        }
    };
    log_event(&format!("[su] drop -> {target}"));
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

    if let Some(code) = run_direct_drop(&mut out, target) {
        sys::exit(code);
    }

    let Ok(stdin) = io::open_stdin() else {
        sys::exit(1);
    };
    let prompt = format!("password for {target}: ");
    let Some(password) = read_line_prompt(&stdin, &mut out, &prompt, false) else {
        sys::exit(1);
    };
    let packet = match encode_su(target, &password) {
        Ok(p) => p,
        Err(e) => {
            let _ = writeln!(out, "su: {e}");
            sys::exit(2);
        }
    };
    let fd = match Fd::open(TUID_SRV, false) {
        Ok(fd) => fd,
        Err(e) => {
            let _ = writeln!(out, "su: {TUID_SRV}: {} ({e})", io::err_name(e));
            sys::exit(1);
        }
    };
    if let Err(e) = fd.write_all(&packet) {
        let _ = writeln!(out, "su: send failed: {} ({e})", io::err_name(e));
        sys::exit(1);
    }
    let raw = match read_fd_all(&fd) {
        Ok(r) => r,
        Err(e) => {
            let _ = writeln!(out, "su: read reply failed: {} ({e})", io::err_name(e));
            sys::exit(1);
        }
    };
    let text = core::str::from_utf8(&raw).unwrap_or("");
    match parse_response(text) {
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
