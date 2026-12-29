// SPDX-License-Identifier: GPL-3.0-only
mod frames;
mod heap;
mod paging;
pub(crate) use heap::used_bytes;
pub(crate) use paging::user::UserSpace;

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

    let heap_base = vm.base + PAGE;
    assert!(
        vm.map_range(heap_base, heap::SIZE / PAGE),
        "no space for kernel heap"
    );
    // SAFETY: dedicated pages kept mapped for the lifetime of the kernel.
    unsafe { heap::init(heap_base) };
    VM.with(|slot| *slot = Some(vm));
    heap::check();
    console::ok();
    println!(
        "Heap: {} KiB, allocation and free verified",
        heap::SIZE / 1024
    );
}

fn with_space<R>(f: impl FnOnce(&mut Space) -> R) -> R {
    VM.with(|vm| f(vm.as_mut().expect("memory not initialized")))
}

pub fn free_frames() -> usize {
    with_space(|vm| vm.frames.count)
}

// Each kernel thread gets a dedicated stack bracketed by unmapped guard pages.
pub fn stack(slot: usize) -> Option<usize> {
    with_space(|vm| {
        let guard = vm.base + (2 << 20) + slot * (STACK_PAGES + 1) * PAGE;
        let start = guard + PAGE;
        let top = start + STACK_PAGES * PAGE;
        assert!(vm.translate(guard).is_none() && vm.translate(top).is_none());
        vm.map_range(start, STACK_PAGES).then_some(top)
    })
}

/// SAFETY: top came from stack(), and this stack is no longer executing.
pub unsafe fn release_stack(top: usize) {
    with_space(|vm| {
        for i in 1..=STACK_PAGES {
            assert!(unsafe { vm.unmap(top - i * PAGE) });
        }
    });
}
