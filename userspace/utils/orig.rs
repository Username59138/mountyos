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
    passwd::{
        encode_password_hash, find_user, upsert_user, valid_password, MAX_PASSWORD_LEN, ORIG_HOME,
        ORIG_USER, PASSWD_PATH,
    },
    session::{log_event, prompt_new_password, read_passwd, write_file_text, zeroize_string},
};

#[global_allocator]
static ALLOC: Heap = Heap::new();

fn cmd_status(out: &mut Fd) -> i32 {
    let table = match read_passwd() {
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
    let table = match read_passwd() {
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
    let mut password = match pw {
        Some(p) => {
            if !valid_password(p) {
                let _ = writeln!(
                    out,
                    "orig: invalid password (use printable ASCII, max {MAX_PASSWORD_LEN} bytes)"
                );
                return 2;
            }
            String::from(p)
        }
        None => match prompt_new_password(out, "orig", "orig ") {
            Some(p) => p,
            None => return 1,
        },
    };
    let empty = password.is_empty();
    let hash = encode_password_hash(ORIG_USER, &password);
    zeroize_string(&mut password);
    let updated = upsert_user(&table, ORIG_USER, ORIG_HOME, &hash);
    if let Err(e) = write_file_text(PASSWD_PATH, &updated) {
        let _ = writeln!(out, "orig: write {PASSWD_PATH}: {} ({e})", io::err_name(e));
        return 1;
    }
    if empty {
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
