// SPDX-License-Identifier: GPL-3.0-only
//! Management CLI for the `orig` system root account (`status`, `change-password`, `clear-password`).
#![no_std]
#![no_main]

extern crate alloc;

use alloc::{string::String, vec::Vec};
use core::fmt::Write as _;
use libmounty::{
    args::Args,
    io::{self, Fd},
    sys, Heap,
};
use libuser::{
    passwd::{encode_password_hash, find_user, upsert_user, ORIG_HOME, ORIG_USER, PASSWD_PATH},
    session::{load_or_init_passwd, log_event, read_line_prompt, write_file_text},
};

#[global_allocator]
static ALLOC: Heap = Heap::new();

fn prompt_new_password(out: &mut Fd) -> Option<String> {
    let stdin = io::open_stdin().ok()?;
    let pw1 = read_line_prompt(&stdin, out, "new orig password: ", false)?;
    let pw2 = read_line_prompt(&stdin, out, "confirm orig password: ", false)?;
    if pw1 != pw2 {
        let _ = writeln!(out, "orig: passwords do not match");
        return None;
    }
    Some(pw1)
}

fn cmd_status(out: &mut Fd) -> i32 {
    let table = match load_or_init_passwd() {
        Ok(t) => t,
        Err(e) => {
            let _ = writeln!(
                out,
                "orig: cannot access {PASSWD_PATH}: {} ({e})",
                io::err_name(e)
            );
            return 1;
        }
    };
    let state = match find_user(&table, ORIG_USER) {
        Some(e) if e.hash.is_empty() => "empty",
        Some(_) => "set",
        None => "missing",
    };
    let _ = writeln!(out, "account:  {ORIG_USER}");
    let _ = writeln!(out, "home:     {ORIG_HOME}");
    let _ = writeln!(out, "password: {state}");
    0
}

fn cmd_set_password(out: &mut Fd, pw: Option<&str>) -> i32 {
    let table = match load_or_init_passwd() {
        Ok(t) => t,
        Err(e) => {
            let _ = writeln!(
                out,
                "orig: cannot access {PASSWD_PATH}: {} ({e})",
                io::err_name(e)
            );
            return 1;
        }
    };
    let password = match pw {
        Some(p) => String::from(p),
        None => match prompt_new_password(out) {
            Some(p) => p,
            None => return 1,
        },
    };
    let hash = encode_password_hash(ORIG_USER, &password);
    let updated = upsert_user(&table, ORIG_USER, ORIG_HOME, &hash);
    if let Err(e) = write_file_text(PASSWD_PATH, &updated) {
        let _ = writeln!(out, "orig: write {PASSWD_PATH}: {} ({e})", io::err_name(e));
        return 1;
    }
    if password.is_empty() {
        log_event("[orig] password cleared");
        let _ = writeln!(out, "orig password cleared");
    } else {
        log_event("[orig] password updated");
        let _ = writeln!(out, "orig password updated");
    }
    0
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
    let code = match args.first().map(String::as_str) {
        Some("status") if args.len() == 1 => cmd_status(&mut out),
        Some("change-password") if args.len() == 1 => cmd_set_password(&mut out, None),
        Some("change-password") if args.len() == 2 => cmd_set_password(&mut out, Some(&args[1])),
        Some("clear-password") if args.len() == 1 => cmd_set_password(&mut out, Some("")),
        _ => {
            let _ = writeln!(out, "usage:");
            let _ = writeln!(out, "  orig status");
            let _ = writeln!(out, "  orig change-password [password]");
            let _ = writeln!(out, "  orig clear-password");
            2
        }
    };
    sys::exit(code)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    sys::exit(99)
}
