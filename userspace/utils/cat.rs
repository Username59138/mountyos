// SPDX-License-Identifier: GPL-3.0-only
//! Copy files (or `/io/stdin` when no paths are given) to `/io/stdout`.
#![no_std]
#![no_main]

use core::fmt::Write as _;
use libmounty::{
    args::Args,
    io::{self, Fd},
    sys,
};

fn copy_fd(src: &Fd, dst: &Fd) -> Result<(), isize> {
    let mut buf = [0u8; 2048];
    loop {
        let n = src.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        dst.write_all(&buf[..n])?;
    }
}

#[no_mangle]
pub extern "C" fn _start(argc: usize, ptr: *const u8, len: usize) -> ! {
    // SAFETY: kernel passes a valid NUL-separated argument block on the stack.
    let args = unsafe { Args::from_raw(argc, ptr, len) };
    let Ok(mut stdout) = io::open_stdout() else {
        sys::exit(1);
    };
    let mut any = false;
    let mut code = 0i32;
    for path in args {
        any = true;
        match Fd::open(path, false).and_then(|fd| copy_fd(&fd, &stdout)) {
            Ok(()) => (),
            Err(e) => {
                let _ = writeln!(stdout, "cat: {path}: {} ({e})", io::err_name(e));
                code = 1;
            }
        }
    }
    if !any {
        if let Ok(stdin) = io::open_stdin() {
            if let Err(e) = copy_fd(&stdin, &stdout) {
                let _ = writeln!(stdout, "cat: stdin: {} ({e})", io::err_name(e));
                code = 1;
            }
        } else {
            code = 1;
        }
    }
    sys::exit(code)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    sys::exit(99)
}
