// SPDX-License-Identifier: GPL-3.0-only
//! Initial distribution layout. There are no persistent daemons to supervise yet.
#![no_std]
#![no_main]
#[allow(dead_code)]
#[path = "../../abi/src/syscall.rs"]
mod abi;
use abi::Call;
use core::arch::asm;

fn exit(code: usize) -> ! {
    unsafe {
        asm!("syscall", "ud2", in("rax") Call::Exit as u64, in("rdi") code, options(noreturn))
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    for name in ["/apps", "/cfg", "/srv", "/users", "/tmp"] {
        let rc: isize;
        unsafe {
            asm!("syscall", inlateout("rax") Call::Mkdir as u64 => rc,
                in("rdi") name.as_ptr(), in("rsi") name.len(), lateout("rcx") _, lateout("r11") _);
        }
        if rc < 0 && rc != abi::EEXIST {
            exit(1);
        }
    }
    exit(0)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    exit(99)
}
