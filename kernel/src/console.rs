// SPDX-License-Identifier: GPL-3.0-only
//! Synchronous early console. A nested print can always fall back to COM1.
use crate::{display::Tty, hal, hal::Serial};
use core::cell::UnsafeCell;
use core::fmt::{self, Write};
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering};

macro_rules! print {
    ($($arg:tt)*) => { $crate::console::print(format_args!($($arg)*)) };
}

macro_rules! println {
    () => { print!("\n") };
    ($($arg:tt)*) => { print!("{}\n", format_args!($($arg)*)) };
}

struct Console {
    busy: AtomicBool,
    tty: UnsafeCell<Option<Tty>>,
}

// SAFETY: Only with_tty dereferences tty, under the exclusive busy flag.
unsafe impl Sync for Console {}

static CONSOLE: Console = Console {
    busy: AtomicBool::new(false),
    tty: UnsafeCell::new(None),
};

fn with_tty(f: impl FnOnce(&mut Option<Tty>)) {
    if CONSOLE.busy.swap(true, Ordering::Acquire) {
        return;
    }
    // SAFETY: This call acquired exclusive access. Panics never unwind.
    f(unsafe { &mut *CONSOLE.tty.get() });
    CONSOLE.busy.store(false, Ordering::Release);
}

pub fn init() -> Option<(u32, u32)> {
    let (width, height) = hal::screen_size()?;
    with_tty(|tty| *tty = Some(Tty::new(width, height, false)));
    Some((width, height))
}

struct Output;

impl Write for Output {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        Serial.write_str(text)?;
        with_tty(|slot| {
            if let Some(tty) = slot {
                let _ = tty.write_str(text);
            }
        });
        Ok(())
    }
}

pub fn print(args: fmt::Arguments<'_>) {
    hal::without_irqs(|| {
        let _ = Output.write_fmt(args);
    });
}

pub fn ok() {
    hal::without_irqs(|| {
        let _ = Serial.write_str("[ok] ");
        with_tty(|slot| {
            if let Some(tty) = slot {
                tty.status("[ok] ", false);
            }
        });
    });
}

pub fn panic(info: &PanicInfo<'_>) -> ! {
    // SAFETY: the fatal path never resumes or schedules another thread.
    unsafe { hal::irq_save() };
    static PANICKING: AtomicBool = AtomicBool::new(false);
    if PANICKING.swap(true, Ordering::Relaxed) {
        let _ = Serial.write_str("MOUNTY_DOUBLE_PANIC\n");
        hal::halt();
    }
    // Avoid the normal console and any lock held at the fault site.
    let _ = writeln!(Serial, "MOUNTY_PANIC: {info}");
    if let Some((w, h)) = hal::screen_size() {
        let mut tty = Tty::new(w, h, true);
        let _ = writeln!(tty, "MountyOS {} / x86_64\n", crate::VERSION);
        tty.status("Reason    ", true);
        let _ = writeln!(tty, "{}", info.message());
        if let Some(loc) = info.location() {
            tty.status("Location  ", true);
            let _ = writeln!(tty, "{loc}");
        }
        let _ = writeln!(tty, "\nCPU halted. Reset the machine to restart.");
    }
    let _ = Serial.write_str("MOUNTY_PANIC_HALTED\n");
    hal::halt()
}

#[cfg(feature = "tty-echo")]
pub fn echo() -> ! {
    println!("Serial echo on COM1. Press Ctrl-D to halt.");
    let mut cr = false;
    loop {
        let Some(byte) = hal::read_byte() else {
            continue;
        };
        match byte {
            4 => {
                println!("\nEnd of input. CPU halted.");
                hal::halt();
            }
            b'\n' if cr => (),
            b'\r' | b'\n' => println!(),
            8 | 127 => print!("\x08 \x08"),
            b' '..=b'~' | b'\t' => print!("{}", byte as char),
            _ => (),
        }
        cr = byte == b'\r';
    }
}
