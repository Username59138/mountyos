// SPDX-License-Identifier: GPL-3.0-only
//! Multi-core bring-up (Limine SMP), cross-CPU TLB shootdown generation tracking,
//! and AP idle/worker handoff.
use crate::{apic, console, hal, mm, sched};
use alloc::alloc::{alloc_zeroed, Layout};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

pub const MAX_CPUS: usize = 16;

const AP_RUN_STACK: usize = 16 * 1024;
const AP_ENTRY_STACK: usize = 16 * 1024;
const AP_IST_STACK: usize = 16 * 1024;

static ONLINE_CPUS: AtomicU32 = AtomicU32::new(1);
static TLB_GEN: AtomicU64 = AtomicU64::new(0);
static CPU_TLB_GEN: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

static PROBE_GO: AtomicBool = AtomicBool::new(false);
static PROBE_DONE_MASK: AtomicU32 = AtomicU32::new(0);
static PROBE_SUM: AtomicU64 = AtomicU64::new(0);
static AP_RELEASE: AtomicBool = AtomicBool::new(false);

pub fn online_cpus() -> u32 {
    ONLINE_CPUS.load(Ordering::Acquire)
}

pub fn tlb_gen() -> u64 {
    TLB_GEN.load(Ordering::Acquire)
}

/// Broadcast a non-blocking TLB shootdown generation bump to all other online CPUs.
/// Safe to call with interrupts masked (never waits synchronously for another CPU).
pub fn shootdown_tlb() -> u64 {
    let gen = TLB_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    let me = hal::cpu_id() as usize;
    if me < MAX_CPUS {
        if CPU_TLB_GEN[me].load(Ordering::Acquire) + 1 < gen {
            // SAFETY: flush any prior unflushed shootdown generation on this CPU.
            unsafe { hal::flush_tlb_all() };
        }
        CPU_TLB_GEN[me].fetch_max(gen, Ordering::Release);
    }
    if online_cpus() > 1 {
        apic::broadcast_ipi(apic::VEC_IPI_TLB);
    }
    gen
}

/// Flush this CPU's TLB if a newer shootdown generation has been published.
pub fn sync_local_tlb() {
    let gen = TLB_GEN.load(Ordering::Acquire);
    let me = hal::cpu_id() as usize;
    if me < MAX_CPUS && CPU_TLB_GEN[me].load(Ordering::Acquire) < gen {
        // SAFETY: reloads CR3 to flush stale non-global TLB entries on this CPU.
        unsafe { hal::flush_tlb_all() };
        CPU_TLB_GEN[me].fetch_max(gen, Ordering::Release);
    }
}

/// Called from `apic::on_tlb_ipi` on any CPU after flushing for `gen`.
pub fn ack_tlb_ipi(gen: u64) {
    let me = hal::cpu_id() as usize;
    if me < MAX_CPUS {
        CPU_TLB_GEN[me].fetch_max(gen, Ordering::Release);
    }
}

fn alloc_stack_top(bytes: usize) -> usize {
    let layout = Layout::from_size_align(bytes, 16).expect("valid stack layout");
    // SAFETY: permanent per-AP kernel stack allocated before VFS/user probes.
    let ptr = unsafe { alloc_zeroed(layout) };
    assert!(!ptr.is_null(), "out of memory for AP stack");
    ptr as usize + bytes
}

fn run_parallel_probe(cpu_id: u32) {
    while !PROBE_GO.load(Ordering::Acquire) {
        core::hint::spin_loop();
    }
    for _ in 0..10_000 {
        PROBE_SUM.fetch_add(1, Ordering::Relaxed);
    }
    PROBE_DONE_MASK.fetch_or(1u32 << cpu_id, Ordering::Release);
}

#[no_mangle]
pub extern "C" fn ap_rust_main(cpu_id: u32) -> ! {
    apic::start_local_timer();
    ONLINE_CPUS.fetch_add(1, Ordering::Release);
    run_parallel_probe(cpu_id);
    // Keep interrupts enabled so BSP's TLB shootdown verification IPI arrives immediately.
    loop {
        // SAFETY: mask IRQs across AP_RELEASE check so VEC_IPI_WAKE cannot race with `sti; hlt`.
        let flags = unsafe { hal::irq_save() };
        if AP_RELEASE.load(Ordering::Acquire) {
            unsafe { hal::irq_restore(flags) };
            break;
        }
        unsafe { hal::wait_interrupt() };
    }
    crate::user::ap_worker_loop()
}

pub fn init() {
    if !apic::enabled() {
        console::ok();
        println!("SMP: 1 CPU online (APIC disabled)");
        return;
    }
    // SAFETY: queries Limine's SMP response populated before kernel_main.
    let total = unsafe { hal::smp_cpu_count() };
    let bsp_lapic = unsafe { hal::smp_bsp_lapic_id() };
    if total <= 1 {
        console::ok();
        println!("SMP: 1 CPU online");
        return;
    }

    let kernel_cr3 = mm::kernel_root();
    let mut logical = 1u32;
    for idx in 0..total {
        if logical as usize >= MAX_CPUS {
            break;
        }
        let mut lapic = 0u32;
        if !unsafe { hal::smp_cpu_lapic_id(idx, &mut lapic) } || lapic == bsp_lapic {
            continue;
        }
        let run_top = alloc_stack_top(AP_RUN_STACK);
        let entry_top = alloc_stack_top(AP_ENTRY_STACK);
        let ist1_top = alloc_stack_top(AP_IST_STACK);
        let ist2_top = alloc_stack_top(AP_IST_STACK);
        let ist3_top = alloc_stack_top(AP_IST_STACK);
        // SAFETY: stacks are uniquely owned by `logical` and live forever.
        unsafe {
            hal::smp_configure_ap(
                logical, kernel_cr3, run_top, entry_top, ist1_top, ist2_top, ist3_top,
            );
            hal::smp_start_ap(idx, logical);
        }
        logical += 1;
    }

    let expected = logical;
    let start_tick = sched::ticks();
    while online_cpus() < expected && sched::ticks().wrapping_sub(start_tick) < 500 {
        core::hint::spin_loop();
    }
    assert_eq!(online_cpus(), expected, "AP cores failed to come online");

    // Verify all online CPUs execute in parallel and accumulate atomically.
    PROBE_GO.store(true, Ordering::Release);
    run_parallel_probe(0);
    let expected_mask = (1u32 << expected) - 1;
    while PROBE_DONE_MASK.load(Ordering::Acquire) != expected_mask {
        core::hint::spin_loop();
    }
    assert_eq!(
        PROBE_SUM.load(Ordering::Acquire),
        (expected as u64) * 10_000,
        "SMP parallel counter mismatch"
    );

    // Verify cross-CPU TLB shootdown IPI reaches every online AP.
    let gen = shootdown_tlb();
    for cpu in 1..expected as usize {
        while CPU_TLB_GEN[cpu].load(Ordering::Acquire) < gen {
            core::hint::spin_loop();
        }
    }

    AP_RELEASE.store(true, Ordering::Release);
    apic::broadcast_ipi(apic::VEC_IPI_WAKE);

    console::ok();
    println!("SMP: {expected} CPUs online, parallel execution and TLB IPI verified");
}
