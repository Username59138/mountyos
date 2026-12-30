// SPDX-License-Identifier: GPL-3.0-only
//! Demand-paged kernel heap. Large runs have no inline metadata. A small
//! allocation belongs to a size-class page with an intrusive free bitmap.
//! Neither page lookup nor list manipulation can call the allocator.
use super::{with_space, PAGE};
use crate::sync::IrqCell;
use core::{
    alloc::{GlobalAlloc, Layout},
    ptr,
};

const MIN: usize = 16;
const CLASSES: usize = (PAGE / MIN).ilog2() as usize;

struct Slab {
    prev: usize,
    next: usize,
    live: usize,
    free: [u64; PAGE / MIN / 64],
}

struct State {
    partial: [usize; CLASSES],
    used: usize,
}

fn class(layout: Layout) -> Option<(usize, usize)> {
    let size = layout.size().max(layout.align()).max(MIN);
    if size > PAGE / 2 {
        return None;
    }
    let stride = size.next_power_of_two();
    Some(((stride / MIN).ilog2() as usize, stride))
}

impl State {
    // SAFETY: all list nodes are mapped slab headers. Access is serialized
    // by HEAP and the address is not present in the list before insertion.
    unsafe fn link(&mut self, index: usize, addr: usize) {
        let head = self.partial[index];
        unsafe {
            let slab = &mut *(addr as *mut Slab);
            slab.prev = 0;
            slab.next = head;
            if head != 0 {
                (*(head as *mut Slab)).prev = addr;
            }
        }
        self.partial[index] = addr;
    }

    // SAFETY: addr is a linked page in this class. Never follow a link
    // after returning the page to the frame allocator.
    unsafe fn unlink(&mut self, index: usize, addr: usize) {
        unsafe {
            let slab = &*(addr as *const Slab);
            if slab.prev == 0 {
                self.partial[index] = slab.next;
            } else {
                (*(slab.prev as *mut Slab)).next = slab.next;
            }
            if slab.next != 0 {
                (*(slab.next as *mut Slab)).prev = slab.prev;
            }
        }
    }

    fn reserve(&mut self, layout: Layout) -> Option<usize> {
        let Some((index, stride)) = class(layout) else {
            return with_space(|vm| vm.heap_pages(layout.size().div_ceil(PAGE), layout.align()));
        };
        let mut addr = self.partial[index];
        if addr == 0 {
            addr = with_space(|vm| vm.heap_pages(1, PAGE))?;
            let mut slab = Slab {
                prev: 0,
                next: 0,
                live: 0,
                free: [0; PAGE / MIN / 64],
            };
            for i in size_of::<Slab>().div_ceil(stride)..PAGE / stride {
                slab.free[i / 64] |= 1 << (i % 64);
            }
            // SAFETY: this is a fresh aligned page and header bytes are
            // excluded from the available slots above.
            unsafe {
                (addr as *mut Slab).write(slab);
                self.link(index, addr);
            }
        }
        // SAFETY: only non-full slabs are linked, and a set bit denotes
        // a disjoint, stride-aligned slot outside the header.
        unsafe {
            let slab = &mut *(addr as *mut Slab);
            let word = slab.free.iter().position(|w| *w != 0)?;
            let bit = slab.free[word].trailing_zeros() as usize;
            slab.free[word] &= slab.free[word] - 1;
            slab.live += 1;
            if slab.free.iter().all(|w| *w == 0) {
                self.unlink(index, addr);
            }
            Some(addr + (word * 64 + bit) * stride)
        }
    }

    // SAFETY: ptr and layout must describe a live allocation of this heap.
    unsafe fn release(&mut self, ptr: usize, layout: Layout) {
        let Some((index, stride)) = class(layout) else {
            with_space(|vm| unsafe { vm.release_heap(ptr, layout.size().div_ceil(PAGE)) });
            return;
        };
        let addr = ptr & !(PAGE - 1);
        let slot = (ptr - addr) / stride;
        unsafe {
            let slab = &mut *(addr as *mut Slab);
            let mask = 1u64 << (slot % 64);
            assert_eq!(slab.free[slot / 64] & mask, 0, "double heap free");
            let full = slab.free.iter().all(|w| *w == 0);
            slab.free[slot / 64] |= mask;
            slab.live -= 1;
            if slab.live == 0 {
                if !full {
                    self.unlink(index, addr);
                }
                with_space(|vm| vm.release_heap(addr, 1));
            } else if full {
                self.link(index, addr);
            }
        }
    }
}

struct Heap(IrqCell<State>);
#[global_allocator]
static HEAP: Heap = Heap(IrqCell::new(State {
    partial: [0; CLASSES],
    used: 0,
}));

// SAFETY: VM is installed before the first allocation. Heap -> VM is the
// only lock order. Both critical sections run with interrupts masked.
unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.0.with(|state| match state.reserve(layout) {
            Some(addr) => {
                state.used += layout.size();
                addr as *mut u8
            }
            None => ptr::null_mut(),
        })
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        self.0.with(|state| {
            unsafe { state.release(ptr as usize, layout) };
            state.used -= layout.size();
        })
    }
}

pub(crate) fn used_bytes() -> usize {
    HEAP.0.with(|s| s.used)
}

pub(super) fn check() {
    use alloc::vec::Vec;
    let before = (super::free_frames(), used_bytes());
    // Cross both the old heap boundary and a page-table boundary. Keep
    // small objects alive across growth and release in non-LIFO order.
    {
        let mut blocks = Vec::new();
        for i in 0..600 {
            let layout = Layout::from_size_align(1 + i % 97, 1 << (i % 9)).unwrap();
            let block = unsafe { HEAP.alloc(layout) };
            assert!(!block.is_null() && (block as usize) % layout.align() == 0);
            unsafe { block.write_bytes(i as u8, layout.size()) };
            blocks.push((block, layout, i as u8));
        }
        let large = Layout::from_size_align((2 << 20) + 33, 8192).unwrap();
        unsafe {
            let buf = HEAP.alloc(large);
            assert!(!buf.is_null() && (buf as usize) % 8192 == 0);
            buf.add(large.size() - 1).write_volatile(0xa6);
            assert!(super::free_frames() + 512 < before.0);
            let impossible =
                Layout::from_size_align((super::free_frames() + 1) * PAGE, PAGE).unwrap();
            assert!(HEAP.alloc(impossible).is_null());
            assert_eq!(buf.add(large.size() - 1).read_volatile(), 0xa6);
            HEAP.dealloc(buf, large);
        }
        while !blocks.is_empty() {
            let (block, layout, value) = blocks.swap_remove(blocks.len() / 2);
            unsafe {
                assert_eq!(block.add(layout.size() - 1).read(), value);
                HEAP.dealloc(block, layout);
            }
        }
    }
    assert_eq!((super::free_frames(), used_bytes()), before, "heap leak");
}
