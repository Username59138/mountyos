// SPDX-License-Identifier: GPL-3.0-only
#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]

extern crate alloc;

#[macro_use]
mod console;
mod apic;
mod display;
mod elf;
mod font;
mod hal;
mod interrupts;
mod mm;
mod sched;
mod smp;
mod sync;
mod syscall;
#[cfg(not(feature = "tty-echo"))]
mod tar;
mod user;
mod vfs;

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
    interrupts::init();
    console::ok();
    println!("GDT / TSS / IDT - INT3 returned");
    #[cfg(feature = "divide-test")]
    // SAFETY: isolated diagnostic image with a live exception handler.
    unsafe {
        hal::test_divide();
    }
    mm::init();
    sched::init();
    apic::init();
    smp::init();
    let bootstrap_ns = vfs::init();
    user::init(&bootstrap_ns);
    println!();
    if cfg!(feature = "panic-test") {
        panic!("intentional boot test");
    }
    #[cfg(feature = "tty-echo")]
    {
        println!("MOUNTY_BOOT_OK");
        console::echo();
    }
    #[cfg(not(feature = "tty-echo"))]
    user::launch_init(&bootstrap_ns)
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo<'_>) -> ! {
    console::panic(info)
}
