// SPDX-License-Identifier: GPL-3.0-only
//! Pure `/io/stdin` filter: print the first N lines (`-n N`, default 10).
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
    if let Some(arg) = args.next() {
        if arg == "-n" {
            let Some(num) = args.next().and_then(parse_usize) else {
                let _ = writeln!(stdout, "usage: head [-n count]  (reads /io/stdin; in sh pass input=... or stdin=\"...\")");
                sys::exit(2);
            };
            limit = num;
            if args.next().is_some() {
                let _ = writeln!(stdout, "usage: head [-n count]  (reads /io/stdin; in sh pass input=... or stdin=\"...\")");
                sys::exit(2);
            }
        } else {
            let _ = writeln!(
                stdout,
                "usage: head [-n count]  (reads /io/stdin; in sh pass input=... or stdin=\"...\")"
            );
            sys::exit(2);
        }
    }

    match io::open_stdin().and_then(|fd| head_fd(&fd, &stdout, limit)) {
        Ok(()) => sys::exit(0),
        Err(e) => {
            let _ = writeln!(stdout, "head: stdin: {} ({e})", io::err_name(e));
            sys::exit(1)
        }
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    sys::exit(99)
}
