// SPDX-License-Identifier: GPL-3.0-only
//! Freestanding user program built separately from the kernel.
#![no_std]
#![no_main]
#[allow(dead_code)]
#[path = "../abi/src/syscall.rs"]
mod abi;
use abi::{Call, Stat};
use core::{arch::asm, ptr};

static mut INITIAL: u64 = 41;
static mut BSS: u64 = 0;

fn call(number: u64, a: usize, b: usize, c: usize) -> isize {
    let result: isize;
    unsafe {
        asm!("syscall", inlateout("rax") number => result,
             in("rdi") a, in("rsi") b, in("rdx") c,
             lateout("rcx") _, lateout("r11") _);
    }
    result
}

fn exit(code: usize) -> ! {
    call(Call::Exit as u64, code, 0, 0);
    unsafe { asm!("ud2", options(noreturn)) }
}

#[no_mangle]
pub extern "C" fn _start(case: usize) -> ! {
    let cs: u16;
    unsafe { asm!("mov {0:x}, cs", out(reg) cs) };
    if cs & 3 != 3 {
        exit(10);
    }
    // Each case runs as a separate user image under the boot harness.
    unsafe {
        match case {
            8 => exit(37),
            1 => asm!("hlt"), // privileged instruction
            2 => asm!("mov rax, [rax]", inout("rax") 0xffff_ffff_8000_0000u64 => _),
            3 => asm!("mov byte ptr [rax], 0", in("rax") _start as usize),
            4 => asm!("call rsp"),
            5 => loop {
                core::hint::spin_loop();
            },
            6 => asm!("mov rax, [rax]", inout("rax") 0x0000_7fff_fffe_e000u64 => _),
            _ => {}
        }
        let data = &raw mut INITIAL;
        let bss = &raw mut BSS;
        if ptr::read_volatile(data) != 41 || ptr::read_volatile(bss) != 0 {
            exit(11);
        }
        ptr::write_volatile(data, 42);
        ptr::write_volatile(bss, 123);
    }
    let mut info = Stat {
        size: 0,
        kind: 0,
        mode: 0,
        reserved: [0; 6],
    };
    let out = &raw mut info as usize;
    let path = b"/ns/self/status";
    let p = path.as_ptr() as usize;
    let stat = Call::Stat as u64;
    let n = path.len();
    if call(u64::MAX, 0, 0, 0) != abi::ENOSYS {
        exit(12);
    }
    // Use the root for output validation even when /ns is absent.
    if call(stat, p, 0, out) != abi::EINVAL || call(stat, p, 1025, out) != abi::EINVAL {
        exit(16);
    }
    if call(stat, usize::MAX, n, out) != abi::EFAULT
        || call(stat, 0xffff_ffff_8000_0000, n, out) != abi::EFAULT
        || call(stat, p, 1, p) != abi::EFAULT
        || call(stat, p, 1, 0x0000_7fff_ffff_eff8) != abi::EFAULT
    {
        exit(13);
    }
    let result = call(stat, p, n, out);
    if case == 7 {
        if result != abi::ENOENT {
            exit(14);
        }
    } else if result != 0 || info.kind != abi::FILE || info.mode != 0 || info.size == 0 {
        exit(15);
    }
    exit(0)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    exit(99)
}
