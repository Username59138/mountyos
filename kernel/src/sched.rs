// SPDX-License-Identifier: GPL-3.0-only
//! Single CPU, one PIT tick per quantum. Slot zero is the bootstrap/idle
//! context and only runs when no kernel thread is runnable.
use crate::{console, hal, interrupts::Frame, mm, sync::IrqCell};
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use alloc::vec::Vec;
static TICKS: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy)]
struct Thread {
    frame: usize,
    top: usize,
    entry: Option<fn()>,
}

const EMPTY: Thread = Thread {
    frame: 0,
    top: 0,
    entry: None,
};

struct Scheduler {
    threads: Vec<Thread>,
    current: usize,
    retired: Option<usize>,
    preemptions: u64,
}

static SCHED: IrqCell<Scheduler> = IrqCell::new(Scheduler {
    threads: Vec::new(),
    current: 0,
    retired: None,
    preemptions: 0,
});

pub fn spawn(entry: fn()) -> Option<usize> {
    SCHED.with(|s| {
        let id = (1..s.threads.len())
            .find(|&i| s.threads[i].top == 0)
            .unwrap_or(s.threads.len().max(1));
        if id >= s.threads.len() {
            s.threads.try_reserve(id + 1 - s.threads.len()).ok()?;
        }
        let top = mm::stack(id)?;
        if id >= s.threads.len() {
            s.threads.resize(id + 1, EMPTY);
        }
        // SAFETY: this new stack is private and not runnable yet.
        let frame = unsafe { Frame::start(top, trampoline) };
        s.threads[id] = Thread {
            frame,
            top,
            entry: Some(entry),
        };
        Some(id)
    })
}

extern "C" fn trampoline() -> ! {
    let entry = SCHED.with(|s| s.threads[s.current].entry.expect("missing thread entry"));
    entry();
    // SAFETY: only the running worker can retire its own stack.
    unsafe { hal::thread_exit() }
}

pub fn tick() {
    TICKS.fetch_add(1, Ordering::Relaxed);
}

// Called on the interrupted thread's stack, IF=0. The stub switches RSP
// only after this function returns. Never reclaim the current stack here.
pub fn switch(frame: *mut Frame, exit: bool) -> *mut Frame {
    if !exit {
        tick();
    }
    SCHED.with(|s| {
        if s.threads.is_empty() {
            return frame;
        }
        let current = s.current;
        if let Some(id) = s.retired.take() {
            assert_ne!(id, current);
            // SAFETY: the previous iretq has moved off this retired stack.
            unsafe { mm::release_stack(s.threads[id].top) };
            s.threads[id] = EMPTY;
        }
        if exit {
            assert_ne!(current, 0);
            s.threads[current].entry = None;
            s.retired = Some(current);
        } else {
            s.threads[current].frame = frame as usize;
        }
        let workers = s.threads.len() - 1;
        let next = (0..workers)
            .map(|step| (current + step) % workers + 1)
            .find(|&id| s.threads[id].entry.is_some())
            .unwrap_or(0);
        if !exit && current != 0 && current != next {
            s.preemptions += 1;
        }
        s.current = next;
        let resume = s.threads[next].frame as *mut Frame;
        if next == 0 && s.retired.is_none() {
            s.threads = Vec::new();
        }
        resume
    })
}

fn wait() {
    // SAFETY: after IDT and PIC setup, outside any critical section.
    unsafe { hal::wait_interrupt() }
}

#[cfg(not(feature = "tty-echo"))]
pub fn idle() -> ! {
    loop {
        wait();
    }
}

// Neither probe yields. Each must see the other start before it can return.
// A cooperative scheduler would stall, which the QEMU deadline detects.
static STARTED: AtomicUsize = AtomicUsize::new(0);
static FINISHED: AtomicUsize = AtomicUsize::new(0);

fn probe(id: usize) {
    let canary = core::hint::black_box([id; 64]);
    let start = TICKS.load(Ordering::Relaxed);
    STARTED.fetch_or(id, Ordering::SeqCst);
    while STARTED.load(Ordering::SeqCst) != 3 || TICKS.load(Ordering::Relaxed) - start < 4 {
        core::hint::spin_loop();
    }
    assert!(core::hint::black_box(&canary).iter().all(|&v| v == id));
    FINISHED.fetch_or(id, Ordering::SeqCst);
}

pub fn init() {
    let before = mm::free_frames();
    spawn(|| probe(1)).expect("first kernel stack");
    spawn(|| probe(2)).expect("second kernel stack");
    // Make the run queue grow with live, guarded stacks.
    for _ in 0..8 {
        spawn(|| {}).expect("additional kernel stack");
    }
    // SAFETY: IDT is live and bootstrap IF is still clear.
    unsafe { hal::timer_init() };
    loop {
        wait();
        if FINISHED.load(Ordering::SeqCst) == 3 && SCHED.with(|s| s.threads.is_empty()) {
            break;
        }
    }
    let switches = SCHED.with(|s| s.preemptions);
    assert!(switches >= 2);
    assert_eq!(mm::free_frames(), before, "kernel stack leak");
    console::ok();
    println!("PIC / PIT: IRQ0 at 100 Hz");
    console::ok();
    println!("Scheduler: 2 threads preempted, stacks reclaimed");
}
