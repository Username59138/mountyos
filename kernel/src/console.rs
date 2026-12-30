// SPDX-License-Identifier: GPL-3.0-only
//! Synchronous early console. A nested print can always fall back to COM1.
use crate::{display::Tty, hal, hal::Serial, sync::IrqCell};
use core::cell::UnsafeCell;
use core::fmt::{self, Write};
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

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

static SCREEN_SIZE: AtomicU64 = AtomicU64::new(0);

pub fn init() -> Option<(u32, u32)> {
    let (width, height) = hal::screen_size()?;
    SCREEN_SIZE.store(((width as u64) << 32) | (height as u64), Ordering::Release);
    with_tty(|tty| {
        let mut t = Tty::new(width, height, false);
        t.enable_cursor();
        *tty = Some(t);
    });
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

static PRINT_LOCK: AtomicBool = AtomicBool::new(false);
static PANIC_CPU: AtomicU32 = AtomicU32::new(u32::MAX);

fn with_print_lock(f: impl FnOnce()) {
    hal::without_irqs(|| {
        if PANIC_CPU.load(Ordering::Acquire) != u32::MAX {
            hal::halt();
        }
        while PRINT_LOCK
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            while PRINT_LOCK.load(Ordering::Relaxed) {
                if PANIC_CPU.load(Ordering::Acquire) != u32::MAX {
                    hal::halt();
                }
                core::hint::spin_loop();
            }
        }
        if PANIC_CPU.load(Ordering::Acquire) != u32::MAX {
            PRINT_LOCK.store(false, Ordering::Release);
            hal::halt();
        }
        crate::smp::sync_local_tlb();
        f();
        PRINT_LOCK.store(false, Ordering::Release);
    });
}

pub fn print(args: fmt::Arguments<'_>) {
    with_print_lock(|| {
        let _ = Output.write_fmt(args);
    });
}

pub fn write_bytes(bytes: &[u8]) {
    with_print_lock(|| {
        for chunk in bytes.utf8_chunks() {
            let _ = Output.write_str(chunk.valid());
            if !chunk.invalid().is_empty() {
                let _ = Output.write_str("?");
            }
        }
    });
}

struct Input {
    buf: [u8; 1024],
    head: usize,
    tail: usize,
    lshift: bool,
    rshift: bool,
    lctrl: bool,
    rctrl: bool,
    caps: bool,
    e0: bool,
}

impl Input {
    fn push(&mut self, byte: u8) {
        let next = (self.tail + 1) % self.buf.len();
        if next != self.head {
            self.buf[self.tail] = byte;
            self.tail = next;
        }
    }

    fn free_space(&self) -> usize {
        let used = (self.tail + self.buf.len() - self.head) % self.buf.len();
        self.buf.len() - 1 - used
    }

    fn push_bytes(&mut self, bytes: &[u8]) {
        if self.free_space() < bytes.len() {
            return;
        }
        for &b in bytes {
            self.push(b);
        }
    }

    fn handle_scancode(&mut self, sc: u8) {
        if sc == 0xe0 {
            self.e0 = true;
            return;
        }
        let extended = self.e0;
        self.e0 = false;
        let released = sc & 0x80 != 0;
        let code = sc & 0x7f;
        match code {
            0x2a if !extended => {
                self.lshift = !released;
                return;
            }
            0x36 if !extended => {
                self.rshift = !released;
                return;
            }
            0x1d => {
                if extended {
                    self.rctrl = !released;
                } else {
                    self.lctrl = !released;
                }
                return;
            }
            0x3a if !extended && !released => {
                self.caps = !self.caps;
                return;
            }
            _ => (),
        }
        if released {
            return;
        }
        if extended {
            match code {
                0x1c => self.push(b'\n'),
                0x35 => self.push(b'/'),
                0x48 => self.push_bytes(b"\x1b[A"),
                0x50 => self.push_bytes(b"\x1b[B"),
                0x4d => self.push_bytes(b"\x1b[C"),
                0x4b => self.push_bytes(b"\x1b[D"),
                0x47 => self.push_bytes(b"\x1b[H"),
                0x4f => self.push_bytes(b"\x1b[F"),
                0x53 => self.push_bytes(b"\x1b[3~"),
                _ => (),
            }
            return;
        }
        const NORMAL: &[u8; 58] =
            b"\0\01234567890-=\x08\tqwertyuiop[]\n\0asdfghjkl;'`\0\\zxcvbnm,./\0\0\0 ";
        const SHIFTED: &[u8; 58] =
            b"\0\0!@#$%^&*()_+\x08\tQWERTYUIOP{}\n\0ASDFGHJKL:\"~\0|ZXCVBNM<>?\0\0\0 ";
        let idx = code as usize;
        if idx >= NORMAL.len() {
            return;
        }
        let shift = self.lshift || self.rshift;
        let base = NORMAL[idx];
        if base == 0 {
            return;
        }
        let ch = if base.is_ascii_lowercase() {
            if shift ^ self.caps {
                base.to_ascii_uppercase()
            } else {
                base
            }
        } else if shift {
            SHIFTED[idx]
        } else {
            base
        };
        if (self.lctrl || self.rctrl) && base.is_ascii_lowercase() {
            self.push(base - b'a' + 1);
            return;
        }
        self.push(ch);
    }
}

static INPUT: IrqCell<Input> = IrqCell::new(Input {
    buf: [0; 1024],
    head: 0,
    tail: 0,
    lshift: false,
    rshift: false,
    lctrl: false,
    rctrl: false,
    caps: false,
    e0: false,
});

pub fn poll_serial() {
    INPUT.with(|q| {
        for _ in 0..256 {
            let Some(byte) = hal::read_byte() else {
                break;
            };
            q.push(byte);
        }
    });
}

pub fn poll_keyboard() {
    INPUT.with(|q| {
        for _ in 0..256 {
            let Some(sc) = hal::read_scancode() else {
                break;
            };
            q.handle_scancode(sc);
        }
    });
}

pub fn poll_input() {
    poll_serial();
    poll_keyboard();
}

pub fn read_input(out: &mut [u8]) -> usize {
    poll_input();
    INPUT.with(|q| {
        let mut count = 0;
        while count < out.len() && q.head != q.tail {
            out[count] = q.buf[q.head];
            q.head = (q.head + 1) % q.buf.len();
            count += 1;
        }
        count
    })
}

pub fn ok() {
    with_print_lock(|| {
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
    let me = hal::cpu_id();
    if let Err(owner) =
        PANIC_CPU.compare_exchange(u32::MAX, me, Ordering::AcqRel, Ordering::Acquire)
    {
        if owner == me {
            let _ = Serial.write_str("MOUNTY_DOUBLE_PANIC\n");
        }
        hal::halt();
    }
    if crate::smp::online_cpus() > 1 {
        crate::apic::broadcast_ipi(crate::apic::VEC_IPI_HALT);
    }
    // Avoid the normal console and any lock held at the fault site.
    let _ = writeln!(Serial, "MOUNTY_PANIC: {info}");
    let cached = SCREEN_SIZE.load(Ordering::Acquire);
    let dims = if cached != 0 {
        Some(((cached >> 32) as u32, cached as u32))
    } else {
        hal::screen_size()
    };
    if let Some((w, h)) = dims {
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
    let mut byte = [0u8; 1];
    loop {
        if read_input(&mut byte) == 0 {
            // SAFETY: IDT and PIC are live, outside any critical section.
            unsafe { hal::wait_interrupt() };
            continue;
        }
        let byte = byte[0];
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
