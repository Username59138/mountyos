// SPDX-License-Identifier: GPL-3.0-only
//! A growable mailbox per served mount. Clients sleep in the user scheduler
//! while the server reads a request and replies on its endpoint descriptor.
use super::{errno, Descriptor, Result};
use crate::{
    mm::{Buffer, UserSpace},
    vfs::{Handle, Mode, Namespace},
};
use alloc::{
    collections::{BTreeMap, VecDeque},
    rc::{Rc, Weak},
    vec::Vec,
};
use core::cell::{Cell, RefCell};
use mounty_abi::syscall::*;

type Reply = RefCell<Option<(isize, Vec<u8>)>>;

#[derive(Default)]
pub(crate) struct Hub {
    next: u64,
    ports: BTreeMap<u64, Weak<Port>>,
}

#[derive(Default)]
struct Port {
    queue: RefCell<VecDeque<Vec<u8>>>,
    replies: RefCell<BTreeMap<u64, Weak<Reply>>>,
    next: Cell<u64>,
    buffer: RefCell<Option<Rc<Buffer>>>,
}

pub(super) struct Server {
    port: Rc<Port>,
    ns: Namespace,
    path: alloc::string::String,
    mount: Handle,
}

impl Drop for Server {
    fn drop(&mut self) {
        if self.mount.service().is_ok() {
            let _ = self.ns.unmount(&self.path);
        }
    }
}

impl Hub {
    pub(super) fn serve(&mut self, ns: &Namespace, path: &str) -> Result<Server> {
        self.ports.retain(|_, p| p.strong_count() != 0);
        self.next = self.next.checked_add(1).ok_or(EMFILE)?;
        ns.serve(path, self.next).map_err(errno)?;
        let port = Rc::new(Port::default());
        let mount = ns.open(path).map_err(errno)?;
        self.ports.insert(self.next, Rc::downgrade(&port));
        Ok(Server {
            port,
            ns: ns.clone(),
            path: path.into(),
            mount,
        })
    }

    pub(super) fn connect(&self, id: u64, handle: Handle) -> Result<Client> {
        let port = self.ports.get(&id).and_then(Weak::upgrade).ok_or(EPIPE)?;
        let object = port.ticket()?;
        Ok(Client {
            port: Rc::downgrade(&port),
            object,
            handle,
            opened: false,
        })
    }
}

impl Port {
    fn ticket(&self) -> Result<u64> {
        let n = self.next.get().checked_add(1).ok_or(EIO)?;
        self.next.set(n);
        Ok(n)
    }
    fn enqueue(
        &self,
        op: u64,
        object: u64,
        mode: Mode,
        len: usize,
        data: &[u8],
        reply: Option<&Rc<Reply>>,
    ) -> Result<()> {
        let mut queue = self.queue.borrow_mut();
        queue.try_reserve(1).map_err(|_| ENOMEM)?;
        let id = self.ticket()?;
        let mut message = Vec::new();
        message
            .try_reserve_exact(REQUEST_HEADER + data.len())
            .map_err(|_| ENOMEM)?;
        for v in [id, op, object, mode as u64, len as u64] {
            message.extend_from_slice(&v.to_le_bytes());
        }
        message.extend_from_slice(data);
        if let Some(reply) = reply {
            let mut replies = self.replies.borrow_mut();
            replies.retain(|_, r| r.strong_count() != 0);
            replies.insert(id, Rc::downgrade(reply));
        }
        queue.push_back(message);
        Ok(())
    }
}

impl Server {
    pub fn try_read(&self, mem: &mut UserSpace, addr: usize, len: usize) -> Option<isize> {
        if let Err(err) = self.mount.service().map_err(errno) {
            return Some(err);
        }
        let mut queue = self.port.queue.borrow_mut();
        let data = queue.front()?;
        let n = data.len();
        if n > len {
            return Some(EINVAL);
        }
        if mem.copy_out(addr, data).is_none() {
            return Some(EFAULT);
        }
        queue.pop_front();
        Some(n as isize)
    }

