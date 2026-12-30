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
    passwd::authenticate,
    session::{
        build_user_ns, init_passwd, log_event, read_passwd, sanitize_log_field, spawn_shell,
        wait_pid, zeroize_string, LineReader, ReadEvent,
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
        let raw_user = match reader.read_event(&mut stdout, "login: ", true) {
            ReadEvent::Line(line) => line,
            ReadEvent::Cancel => continue,
            ReadEvent::Eof => sys::exit(0),
        };
        let user = raw_user.trim();
        if user.is_empty() {
            continue;
        }
        let mut password = match reader.read_event(&mut stdout, "password: ", false) {
            ReadEvent::Line(pw) => pw,
            ReadEvent::Cancel => continue,
            ReadEvent::Eof => sys::exit(0),
        };

        let mut table = match read_passwd() {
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
        let entry_owned = authenticate(&table, user, &password).map(|e| {
            (
                alloc::string::String::from(e.name),
                alloc::string::String::from(e.home),
            )
        });
        zeroize_string(&mut password);
        zeroize_string(&mut table);
        let Some((name, home)) = entry_owned else {
            log_event(&format!("[login] failed user={safe_user}"));
            let _ = writeln!(stdout, "login incorrect");
            continue;
        };

        let ns = match build_user_ns(&name, &home) {
            Ok(ns) => ns,
            Err(err) => {
                log_event(&format!("[login] ns error user={safe_user}: {err}"));
                let _ = writeln!(stdout, "login: failed to build namespace: {err}");
                continue;
            }
        };
        let pid = match spawn_shell(&ns, &name, &home) {
            Ok(pid) => pid,
            Err(err) => {
                log_event(&format!("[login] spawn error user={safe_user}: {err}"));
                let _ = writeln!(stdout, "login: {err}");
                continue;
            }
        };
        drop(ns);
        log_event(&format!("[login] ok user={safe_user}"));
        let code = wait_pid(pid);
        log_event(&format!("[login] logout user={safe_user} code={code}"));
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    sys::exit(99)
}
