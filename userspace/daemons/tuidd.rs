// SPDX-License-Identifier: GPL-3.0-only
//! Authorization daemon serving `/srv/tuid` for `/apps/tuid` and `/apps/su`.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::{format, string::String, vec::Vec};
use libmounty::{
    abi,
    io::Ns,
    srv::{Endpoint, Request},
    sys, Heap, MountMode,
};
use libmpm::resolve::{resolve, OsProbe, Resolved};
use libuser::{
    passwd::{find_user, verify_password},
    session::{build_user_ns, ensure_dir, load_or_init_passwd, log_event, spawn_shell, wait_pid},
    tuid::{parse_request, TuidReq, TUID_SRV},
};

#[global_allocator]
static ALLOC: Heap = Heap::new();

const MAX_CLIENTS: usize = 8;

struct ClientSlot {
    object: u64,
    resp: Vec<u8>,
    pos: usize,
}

impl ClientSlot {
    const fn empty() -> Self {
        Self {
            object: 0,
            resp: Vec::new(),
            pos: 0,
        }
    }
}

fn spawn_exec(ns: &Ns, cmd: &str, args_raw: &[u8]) -> Result<u64, String> {
    let resolved =
        resolve(&mut OsProbe, cmd, &["/apps"]).map_err(|err| format!("resolve {cmd}: {err:?}"))?;
    match &resolved {
        Resolved::App { base_dir, .. } => {
            let self_dir = format!("/ns/{}/self", ns.id());
            let _ = ensure_dir(&self_dir);
            let _ = ns.unmount("/self/base");
            let _ = ns.mount(base_dir, "/self/base", MountMode::Read);
        }
        Resolved::File(_) => {
            let _ = ns.unmount("/self/base");
        }
    }
    sys::spawn(resolved.binary(), ns.id(), args_raw)
        .map_err(|e| format!("spawn {cmd}: {} ({e})", libmounty::io::err_name(e)))
}

fn process_request(data: &[u8]) -> String {
    let Some(req) = parse_request(data) else {
        return String::from("err malformed request\n");
    };
    let table = match load_or_init_passwd() {
        Ok(t) => t,
        Err(e) => return format!("err passwd error ({e})\n"),
    };
    match req {
        TuidReq::Su { target, password } => {
            let Some(entry) = find_user(&table, target) else {
                log_event(&format!("[su] unknown target user={target}"));
                return String::from("err unknown user\n");
            };
            if !verify_password(&entry, password) {
                log_event(&format!("[su] auth failed target={target}"));
                return String::from("err authentication failed\n");
            }
            let ns = match build_user_ns(entry.name, entry.home) {
                Ok(ns) => ns,
                Err(e) => return format!("err {e}\n"),
            };
            log_event(&format!("[su] ok target={target}"));
            let pid = match spawn_shell(&ns, entry.name, entry.home) {
                Ok(pid) => pid,
                Err(e) => return format!("err {e}\n"),
            };
            drop(ns);
            let code = wait_pid(pid);
            log_event(&format!("[su] end target={target} code={code}"));
            format!("ok {code}\n")
        }
        TuidReq::Exec {
            target,
            password,
            cmd,
            args_raw,
        } => {
            let Some(entry) = find_user(&table, target) else {
                log_event(&format!("[tuid] unknown target user={target}"));
                return String::from("err unknown user\n");
            };
            if !verify_password(&entry, password) {
                log_event(&format!("[tuid] auth failed target={target} cmd={cmd}"));
                return String::from("err authentication failed\n");
            }
            let ns = match build_user_ns(entry.name, entry.home) {
                Ok(ns) => ns,
                Err(e) => return format!("err {e}\n"),
            };
            log_event(&format!("[tuid] ok target={target} cmd={cmd}"));
            let pid = match spawn_exec(&ns, cmd, args_raw) {
                Ok(pid) => pid,
                Err(e) => return format!("err {e}\n"),
            };
            drop(ns);
            let code = wait_pid(pid);
            format!("ok {code}\n")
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
                        slot.resp.clear();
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
                let response = process_request(req.data);
                slot.resp = response.into_bytes();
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
                    slot.resp.clear();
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
    let _ = load_or_init_passwd();
    let Ok(ep) = Endpoint::serve(TUID_SRV) else {
        sys::exit(1);
    };
    let mut daemon = Daemon::new();
    let mut packet = [0u8; abi::MAX_IO];
    let mut reply_buf = [0u8; abi::MAX_IO];
    loop {
        match ep.recv(&mut packet) {
            Ok(req) => daemon.handle(&ep, req, &mut reply_buf),
            Err(abi::EINVAL) => continue,
            Err(_) => sys::exit(0),
        }
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    sys::exit(99)
}
