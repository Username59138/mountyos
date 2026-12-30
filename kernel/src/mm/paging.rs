// SPDX-License-Identifier: GPL-3.0-only
//! Four-level paging with a private kernel slot and per-image lower halves.
pub(crate) mod user;
use super::{frames::Frames, PAGE};
use crate::hal;
use core::ptr;

const PRESENT: usize = 1;
const WRITE: usize = 2;
const USER: usize = 4;
const PWT: usize = 1 << 3;
const PCD: usize = 1 << 4;
const SHARED: usize = 1 << 9; // Software bit. The backing buffer owns this leaf.
const NX: usize = 1 << 63;
const PHYS: usize = 0x000f_ffff_ffff_f000;
const SLOT: usize = 1 << 39;
const MMIO_OFFSET: usize = 1 << 30; // 1 GiB into the kernel slot, above early heap.

pub(super) struct Space {
    root: usize,
    pub base: usize,
    pub frames: Frames,
    heap_hint: usize,
    mmio_next: usize,
    pub stack_floor: usize,
}

impl Space {
    pub unsafe fn install(mut frames: Frames) -> Self {
        // SAFETY: single CPU at CPL0, interrupts masked, upper half stack and image.
        assert!(
            unsafe { hal::paging_prepare() },
            "four-level paging and NX required"
        );
        let old = unsafe { hal::active_root() };
        let root = frames.take().expect("no PML4 frame");
        let dest = (frames.offset + root) as *mut usize;
        let src = (frames.offset + old) as *const usize;
        // SAFETY: Limine's page tables live in non-usable bootloader RAM.
        // Leave the lower half unmapped, including the null page.
        unsafe { ptr::copy_nonoverlapping(src.add(256), dest.add(256), 256) };
        let slot = (384..511)
            .find(|&i| unsafe { dest.add(i).read() } == 0)
            .expect("no free kernel PML4 slot");
        let base = 0xffff_0000_0000_0000 | (slot << 39);
        // User roots copy the kernel PML4 entry. Keep its child anchored
        // even while the last heap page and kernel stack are unmapped.
        let shared = frames.take().expect("no shared kernel page directory");
        unsafe { dest.add(slot).write(shared | PRESENT | WRITE | NX) };
        unsafe { hal::activate_root(root) };
        assert_eq!(unsafe { hal::active_root() }, root);
        Self {
            root,
            base,
            frames,
            heap_hint: base + PAGE,
            mmio_next: base + MMIO_OFFSET,
            stack_floor: base + SLOT,
        }
    }

    pub fn root(&self) -> usize {
        self.root
    }

    /// Map a 4 KiB physical MMIO page as uncacheable (`PCD | PWT | NX | SHARED`)
    /// into the kernel slot. Never returns the physical address to the PMM.
    pub fn map_mmio(&mut self, phys: usize) -> Option<usize> {
        assert_eq!(phys % PAGE, 0);
        let addr = self.mmio_next;
        if addr + PAGE >= self.stack_floor {
            return None;
        }
        self.install_leaf(self.root, addr, WRITE | NX | PWT | PCD, Some(phys))?;
        // SAFETY: fresh leaf mapping in the active kernel PML4.
        unsafe { hal::invalidate_page(addr) };
        self.mmio_next = addr + PAGE;
        Some(addr)
    }

    // The kernel slot and private user trees use only 4 KiB pages.
    fn entry(&self, table: usize, address: usize, level: usize) -> *mut usize {
        let index = (address >> (12 + 9 * level)) & 511;
        (self.frames.offset + table + index * 8) as *mut usize
    }

    pub fn translate(&self, address: usize) -> Option<usize> {
        assert!(address.wrapping_sub(self.base) < SLOT);
        let mut table = self.root;
        for level in (0..4).rev() {
            // SAFETY: only the root or a present child is walked.
            let e = unsafe { self.entry(table, address, level).read_volatile() };
            if e & PRESENT == 0 {
                return None;
            }
            table = e & PHYS;
        }
        Some(table + address % PAGE)
    }

    pub fn map(&mut self, address: usize) -> bool {
        assert!(address.wrapping_sub(self.base) < SLOT);
        if self.allocate(self.root, address, WRITE | NX).is_none() {
            return false;
        }
        unsafe { hal::invalidate_page(address) };
        true
    }

    // Only the private kernel slot and fresh user trees are edited. A
    // user subtree needs U/S at every level, with W/X enforced at leaves.
    fn allocate(&mut self, root: usize, address: usize, flags: usize) -> Option<usize> {
        self.install_leaf(root, address, flags, None)
    }

