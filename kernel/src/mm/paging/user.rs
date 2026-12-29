// SPDX-License-Identifier: GPL-3.0-only
//! A private lower half. Only the synchronous user runner can activate it.
use super::{Space, NX, PAGE, PHYS, PRESENT, USER, WRITE};
use crate::{hal, mm::with_space};
use core::ptr;

const END: usize = 1 << 47;
pub(crate) struct UserSpace {
    root: usize,
}

impl UserSpace {
    pub fn new() -> Option<Self> {
        with_space(|vm| {
            let root = vm.frames.take()?;
            for i in 256..512 {
                let src = (vm.frames.offset + vm.root + i * 8) as *const usize;
                let dst = (vm.frames.offset + root + i * 8) as *mut usize;
                // SAFETY: both tables are mapped by the direct map. Shared
                // kernel entries must deny user access even if inherited.
                unsafe { dst.write(src.read_volatile() & !USER) };
            }
            Some(Self { root })
        })
    }

    pub fn root(&self) -> usize {
        self.root
    }

    // Initialize through the supervisor direct map. Executable leaves are
    // read-only from the moment they become visible to a user program.
    pub fn map(
        &mut self,
        start: usize,
        size: usize,
        bytes: &[u8],
        write: bool,
        exec: bool,
    ) -> Option<()> {
        let end = start.checked_add(size)?;
        if start < PAGE || end > END || size == 0 || bytes.len() > size || (write && exec) {
            return None;
        }
        let mut flags = USER;
        if write {
            flags |= WRITE;
        }
        if !exec {
            flags |= NX;
        }
        let file_end = start + bytes.len();
        with_space(|vm| {
            for page in (start & !(PAGE - 1)..end).step_by(PAGE) {
                let physical = vm.allocate(self.root, page, flags)?;
                let lo = page.max(start);
                let hi = (page + PAGE).min(file_end);
                if lo < hi {
                    let dest = vm.frames.offset + physical + (lo - page);
                    // SAFETY: fresh zero-filled frame, bounded byte range.
                    unsafe {
                        ptr::copy_nonoverlapping(
                            bytes.as_ptr().add(lo - start),
                            dest as *mut u8,
                            hi - lo,
                        )
                    };
                }
            }
            Some(())
        })
    }

    fn translate(&self, vm: &Space, addr: usize, write: bool) -> Option<usize> {
        if !(PAGE..END).contains(&addr) {
            return None;
        }
        let required = PRESENT | USER | if write { WRITE } else { 0 };
        let mut table = self.root;
        for level in (0..4).rev() {
            // SAFETY: every present user branch was built by Space::allocate.
            let e = unsafe { vm.entry(table, addr, level).read_volatile() };
            if e & required != required {
                return None;
            }
            table = e & PHYS;
        }
        Some(vm.frames.offset + table + addr % PAGE)
    }

    fn transfer(
        &self,
        addr: usize,
        len: usize,
        write: bool,
        mut copy: impl FnMut(usize, usize, usize),
    ) -> Option<()> {
        let end = addr.checked_add(len)?;
        if addr < PAGE || end > END {
            return None;
        }
        with_space(|vm| {
            // Check every page before touching output, including split buffers.
            for page in (addr & !(PAGE - 1)..end).step_by(PAGE) {
                self.translate(vm, page, write)?;
            }
            let mut cursor = addr;
            while cursor < end {
                let n = (PAGE - cursor % PAGE).min(end - cursor);
                let direct = self.translate(vm, cursor, write)?;
                copy(direct, cursor - addr, n);
                cursor += n;
            }
            Some(())
        })
    }

    pub fn copy_in(&self, addr: usize, buf: &mut [u8]) -> Option<()> {
        self.transfer(addr, buf.len(), false, |src, offset, n| {
            // SAFETY: private user frames are disjoint from kernel slices.
            unsafe { ptr::copy_nonoverlapping(src as *const u8, buf.as_mut_ptr().add(offset), n) };
        })
    }

    pub fn copy_out(&mut self, addr: usize, buf: &[u8]) -> Option<()> {
        self.transfer(addr, buf.len(), true, |dst, offset, n| {
            // SAFETY: only validated writable direct-map aliases are used.
            unsafe { ptr::copy_nonoverlapping(buf.as_ptr().add(offset), dst as *mut u8, n) };
        })
    }
}

fn reclaim(vm: &mut Space, table: usize, level: usize) {
    // At PML4 level the high half belongs to the kernel.
    let count = if level == 3 { 256 } else { 512 };
    for i in 0..count {
        let entry = (vm.frames.offset + table + i * 8) as *const usize;
        let e = unsafe { entry.read_volatile() };
        if e & PRESENT == 0 {
            continue;
        }
        assert_ne!(e & USER, 0);
        if level == 0 {
            // SAFETY: one private frame per leaf in an inactive address space.
            unsafe { vm.frames.release(e & PHYS) };
        } else {
            reclaim(vm, e & PHYS, level - 1);
        }
    }
    unsafe { vm.frames.release(table) };
}

impl Drop for UserSpace {
    fn drop(&mut self) {
        with_space(|vm| {
            assert_ne!(unsafe { hal::active_root() }, self.root);
            reclaim(vm, self.root, 3);
        });
    }
}
