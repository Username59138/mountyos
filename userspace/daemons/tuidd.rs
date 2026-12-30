// SPDX-License-Identifier: GPL-3.0-only
//! Authorization daemon serving `/srv/tuid` for `/apps/tuid` and `/apps/su`.
//! Spawns authorized processes without blocking the event loop, avoiding nested
//! `su`/`tuid` deadlocks.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::{format, string::String, vec::Vec};
use libmounty::{
    abi,
    srv::{Endpoint, Request},
    sys, Heap,
};
use libuser::{
    passwd::{find_user, valid_username, verify_dummy_password, verify_password},
    session::{
        build_user_ns, init_passwd, log_event, read_passwd, sanitize_log_field, spawn_command,
        spawn_shell,
    },
    sha256::zeroize_bytes,
    tuid::{parse_request, TuidReq, TUID_SRV},
};

#[global_allocator]
static ALLOC: Heap = Heap::new();

const MAX_CLIENTS: usize = 8;

struct ClientSlot {
    object: u64,
    used: bool,
    resp: Vec<u8>,
    pos: usize,
}

impl ClientSlot {
    const fn empty() -> Self {
        Self {
            object: 0,
            used: false,
            resp: Vec::new(),
            pos: 0,
        }
    }
}

fn process_request(data: &[u8]) -> String {
    let Some(req) = parse_request(data) else {
        return String::from("err malformed request\n");
    };
    let table = match read_passwd() {
        Ok(t) => t,
        Err(e) => return format!("err passwd error ({e})\n"),
    };
    match req {
        TuidReq::Su { target, password } => {
            let safe_target = sanitize_log_field(target);
            let entry = if valid_username(target) {
                find_user(&table, target)
            } else {
                None
            };
            let Some(entry) = entry else {
                verify_dummy_password(password);
                log_event(&format!("[su] auth failed target={safe_target}"));
                return String::from("err authentication failed\n");
            };
            if !verify_password(&entry, password) {
                log_event(&format!("[su] auth failed target={safe_target}"));
                return String::from("err authentication failed\n");
            }
            let ns = match build_user_ns(entry.name, entry.home) {
                Ok(ns) => ns,
                Err(e) => return format!("err {e}\n"),
            };
            let pid = match spawn_shell(&ns, entry.name, entry.home) {
                Ok(pid) => pid,
                Err(e) => return format!("err {e}\n"),
            };
            drop(ns);
            log_event(&format!("[su] ok target={safe_target} pid={pid}"));
            format!("pid {pid}\n")
        }
        TuidReq::Exec {
            target,
            password,
            cmd,
            args_raw,
        } => {
            let safe_target = sanitize_log_field(target);
            let safe_cmd = sanitize_log_field(cmd);
            let entry = if valid_username(target) {
                find_user(&table, target)
            } else {
                None
            };
            let Some(entry) = entry else {
                verify_dummy_password(password);
                log_event(&format!(
                    "[tuid] auth failed target={safe_target} cmd={safe_cmd}"
                ));
                return String::from("err authentication failed\n");
            };
            if !verify_password(&entry, password) {
                log_event(&format!(
                    "[tuid] auth failed target={safe_target} cmd={safe_cmd}"
                ));
                return String::from("err authentication failed\n");
            }
            let ns = match build_user_ns(entry.name, entry.home) {
                Ok(ns) => ns,
                Err(e) => return format!("err {e}\n"),
            };
            let pid = match spawn_command(&ns, cmd, args_raw) {
                Ok(pid) => pid,
                Err(e) => return format!("err {e}\n"),
            };
            drop(ns);
            log_event(&format!(
                "[tuid] ok target={safe_target} cmd={safe_cmd} pid={pid}"
            ));
            format!("pid {pid}\n")
        }
    }
}

struct Daemon {
    slots: [ClientSlot; MAX_CLIENTS],
}

impl Daemon {
    const fn new() -> Self {
        Self {
            slots: [const { ClientSlot::empty() }; MAX_CLIENTS],
        }
    }

    fn handle(&mut self, ep: &Endpoint, req: Request<'_>, reply_buf: &mut [u8]) {
        match req.op {
            abi::REQ_STAT => {
                if req.path() == Some("") {
                    let _ = ep.reply_stat(req.id, 0, abi::FILE);
                } else {
                    let _ = ep.reply_status(req.id, abi::ENOENT);
                }
            }
            abi::REQ_OPEN => {
                if req.path() != Some("") {
                    let _ = ep.reply_status(req.id, abi::ENOENT);
                    return;
                }
                for slot in &mut self.slots {
                    if slot.object == 0 {
                        slot.object = req.object;
                        slot.used = false;
                        slot.resp = Vec::new();
                        slot.pos = 0;
                        let _ = ep.reply_status(req.id, 0);
                        return;
                    }
                }
                let _ = ep.reply_status(req.id, abi::EMFILE);
            }
            abi::REQ_WRITE => {
                let Some(slot) = self.slots.iter_mut().find(|s| s.object == req.object) else {
                    let _ = ep.reply_status(req.id, abi::EBADF);
                    return;
                };
                if slot.used {
                    let _ = ep.reply_status(req.id, abi::EINVAL);
                    return;
                }
                slot.used = true;
                slot.resp = process_request(req.data).into_bytes();
                slot.pos = 0;
                let _ = ep.reply_status(req.id, req.data.len() as isize);
            }
            abi::REQ_READ => {
                let Some(slot) = self.slots.iter_mut().find(|s| s.object == req.object) else {
                    let _ = ep.reply_status(req.id, abi::EBADF);
                    return;
                };
                let rem = &slot.resp[slot.pos..];
                let take = rem.len().min(req.len).min(abi::MAX_IO - 16);
                let _ = ep.reply_bytes(reply_buf, req.id, &rem[..take]);
                slot.pos += take;
            }
            abi::REQ_CLOSE => {
                if let Some(slot) = self.slots.iter_mut().find(|s| s.object == req.object) {
                    slot.object = 0;
                    slot.used = false;
                    slot.resp = Vec::new();
                    slot.pos = 0;
                }
            }
            _ => {
                let _ = ep.reply_status(req.id, abi::ENOSYS);
            }
        }
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let _ = init_passwd();
    let Ok(ep) = Endpoint::serve(TUID_SRV) else {
        sys::exit(1);
    };
    let mut daemon = Daemon::new();
    let mut packet = [0u8; abi::MAX_IO];
    let mut reply_buf = [0u8; abi::MAX_IO];
    loop {
        match ep.recv(&mut packet) {
            Ok(req) => {
                daemon.handle(&ep, req, &mut reply_buf);
                zeroize_bytes(&mut packet);
            }
            Err(abi::EINVAL) => {
                zeroize_bytes(&mut packet);
                continue;
            }
            Err(_) => {
                zeroize_bytes(&mut packet);
                sys::exit(0);
            }
        }
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    sys::exit(99)
}