    pub fn write(&self, data: &[u8]) -> Result<usize> {
        if self.mount.service().map_err(errno)?.ok_or(EPIPE)?.2 != Mode::Write {
            return Err(EACCES);
        }
        if data.len() < 16 {
            return Err(EINVAL);
        }
        let id = u64::from_le_bytes(data[..8].try_into().unwrap());
        let status = isize::from_le_bytes(data[8..16].try_into().unwrap());
        let reply = self
            .port
            .replies
            .borrow_mut()
            .remove(&id)
            .and_then(|r| r.upgrade())
            .ok_or(ENOENT)?;
        *reply.borrow_mut() = Some((status, data[16..].to_vec()));
        Ok(data.len())
    }

    pub fn backing(&self, len: usize) -> Result<(Rc<Buffer>, Handle)> {
        if self.mount.service().map_err(errno)?.ok_or(EPIPE)?.2 != Mode::Write {
            return Err(EACCES);
        }
        let mut slot = self.port.buffer.borrow_mut();
        if slot.is_none() {
            *slot = Some(Buffer::new(len).ok_or(ENOMEM)?);
        }
        let buf = slot.as_ref().unwrap();
        if buf.len() != len {
            return Err(EINVAL);
        }
        Ok((buf.clone(), self.mount.clone()))
    }
}

pub(super) struct Client {
    port: Weak<Port>,
    object: u64,
    handle: Handle,
    opened: bool,
}

impl Client {
    pub fn backing(&self, len: usize, write: bool) -> Result<(Rc<Buffer>, Handle)> {
        let (_, _, mode) = self.handle.service().map_err(errno)?.ok_or(EPIPE)?;
        if write && mode != Mode::Write {
            return Err(EACCES);
        }
        let port = self.port.upgrade().ok_or(EPIPE)?;
        let buf = port.buffer.borrow().clone().ok_or(ENOENT)?;
        if buf.len() != len {
            return Err(EINVAL);
        }
        Ok((buf, self.handle.clone()))
    }

    pub fn request(&self, op: u64, addr: usize, len: usize, data: &[u8]) -> Result<Pending> {
        let port = self.port.upgrade().ok_or(EPIPE)?;
        let (_, path, mode) = self.handle.service().map_err(errno)?.ok_or(EPIPE)?;
        if op == REQ_WRITE && mode != Mode::Write {
            return Err(EACCES);
        }
        let payload = if matches!(op, REQ_OPEN | REQ_STAT) {
            path.as_bytes()
        } else {
            data
        };
        let reply = Rc::new(RefCell::new(None));
        port.enqueue(op, self.object, mode, len, payload, Some(&reply))?;
        Ok(Pending {
            op,
            addr,
            len,
            reply,
            guard: self.handle.clone(),
            port: self.port.clone(),
        })
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if self.opened {
            if let Some(port) = self.port.upgrade() {
                let _ = port.enqueue(REQ_CLOSE, self.object, Mode::Read, 0, &[], None);
            }
        }
    }
}

pub(super) struct Pending {
    op: u64,
    addr: usize,
    len: usize,
    reply: Rc<Reply>,
    guard: Handle,
    port: Weak<Port>,
}
impl Pending {
    pub fn finish(&self, memory: &mut UserSpace, files: &mut super::Table) -> Option<isize> {
        let access = self.guard.service();
        let (rc, mut data) = match self.reply.borrow_mut().take() {
            _ if self.port.strong_count() == 0 => (EPIPE, Vec::new()),
            _ if access.is_err() => (EACCES, Vec::new()),
            Some(pair) => pair,
            None => return None,
        };
        let mode = access.ok().flatten().map(|s| s.2).unwrap_or(Mode::Read);
        if self.op == REQ_OPEN {
            if rc == 0 {
                if let Some(Descriptor::Client(c)) = files.get_mut(self.addr as u64) {
                    c.opened = true;
                    return Some(self.addr as isize);
                }
            }
            files.remove(self.addr as u64);
            return Some(if rc < 0 { rc } else { EIO });
        }
        if rc < 0 {
            return Some(rc);
        }
        Some(match self.op {
            REQ_WRITE if mode != Mode::Write => EACCES,
            REQ_WRITE if rc as usize <= self.len => rc,
            REQ_READ if rc as usize == data.len() && data.len() <= self.len => {
                memory.copy_out(self.addr, &data).map_or(EFAULT, |_| rc)
            }
            REQ_STAT if rc == 0 && data.len() == 16 && matches!(data[8], FILE | DIR) => {
                data[9] = mode as u8;
                data[10..].fill(0);
                memory.copy_out(self.addr, &data).map_or(EFAULT, |_| 0)
            }
            _ => EIO,
        })
    }
}
