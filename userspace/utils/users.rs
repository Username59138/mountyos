// SPDX-License-Identifier: GPL-3.0-only
//! User account management CLI: `add`, `list`, `del`, `change-password`.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::{format, string::String, vec::Vec};
use core::fmt::Write as _;
use libmounty::{
    args::Args,
    io::{self, ensure_dir, Fd},
    sys, Heap,
};
use libuser::{
    mount_cfg::default_user_mount,
    passwd::{
        encode_password_hash, find_user, parse_line, remove_user, upsert_user, valid_password,
        valid_username, MAX_PASSWORD_LEN, ORIG_USER, PASSWD_PATH,
    },
    session::{log_event, prompt_new_password, read_passwd, write_file_text, zeroize_string},
};

#[global_allocator]
static ALLOC: Heap = Heap::new();

fn cmd_list(out: &mut Fd) -> i32 {
    let table = match read_passwd() {
        Ok(t) => t,
        Err(e) => {
            let _ = writeln!(
                out,
                "users: cannot read {PASSWD_PATH}: {} ({e})",
                io::err_name(e)
            );
            return 1;
        }
    };
    let mut count = 0usize;
    for line in table.lines() {
        if let Some(entry) = parse_line(line) {
            if entry.name == ORIG_USER {
                continue;
            }
            let _ = writeln!(out, "{}\t{}", entry.name, entry.home);
            count += 1;
        }
    }
    if count == 0 {
        let _ = writeln!(out, "(no regular users)");
    }
    0
}

fn cmd_add(out: &mut Fd, name: &str, pw_arg: Option<&str>) -> i32 {
    if name == ORIG_USER {
        let _ = writeln!(out, "users: '{ORIG_USER}' is the system root account");
        return 2;
    }
    if !valid_username(name) {
        let _ = writeln!(
            out,
            "users: invalid username '{name}' (use lowercase [a-z][a-z0-9_-]*)"
        );
        return 2;
    }
    let table = match read_passwd() {
        Ok(t) => t,
        Err(e) => {
            let _ = writeln!(
                out,
                "users: cannot access {PASSWD_PATH}: {} ({e})",
                io::err_name(e)
            );
            return 1;
        }
    };
    if find_user(&table, name).is_some() {
        let _ = writeln!(out, "users: user '{name}' already exists");
        return 1;
    }
    let mut password = match pw_arg {
        Some(p) => {
            if !valid_password(p) {
                let _ = writeln!(
                    out,
                    "users: invalid password (use printable ASCII, max {MAX_PASSWORD_LEN} bytes)"
                );
                return 2;
            }
            String::from(p)
        }
        None => match prompt_new_password(out, "users", "") {
            Some(p) => p,
            None => return 1,
        },
    };
    let home = format!("/users/{name}");
    if let Err(e) = ensure_dir("/users").and_then(|()| ensure_dir(&home)) {
        zeroize_string(&mut password);
        let _ = writeln!(out, "users: mkdir {home}: {} ({e})", io::err_name(e));
        return 1;
    }
    let mount_path = format!("{home}/mount");
    let cfg = default_user_mount(name);
    if let Err(e) = write_file_text(&mount_path, &cfg) {
        zeroize_string(&mut password);
        let _ = writeln!(out, "users: write {mount_path}: {} ({e})", io::err_name(e));
        return 1;
    }
    let hash = encode_password_hash(name, &password);
    zeroize_string(&mut password);
    let updated = upsert_user(&table, name, &home, &hash);
    if let Err(e) = write_file_text(PASSWD_PATH, &updated) {
        let _ = writeln!(out, "users: write {PASSWD_PATH}: {} ({e})", io::err_name(e));
        return 1;
    }
    log_event(&format!("[users] added {name}"));
    let _ = writeln!(
        out,
        "created user '{name}' (home: {home}, config: {mount_path})"
    );
    0
}

fn cmd_del(out: &mut Fd, name: &str) -> i32 {
    if name == ORIG_USER {
        let _ = writeln!(out, "users: cannot delete '{ORIG_USER}'");
        return 2;
    }
    let table = match read_passwd() {
        Ok(t) => t,
        Err(e) => {
            let _ = writeln!(
                out,
                "users: cannot access {PASSWD_PATH}: {} ({e})",
                io::err_name(e)
            );
            return 1;
        }
    };
    let (updated, removed) = remove_user(&table, name);
    if !removed {
        let _ = writeln!(out, "users: unknown user '{name}'");
        return 1;
    }
    if let Err(e) = write_file_text(PASSWD_PATH, &updated) {
        let _ = writeln!(out, "users: write {PASSWD_PATH}: {} ({e})", io::err_name(e));
        return 1;
    }
    log_event(&format!("[users] removed {name}"));
    let _ = writeln!(out, "removed user '{name}'");
    0
}

fn cmd_change_password(out: &mut Fd, name: &str, pw_arg: Option<&str>) -> i32 {
    if name == ORIG_USER {
        let _ = writeln!(
            out,
            "users: use orig(\"change-password\") to change '{ORIG_USER}' password"
        );
        return 2;
    }
    let table = match read_passwd() {
        Ok(t) => t,
        Err(e) => {
            let _ = writeln!(
                out,
                "users: cannot access {PASSWD_PATH}: {} ({e})",
                io::err_name(e)
            );
            return 1;
        }
    };
    let Some(entry) = find_user(&table, name) else {
        let _ = writeln!(out, "users: unknown user '{name}'");
        return 1;
    };
    let home = String::from(entry.home);
    let mut password = match pw_arg {
        Some(p) => {
            if !valid_password(p) {
                let _ = writeln!(
                    out,
                    "users: invalid password (use printable ASCII, max {MAX_PASSWORD_LEN} bytes)"
                );
                return 2;
            }
            String::from(p)
        }
        None => match prompt_new_password(out, "users", "") {
            Some(p) => p,
            None => return 1,
        },
    };
    let hash = encode_password_hash(name, &password);
    zeroize_string(&mut password);
    let updated = upsert_user(&table, name, &home, &hash);
    if let Err(e) = write_file_text(PASSWD_PATH, &updated) {
        let _ = writeln!(out, "users: write {PASSWD_PATH}: {} ({e})", io::err_name(e));
        return 1;
    }
    log_event(&format!("[users] password changed for {name}"));
    let _ = writeln!(out, "password updated for '{name}'");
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
        Some("list") if args.len() == 1 => cmd_list(&mut out),
        Some("add") if args.len() == 2 => cmd_add(&mut out, &args[1], None),
        Some("add") if args.len() == 3 => cmd_add(&mut out, &args[1], Some(&args[2])),
        Some("del") if args.len() == 2 => cmd_del(&mut out, &args[1]),
        Some("change-password") if args.len() == 2 => cmd_change_password(&mut out, &args[1], None),
        Some("change-password") if args.len() == 3 => {
            cmd_change_password(&mut out, &args[1], Some(&args[2]))
        }
        _ => {
            let _ = writeln!(out, "usage:");
            let _ = writeln!(out, "  users list");
            let _ = writeln!(out, "  users add <name> [password]");
            let _ = writeln!(out, "  users del <name>");
            let _ = writeln!(out, "  users change-password <name> [password]");
            2
        }
    };
    sys::exit(code)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    sys::exit(99)
}