    fn install_leaf(
        &mut self,
        root: usize,
        address: usize,
        flags: usize,
        backing: Option<usize>,
    ) -> Option<usize> {
        assert_eq!(address % PAGE, 0);
        let user = flags & USER;
        let mut table = root;
        for level in (0..4).rev() {
            let entry = self.entry(table, address, level);
            // SAFETY: VM is held, no huge mappings in these subtrees.
            let e = unsafe { entry.read_volatile() };
            if e & PRESENT != 0 {
                if level == 0 || e & USER != user {
                    return None;
                }
                table = e & PHYS;
                continue;
            }
            if level == 0 {
                if let Some(frame) = backing {
                    unsafe { entry.write_volatile(frame | flags | PRESENT | SHARED) };
                    return Some(frame);
                }
            }
            if self.frames.count <= level + if user != 0 { super::STACK_PAGES } else { 0 } {
                return None;
            }
            table = self.frames.take().expect("free frame count mismatch");
            let attrs = if level == 0 { flags } else { WRITE | user };
            unsafe { entry.write_volatile(table | PRESENT | attrs) };
        }
        Some(table)
    }

    /// SAFETY: no pointer to the unmapped page may be used afterwards.
    pub unsafe fn unmap(&mut self, address: usize) -> bool {
        assert!(address.wrapping_sub(self.base) < SLOT);
        self.unlink(self.root, address)
    }

    // Only the kernel slot or an inactive lower-half mapping can be removed.
    fn unlink(&mut self, root: usize, address: usize) -> bool {
        assert_eq!(address % PAGE, 0);
        let mut path = [ptr::null_mut(); 4];
        let mut table = root;
        for level in (0..4).rev() {
            let entry = self.entry(table, address, level);
            let e = unsafe { entry.read_volatile() };
            if e & PRESENT == 0 {
                return false;
            }
            path[level] = entry;
            table = e & PHYS;
        }
        // Unlink empty tables bottom-up. Invalidate before any frame is reused.
        for (level, entry) in path.into_iter().enumerate() {
            if level == 3 && root == self.root {
                break;
            }
            let value = unsafe { entry.read_volatile() };
            let physical = value & PHYS;
            if level != 0 {
                let page = (self.frames.offset + physical) as *const usize;
                if (0..512).any(|i| unsafe { page.add(i).read_volatile() } & PRESENT != 0) {
                    break;
                }
            }
            unsafe {
                entry.write_volatile(0);
                hal::invalidate_page(address);
                if value & SHARED == 0 {
                    self.frames.release(physical);
                }
            }
        }
        true
    }

    // First fit in the kernel slot below the stack guards. Mapping state
    // is the allocation map. A freed run moves the search cursor back.
    pub fn heap_pages(&mut self, pages: usize, align: usize) -> Option<usize> {
        if pages == 0 || pages > self.frames.count {
            return None;
        }
        let size = pages.checked_mul(PAGE)?;
        let mask = align.max(PAGE) - 1;
        let mut addr = self.heap_hint;
        let heap_limit = (self.base + MMIO_OFFSET).min(self.stack_floor);
        loop {
            addr = addr.checked_add(mask)? & !mask;
            let end = addr.checked_add(size)?;
            if end > heap_limit {
                return None;
            }
            if let Some(busy) = (addr..end)
                .step_by(PAGE)
                .find(|&p| self.translate(p).is_some())
            {
                addr = busy + PAGE;
                if busy == self.heap_hint {
                    self.heap_hint = addr;
                }
                continue;
            }
            if !self.map_range(addr, pages) {
                return None;
            }
            if addr == self.heap_hint {
                self.heap_hint = end;
            }
            return Some(addr);
        }
    }

    /// SAFETY: this run belongs exclusively to a retired heap allocation.
    pub unsafe fn release_heap(&mut self, addr: usize, pages: usize) {
        for i in 0..pages {
            assert!(unsafe { self.unmap(addr + i * PAGE) });
        }
        self.heap_hint = self.heap_hint.min(addr);
        let _ = crate::smp::shootdown_tlb();
    }

    pub fn slot_end(&self) -> usize {
        self.base + SLOT
    }

    pub fn map_range(&mut self, start: usize, pages: usize) -> bool {
        for i in 0..pages {
            if !self.map(start + i * PAGE) {
                for j in 0..i {
                    // SAFETY: the failed allocation was never published.
                    unsafe { self.unmap(start + j * PAGE) };
                }
                return false;
            }
        }
        true
    }
}
