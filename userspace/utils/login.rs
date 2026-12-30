// SPDX-License-Identifier: GPL-3.0-only
//! Interactive session login: authenticates against `/cfg/passwd`, builds the
//! user namespace (`orig` gets the full namespace; users get `/users/<name>/mount`),
//! and launches `/apps/sh`.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use core::fmt::Write as _;
use libmounty::{io, sys, Heap};
use libuser::{
    passwd::{find_user, valid_username, verify_dummy_password, verify_password},
    session::{
        build_user_ns, init_passwd, log_event, read_passwd, sanitize_log_field, spawn_shell,
        wait_pid, zeroize_string, LineReader,
    },
};

#[global_allocator]
static ALLOC: Heap = Heap::new();

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let Ok(stdin) = io::open_stdin() else {
        sys::exit(1);
    };
    let Ok(mut stdout) = io::open_stdout() else {
        sys::exit(1);
    };
    let _ = init_passwd();

    let _ = writeln!(
        stdout,
        "MountyOS login (default account: orig, empty password)"
    );
    let mut reader = LineReader::new(&stdin);
    loop {
        let Some(raw_user) = reader.read_line(&mut stdout, "login: ", true) else {
            continue;
        };
        let user = raw_user.trim();
        if user.is_empty() {
            continue;
        }
        let Some(mut password) = reader.read_line(&mut stdout, "password: ", false) else {
            continue;
        };

        let table = match read_passwd() {
            Ok(t) => t,
            Err(e) => {
                zeroize_string(&mut password);
                let _ = writeln!(
                    stdout,
                    "login: cannot read passwd: {} ({e})",
                    io::err_name(e)
                );
                continue;
            }
        };
        let safe_user = sanitize_log_field(user);
        let entry = if valid_username(user) {
            find_user(&table, user)
        } else {
            None
        };
        let Some(entry) = entry else {
            verify_dummy_password(&password);
            zeroize_string(&mut password);
            log_event(&format!("[login] failed user={safe_user}"));
            let _ = writeln!(stdout, "login incorrect");
            continue;
        };
        let ok = verify_password(&entry, &password);
        zeroize_string(&mut password);
        if !ok {
            log_event(&format!("[login] failed user={safe_user}"));
            let _ = writeln!(stdout, "login incorrect");
            continue;
        }

        let ns = match build_user_ns(entry.name, entry.home) {
            Ok(ns) => ns,
            Err(err) => {
                log_event(&format!("[login] ns error user={safe_user}: {err}"));
                let _ = writeln!(stdout, "login: failed to build namespace: {err}");
                continue;
            }
        };
        log_event(&format!("[login] ok user={safe_user}"));
        let pid = match spawn_shell(&ns, entry.name, entry.home) {
            Ok(pid) => pid,
            Err(err) => {
                let _ = writeln!(stdout, "login: {err}");
                continue;
            }
        };
        drop(ns);
        let code = wait_pid(pid);
        log_event(&format!("[login] logout user={safe_user} code={code}"));
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    sys::exit(99)
}
