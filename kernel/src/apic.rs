// SPDX-License-Identifier: GPL-3.0-only
//! Local APIC (xAPIC MMIO): per-CPU 100 Hz timer and inter-processor interrupts.
use crate::{console, hal, mm, sched};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

pub const VEC_TIMER: u64 = 0x40;
pub const VEC_IPI_HALT: u64 = 0xfc;
pub const VEC_IPI_WAKE: u64 = 0xfd;
pub const VEC_IPI_TLB: u64 = 0xfe;
pub const VEC_SPURIOUS: u64 = 0xff;

const IA32_APIC_BASE: u32 = 0x1b;
const APIC_GLOBAL_ENABLE: u64 = 1 << 11;
const APIC_X2APIC_ENABLE: u64 = 1 << 10;

const REG_ID: usize = 0x020;
const REG_TPR: usize = 0x080;
const REG_EOI: usize = 0x0b0;
const REG_SVR: usize = 0x0f0;
const REG_ICR_LOW: usize = 0x300;
const REG_ICR_HIGH: usize = 0x310;
const REG_LVT_TIMER: usize = 0x320;
const REG_TIMER_INIT: usize = 0x380;
const REG_TIMER_CURR: usize = 0x390;
const REG_TIMER_DIV: usize = 0x3e0;

const LVT_MASKED: u32 = 1 << 16;
const LVT_PERIODIC: u32 = 1 << 17;
const ICR_DELIVERY_PENDING: u32 = 1 << 12;
const ICR_SHORTHAND_ALL_EX_SELF: u32 = 3 << 18;

static BASE: AtomicUsize = AtomicUsize::new(0);
static ENABLED: AtomicBool = AtomicBool::new(false);
static TICKS_PER_10MS: AtomicU32 = AtomicU32::new(0);
static TIMER_IRQS: AtomicU64 = AtomicU64::new(0);
static WAKE_IPIS: AtomicU64 = AtomicU64::new(0);
static TLB_IPIS: AtomicU64 = AtomicU64::new(0);

#[inline]
fn reg_ptr(offset: usize) -> *mut u32 {
    let base = BASE.load(Ordering::Acquire);
    debug_assert_ne!(base, 0);
    (base + offset) as *mut u32
}

#[inline]
fn read(offset: usize) -> u32 {
    // SAFETY: BASE points to the mapped 4 KiB uncacheable xAPIC MMIO page.
    unsafe { reg_ptr(offset).read_volatile() }
}

#[inline]
fn write(offset: usize, val: u32) {
    // SAFETY: BASE points to the mapped 4 KiB uncacheable xAPIC MMIO page.
    unsafe { reg_ptr(offset).write_volatile(val) }
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Acquire)
}

pub fn id() -> u32 {
    if BASE.load(Ordering::Acquire) == 0 {
        return 0;
    }
    read(REG_ID) >> 24
}

pub fn eoi() {
    if BASE.load(Ordering::Acquire) != 0 {
        write(REG_EOI, 0);
    }
}

fn wait_icr_idle() {
    for _ in 0..100_000 {
        if read(REG_ICR_LOW) & ICR_DELIVERY_PENDING == 0 {
            return;
        }
        core::hint::spin_loop();
    }
}

/// Send a fixed-delivery IPI to a specific xAPIC destination ID.
pub fn send_ipi(dest_apic_id: u32, vector: u64) {
    if !enabled() {
        return;
    }
    hal::without_irqs(|| {
        wait_icr_idle();
        write(REG_ICR_HIGH, dest_apic_id << 24);
        write(REG_ICR_LOW, (vector as u32) & 0xff);
        wait_icr_idle();
    });
}

/// Broadcast a fixed-delivery IPI to all other CPUs (excluding the sender).
pub fn broadcast_ipi(vector: u64) {
    if !enabled() {
        return;
    }
    hal::without_irqs(|| {
        wait_icr_idle();
        write(REG_ICR_HIGH, 0);
        write(
            REG_ICR_LOW,
            ICR_SHORTHAND_ALL_EX_SELF | ((vector as u32) & 0xff),
        );
        wait_icr_idle();
    });
}

fn enable_local() {
    write(REG_TPR, 0);
    write(REG_SVR, 0x100 | (VEC_SPURIOUS as u32));
}

