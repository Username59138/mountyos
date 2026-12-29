// SPDX-License-Identifier: GPL-3.0-only
//! Minimal external utility: concatenates arguments to `/io/stdout`.
//! Supports `--exit <code_int>` as leading arguments for testing exit codes.
#![no_std]
#![no_main]

use libmounty::{args::Args, io, sys};

fn parse_i32(s: &str) -> Option<i32> {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let (neg, rest) = if bytes[0] == b'-' {
        (true, &bytes[1..])
    } else {
        (false, bytes)
    };
    if rest.is_empty() {
        return None;
    }
    let mut val = 0i32;
    for &b in rest {
        if !b.is_ascii_digit() {
            return None;
        }
        val = val.checked_mul(10)?.checked_add((b - b'0') as i32)?;
    }
    Some(if neg { -val } else { val })
}

#[no_mangle]
pub extern "C" fn _start(argc: usize, ptr: *const u8, len: usize) -> ! {
    // SAFETY: kernel passes a valid NUL-separated argument block on the stack.
    let mut args = unsafe { Args::from_raw(argc, ptr, len) };
    let Ok(stdout) = io::open_stdout() else {
        sys::exit(1);
    };
    let mut exit_code = 0i32;
    if let Some(first) = args.next() {
        if first == "--exit" {
            if let Some(code_str) = args.next() {
                exit_code = parse_i32(code_str).unwrap_or(2);
            } else {
                sys::exit(2);
            }
        } else {
            let _ = stdout.write_all(first.as_bytes());
        }
    }
    for arg in args {
        let _ = stdout.write_all(arg.as_bytes());
    }
    let _ = stdout.write_all(b"\n");
    sys::exit(exit_code)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    sys::exit(99)
}
