// SPDX-License-Identifier: GPL-3.0-only
//! Bootstrap CPU hardware access. Mask IRQs around shared peripheral state.
use core::fmt;

extern "C" {
    #[cfg(not(feature = "tty-echo"))]
    fn boot_module(size: *mut usize) -> *const u8;
    fn boot_supported() -> bool;
    fn serial_init();
    fn serial_put(byte: u8);
    fn screen_init(width: *mut u32, height: *mut u32) -> bool;
    fn screen_rect(x: u32, y: u32, w: u32, h: u32, rgb: u32);
    fn screen_scroll(top: u32, end: u32, rows: u32, bg: u32);
    fn serial_read() -> i32;
    fn kbd_read() -> i32;
    fn rtc_read(
        year: *mut u16,
        month: *mut u8,
        day: *mut u8,
        hour: *mut u8,
        min: *mut u8,
        sec: *mut u8,
    ) -> bool;
    fn halt_forever() -> !;
}

pub fn init() -> bool {
    // SAFETY: Limine has transferred control at CPL0 on the boot processor.
    unsafe {
        serial_init();
        boot_supported()
    }
}

#[cfg(not(feature = "tty-echo"))]
pub fn initial_image() -> Option<&'static [u8]> {
    let mut len = 0;
    // SAFETY: Limine maps modules in the direct map. Frames::from_boot
    // excludes all module pages from allocation for the lifetime of the OS.
    let bytes = unsafe { boot_module(&mut len) };
    if bytes.is_null() || !(64..=isize::MAX as usize).contains(&len) {
        return None;
    }
    // SAFETY: `boot_module` validated `bytes..bytes+len` as a live Limine module slice.
    Some(unsafe { core::slice::from_raw_parts(bytes, len) })
}

pub struct Serial;

impl fmt::Write for Serial {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for byte in text.bytes() {
            // SAFETY: COM1 is reserved for early boot and panic diagnostics.
            unsafe {
                if byte == b'\n' {
                    serial_put(b'\r');
                }
                serial_put(byte);
            }
        }
        Ok(())
    }
}

pub fn screen_size() -> Option<(u32, u32)> {
    let (mut width, mut height) = (0, 0);
    // SAFETY: Both out pointers are valid and disjoint for this call.
    unsafe { screen_init(&mut width, &mut height) }.then_some((width, height))
}

pub fn rect(x: u32, y: u32, width: u32, height: u32, rgb: u32) {
    // SAFETY: The HAL checks initialization and clips to the mapped display.
    unsafe { screen_rect(x, y, width, height, rgb) }
}

pub fn halt() -> ! {
    // SAFETY: No interrupts or scheduling are needed after this point.
    unsafe { halt_forever() }
}

pub fn scroll(top: u32, end: u32, rows: u32, bg: u32) {
    // SAFETY: The HAL checks both bounds against the active framebuffer.
    unsafe { screen_scroll(top, end, rows, bg) }
}

pub fn read_byte() -> Option<u8> {
    // SAFETY: reads COM1 status and RX register when data is available.
    u8::try_from(unsafe { serial_read() }).ok()
}

pub fn read_scancode() -> Option<u8> {
    // SAFETY: reads i8042 status and data port when a keyboard byte is ready.
    u8::try_from(unsafe { kbd_read() }).ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RtcTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub min: u8,
    pub sec: u8,
}

/// Cache CMOS RTC snapshots for 25 ticks (~250 ms) so Ring 3 readers cannot
/// stall `RUN_LOCK` by hammering legacy ISA ports 0x70/0x71 in a tight loop.
const RTC_CACHE_TICKS: u64 = 25;
static RTC_CACHE: crate::sync::IrqCell<Option<(u64, Option<RtcTime>)>> =
    crate::sync::IrqCell::new(None);

pub fn rtc_time() -> Option<RtcTime> {
    let now = crate::sched::ticks();
    RTC_CACHE.with(|cache| {
        if let Some((stamp, cached)) = *cache {
            if now.wrapping_sub(stamp) < RTC_CACHE_TICKS {
                return cached;
            }
        }
        let (mut year, mut month, mut day, mut hour, mut min, mut sec) = (0, 0, 0, 0, 0, 0);
        // SAFETY: RTC_CACHE masks IRQs and serializes CMOS 0x70/0x71 port access across CPUs.
        let fresh = unsafe {
            rtc_read(
                &mut year, &mut month, &mut day, &mut hour, &mut min, &mut sec,
            )
        }
        .then_some(RtcTime {
            year,
            month,
            day,
            hour,
            min,
            sec,
        });
        *cache = Some((now, fresh));
        fresh
    })
}

extern "C" {
    pub fn tables_init();
    pub fn cpu_current_id() -> u32;
    pub fn cpu_has_apic() -> bool;
    pub fn read_msr(reg: u32) -> u64;
    pub fn write_msr(reg: u32, value: u64);
    pub fn flush_tlb_all();
    pub fn smp_cpu_count() -> u32;
    pub fn smp_bsp_lapic_id() -> u32;
    pub fn smp_cpu_lapic_id(index: u32, out: *mut u32) -> bool;
    pub fn smp_configure_ap(
        logical_id: u32,
        kernel_cr3: usize,
        run_top: usize,
        entry_top: usize,
        ist1_top: usize,
        ist2_top: usize,
        ist3_top: usize,
    );
    pub fn smp_start_ap(index: u32, logical_id: u32);
    pub fn syscall_init() -> bool;
    pub fn user_enter(root: usize, frame: *mut crate::interrupts::Frame);
    pub fn irq_save() -> u64;
    pub fn irq_restore(flags: u64);
    pub fn wait_interrupt();
    pub fn timer_init();
    pub fn timer_eoi();
    pub fn pic_irq7_in_service() -> bool;
    pub fn thread_exit() -> !;
    pub fn fault_address() -> usize;
    pub fn test_breakpoint();
    #[cfg(feature = "divide-test")]
    pub fn test_divide();
    #[cfg(feature = "fault-test")]
    pub fn test_page_fault(page: usize);
    pub fn memory_info(offset: *mut usize) -> usize;
    pub fn usable_region(index: usize, start: *mut usize, length: *mut usize) -> bool;
    pub fn paging_prepare() -> bool;
    pub fn active_root() -> usize;
    pub fn activate_root(physical: usize);
    pub fn invalidate_page(address: usize);
}

pub fn cpu_id() -> u32 {
    // SAFETY: returns 0 before per-CPU GS_BASE is initialized, and the logical CPU ID afterward.
    unsafe { cpu_current_id() }
}

pub fn without_irqs<R>(f: impl FnOnce() -> R) -> R {
    // SAFETY: panic=abort. Nested calls preserve the previous local IF.
    let flags = unsafe { irq_save() };
    let result = f();
    unsafe { irq_restore(flags) };
    result
}
