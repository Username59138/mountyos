// SPDX-License-Identifier: GPL-3.0-only
//! Minimal external utility: concatenates arguments to `/io/stdout`.
//! Supports `--exit <code_int>` and `--` as leading arguments.
#![no_std]
#![no_main]

use libmounty::{args::Args, io, sys};

#[no_mangle]
pub extern "C" fn _start(argc: usize, ptr: *const u8, len: usize) -> ! {
    // SAFETY: kernel passes a valid NUL-separated argument block on the stack.
    let mut args = unsafe { Args::from_raw(argc, ptr, len) };
    let Ok(stdout) = io::open_stdout() else {
        sys::exit(1);
    };
    let mut exit_code = 0i32;
    let mut write_err = false;
    if let Some(first) = args.next() {
        if first == "--exit" {
            if let Some(code_str) = args.next() {
                exit_code = code_str.parse::<i32>().unwrap_or(2);
            } else {
                sys::exit(2);
            }
        } else if first != "--" && stdout.write_all(first.as_bytes()).is_err() {
            write_err = true;
        }
    }
    for arg in args {
        if stdout.write_all(arg.as_bytes()).is_err() {
            write_err = true;
        }
    }
    if stdout.write_all(b"\n").is_err() {
        write_err = true;
    }
    if write_err && exit_code == 0 {
        sys::exit(1);
    }
    sys::exit(exit_code)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    sys::exit(99)
}
