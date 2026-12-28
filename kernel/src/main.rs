// SPDX-License-Identifier: GPL-3.0-only
#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]

#[macro_use]
mod console;
mod display;
mod font;
mod hal;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[no_mangle]
pub extern "C" fn kernel_main() -> ! {
    if !hal::init() {
        panic!("unsupported Limine base revision");
    }
    let screen = console::init();
    println!("MountyOS {VERSION} / x86_64");
    println!();
    console::ok();
    println!("Limine base revision 3 supported");
    console::ok();
    println!("COM1 at 115200 baud");
    if let Some((width, height)) = screen {
        console::ok();
        println!("framebuffer {width}x{height} / RGB 32 bpp");
    } else {
        println!("[skip] no supported framebuffer");
    }
    console::ok();
    println!("tty0 ready");
    println!();
    if cfg!(feature = "panic-test") {
        panic!("intentional boot test");
    }
    println!("MOUNTY_BOOT_OK");
    #[cfg(feature = "tty-echo")]
    console::echo();
    #[cfg(not(feature = "tty-echo"))]
    hal::halt()
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo<'_>) -> ! {
    console::panic(info)
}
