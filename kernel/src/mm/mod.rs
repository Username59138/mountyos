// SPDX-License-Identifier: GPL-3.0-only
mod frames;
mod heap;
mod paging;
pub(crate) use heap::used_bytes;
pub(crate) use paging::user::{Buffer, UserSpace};

use crate::{console, sync::IrqCell};
use frames::Frames;
use paging::Space;

const PAGE: usize = 4096;
const STACK_PAGES: usize = 16;
static VM: IrqCell<Option<Space>> = IrqCell::new(None);

pub fn init() {
    // SAFETY: once on the bootstrap processor, before enabling interrupts.
    let frames = unsafe { Frames::from_boot() };
    console::ok();
    println!("PMM: {} free frames (4 KiB)", frames.count);
    let mut vm = unsafe { Space::install(frames) };

    // Exercise a different page-table branch from the heap. This must also
    // release all three intermediate table frames on the last unmap.
    let probe = vm.base + (1 << 30);
    let before = vm.frames.count;
    assert!(vm.map(probe));
    assert!(!vm.map(probe));
    // The second page collides. Roll back only the first page, including
    // its newly allocated table branch across the 1 GiB boundary.
    let mapped = vm.frames.count;
    assert!(!vm.map_range(probe - PAGE, 2));
    assert_eq!(vm.translate(probe - PAGE), None);
    assert_eq!(vm.frames.count, mapped);
    let physical = vm.translate(probe + 24).unwrap();
    // SAFETY: a private mapped page and its HHDM alias, without live references.
    unsafe {
        let address = (probe + 24) as *mut u64;
        assert_eq!(address.read_volatile(), 0);
        address.write_volatile(0x4d4f554e5459);
        let alias = (vm.frames.offset + physical) as *const u64;
        assert_eq!(alias.read_volatile(), 0x4d4f554e5459);
        assert!(vm.unmap(probe));
        assert!(!vm.unmap(probe));
    }
    assert_eq!(vm.translate(probe), None);
    assert_eq!(vm.frames.count, before);
    console::ok();
    println!("VMM: new PML4, map / translate / unmap verified");
    #[cfg(feature = "fault-test")]
    {
        println!("fault probe={probe:#018x}");
        // SAFETY: isolated negative-test image, intentionally fault at CPL0.
        unsafe { crate::hal::test_page_fault(probe) };
    }

    VM.with(|slot| *slot = Some(vm));
    heap::check();
    console::ok();
    println!("Heap: dynamic growth, alignment and page reclamation verified");
}

fn with_space<R>(f: impl FnOnce(&mut Space) -> R) -> R {
    VM.with(|vm| f(vm.as_mut().expect("memory not initialized")))
}

pub fn free_frames() -> usize {
    with_space(|vm| vm.frames.count)
}

/// Returns `(total_frames, free_frames, heap_used_bytes)` without nesting locks.
pub fn mem_stats() -> (usize, usize, usize) {
    let heap_used = used_bytes();
    let (total, free) = with_space(|vm| (vm.frames.total, vm.frames.count));
    (total, free, heap_used)
}

pub fn kernel_root() -> usize {
    with_space(|vm| vm.root())
}

pub fn map_mmio(phys: usize) -> Option<usize> {
    with_space(|vm| vm.map_mmio(phys))
}

// Keep a kernel stack's worth of frames available for dispatch and
// reclamation when a user mapping runs the machine out of physical pages.
pub(super) fn user_frames() -> usize {
    free_frames().saturating_sub(STACK_PAGES)
}

// Each kernel thread gets a dedicated stack bracketed by unmapped guard pages.
pub fn stack(slot: usize) -> Option<usize> {
    if slot == 0 {
        return None;
    }
    with_space(|vm| {
        let span = (STACK_PAGES + 1) * PAGE;
        let guard = vm
            .slot_end()
            .checked_sub(PAGE.checked_add(slot.checked_mul(span)?)?)?;
        let top = guard + span;
        if guard <= vm.base
            || (guard..=top)
                .step_by(PAGE)
                .any(|p| vm.translate(p).is_some())
        {
            return None;
        }
        if !vm.map_range(guard + PAGE, STACK_PAGES) {
            return None;
        }
        vm.stack_floor = vm.stack_floor.min(guard);
        Some(top)
    })
}

/// SAFETY: top came from stack(), and this stack is no longer executing.
pub unsafe fn release_stack(top: usize) {
    with_space(|vm| {
        for i in 1..=STACK_PAGES {
            assert!(unsafe { vm.unmap(top - i * PAGE) });
        }
        while vm.stack_floor < vm.slot_end() - PAGE && vm.translate(vm.stack_floor + PAGE).is_none()
        {
            vm.stack_floor += (STACK_PAGES + 1) * PAGE;
        }
        if vm.stack_floor == vm.slot_end() - PAGE {
            vm.stack_floor = vm.slot_end();
        }
        let _ = crate::smp::shootdown_tlb();
    });
}
