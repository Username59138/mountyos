// SPDX-License-Identifier: GPL-3.0-only
use core::alloc::{GlobalAlloc, Layout};
use std::alloc::{alloc_zeroed, dealloc};
use std::sync::atomic::{AtomicUsize, Ordering};

use libmounty::abi;
use libmounty::args::Args;
use libmounty::heap::{Heap, Pager};
use libmounty::srv::{encode_reply, encode_stat, Request};

struct HostPager {
    live_bytes: AtomicUsize,
    maps: AtomicUsize,
}

impl HostPager {
    const fn new() -> Self {
        Self {
            live_bytes: AtomicUsize::new(0),
            maps: AtomicUsize::new(0),
        }
    }
}

unsafe impl Pager for HostPager {
    fn map(&self, len: usize) -> *mut u8 {
        let size = len.next_multiple_of(4096);
        let layout = Layout::from_size_align(size, 4096).unwrap();
        let ptr = unsafe { alloc_zeroed(layout) };
        if !ptr.is_null() {
            self.live_bytes.fetch_add(size, Ordering::Relaxed);
            self.maps.fetch_add(1, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn unmap(&self, ptr: *mut u8, len: usize) {
        let size = len.next_multiple_of(4096);
        let layout = Layout::from_size_align(size, 4096).unwrap();
        unsafe { dealloc(ptr, layout) };
        self.live_bytes.fetch_sub(size, Ordering::Relaxed);
    }
}

#[test]
fn args_iterates_nul_separated_strings() {
    let mut args = Args::from_bytes(b"echo\0Hello, world!\0\0");
    assert_eq!(args.next(), Some("echo"));
    assert_eq!(args.next(), Some("Hello, world!"));
    assert_eq!(args.next(), Some(""));
    assert_eq!(args.next(), None);

    let mut empty = Args::from_bytes(b"");
    assert_eq!(empty.next(), None);
}

#[test]
fn heap_splits_coalesces_reuses_and_unmaps_large_regions() {
    let pager = HostPager::new();
    let heap = Heap::with_pager(pager);

    // Allocate many small blocks, free in non-LIFO order, then verify reuse
    // fits within the existing chunk without requesting another mmap.
    let mut ptrs = Vec::new();
    for i in 0..64 {
        let layout = Layout::from_size_align(1 + (i % 120), 1 << (i % 5)).unwrap();
        let p = unsafe { heap.alloc(layout) };
        assert!(!p.is_null());
        assert_eq!(p as usize % layout.align(), 0);
        unsafe { p.write_bytes(i as u8, layout.size()) };
        ptrs.push((p, layout, i as u8));
    }
    while !ptrs.is_empty() {
        let (p, layout, mark) = ptrs.swap_remove(ptrs.len() / 2);
        assert_eq!(unsafe { p.add(layout.size() - 1).read() }, mark);
        unsafe { heap.dealloc(p, layout) };
    }

    // Coalescing should recover a contiguous 16 KiB block from the same chunk.
    let big_small = Layout::from_size_align(16 * 1024, 16).unwrap();
    let p = unsafe { heap.alloc(big_small) };
    assert!(!p.is_null());
    unsafe { heap.dealloc(p, big_small) };
    assert_eq!(heap.pager().maps.load(Ordering::Relaxed), 1);
    assert_eq!(heap.pager().live_bytes.load(Ordering::Relaxed), 64 * 1024);

    // Direct mmap path for large (>= 32 KiB) and page-aligned allocations.
    let large = Layout::from_size_align(40 * 1024, 16).unwrap();
    let lp = unsafe { heap.alloc(large) };
    assert!(!lp.is_null());
    assert_eq!(lp as usize % 4096, 0);
    unsafe {
        lp.add(large.size() - 1).write(0x5a);
        assert_eq!(lp.add(large.size() - 1).read(), 0x5a);
        heap.dealloc(lp, large);
    }

    let aligned = Layout::from_size_align(64, 64).unwrap();
    let ap = unsafe { heap.alloc(aligned) };
    assert!(!ap.is_null());
    assert_eq!(ap as usize % 64, 0);
    unsafe { heap.dealloc(ap, aligned) };

    // Both direct-mapped regions must be unmapped, leaving only the 64 KiB pool chunk.
    assert_eq!(heap.pager().live_bytes.load(Ordering::Relaxed), 64 * 1024);
}

#[test]
fn srv_request_and_reply_codec_round_trip() {
    let mut pkt = Vec::new();
    for v in [7u64, abi::REQ_WRITE, 42, 1, 5] {
        pkt.extend_from_slice(&v.to_le_bytes());
    }
    pkt.extend_from_slice(b"hello");
    let req = Request::parse(&pkt).unwrap();
    assert_eq!(req.id, 7);
    assert_eq!(req.op, abi::REQ_WRITE);
    assert_eq!(req.object, 42);
    assert_eq!(req.mode, 1);
    assert_eq!(req.len, 5);
    assert_eq!(req.data, b"hello");
    assert_eq!(req.path(), Some("hello"));
    assert!(Request::parse(&pkt[..abi::REQUEST_HEADER - 1]).is_none());

    let st = encode_stat(123, abi::FILE);
    assert_eq!(u64::from_le_bytes(st[..8].try_into().unwrap()), 123);
    assert_eq!(st[8], abi::FILE);
    assert_eq!(&st[9..], &[0; 7]);

    let mut reply = [0u8; 32];
    let n = encode_reply(&mut reply, 7, 5, b"hello").unwrap();
    assert_eq!(n, 21);
    assert_eq!(u64::from_le_bytes(reply[..8].try_into().unwrap()), 7);
    assert_eq!(isize::from_le_bytes(reply[8..16].try_into().unwrap()), 5);
    assert_eq!(&reply[16..21], b"hello");
    assert!(encode_reply(&mut [0u8; 15], 7, 0, &[]).is_none());
}
