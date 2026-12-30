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
        encode_password_hash, find_user, is_valid_pbkdf2_hash, upsert_user, valid_password,
        MAX_PASSWORD_LEN, ORIG_HOME, ORIG_USER, PASSWD_PATH,
    },
    session::{log_event, prompt_new_password, read_passwd, write_file_text, zeroize_string},
};

#[global_allocator]
static ALLOC: Heap = Heap::new();

fn cmd_status(out: &mut Fd) -> i32 {
    let mut table = match read_passwd() {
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
        Some(e) if e.hash == "!" => "locked",
        Some(e) if is_valid_pbkdf2_hash(e.hash) => "set",
        Some(_) => "invalid",
        None => "missing",
    };
    zeroize_string(&mut table);
    let _ = writeln!(out, "account:  {ORIG_USER}");
    let _ = writeln!(out, "home:     {ORIG_HOME}");
    let _ = writeln!(out, "password: {state}");
    0
}

fn cmd_set_password(out: &mut Fd, pw: Option<&str>, allow_empty: bool) -> i32 {
    let mut table = match read_passwd() {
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
                zeroize_string(&mut table);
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
            None => {
                zeroize_string(&mut table);
                return 1;
            }
        },
    };
    let empty = password.is_empty();
    if empty && !allow_empty {
        zeroize_string(&mut password);
        zeroize_string(&mut table);
        let _ = writeln!(
            out,
            "orig: password cannot be empty (use orig clear-password to clear it)"
        );
        return 2;
    }
    let hash = encode_password_hash(ORIG_USER, &password);
    zeroize_string(&mut password);
    let mut updated = upsert_user(&table, ORIG_USER, ORIG_HOME, &hash);
    zeroize_string(&mut table);
    let res = write_file_text(PASSWD_PATH, &updated);
    zeroize_string(&mut updated);
    if let Err(e) = res {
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
    let Ok(mut out) = io::open_stdout() else {
        sys::exit(1);
    };
    // SAFETY: kernel passes a valid NUL-separated argument block on the stack.
    let mut raw_args = unsafe { Args::from_raw(argc, ptr, len) };
    let mut args = Vec::new();
    while let Some(res) = raw_args.next_str() {
        let Ok(s) = res else {
            let _ = writeln!(out, "orig: invalid UTF-8 argument");
            sys::exit(2);
        };
        args.push(String::from(s));
    }
    let code = match args.first().map(String::as_str) {
        Some("status") if args.len() == 1 => cmd_status(&mut out),
        Some("change-password") if args.len() == 1 => cmd_set_password(&mut out, None, false),
        Some("change-password") if args.len() == 2 => {
            cmd_set_password(&mut out, Some(&args[1]), false)
        }
        Some("clear-password") if args.len() == 1 => cmd_set_password(&mut out, Some(""), true),
        _ => {
            let _ = writeln!(out, "usage:");
            let _ = writeln!(out, "  orig status");
            let _ = writeln!(out, "  orig change-password [password]");
            let _ = writeln!(out, "  orig clear-password");
            2
        }
    };
    for a in &mut args {
        zeroize_string(a);
    }
    sys::exit(code)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    sys::exit(99)
}
