// SPDX-License-Identifier: GPL-3.0-only
//! Print the first N lines (`-n N`, default 10) of files or `/io/stdin`.
#![no_std]
#![no_main]

use core::fmt::Write as _;
use libmounty::{
    args::Args,
    io::{self, Fd},
    sys,
};

fn parse_usize(s: &str) -> Option<usize> {
    if s.is_empty() {
        return None;
    }
    let mut val = 0usize;
    for b in s.bytes() {
        if !b.is_ascii_digit() {
            return None;
        }
        val = val.checked_mul(10)?.checked_add((b - b'0') as usize)?;
    }
    Some(val)
}

fn head_fd(fd: &Fd, stdout: &Fd, limit: usize) -> Result<(), isize> {
    if limit == 0 {
        return Ok(());
    }
    let mut lines = 0usize;
    let mut buf = [0u8; 1024];
    loop {
        let n = fd.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        let mut end = n;
        for (i, &b) in buf[..n].iter().enumerate() {
            if b == b'\n' {
                lines += 1;
                if lines >= limit {
                    end = i + 1;
                    break;
                }
            }
        }
        stdout.write_all(&buf[..end])?;
        if lines >= limit {
            return Ok(());
        }
    }
}

#[no_mangle]
pub extern "C" fn _start(argc: usize, ptr: *const u8, len: usize) -> ! {
    // SAFETY: kernel passes a valid NUL-separated argument block on the stack.
    let mut args = unsafe { Args::from_raw(argc, ptr, len) };
    let Ok(mut stdout) = io::open_stdout() else {
        sys::exit(1);
    };
    let mut limit = 10usize;
    let mut first_file: Option<&str> = None;
    while let Some(arg) = args.next() {
        if arg == "-n" {
            let Some(num) = args.next().and_then(parse_usize) else {
                let _ = writeln!(stdout, "usage: head [-n count] [file...]");
                sys::exit(2);
            };
            limit = num;
        } else {
            first_file = Some(arg);
            break;
        }
    }

    let mut code = 0i32;
    if let Some(path) = first_file {
        if let Err(e) = Fd::open(path, false).and_then(|fd| head_fd(&fd, &stdout, limit)) {
            let _ = writeln!(stdout, "head: {path}: {} ({e})", io::err_name(e));
            code = 1;
        }
        for path in args {
            if let Err(e) = Fd::open(path, false).and_then(|fd| head_fd(&fd, &stdout, limit)) {
                let _ = writeln!(stdout, "head: {path}: {} ({e})", io::err_name(e));
                code = 1;
            }
        }
    } else if let Err(e) = io::open_stdin().and_then(|fd| head_fd(&fd, &stdout, limit)) {
        let _ = writeln!(stdout, "head: stdin: {} ({e})", io::err_name(e));
        code = 1;
    }
    sys::exit(code)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    sys::exit(99)
}