/// Start this CPU's periodic ~100 Hz LAPIC timer using the BSP-calibrated count.
pub fn start_local_timer() {
    let count = TICKS_PER_10MS.load(Ordering::Acquire);
    if count == 0 || BASE.load(Ordering::Acquire) == 0 {
        return;
    }
    // SAFETY: CPL0 MSR read/write ensuring this CPU's LAPIC is globally enabled.
    let msr = unsafe { hal::read_msr(IA32_APIC_BASE) };
    if msr & APIC_GLOBAL_ENABLE == 0 {
        unsafe { hal::write_msr(IA32_APIC_BASE, msr | APIC_GLOBAL_ENABLE) };
    }
    enable_local();
    write(REG_TIMER_DIV, 0x3); // divide by 16
    write(REG_LVT_TIMER, LVT_PERIODIC | (VEC_TIMER as u32));
    write(REG_TIMER_INIT, count);
}

pub fn on_timer_irq() {
    TIMER_IRQS.fetch_add(1, Ordering::Relaxed);
    eoi();
}

pub fn on_wake_ipi() {
    WAKE_IPIS.fetch_add(1, Ordering::Relaxed);
    eoi();
}

pub fn on_tlb_ipi() {
    // Capture generation BEFORE flushing so a concurrent shootdown that bumps
    // TLB_GEN after our flush is never mistakenly marked as acknowledged.
    let gen = crate::smp::tlb_gen();
    // SAFETY: reloads CR3 to flush non-global TLB entries on this CPU.
    unsafe { hal::flush_tlb_all() };
    crate::smp::ack_tlb_ipi(gen);
    TLB_IPIS.fetch_add(1, Ordering::Relaxed);
    eoi();
}

/// Map xAPIC MMIO, calibrate the LAPIC timer against the 100 Hz PIT,
/// start the BSP's periodic timer, and verify IPI delivery.
pub fn init() {
    // SAFETY: CPUID and IA32_APIC_BASE MSR reads at CPL0 on BSP.
    let has_apic = unsafe { hal::cpu_has_apic() };
    if !has_apic {
        println!("[skip] APIC not reported by CPUID");
        return;
    }
    let msr = unsafe { hal::read_msr(IA32_APIC_BASE) };
    if msr & APIC_X2APIC_ENABLE != 0 {
        println!("[skip] x2APIC pre-enabled; staying on legacy PIC");
        return;
    }
    if msr & APIC_GLOBAL_ENABLE == 0 {
        unsafe { hal::write_msr(IA32_APIC_BASE, msr | APIC_GLOBAL_ENABLE) };
    }
    let phys = (msr & 0x000f_ffff_ffff_f000) as usize;
    if phys == 0 {
        println!("[skip] invalid zero LAPIC base address");
        return;
    }
    let Some(virt) = mm::map_mmio(phys) else {
        panic!("failed to map LAPIC MMIO");
    };
    BASE.store(virt, Ordering::Release);
    enable_local();

    fn wait_until(mut cond: impl FnMut() -> bool) {
        loop {
            // SAFETY: mask IRQs across condition check so wakeup cannot race with `sti; hlt`.
            let flags = unsafe { hal::irq_save() };
            if cond() {
                unsafe { hal::irq_restore(flags) };
                break;
            }
            unsafe { hal::wait_interrupt() };
        }
    }

    // Calibrate LAPIC timer against 2 PIT ticks (~20 ms) while PIT IRQ0 runs.
    write(REG_TIMER_DIV, 0x3);
    write(REG_LVT_TIMER, LVT_MASKED);
    let t0 = sched::ticks();
    wait_until(|| sched::ticks() != t0);
    let start_tick = sched::ticks();
    write(REG_TIMER_INIT, u32::MAX);
    wait_until(|| sched::ticks().wrapping_sub(start_tick) >= 2);
    let remaining = read(REG_TIMER_CURR);
    write(REG_TIMER_INIT, 0);
    let elapsed = u32::MAX.saturating_sub(remaining);
    let per_10ms = (elapsed / 2).max(1_000);
    TICKS_PER_10MS.store(per_10ms, Ordering::Release);
    ENABLED.store(true, Ordering::Release);

    // Start BSP periodic LAPIC timer and verify both timer IRQs and self-IPI delivery.
    start_local_timer();
    wait_until(|| TIMER_IRQS.load(Ordering::Relaxed) >= 2);
    let bsp_id = id();
    send_ipi(bsp_id, VEC_IPI_WAKE);
    wait_until(|| WAKE_IPIS.load(Ordering::Relaxed) >= 1);
    assert!(WAKE_IPIS.load(Ordering::Relaxed) >= 1);
    let _ = TLB_IPIS.load(Ordering::Relaxed);

    console::ok();
    println!("APIC: LAPIC id={bsp_id}, timer calibrated ({per_10ms}/10ms), IPI verified");
}
