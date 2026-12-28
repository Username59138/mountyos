// SPDX-License-Identifier: GPL-3.0-only
use crate::hal;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

/// Short, non-reentrant critical sections on the bootstrap processor.
/// Closures cannot wait, yield or enable interrupts. NMI paths never borrow.
pub struct IrqCell<T> {
    busy: AtomicBool,
    value: UnsafeCell<T>,
}

// SAFETY: disabling preemption and the borrow flag grant exclusive access.
unsafe impl<T: Send> Sync for IrqCell<T> {}

impl<T> IrqCell<T> {
    pub const fn new(value: T) -> Self {
        Self {
            busy: AtomicBool::new(false),
            value: UnsafeCell::new(value),
        }
    }

    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        hal::without_irqs(|| {
            assert!(
                !self.busy.swap(true, Ordering::Acquire),
                "recursive kernel borrow"
            );
            // SAFETY: the flag is held for this call and references cannot escape.
            let result = f(unsafe { &mut *self.value.get() });
            self.busy.store(false, Ordering::Release);
            result
        })
    }
}
