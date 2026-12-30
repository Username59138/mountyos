// SPDX-License-Identifier: GPL-3.0-only
//! Fixed-string line search (`-i` ignore case, `-v` invert, `-n` line numbers).
//! Exits 0 if at least one line matched, 1 if none matched, 2 on error.
#![no_std]
#![no_main]

use core::fmt::Write as _;
use libmounty::{
    args::Args,
    io::{self, Fd},
    sys,
};

const LINE_CAP: usize = 1024;

struct Opts {
    ignore_case: bool,
    invert: bool,
    line_numbers: bool,
}

fn contains(haystack: &[u8], needle: &[u8], ignore_case: bool) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > haystack.len() {
        return false;
    }
    if !ignore_case {
        return haystack.windows(needle.len()).any(|w| w == needle);
    }
    haystack.windows(needle.len()).any(|w| {
        w.iter()
            .zip(needle.iter())
            .all(|(&a, &b)| a.to_ascii_lowercase() == b.to_ascii_lowercase())
    })
}

fn emit_line(
    stdout: &mut Fd,
    prefix: Option<&str>,
    lineno: usize,
    line: &[u8],
    opts: &Opts,
    needle: &[u8],
    matched: &mut bool,
) -> Result<(), isize> {
    let hit = contains(line, needle, opts.ignore_case) ^ opts.invert;
    if !hit {
        return Ok(());
    }
    *matched = true;
    if let Some(p) = prefix {
        let _ = write!(stdout, "{p}:");
    }
    if opts.line_numbers {
        let _ = write!(stdout, "{lineno}:");
    }
    stdout.write_all(line)?;
    stdout.write_all(b"\n")
}

fn grep_fd(
    fd: &Fd,
    stdout: &mut Fd,
    prefix: Option<&str>,
    needle: &[u8],
    opts: &Opts,
    matched: &mut bool,
) -> Result<(), isize> {
    let mut line = [0u8; LINE_CAP];
    let mut line_len = 0usize;
    let mut lineno = 0usize;
    let mut buf = [0u8; 1024];
    loop {
        let n = fd.read(&mut buf)?;
        if n == 0 {
            if line_len > 0 {
                lineno += 1;
                emit_line(
                    stdout,
                    prefix,
                    lineno,
                    &line[..line_len],
                    opts,
                    needle,
                    matched,
                )?;
            }
            return Ok(());
        }
        for &b in &buf[..n] {
            if b == b'\r' {
                continue;
            }
            if b == b'\n' {
                lineno += 1;
                emit_line(
                    stdout,
                    prefix,
                    lineno,
                    &line[..line_len],
                    opts,
                    needle,
                    matched,
                )?;
                line_len = 0;
            } else if line_len < LINE_CAP {
                line[line_len] = b;
                line_len += 1;
            }
        }
    }
}

#[no_mangle]
pub extern "C" fn _start(argc: usize, ptr: *const u8, len: usize) -> ! {
    // SAFETY: kernel passes a valid NUL-separated argument block on the stack.
    let mut args = unsafe { Args::from_raw(argc, ptr, len) };
    let Ok(mut stdout) = io::open_stdout() else {
        sys::exit(2);
    };
    let mut opts = Opts {
        ignore_case: false,
        invert: false,
        line_numbers: false,
    };
    let mut pattern: Option<&str> = None;
    while let Some(arg) = args.next() {
        if arg == "--" {
            pattern = args.next();
            break;
        }
        if arg.starts_with('-') && arg.len() > 1 {
            for b in arg.as_bytes()[1..].iter() {
                match *b {
                    b'i' => opts.ignore_case = true,
                    b'v' => opts.invert = true,
                    b'n' => opts.line_numbers = true,
                    _ => {
                        let _ = writeln!(stdout, "usage: grep [-i] [-v] [-n] <pattern> [file...]");
                        sys::exit(2);
                    }
                }
            }
        } else {
            pattern = Some(arg);
            break;
        }
    }

    let Some(pat) = pattern else {
        let _ = writeln!(stdout, "usage: grep [-i] [-v] [-n] <pattern> [file...]");
        sys::exit(2);
    };

    let mut files = [""; 16];
    let mut file_count = 0usize;
    for path in args {
        if file_count < files.len() {
            files[file_count] = path;
            file_count += 1;
        }
    }

    let mut matched = false;
    let mut had_err = false;
    if file_count == 0 {
        if let Err(e) = io::open_stdin()
            .and_then(|fd| grep_fd(&fd, &mut stdout, None, pat.as_bytes(), &opts, &mut matched))
        {
            let _ = writeln!(stdout, "grep: stdin: {} ({e})", io::err_name(e));
            had_err = true;
        }
    } else {
        let show_name = file_count > 1;
        for &path in &files[..file_count] {
            let prefix = if show_name { Some(path) } else { None };
            if let Err(e) = Fd::open(path, false).and_then(|fd| {
                grep_fd(
                    &fd,
                    &mut stdout,
                    prefix,
                    pat.as_bytes(),
                    &opts,
                    &mut matched,
                )
            }) {
                let _ = writeln!(stdout, "grep: {path}: {} ({e})", io::err_name(e));
                had_err = true;
            }
        }
    }

    if had_err {
        sys::exit(2)
    } else if matched {
        sys::exit(0)
    } else {
        sys::exit(1)
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    sys::exit(99)
}
