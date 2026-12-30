// SPDX-License-Identifier: GPL-3.0-only
use crate::hal;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU32, Ordering};

const UNLOCKED: u32 = u32::MAX;

/// Short, non-reentrant IRQ-safe spinlock.
/// Closures cannot wait, yield, or re-enable interrupts. NMI paths never borrow.
/// Detects same-CPU recursive borrows immediately while spinning cleanly across CPUs.
pub struct IrqCell<T> {
    owner: AtomicU32,
    value: UnsafeCell<T>,
}

// SAFETY: disabling local IRQs and acquiring exclusive ownership grants exclusive access.
unsafe impl<T: Send> Sync for IrqCell<T> {}

impl<T> IrqCell<T> {
    pub const fn new(value: T) -> Self {
        Self {
            owner: AtomicU32::new(UNLOCKED),
            value: UnsafeCell::new(value),
        }
    }

    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        hal::without_irqs(|| {
            let me = hal::cpu_id();
            assert_ne!(
                self.owner.load(Ordering::Relaxed),
                me,
                "recursive kernel borrow"
            );
            while self
                .owner
                .compare_exchange_weak(UNLOCKED, me, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
            {
                while self.owner.load(Ordering::Relaxed) != UNLOCKED {
                    core::hint::spin_loop();
                }
            }
            // SAFETY: exclusive ownership is held for this call and references cannot escape.
            crate::smp::sync_local_tlb();
            let result = f(unsafe { &mut *self.value.get() });
            self.owner.store(UNLOCKED, Ordering::Release);
            result
        })
    }
}
