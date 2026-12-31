// SPDX-License-Identifier: GPL-3.0-only
//! Compact system information display reading `/sys/*` (`/apps/sysinfo`).
#![no_std]
#![no_main]

use core::fmt::Write as _;
use libmounty::{
    args::Args,
    io::{self, Fd},
    sys,
};

fn read_sys(path: &str, buf: &mut [u8; 256]) -> Option<usize> {
    let fd = Fd::open(path, false).ok()?;
    let mut total = 0usize;
    while total < buf.len() {
        match fd.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(_) => return None,
        }
    }
    Some(total)
}

fn read_text<'a>(path: &str, buf: &'a mut [u8; 256]) -> Option<&'a str> {
    let n = read_sys(path, buf)?;
    core::str::from_utf8(&buf[..n]).ok().map(str::trim)
}

fn field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix(key) {
            if let Some(val) = rest.strip_prefix(' ') {
                return Some(val.trim());
            }
        }
    }
    None
}

fn parse_u64(s: Option<&str>) -> Option<u64> {
    s?.parse().ok()
}

struct LineBuf {
    buf: [u8; 128],
    len: usize,
}

impl LineBuf {
    fn new() -> Self {
        Self {
            buf: [0; 128],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
}

impl core::fmt::Write for LineBuf {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let avail = self.buf.len() - self.len;
        let mut n = s.len().min(avail);
        while n > 0 && !s.is_char_boundary(n) {
            n -= 1;
        }
        self.buf[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

#[no_mangle]
pub extern "C" fn _start(argc: usize, ptr: *const u8, len: usize) -> ! {
    // SAFETY: kernel passes a valid NUL-separated argument block on the stack.
    let mut args = unsafe { Args::from_raw(argc, ptr, len) };
    let mut plain = false;
    let mut bad_arg = false;
    while let Some(arg) = args.next() {
        if arg == "--plain" || arg == "-p" {
            plain = true;
        } else {
            bad_arg = true;
            break;
        }
    }

    let Ok(mut out) = io::open_stdout() else {
        sys::exit(1);
    };
    if bad_arg {
        let _ = writeln!(out, "usage: sysinfo [--plain|-p]");
        sys::exit(1);
    }

    let mut ver_buf = [0u8; 256];
    let mut time_buf = [0u8; 256];
    let mut up_buf = [0u8; 256];
    let mut cpu_buf = [0u8; 256];
    let mut mem_buf = [0u8; 256];

    let version = read_text("/sys/version", &mut ver_buf).unwrap_or("MountyOS");
    let time = read_text("/sys/time", &mut time_buf).unwrap_or("unavailable");
    let up_raw = read_text("/sys/uptime", &mut up_buf).unwrap_or("");
    let cpu_raw = read_text("/sys/cpu", &mut cpu_buf).unwrap_or("");
    let mem_raw = read_text("/sys/mem", &mut mem_buf).unwrap_or("");

    let mut uptime_line = LineBuf::new();
    match (field(up_raw, "seconds"), field(up_raw, "ticks")) {
        (Some(secs), Some(ticks)) => {
            let _ = write!(uptime_line, "{secs}s ({ticks} ticks)");
        }
        _ => {
            let _ = write!(uptime_line, "n/a");
        }
    }

    let mut cpu_line = LineBuf::new();
    match (
        field(cpu_raw, "online"),
        field(cpu_raw, "max"),
        field(cpu_raw, "apic"),
    ) {
        (Some(on), Some(max), Some(apic)) => {
            let _ = write!(cpu_line, "{on}/{max} online ({apic})");
        }
        _ => {
            let _ = write!(cpu_line, "n/a");
        }
    }

    let mut mem_line = LineBuf::new();
    match (
        parse_u64(field(mem_raw, "used_frames")),
        parse_u64(field(mem_raw, "total_frames")),
        parse_u64(field(mem_raw, "page_bytes")),
        parse_u64(field(mem_raw, "heap_used_bytes")),
    ) {
        (Some(used_f), Some(total_f), Some(page), Some(heap)) => {
            let used_kib = used_f.saturating_mul(page) / 1024;
            let total_kib = total_f.saturating_mul(page) / 1024;
            let heap_kib = heap / 1024;
            let _ = write!(
                mem_line,
                "{used_kib} KiB / {total_kib} KiB ({used_f}/{total_f} frames, heap {heap_kib} KiB)"
            );
        }
        _ => {
            let _ = write!(mem_line, "n/a");
        }
    }

    if plain {
        let _ = writeln!(out, "os:     {version}");
        let _ = writeln!(out, "time:   {time}");
        let _ = writeln!(out, "uptime: {}", uptime_line.as_str());
        let _ = writeln!(out, "cpu:    {}", cpu_line.as_str());
        let _ = writeln!(out, "memory: {}", mem_line.as_str());
    } else {
        let _ = writeln!(out, r"  /\  /\   {version}");
        let _ = writeln!(out, r" /  \/  \  --------------------------------");
        let _ = writeln!(out, r"/ /\  /\ \ time:   {time}");
        let _ = writeln!(out, r"\/  \/  \/ uptime: {}", uptime_line.as_str());
        let _ = writeln!(out, r"           cpu:    {}", cpu_line.as_str());
        let _ = writeln!(out, r"           memory: {}", mem_line.as_str());
    }

    sys::exit(0)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    sys::exit(99)
}
