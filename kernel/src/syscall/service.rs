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

const MAX_QUEUE: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenState {
    None,
    Opening(u64),
    Open,
    Rejected,
}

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
        let mount = match ns.open(path) {
            Ok(h) => h,
            Err(err) => {
                let _ = ns.unmount(path);
                return Err(errno(err));
            }
        };
        let port = Rc::new(Port::default());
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
            state: Rc::new(Cell::new(OpenState::None)),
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
    ) -> Result<u64> {
        let mut queue = self.queue.borrow_mut();
        let limit = if op == REQ_CLOSE {
            MAX_QUEUE + 64
        } else {
            MAX_QUEUE
        };
        if queue.len() >= limit {
            return Err(EAGAIN);
        }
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
        Ok(id)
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
        if data.len() < REPLY_HEADER {
            return Err(EINVAL);
        }
        let id = u64::from_le_bytes(data[..8].try_into().unwrap());
        let status = isize::from_le_bytes(data[8..REPLY_HEADER].try_into().unwrap());
        let mut payload = Vec::new();
        payload
            .try_reserve_exact(data.len() - REPLY_HEADER)
            .map_err(|_| ENOMEM)?;
        payload.extend_from_slice(&data[REPLY_HEADER..]);
        let reply = self
            .port
            .replies
            .borrow_mut()
            .remove(&id)
            .and_then(|r| r.upgrade())
            .ok_or(ENOENT)?;
        *reply.borrow_mut() = Some((status, payload));
        Ok(data.len())
    }

    pub fn backing(&self, len: usize, write: bool) -> Result<(Rc<Buffer>, Handle, bool)> {
        let mode = self.mount.service().map_err(errno)?.ok_or(EPIPE)?.2;
        if write && mode != Mode::Write {
            return Err(EACCES);
        }
        let mut slot = self.port.buffer.borrow_mut();
        let mut created = false;
        if slot.is_none() {
            if mode != Mode::Write {
                return Err(EACCES);
            }
            *slot = Some(Buffer::new(len).ok_or(ENOMEM)?);
            created = true;
        }
        let buf = slot.as_ref().unwrap();
        if buf.len() != len {
            return Err(EINVAL);
        }
        Ok((buf.clone(), self.mount.clone(), created))
    }

    pub fn rollback_backing(&self) {
        *self.port.buffer.borrow_mut() = None;
    }
}

pub(super) struct Client {
    port: Weak<Port>,
    object: u64,
    handle: Handle,
    state: Rc<Cell<OpenState>>,
}

#[derive(Clone, Copy)]
pub(super) enum PendingOp {
    Open { fd: u64 },
    Read { addr: usize, len: usize },
    Write { len: usize },
    Stat { addr: usize },
}

impl PendingOp {
    fn code(self) -> u64 {
        match self {
            Self::Open { .. } => REQ_OPEN,
            Self::Read { .. } => REQ_READ,
            Self::Write { .. } => REQ_WRITE,
            Self::Stat { .. } => REQ_STAT,
        }
    }

    fn req_len(self) -> usize {
        match self {
            Self::Open { .. } => 0,
            Self::Read { len, .. } | Self::Write { len } => len,
            Self::Stat { .. } => size_of::<Stat>(),
        }
    }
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

    pub fn request(&self, op: PendingOp, data: &[u8]) -> Result<Pending> {
        let port = self.port.upgrade().ok_or(EPIPE)?;
        let (_, path, mode) = self.handle.service().map_err(errno)?.ok_or(EPIPE)?;
        let code = op.code();
        if code == REQ_WRITE && mode != Mode::Write {
            return Err(EACCES);
        }
        let payload = if matches!(op, PendingOp::Open { .. } | PendingOp::Stat { .. }) {
            path.as_bytes()
        } else {
            data
        };
        let reply = Rc::new(RefCell::new(None));
        let req_id = port.enqueue(code, self.object, mode, op.req_len(), payload, Some(&reply))?;
        if matches!(op, PendingOp::Open { .. }) {
            self.state.set(OpenState::Opening(req_id));
        }
        Ok(Pending {
            op,
            reply,
            guard: self.handle.clone(),
            port: self.port.clone(),
        })
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let Some(port) = self.port.upgrade() else {
            return;
        };
        match self.state.get() {
            OpenState::Open => {
                let _ = port.enqueue(REQ_CLOSE, self.object, Mode::Read, 0, &[], None);
            }
            OpenState::Opening(req_id) => {
                let mut queue = port.queue.borrow_mut();
                if let Some(pos) = queue.iter().position(|msg| {
                    msg.len() >= 8 && u64::from_le_bytes(msg[..8].try_into().unwrap()) == req_id
                }) {
                    queue.remove(pos);
                    drop(queue);
                    port.replies.borrow_mut().remove(&req_id);
                } else {
                    drop(queue);
                    let _ = port.enqueue(REQ_CLOSE, self.object, Mode::Read, 0, &[], None);
                }
            }
            OpenState::None | OpenState::Rejected => (),
        }
    }
}

pub(super) struct Pending {
    op: PendingOp,
    reply: Rc<Reply>,
    guard: Handle,
    port: Weak<Port>,
}

impl Pending {
    pub fn finish(&self, memory: &mut UserSpace, files: &mut super::Table) -> Option<isize> {
        let access = self.guard.service();
        let (rc, mut data, server_replied) = match self.reply.borrow_mut().take() {
            _ if self.port.strong_count() == 0 => (EPIPE, Vec::new(), false),
            _ if access.is_err() => (EACCES, Vec::new(), false),
            Some((code, bytes)) => (code, bytes, true),
            None => return None,
        };
        let mode = access.ok().flatten().map(|s| s.2).unwrap_or(Mode::Read);
        if let PendingOp::Open { fd } = self.op {
            if rc == 0 {
                if let Some(Descriptor::Client(c)) = files.get_mut(fd) {
                    c.state.set(OpenState::Open);
                    return Some(fd as isize);
                }
            }
            if server_replied && rc < 0 {
                if let Some(Descriptor::Client(c)) = files.get_mut(fd) {
                    c.state.set(OpenState::Rejected);
                }
            }
            files.remove(fd);
            return Some(if rc < 0 { rc } else { EIO });
        }
        if rc < 0 {
            return Some(rc);
        }
        Some(match self.op {
            PendingOp::Write { .. } if mode != Mode::Write => EACCES,
            PendingOp::Write { len } if rc as usize <= len => rc,
            PendingOp::Read { addr, len } if rc as usize == data.len() && data.len() <= len => {
                memory.copy_out(addr, &data).map_or(EFAULT, |_| rc)
            }
            PendingOp::Stat { addr }
                if rc == 0 && data.len() == size_of::<Stat>() && matches!(data[8], FILE | DIR) =>
            {
                data[9] = mode as u8;
                data[10..].fill(0);
                memory.copy_out(addr, &data).map_or(EFAULT, |_| 0)
            }
            _ => EIO,
        })
    }
}
