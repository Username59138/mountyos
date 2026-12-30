// SPDX-License-Identifier: GPL-3.0-only
//! Per-process lower half. Mappings change only while the kernel CR3 is active.
use super::{Space, NX, PAGE, PHYS, PRESENT, SHARED, USER, WRITE};
use crate::vfs::Handle;
use crate::{hal, mm::with_space};
use alloc::{rc::Rc, vec::Vec};
use core::ptr;

const END: usize = 1 << 47;
const MAX_REGIONS: usize = 512;
pub(crate) struct UserSpace {
    root: usize,
    regions: Vec<Region>,
}

impl UserSpace {
    pub fn new() -> Option<Self> {
        with_space(|vm| {
            if vm.frames.count <= crate::mm::STACK_PAGES {
                return None;
            }
            let root = vm.frames.take()?;
            for i in 256..512 {
                let src = (vm.frames.offset + vm.root + i * 8) as *const usize;
                let dst = (vm.frames.offset + root + i * 8) as *mut usize;
                // SAFETY: both tables are mapped by the direct map. Shared
                // kernel entries must deny user access even if inherited.
                unsafe { dst.write(src.read_volatile() & !USER) };
            }
            Some(Self {
                root,
                regions: Vec::new(),
            })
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
        if end.div_ceil(PAGE) - start / PAGE > crate::mm::user_frames() {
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
        if len == 0 {
            return Some(());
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
            // SAFETY: volatile byte reads remain sound even if another CPU maps
            // and mutates a shared backing frame in Ring 3 concurrently.
            for k in 0..n {
                unsafe {
                    buf[offset + k] = ptr::read_volatile((src + k) as *const u8);
                }
            }
        })
    }

    pub fn copy_out(&mut self, addr: usize, buf: &[u8]) -> Option<()> {
        self.transfer(addr, buf.len(), true, |dst, offset, n| {
            // SAFETY: volatile byte writes remain sound even if another CPU maps
            // and reads a shared backing frame in Ring 3 concurrently.
            for k in 0..n {
                unsafe {
                    ptr::write_volatile((dst + k) as *mut u8, buf[offset + k]);
                }
            }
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
            if e & SHARED == 0 {
                unsafe { vm.frames.release(e & PHYS) };
            }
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

// File and service buffers use dedicated zeroed frames, never kernel heap
// pages. The VFS and each mapping hold a reference until the last unmap.
pub(crate) struct Buffer {
    pages: Vec<usize>,
    len: usize,
}

impl Buffer {
    pub fn new(len: usize) -> Option<Rc<Self>> {
        let mut buf = Self {
            pages: Vec::new(),
            len,
        };
        let count = len.div_ceil(PAGE);
        if count > crate::mm::user_frames() {
            return None;
        }
        buf.pages.try_reserve_exact(count).ok()?;
        let ok = with_space(|vm| {
            if vm.frames.count < count.saturating_add(crate::mm::STACK_PAGES) {
                return false;
            }
            for _ in 0..count {
                buf.pages
                    .push(vm.frames.take().expect("free frame count mismatch"));
            }
            true
        });
        if !ok {
            return None;
        }
        Some(Rc::new(buf))
    }
    pub fn len(&self) -> usize {
        self.len
    }
    fn chunks(&self, pos: usize, len: usize, mut copy: impl FnMut(usize, usize, usize)) {
        assert!(pos <= self.len && len <= self.len - pos);
        with_space(|vm| {
            let mut off = 0;
            while off < len {
                let idx = pos + off;
                let direct = vm.frames.offset + self.pages[idx / PAGE] + idx % PAGE;
                let n = (PAGE - idx % PAGE).min(len - off);
                copy(direct, off, n);
                off += n;
            }
        });
    }
    pub fn read(&self, pos: usize, out: &mut [u8]) {
        self.chunks(pos, out.len(), |src, i, n| {
            // SAFETY: volatile byte reads remain sound even if another CPU maps
            // and mutates the shared backing frame in Ring 3 concurrently.
            for k in 0..n {
                unsafe {
                    out[i + k] = ptr::read_volatile((src + k) as *const u8);
                }
            }
        })
    }
    pub fn write(&self, pos: usize, bytes: &[u8]) {
        self.chunks(pos, bytes.len(), |dst, i, n| {
            // SAFETY: volatile byte writes remain sound even if another CPU
            // maps and reads the shared backing frame in Ring 3 concurrently.
            for k in 0..n {
                unsafe {
                    ptr::write_volatile((dst + k) as *mut u8, bytes[i + k]);
                }
            }
        })
    }
}
impl Drop for Buffer {
    fn drop(&mut self) {
        with_space(|vm| {
            for &page in &self.pages {
                // SAFETY: all shared leaves are gone before the last reference.
                unsafe { vm.frames.release(page) };
            }
        })
    }
}

struct Region {
    addr: usize,
    len: usize,
    writable: bool,
    backing: Option<(Rc<Buffer>, Handle)>,
}

impl UserSpace {
    pub fn writable(&self, addr: usize, len: usize) -> bool {
        self.transfer(addr, len, true, |_, _, _| {}).is_some()
    }

    pub fn mmap(
        &mut self,
        len: usize,
        writable: bool,
        backing: Option<(Rc<Buffer>, Handle)>,
    ) -> Option<usize> {
        if len == 0
            || self.regions.len() >= MAX_REGIONS
            || backing.as_ref().is_some_and(|(buf, _)| buf.len() != len)
        {
            return None;
        }
        let pages = len.div_ceil(PAGE);
        let size = pages.checked_mul(PAGE)?;
        if size > crate::elf::IMAGE_END - PAGE
            || (backing.is_none() && pages > crate::mm::user_frames())
        {
            return None;
        }
        self.regions.try_reserve(1).ok()?;
        let flags = USER | NX | if writable { WRITE } else { 0 };
        let base = with_space(|vm| {
            // Search the lower half, including holes left by munmap. Leave
            // page zero, ELF leaves and the stack guard untouched.
            let mut base = PAGE;
            loop {
                let end = base.checked_add(size)?;
                if end > crate::elf::IMAGE_END {
                    return None;
                }
                if let Some(busy) = (base..end)
                    .step_by(PAGE)
                    .find(|&p| self.translate(vm, p, false).is_some())
                {
                    base = busy + PAGE;
                } else {
                    break;
                }
            }
            for i in 0..pages {
                let frame = backing.as_ref().map(|(buf, _)| buf.pages[i]);
                if vm
                    .install_leaf(self.root, base + i * PAGE, flags, frame)
                    .is_none()
                {
                    for j in 0..i {
                        assert!(vm.unlink(self.root, base + j * PAGE));
                    }
                    return None;
                }
            }
            Some(base)
        })?;
        self.regions.push(Region {
            addr: base,
            len,
            writable,
            backing,
        });
        Some(base)
    }

    pub fn unmap(&mut self, addr: usize, len: usize) -> Option<()> {
        let index = self
            .regions
            .iter()
            .position(|r| r.addr == addr && r.len == len)?;
        let region = self.regions.remove(index);
        with_space(|vm| {
            for page in (addr..addr + len).step_by(PAGE) {
                assert!(vm.unlink(self.root, page));
            }
        });
        drop(region);
        Some(())
    }

    pub fn revalidate(&mut self) {
        for i in (0..self.regions.len()).rev() {
            let r = &self.regions[i];
            if let Some((buf, handle)) = &r.backing {
                match handle.mapping_access(buf) {
                    None => {
                        self.unmap(r.addr, r.len).unwrap();
                    }
                    Some(false) if r.writable => {
                        with_space(|vm| {
                            for page in (r.addr..r.addr + r.len).step_by(PAGE) {
                                let mut table = self.root;
                                for level in (0..4).rev() {
                                    // SAFETY: a live region owns present leaves in an inactive tree.
                                    unsafe {
                                        let entry = vm.entry(table, page, level);
                                        let value = entry.read_volatile();
                                        if level == 0 {
                                            entry.write_volatile(value & !WRITE);
                                        }
                                        table = value & PHYS;
                                    }
                                }
                            }
                        });
                        self.regions[i].writable = false;
                    }
                    _ => {}
                }
            }
        }
    }
}
