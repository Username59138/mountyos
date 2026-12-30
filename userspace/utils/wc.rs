// SPDX-License-Identifier: GPL-3.0-only
//! Count lines, words, and bytes in files or `/io/stdin`.
#![no_std]
#![no_main]

use core::fmt::Write as _;
use libmounty::{
    args::Args,
    io::{self, Fd},
    sys,
};

struct Counts {
    lines: u64,
    words: u64,
    bytes: u64,
}

fn count_fd(fd: &Fd) -> Result<Counts, isize> {
    let mut c = Counts {
        lines: 0,
        words: 0,
        bytes: 0,
    };
    let mut in_word = false;
    let mut buf = [0u8; 1024];
    loop {
        let n = fd.read(&mut buf)?;
        if n == 0 {
            return Ok(c);
        }
        c.bytes += n as u64;
        for &b in &buf[..n] {
            if b == b'\n' {
                c.lines += 1;
            }
            if b.is_ascii_whitespace() {
                in_word = false;
            } else if !in_word {
                in_word = true;
                c.words += 1;
            }
        }
    }
}

#[no_mangle]
pub extern "C" fn _start(argc: usize, ptr: *const u8, len: usize) -> ! {
    // SAFETY: kernel passes a valid NUL-separated argument block on the stack.
    let args = unsafe { Args::from_raw(argc, ptr, len) };
    let Ok(mut stdout) = io::open_stdout() else {
        sys::exit(1);
    };
    let mut files = 0usize;
    let mut total = Counts {
        lines: 0,
        words: 0,
        bytes: 0,
    };
    let mut code = 0i32;
    for path in args {
        files += 1;
        match Fd::open(path, false).and_then(|fd| count_fd(&fd)) {
            Ok(c) => {
                total.lines += c.lines;
                total.words += c.words;
                total.bytes += c.bytes;
                let _ = writeln!(stdout, "{} {} {} {path}", c.lines, c.words, c.bytes);
            }
            Err(e) => {
                let _ = writeln!(stdout, "wc: {path}: {} ({e})", io::err_name(e));
                code = 1;
            }
        }
    }
    if files == 0 {
        match io::open_stdin().and_then(|fd| count_fd(&fd)) {
            Ok(c) => {
                let _ = writeln!(stdout, "{} {} {}", c.lines, c.words, c.bytes);
            }
            Err(e) => {
                let _ = writeln!(stdout, "wc: stdin: {} ({e})", io::err_name(e));
                code = 1;
            }
        }
    } else if files > 1 {
        let _ = writeln!(
            stdout,
            "{} {} {} total",
            total.lines, total.words, total.bytes
        );
    }
    sys::exit(code)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    sys::exit(99)
}
