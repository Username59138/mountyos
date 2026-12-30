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
    passwd::{find_user, verify_password},
    session::{
        build_user_ns, load_or_init_passwd, log_event, read_line_prompt, spawn_shell, wait_pid,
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
    let _ = load_or_init_passwd();

    let _ = writeln!(
        stdout,
        "MountyOS login (default account: orig, empty password)"
    );
    loop {
        let Some(raw_user) = read_line_prompt(&stdin, &mut stdout, "login: ", true) else {
            continue;
        };
        let user = raw_user.trim();
        if user.is_empty() {
            continue;
        }
        let Some(password) = read_line_prompt(&stdin, &mut stdout, "password: ", false) else {
            continue;
        };

        let table = match load_or_init_passwd() {
            Ok(t) => t,
            Err(e) => {
                let _ = writeln!(
                    stdout,
                    "login: cannot read passwd: {} ({e})",
                    io::err_name(e)
                );
                continue;
            }
        };
        let Some(entry) = find_user(&table, user) else {
            log_event(&format!("[login] failed user={user}"));
            let _ = writeln!(stdout, "login incorrect");
            continue;
        };
        if !verify_password(&entry, &password) {
            log_event(&format!("[login] failed user={user}"));
            let _ = writeln!(stdout, "login incorrect");
            continue;
        }

        let ns = match build_user_ns(entry.name, entry.home) {
            Ok(ns) => ns,
            Err(err) => {
                log_event(&format!("[login] ns error user={user}: {err}"));
                let _ = writeln!(stdout, "login: failed to build namespace: {err}");
                continue;
            }
        };
        log_event(&format!("[login] ok user={user}"));
        let pid = match spawn_shell(&ns, entry.name, entry.home) {
            Ok(pid) => pid,
            Err(err) => {
                let _ = writeln!(stdout, "login: {err}");
                continue;
            }
        };
        drop(ns);
        let code = wait_pid(pid);
        log_event(&format!("[login] logout user={user} code={code}"));
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    sys::exit(99)
}
