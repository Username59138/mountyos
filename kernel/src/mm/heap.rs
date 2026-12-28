// SPDX-License-Identifier: GPL-3.0-only
//! Fixed first-fit kernel heap. Metadata lives outside the managed bytes.
use crate::sync::IrqCell;
use core::alloc::{GlobalAlloc, Layout};
use core::ptr;

pub const SIZE: usize = 1024 * 1024;
const UNIT: usize = 16;
const UNITS: usize = SIZE / UNIT;

struct Bitmap {
    base: usize,
    used: [u64; UNITS / 64],
}

impl Bitmap {
    fn mark(&mut self, start: usize, n: usize, busy: bool) {
        for i in start..start + n {
            let bit = 1u64 << (i % 64);
            let word = &mut self.used[i / 64];
            if busy {
                *word |= bit;
            } else {
                *word &= !bit;
            }
        }
    }

    fn reserve(&mut self, layout: Layout) -> *mut u8 {
        if self.base == 0 || layout.size() > SIZE {
            return ptr::null_mut();
        }
        let n = layout.size().div_ceil(UNIT);
        let align = layout.align().max(UNIT);
        let mut next = self.base;
        while let Some(aligned) = next.checked_add(align - 1).map(|p| p & !(align - 1)) {
            let start = (aligned - self.base) / UNIT;
            if start > UNITS - n {
                break;
            }
            let occupied = (start..start + n).find(|i| self.used[i / 64] & (1u64 << (i % 64)) != 0);
            if let Some(i) = occupied {
                next = self.base + (i + 1) * UNIT;
            } else {
                self.mark(start, n, true);
                return aligned as *mut u8;
            }
        }
        ptr::null_mut()
    }
}

struct Heap(IrqCell<Bitmap>);

#[global_allocator]
static HEAP: Heap = Heap(IrqCell::new(Bitmap {
    base: 0,
    used: [0; UNITS / 64],
}));

// SAFETY: base is initialized once to a dedicated mapped span. IRQ-safe
// reservations are disjoint, aligned and retained until the matching free.
unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.0.with(|map| map.reserve(layout))
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        self.0.with(|map| {
            let start = (ptr as usize - map.base) / UNIT;
            map.mark(start, layout.size().div_ceil(UNIT), false);
        })
    }
}

/// SAFETY: caller provides SIZE fresh, permanently mapped bytes.
pub(super) unsafe fn init(base: usize) {
    HEAP.0.with(|map| {
        assert_eq!(map.base, 0);
        map.base = base;
    });
}

pub(crate) fn used_bytes() -> usize {
    HEAP.0.with(|m| {
        m.used
            .iter()
            .map(|w| w.count_ones() as usize)
            .sum::<usize>()
            * UNIT
    })
}

pub(super) fn check() {
    use alloc::{boxed::Box, vec};
    let before = used_bytes();
    {
        let data = core::hint::black_box(vec![0x5au8; 8193]);
        let value = core::hint::black_box(Box::new(0x1234_u64));
        assert_eq!(data[8192], 0x5a);
        assert_eq!(*value, 0x1234);
        assert!(used_bytes() > before);
        let layout = Layout::from_size_align(33, 8192).unwrap();
        // SAFETY: nonzero layout and matching deallocation, no use after free.
        unsafe {
            let block = HEAP.alloc(layout);
            assert!(!block.is_null() && (block as usize) % 8192 == 0);
            HEAP.dealloc(block, layout);
        }
    }
    assert_eq!(used_bytes(), before);
    // At boot the heap is otherwise empty. Reuse the entire span and
    // verify that exhaustion returns null without damaging the allocation.
    let whole = Layout::from_size_align(SIZE, 4096).unwrap();
    unsafe {
        let block = HEAP.alloc(whole);
        assert!(!block.is_null());
        assert!(HEAP.alloc(Layout::new::<u8>()).is_null());
        HEAP.dealloc(block, whole);
    }
    assert_eq!(used_bytes(), before);
}
