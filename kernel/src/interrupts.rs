// SPDX-License-Identifier: GPL-3.0-only
use crate::hal;
use core::sync::atomic::{AtomicUsize, Ordering};

// Matches the push order in interrupts.S, then the IA-32e hardware frame.
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct Frame {
    r15: u64,
    r14: u64,
    r13: u64,
    r12: u64,
    r11: u64,
    pub(crate) r10: u64,
    pub(crate) r9: u64,
    pub(crate) r8: u64,
    rbp: u64,
    pub(crate) rdi: u64,
    pub(crate) rsi: u64,
    pub(crate) rdx: u64,
    rcx: u64,
    rbx: u64,
    pub(crate) rax: u64,
    pub(crate) vector: u64,
    pub(crate) error: u64,
    pub(crate) rip: u64,
    pub(crate) cs: u64,
    pub(crate) flags: u64,
    pub(crate) rsp: u64,
    pub(crate) ss: u64,
}
const _: () = assert!(size_of::<Frame>() == 22 * 8);

const _: () = assert!(core::mem::offset_of!(Frame, cs) == 144);
const _: () = assert!(core::mem::offset_of!(Frame, vector) == 120);

impl Frame {
    pub fn user(entry: usize, stack: usize, arg: u64) -> Self {
        Self {
            rip: entry as u64,
            rsp: stack as u64,
            rdi: arg,
            cs: 0x33,
            ss: 0x2b,
            flags: 0x202,
            ..Self::default()
        }
    }

    /// SAFETY: top is the end of a new, mapped, 16-byte aligned stack.
    pub unsafe fn start(top: usize, entry: extern "C" fn() -> !) -> usize {
        let sp = top - 8; // SysV alignment at function entry.
        let frame = (sp - size_of::<Self>()) as *mut Self;
        unsafe {
            frame.write(Self {
                rip: entry as usize as u64,
                cs: 0x08,
                flags: 0x202,
                rsp: sp as u64,
                ss: 0x10,
                ..Self::default()
            })
        };
        frame as usize
    }
}

static BREAKPOINTS: AtomicUsize = AtomicUsize::new(0);

pub fn init() {
    // SAFETY: once, before enabling interrupts. INT3 resumes at the next instruction.
    unsafe {
        hal::tables_init();
        hal::test_breakpoint();
    }
    assert_eq!(BREAKPOINTS.load(Ordering::Relaxed), 1);
}

fn exception(f: &Frame) -> ! {
    let name = match f.vector {
        0 => "Divide error",
        1 => "Debug",
        2 => "NMI",
        4 => "Overflow",
        5 => "Bounds",
        6 => "Invalid opcode",
        7 => "Device unavailable",
        8 => "Double fault",
        10 => "Invalid TSS",
        11 => "Segment not present",
        12 => "Stack fault",
        13 => "General protection",
        14 => "Page fault",
        16 => "x87 fault",
        17 => "Alignment check",
        18 => "Machine check",
        19 => "SIMD fault",
        20 => "Virtualization",
        21 => "Control protection",
        _ => "Unexpected vector",
    };
    // SAFETY: read CR2 before formatting far enough to risk a nested fault.
    let cr2 = unsafe { hal::fault_address() };
    panic!(
        concat!(
            "CPU exception {} ({}) error={:#x}\n",
            "RIP={:#018x} RSP={:#018x} RFLAGS={:#x}\n",
            "CR2={:#018x} CS={:#x} SS={:#x}\n",
            "RAX={:#018x} RBX={:#018x} RCX={:#018x}\n",
            "RDX={:#018x} RSI={:#018x} RDI={:#018x}\n",
            "RBP={:#018x} R8 ={:#018x} R9 ={:#018x}\n",
            "R10={:#018x} R11={:#018x} R12={:#018x}\n",
            "R13={:#018x} R14={:#018x} R15={:#018x}",
        ),
        f.vector,
        name,
        f.error,
        f.rip,
        f.rsp,
        f.flags,
        cr2,
        f.cs,
        f.ss,
        f.rax,
        f.rbx,
        f.rcx,
        f.rdx,
        f.rsi,
        f.rdi,
        f.rbp,
        f.r8,
        f.r9,
        f.r10,
        f.r11,
        f.r12,
        f.r13,
        f.r14,
        f.r15
    )
}

#[no_mangle]
extern "C" fn interrupt_dispatch(stack: *mut Frame) -> *mut Frame {
    // SAFETY: stub saved a full frame on a live kernel or IST stack.
    let frame = unsafe { &*stack };
    match frame.vector {
        3 => {
            BREAKPOINTS.fetch_add(1, Ordering::Relaxed);
            stack
        }
        32 => {
            // SAFETY: IRQ0, IRQ1, and IRQ4 are on the master 8259 PIC.
            unsafe { hal::timer_eoi() };
            crate::sched::switch(stack, false)
        }
        33 => {
            crate::console::poll_keyboard();
            // SAFETY: IRQ1 is on the master 8259 PIC.
            unsafe { hal::timer_eoi() };
            crate::user::notify_input();
            stack
        }
        36 => {
            crate::console::poll_serial();
            // SAFETY: IRQ4 is on the master 8259 PIC.
            unsafe { hal::timer_eoi() };
            crate::user::notify_input();
            stack
        }
        39 => {
            // Spurious master 8259 PIC IRQ7: only send EOI if bit 7 is set in ISR.
            // SAFETY: reads master PIC ISR and sends EOI only when in-service.
            if unsafe { hal::pic_irq7_in_service() } {
                unsafe { hal::timer_eoi() };
            }
            stack
        }
        crate::apic::VEC_TIMER => {
            crate::apic::on_timer_irq();
            stack
        }
        crate::apic::VEC_IPI_HALT => {
            crate::apic::eoi();
            hal::halt()
        }
        crate::apic::VEC_IPI_WAKE => {
            crate::apic::on_wake_ipi();
            stack
        }
        crate::apic::VEC_IPI_TLB => {
            crate::apic::on_tlb_ipi();
            stack
        }
        crate::apic::VEC_SPURIOUS => stack,
        0xf0 => crate::sched::switch(stack, true),
        _ => exception(frame),
    }
}
