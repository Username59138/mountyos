// SPDX-License-Identifier: MIT
//! Simple userspace allocator backed by anonymous `mmap` regions.
use crate::sys;
use core::{
    alloc::{GlobalAlloc, Layout},
    cell::UnsafeCell,
    ptr,
    sync::atomic::{AtomicBool, Ordering},
};

const PAGE: usize = 4096;
const CHUNK: usize = 64 * 1024;
const LARGE: usize = 32 * 1024;
const ALIGN: usize = 16;

#[repr(C, align(16))]
struct Block {
    size: usize,
    free: bool,
    chunk_start: bool,
    next: *mut Block,
}

const HEADER: usize = size_of::<Block>();
const _: () = assert!(HEADER % ALIGN == 0);

/// Backing page provider for [`Heap`].
///
/// # Safety
/// `map(len)` must return either null or a non-overlapping, page-aligned
/// (`4096`) writable memory region of at least `len` bytes that stays valid
/// until passed to `unmap`.
pub unsafe trait Pager {
    fn map(&self, len: usize) -> *mut u8;
    /// # Safety
    /// `ptr` and `len` must match an earlier `map` call and no references into
    /// the region may remain.
    unsafe fn unmap(&self, ptr: *mut u8, len: usize);
}

pub struct SysPager;

// SAFETY: kernel anonymous `mmap` returns disjoint 4096-byte aligned writable regions.
unsafe impl Pager for SysPager {
    fn map(&self, len: usize) -> *mut u8 {
        sys::mmap_anon(len, true).unwrap_or(ptr::null_mut())
    }

    unsafe fn unmap(&self, ptr: *mut u8, len: usize) {
        // SAFETY: caller upholds `Pager::unmap` preconditions.
        let _ = unsafe { sys::munmap(ptr, len) };
    }
}

fn is_direct(layout: Layout) -> bool {
    layout.size() >= LARGE || layout.align() > ALIGN
}

struct State {
    head: *mut Block,
}

impl State {
    // SAFETY: `head` and all linked blocks point into live chunks owned by this heap.
    unsafe fn coalesce(block: *mut Block) {
        unsafe {
            while !(*block).next.is_null() {
                let next = (*block).next;
                if (*next).chunk_start {
                    break;
                }
                let end = (block as *mut u8).add(HEADER + (*block).size);
                if (*next).free && end == next as *mut u8 {
                    (*block).size += HEADER + (*next).size;
                    (*block).next = (*next).next;
                } else {
                    break;
                }
            }
        }
    }

    unsafe fn alloc(&mut self, pager: &impl Pager, layout: Layout) -> *mut u8 {
        if layout.size() == 0 {
            return layout.align() as *mut u8;
        }
        if layout.align() > PAGE {
            return ptr::null_mut();
        }
        if is_direct(layout) {
            return pager.map(layout.size().max(PAGE));
        }
        let need = layout.size().max(ALIGN).next_multiple_of(ALIGN);
        // SAFETY: all linked blocks belong exclusively to this heap under its lock.
        unsafe {
            if let Some(ptr) = self.take_free(need) {
                return ptr;
            }
            let chunk = pager.map(CHUNK);
            if chunk.is_null() {
                return ptr::null_mut();
            }
            let block = chunk as *mut Block;
            block.write(Block {
                size: CHUNK - HEADER,
                free: true,
                chunk_start: true,
                next: self.head,
            });
            self.head = block;
            self.take_free(need).unwrap_or(ptr::null_mut())
        }
    }

    unsafe fn take_free(&mut self, need: usize) -> Option<*mut u8> {
        let mut cursor = self.head;
        while !cursor.is_null() {
            // SAFETY: every list node is a valid initialized Block header.
            unsafe {
                if (*cursor).free {
                    Self::coalesce(cursor);
                    if (*cursor).size >= need {
                        if (*cursor).size >= need + HEADER + ALIGN {
                            let rest_size = (*cursor).size - need - HEADER;
                            let next = (cursor as *mut u8).add(HEADER + need) as *mut Block;
                            next.write(Block {
                                size: rest_size,
                                free: true,
                                chunk_start: false,
                                next: (*cursor).next,
                            });
                            (*cursor).size = need;
                            (*cursor).next = next;
                        }
                        (*cursor).free = false;
                        return Some((cursor as *mut u8).add(HEADER));
                    }
                }
                cursor = (*cursor).next;
            }
        }
        None
    }

    unsafe fn dealloc(&mut self, pager: &impl Pager, ptr: *mut u8, layout: Layout) {
        if layout.size() == 0 || ptr.is_null() {
            return;
        }
        if is_direct(layout) {
            // SAFETY: direct allocations always mapped `layout.size().max(PAGE)`.
            unsafe { pager.unmap(ptr, layout.size().max(PAGE)) };
            return;
        }
        // SAFETY: non-direct pointers were returned right after a valid Block header.
        unsafe {
            let block = ptr.sub(HEADER) as *mut Block;
            (*block).free = true;
            Self::coalesce(block);
        }
    }
}

pub struct Heap<P = SysPager> {
    busy: AtomicBool,
    state: UnsafeCell<State>,
    pager: P,
}

// SAFETY: `busy` serializes mutable access to `state` in single-threaded userspace.
unsafe impl<P: Sync> Sync for Heap<P> {}

impl Heap<SysPager> {
    pub const fn new() -> Self {
        Self::with_pager(SysPager)
    }
}

impl<P> Heap<P> {
    pub const fn with_pager(pager: P) -> Self {
        Self {
            busy: AtomicBool::new(false),
            state: UnsafeCell::new(State {
                head: ptr::null_mut(),
            }),
            pager,
        }
    }

    pub fn pager(&self) -> &P {
        &self.pager
    }

    fn with<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        struct Guard<'a>(&'a AtomicBool);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        assert!(
            !self.busy.swap(true, Ordering::Acquire),
            "recursive heap borrow"
        );
        let _guard = Guard(&self.busy);
        // SAFETY: exclusive access granted by `busy`.
        f(unsafe { &mut *self.state.get() })
    }
}

// SAFETY: upholds GlobalAlloc alignment, disjointness, and deallocation contracts.
unsafe impl<P: Pager + Sync> GlobalAlloc for Heap<P> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.with(|state| unsafe { state.alloc(&self.pager, layout) })
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        self.with(|state| unsafe { state.dealloc(&self.pager, ptr, layout) })
    }
}
