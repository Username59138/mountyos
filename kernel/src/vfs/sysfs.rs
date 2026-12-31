// SPDX-License-Identifier: GPL-3.0-only
//! Read-only `/sys` virtual filesystem exposing kernel and hardware snapshots.
use super::{Error, Result};
use alloc::vec::Vec;
use core::fmt::{self, Write as _};

pub(super) const ENTRIES: &[&str] = &["/cpu", "/mem", "/time", "/uptime", "/version"];

struct FixedBuf {
    buf: [u8; 192],
    len: usize,
}

impl FixedBuf {
    fn new() -> Self {
        Self {
            buf: [0; 192],
            len: 0,
        }
    }

    fn into_vec(self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        out.try_reserve_exact(self.len)
            .map_err(|_| Error::NoSpace)?;
        out.extend_from_slice(&self.buf[..self.len]);
        Ok(out)
    }
}

impl fmt::Write for FixedBuf {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let bytes = s.as_bytes();
        let avail = self.buf.len().saturating_sub(self.len);
        if bytes.len() > avail {
            return Err(fmt::Error);
        }
        self.buf[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        Ok(())
    }
}

#[cfg(not(test))]
fn write_entry(tail: &str, out: &mut FixedBuf) -> Result<()> {
    let ok = match tail {
        "/version" => writeln!(out, "MountyOS {} (x86_64)", env!("CARGO_PKG_VERSION")),
        "/cpu" => {
            let online = crate::smp::online_cpus();
            let max = crate::smp::MAX_CPUS;
            let apic = if crate::apic::enabled() {
                "xapic"
            } else {
                "pic"
            };
            writeln!(out, "online {online}\nmax {max}\napic {apic}")
        }
        "/mem" => {
            let (total, free, heap_used) = crate::mm::mem_stats();
            let used = total.saturating_sub(free);
            writeln!(
                out,
                "total_frames {total}\nfree_frames {free}\nused_frames {used}\npage_bytes 4096\nheap_used_bytes {heap_used}"
            )
        }
        "/uptime" => {
            let ticks = crate::sched::ticks();
            let secs = ticks / 100;
            let centis = ticks % 100;
            writeln!(out, "ticks {ticks}\nseconds {secs}.{centis:02}")
        }
        "/time" => match crate::hal::rtc_time() {
            Some(t) => writeln!(
                out,
                "{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
                t.year, t.month, t.day, t.hour, t.min, t.sec
            ),
            None => writeln!(out, "unavailable"),
        },
        _ => return Err(Error::NotFound),
    };
    ok.map_err(|_| Error::Limit)
}

#[cfg(test)]
fn write_entry(tail: &str, out: &mut FixedBuf) -> Result<()> {
    let ok = match tail {
        "/version" => writeln!(out, "MountyOS 0.0.1 (x86_64)"),
        "/cpu" => writeln!(out, "online 4\nmax 16\napic xapic"),
        "/mem" => writeln!(
            out,
            "total_frames 64000\nfree_frames 60000\nused_frames 4000\npage_bytes 4096\nheap_used_bytes 65536"
        ),
        "/uptime" => writeln!(out, "ticks 1234\nseconds 12.34"),
        "/time" => writeln!(out, "2027-01-01 00:00:00 UTC"),
        _ => return Err(Error::NotFound),
    };
    ok.map_err(|_| Error::Limit)
}

pub(super) fn render(tail: &str) -> Result<Vec<u8>> {
    let mut out = FixedBuf::new();
    write_entry(tail, &mut out)?;
    out.into_vec()
}

pub(super) fn size(tail: &str) -> Result<usize> {
    let mut out = FixedBuf::new();
    write_entry(tail, &mut out)?;
    Ok(out.len)
}
