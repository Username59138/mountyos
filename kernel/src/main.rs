// SPDX-License-Identifier: GPL-3.0-only
#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]

mod display;
mod hal;

use core::fmt::Write;
use core::panic::PanicInfo;
use hal::Serial;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[no_mangle]
pub extern "C" fn kernel_main() -> ! {
    let supported = hal::init();
    let _ = writeln!(Serial, "MountyOS {VERSION} / x86_64");
    if !supported {
        panic!("unsupported Limine base revision");
    }
    match hal::screen_size() {
        Some((width, height)) => {
            display::draw(width, height, VERSION);
            let _ = writeln!(Serial, "[ok] framebuffer {width}x{height}");
        }
        None => {
            let _ = writeln!(Serial, "[skip] no supported framebuffer");
        }
    }
    if cfg!(feature = "panic-test") {
        panic!("intentional boot test");
    }
    let _ = writeln!(Serial, "MOUNTY_BOOT_OK");
    hal::halt()
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    let _ = writeln!(Serial, "MOUNTY_PANIC: {info}");
    // If display initialization failed, the HAL ignores these writes.
    display::panic_banner();
    hal::halt()
}
