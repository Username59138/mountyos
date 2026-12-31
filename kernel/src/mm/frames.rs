// SPDX-License-Identifier: GPL-3.0-only
//! Physical memory. One bit per physical frame, set only while available.
use super::PAGE;
use crate::hal;
use core::ops::Range;

pub(super) struct Frames {
    free: &'static mut [u64],
    hint: usize,
    pub total: usize,
    pub count: usize,
    pub offset: usize,
}

fn usable(index: usize) -> Option<Range<usize>> {
    let (mut base, mut len) = (0, 0);
    // SAFETY: the boot map is retained and both outputs are disjoint.
    if !unsafe { hal::usable_region(index, &mut base, &mut len) } {
        return None;
    }
    // Leave the legacy PC low-memory area alone. Only complete 52-bit-addressable pages qualify.
    const MAX_PHYS: usize = 0x000f_ffff_ffff_f000;
    let first = base.max(0x10_0000).div_ceil(PAGE);
    let end = base.checked_add(len)?.min(MAX_PHYS) / PAGE;
    (first < end).then_some(first..end)
}

impl Frames {
    /// Called once, with exclusive ownership of all Limine USABLE RAM.
    pub unsafe fn from_boot() -> Self {
        let mut offset = 0;
        // SAFETY: memory_info writes one pointer-sized result.
        let entries = unsafe { hal::memory_info(&mut offset) };
        assert!(
            entries != 0 && offset % PAGE == 0,
            "missing Limine map or HHDM"
        );
        let regions = || (0..entries).filter_map(usable);
        let limit = regions().map(|r| r.end).max().expect("no usable RAM");
        assert!(limit <= (usize::MAX - offset) / PAGE);
        let words = limit.div_ceil(64);
        let pages = (words * size_of::<u64>()).div_ceil(PAGE);
        let start = regions()
            .find(|r| r.len() >= pages)
            .expect("no room for frame bitmap")
            .start;
        let addr = offset + start * PAGE;
        // SAFETY: reserve this aligned region permanently before handing out any pages.
        let free = unsafe {
            core::ptr::write_bytes(addr as *mut u8, 0, pages * PAGE);
            core::slice::from_raw_parts_mut(addr as *mut u64, words)
        };
        for region in regions() {
            for index in region {
                if !(start..start + pages).contains(&index) {
                    free[index / 64] |= 1 << (index % 64);
                }
            }
        }
        let count = free.iter().map(|w| w.count_ones() as usize).sum();
        crate::console::ok();
        println!(
            "Limine memory map: {entries} entries, usable spans = {}",
            regions().count()
        );
        Self {
            free,
            total: count,
            count,
            offset,
            hint: 0,
        }
    }

    /// The caller owns the returned, zeroed frame until release.
    pub fn take(&mut self) -> Option<usize> {
        while self.hint < self.free.len() {
            let word = &mut self.free[self.hint];
            if *word != 0 {
                let bit = word.trailing_zeros() as usize;
                *word &= *word - 1;
                self.count -= 1;
                let physical = (self.hint * 64 + bit) * PAGE;
                // SAFETY: only non-reserved, HHDM-mapped frames enter this pool.
                unsafe { core::ptr::write_bytes((self.offset + physical) as *mut u8, 0, PAGE) };
                return Some(physical);
            }
            self.hint += 1;
        }
        None
    }

    /// SAFETY: the frame came from take and has no remaining live users.
    pub unsafe fn release(&mut self, physical: usize) {
        assert_eq!(physical % PAGE, 0);
        let index = physical / PAGE;
        let bit = 1u64 << (index % 64);
        let word = &mut self.free[index / 64];
        assert_eq!(*word & bit, 0, "double frame release");
        *word |= bit;
        self.hint = self.hint.min(index / 64);
        self.count += 1;
    }
}
