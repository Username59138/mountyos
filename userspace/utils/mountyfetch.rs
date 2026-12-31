// SPDX-License-Identifier: GPL-3.0-only
//! Fastfetch-style system summary with MountyOS alpine ASCII art (`/apps/mountyfetch`).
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

fn count_dir_entries(path: &str) -> Option<usize> {
    let fd = Fd::open(path, false).ok()?;
    let mut buf = [0u8; 512];
    let mut count = 0usize;
    let mut in_entry = false;
    loop {
        match fd.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                for &b in &buf[..n] {
                    if b == 0 {
                        if in_entry {
                            count += 1;
                            in_entry = false;
                        }
                    } else {
                        in_entry = true;
                    }
                }
            }
            Err(_) => return None,
        }
    }
    if in_entry {
        count += 1;
    }
    Some(count)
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
    buf: [u8; 96],
    len: usize,
}

impl LineBuf {
    fn new() -> Self {
        Self {
            buf: [0; 96],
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

fn format_uptime(ticks: u64, out: &mut LineBuf) {
    let total_secs = ticks / 100;
    let centis = ticks % 100;
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        let _ = write!(out, "{hours}h {mins:02}m {secs:02}s ({ticks} ticks)");
    } else if mins > 0 {
        let _ = write!(out, "{mins}m {secs:02}s ({ticks} ticks)");
    } else {
        let _ = write!(out, "{secs}.{centis:02}s ({ticks} ticks)");
    }
}

fn format_mib_tenths(kib: u64, out: &mut LineBuf) {
    let tenths = kib.saturating_mul(10) / 1024;
    let whole = tenths / 10;
    let frac = tenths % 10;
    let _ = write!(out, "{whole}.{frac} MiB");
}

struct Palette {
    reset: &'static str,
    title: &'static str,
    label: &'static str,
    muted: &'static str,
    snow: &'static str,
    ridge: &'static str,
    slope: &'static str,
    base: &'static str,
}

const COLOR_PALETTE: Palette = Palette {
    reset: "\x1b[0m",
    title: "\x1b[1;96m",
    label: "\x1b[92m",
    muted: "\x1b[90m",
    snow: "\x1b[97m",
    ridge: "\x1b[96m",
    slope: "\x1b[36m",
    base: "\x1b[94m",
};

const PLAIN_PALETTE: Palette = Palette {
    reset: "",
    title: "",
    label: "",
    muted: "",
    snow: "",
    ridge: "",
    slope: "",
    base: "",
};

const LOGO: [&str; 9] = [
    r"            /\                ",
    r"           /^^\       /\      ",
    r"          /    \     /^^\     ",
    r"    /\   /  /\  \   /    \    ",
    r"   /^^\ /  /  \  \ /  /\  \   ",
    r"  /    \  /    \  V  /  \  \  ",
    r" /  /\  \/      \   /    \  \ ",
    r"/  /  \          \ /      \  \",
    r"~~^~~~~^~~~~~~~~~~^~~~~~~~~^~~",
];

fn logo_color(row: usize, p: &Palette) -> &'static str {
    match row {
        0..=1 => p.snow,
        2..=4 => p.ridge,
        5..=7 => p.slope,
        _ => p.base,
    }
}

#[no_mangle]
pub extern "C" fn _start(argc: usize, ptr: *const u8, len: usize) -> ! {
    // SAFETY: kernel passes a valid NUL-separated argument block on the stack.
    let mut args = unsafe { Args::from_raw(argc, ptr, len) };
    let mut color = true;
    let mut bad_arg = false;
    while let Some(arg) = args.next() {
        if arg == "--no-color" || arg == "-n" {
            color = false;
        } else {
            bad_arg = true;
            break;
        }
    }

    let Ok(mut out) = io::open_stdout() else {
        sys::exit(1);
    };
    if bad_arg {
        let _ = writeln!(out, "usage: mountyfetch [--no-color|-n]");
        sys::exit(1);
    }

    let p = if color {
        &COLOR_PALETTE
    } else {
        &PLAIN_PALETTE
    };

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

    let mut uptime_val = LineBuf::new();
    match parse_u64(field(up_raw, "ticks")) {
        Some(ticks) => format_uptime(ticks, &mut uptime_val),
        None => {
            let _ = write!(uptime_val, "n/a");
        }
    }

    let mut cpu_val = LineBuf::new();
    match (
        field(cpu_raw, "online"),
        field(cpu_raw, "max"),
        field(cpu_raw, "apic"),
    ) {
        (Some(on), Some(max), Some(apic)) => {
            let _ = write!(cpu_val, "{on}/{max} online ({apic})");
        }
        _ => {
            let _ = write!(cpu_val, "n/a");
        }
    }

    let mut mem_val = LineBuf::new();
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
            format_mib_tenths(used_kib, &mut mem_val);
            let _ = write!(mem_val, " / ");
            format_mib_tenths(total_kib, &mut mem_val);
            let _ = write!(mem_val, " (heap {heap_kib} KiB)");
        }
        _ => {
            let _ = write!(mem_val, "n/a");
        }
    }

    let mut procs_val = LineBuf::new();
    match (count_dir_entries("/proc/sys"), count_dir_entries("/apps")) {
        (Some(procs), Some(apps)) => {
            let _ = write!(procs_val, "{procs} running | {apps} apps");
        }
        (Some(procs), None) => {
            let _ = write!(procs_val, "{procs} running");
        }
        (None, Some(apps)) => {
            let _ = write!(procs_val, "{apps} apps");
        }
        (None, None) => {
            let _ = write!(procs_val, "n/a");
        }
    }

    let mut title = LineBuf::new();
    let _ = write!(title, "MountyOS");
    if let Some(rest) = version.strip_prefix("MountyOS ") {
        if let Some(ver) = rest.split_ascii_whitespace().next() {
            let _ = write!(title, " {ver}");
        }
    }

    let rows: [(&str, &str); 7] = [
        ("OS:     ", version),
        ("Kernel: ", "mounty-kernel (SMP, no_std)"),
        ("Time:   ", time),
        ("Uptime: ", uptime_val.as_str()),
        ("CPU:    ", cpu_val.as_str()),
        ("Memory: ", mem_val.as_str()),
        ("System: ", procs_val.as_str()),
    ];

    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "{}{}  {}{}{}",
        logo_color(0, p),
        LOGO[0],
        p.title,
        title.as_str(),
        p.reset
    );
    let _ = writeln!(
        out,
        "{}{}  {}--------------------------{}",
        logo_color(1, p),
        LOGO[1],
        p.muted,
        p.reset
    );
    for (i, (label, val)) in rows.iter().enumerate() {
        let row = i + 2;
        let _ = writeln!(
            out,
            "{}{}  {}{}{}{}",
            logo_color(row, p),
            LOGO[row],
            p.label,
            label,
            p.reset,
            val
        );
    }

    if color {
        let _ = write!(out, "                                ");
        for code in ["30", "91", "92", "93", "94", "95", "96", "97"] {
            let _ = write!(out, "\x1b[{code}m###");
        }
        let _ = writeln!(out, "\x1b[0m");
    }
    let _ = writeln!(out);

    sys::exit(0)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    sys::exit(99)
}
