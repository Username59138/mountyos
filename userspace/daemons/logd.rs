// SPDX-License-Identifier: GPL-3.0-only
//! System log daemon: serves `/srv/log` as a write-only mailbox (per-open-object
//! line buffering, reads return EOF) and mirrors a bounded archive to `/cfg/log`.
#![no_std]
#![no_main]

use libmounty::{
    abi,
    io::Fd,
    srv::{Endpoint, Request},
    sys,
};

const SERVE_PATH: &str = "/srv/log";
const ARCHIVE_PATH: &str = "/cfg/log";
const MAX_CLIENTS: usize = 32;
const LINE_CAP: usize = 256;
const ARCHIVE_CAP: usize = 8192;

#[derive(Clone, Copy)]
struct Slot {
    object: u64,
    last_used: u64,
    len: usize,
    buf: [u8; LINE_CAP],
}

impl Slot {
    const fn empty() -> Self {
        Self {
            object: 0,
            last_used: 0,
            len: 0,
            buf: [0; LINE_CAP],
        }
    }
}

struct LogState {
    slots: [Slot; MAX_CLIENTS],
    seq: u64,
    archive: [u8; ARCHIVE_CAP],
    archive_len: usize,
    archive_fd: Option<Fd>,
}

impl LogState {
    fn new() -> Self {
        let mut state = Self {
            slots: [Slot::empty(); MAX_CLIENTS],
            seq: 0,
            archive: [0; ARCHIVE_CAP],
            archive_len: 0,
            archive_fd: None,
        };
        state.rewrite_archive();
        state
    }

    fn rewrite_archive(&mut self) {
        self.archive_fd = None;
        let _ = sys::remove(ARCHIVE_PATH);
        if let Ok(fd) = Fd::open(ARCHIVE_PATH, true) {
            let ok = if self.archive_len > 0 {
                fd.write_all(&self.archive[..self.archive_len]).is_ok()
            } else {
                true
            };
            if ok {
                self.archive_fd = Some(fd);
            }
        }
    }

    fn commit_line(&mut self, line: &[u8]) {
        if line.is_empty() {
            return;
        }
        let need = line.len() + 1;
        let mut wrapped = false;
        while self.archive_len + need > ARCHIVE_CAP {
            wrapped = true;
            if let Some(pos) = self.archive[..self.archive_len]
                .iter()
                .position(|&b| b == b'\n')
            {
                let drop_n = pos + 1;
                self.archive.copy_within(drop_n..self.archive_len, 0);
                self.archive_len -= drop_n;
            } else {
                self.archive_len = 0;
                break;
            }
        }
        let start = self.archive_len;
        self.archive[start..start + line.len()].copy_from_slice(line);
        self.archive[start + line.len()] = b'\n';
        self.archive_len += need;

        if wrapped {
            self.rewrite_archive();
            return;
        }
        if let Some(fd) = &self.archive_fd {
            if fd.write_all(&self.archive[start..self.archive_len]).is_ok() {
                return;
            }
        }
        self.rewrite_archive();
    }

    fn open(&mut self, object: u64) -> isize {
        self.seq = self.seq.wrapping_add(1);
        let idx = self
            .slots
            .iter()
            .position(|s| s.object == 0)
            .unwrap_or_else(|| {
                let oldest = self
                    .slots
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, s)| s.last_used)
                    .map(|(i, _)| i)
                    .unwrap_or(0);
                self.flush_slot(oldest);
                oldest
            });
        self.slots[idx].object = object;
        self.slots[idx].last_used = self.seq;
        self.slots[idx].len = 0;
        0
    }

    fn flush_slot(&mut self, idx: usize) {
        let len = self.slots[idx].len;
        if len > 0 {
            let mut tmp = [0u8; LINE_CAP];
            tmp[..len].copy_from_slice(&self.slots[idx].buf[..len]);
            self.slots[idx].len = 0;
            self.commit_line(&tmp[..len]);
        }
    }

    fn write(&mut self, object: u64, data: &[u8]) -> isize {
        let Some(idx) = self.slots.iter().position(|s| s.object == object) else {
            return abi::EBADF;
        };
        self.seq = self.seq.wrapping_add(1);
        self.slots[idx].last_used = self.seq;
        for &b in data {
            if b == b'\r' {
                continue;
            }
            if b == b'\n' {
                self.flush_slot(idx);
                continue;
            }
            // Strip ANSI escape sequences and other control bytes to prevent terminal injection.
            let safe = if (b < 0x20 && b != b'\t') || b == 0x7f {
                b'?'
            } else {
                b
            };
            let len = self.slots[idx].len;
            self.slots[idx].buf[len] = safe;
            self.slots[idx].len = len + 1;
            if self.slots[idx].len == LINE_CAP {
                self.flush_slot(idx);
            }
        }
        data.len() as isize
    }

    fn close(&mut self, object: u64) {
        let Some(idx) = self.slots.iter().position(|s| s.object == object) else {
            return;
        };
        self.flush_slot(idx);
        self.slots[idx].object = 0;
    }

    fn handle(&mut self, ep: &Endpoint, req: Request<'_>) {
        match req.op {
            abi::REQ_STAT => {
                if req.path() == Some("") {
                    let _ = ep.reply_stat(req.id, 0, abi::FILE);
                } else {
                    let _ = ep.reply_status(req.id, abi::ENOENT);
                }
            }
            abi::REQ_OPEN => {
                let rc = if req.path() == Some("") {
                    self.open(req.object)
                } else {
                    abi::ENOENT
                };
                let _ = ep.reply_status(req.id, rc);
            }
            abi::REQ_READ => {
                // Mailbox semantics: reads always return EOF.
                let _ = ep.reply_status(req.id, 0);
            }
            abi::REQ_WRITE => {
                let rc = self.write(req.object, req.data);
                let _ = ep.reply_status(req.id, rc);
            }
            abi::REQ_CLOSE => {
                // Kernel does not expect a reply to REQ_CLOSE.
                self.close(req.object);
            }
            _ => {
                let _ = ep.reply_status(req.id, abi::ENOSYS);
            }
        }
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let Ok(ep) = Endpoint::serve(SERVE_PATH) else {
        sys::exit(1);
    };
    let mut state = LogState::new();
    let mut packet = [0u8; abi::MAX_IO];
    loop {
        match ep.recv(&mut packet) {
            Ok(req) => state.handle(&ep, req),
            Err(_) => sys::exit(0),
        }
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    sys::exit(99)
}
