// SPDX-License-Identifier: GPL-3.0-only
//! All user addresses are copied through checked, inactive page tables.
mod service;
use crate::{
    interrupts::Frame,
    mm::UserSpace,
    user::{Task, Tasks},
    vfs::{Error, Handle, Kind, Mode},
};
use alloc::{string::String, vec::Vec};
use mounty_abi::syscall::*;
use service::PendingOp;

type Result<T> = core::result::Result<T, isize>;
pub(crate) use service::Hub;

enum Descriptor {
    Local(Handle),
    Server(service::Server),
    Client(service::Client),
}

enum Pending {
    Service(service::Pending),
    ServerRead { fd: u64, addr: usize, len: usize },
    Console { fd: u64, addr: usize, len: usize },
    ProcWait { fd: u64, addr: usize, len: usize },
}

#[derive(Default)]
pub struct Files {
    entries: Table,
    pending: Option<Pending>,
}

fn try_read_console(
    handle: &Handle,
    mem: &mut UserSpace,
    addr: usize,
    len: usize,
) -> Option<isize> {
    match handle.console() {
        Ok(Some(_)) => {
            let mut buf = [0u8; 256];
            let cap = len.min(buf.len());
            if !mem.writable(addr, cap) {
                return Some(EFAULT);
            }
            let n = crate::console::read_input(&mut buf[..cap]);
            if n == 0 {
                None
            } else {
                Some(mem.copy_out(addr, &buf[..n]).map_or(EFAULT, |_| n as isize))
            }
        }
        Ok(None) => Some(EBADF),
        Err(e) => Some(errno(e)),
    }
}

fn try_read_wait(
    handle: &mut Handle,
    mem: &mut UserSpace,
    addr: usize,
    len: usize,
) -> Option<isize> {
    let mut buf = [0u8; 64];
    let cap = len.min(buf.len());
    if !mem.writable(addr, cap) {
        return Some(EFAULT);
    }
    match handle.try_wait(&mut buf[..cap]) {
        Ok(None) => None,
        Ok(Some(n)) => Some(mem.copy_out(addr, &buf[..n]).map_or(EFAULT, |_| n as isize)),
        Err(e) => Some(errno(e)),
    }
}

impl Files {
    pub fn resume(&mut self, mem: &mut UserSpace, frame: &mut Frame) -> bool {
        let Some(pending) = &self.pending else {
            return true;
        };
        let result = match pending {
            Pending::Service(p) => p.finish(mem, &mut self.entries),
            Pending::ServerRead { fd, addr, len } => match self.entries.get_mut(*fd) {
                Some(Descriptor::Server(port)) => port.try_read(mem, *addr, *len),
                _ => Some(EBADF),
            },
            Pending::Console { fd, addr, len } => match self.entries.get_mut(*fd) {
                Some(Descriptor::Local(handle)) => try_read_console(handle, mem, *addr, *len),
                _ => Some(EBADF),
            },
            Pending::ProcWait { fd, addr, len } => match self.entries.get_mut(*fd) {
                Some(Descriptor::Local(handle)) => try_read_wait(handle, mem, *addr, *len),
                _ => Some(EBADF),
            },
        };
        let Some(result) = result else {
            return false;
        };
        frame.rax = result as u64;
        self.pending = None;
        true
    }

    pub fn waiting(&self) -> bool {
        self.pending.is_some()
    }

    pub fn is_server(&self, fd: u64) -> bool {
        matches!(self.entries.get(fd), Some(Descriptor::Server(_)))
    }

    pub fn has_servers(&self) -> bool {
        self.entries
            .slots
            .iter()
            .any(|slot| matches!(slot, Some(Descriptor::Server(_))))
    }
}

// Allocate before opening a file or publishing an endpoint. Closed slots
// become available again, with no change to other descriptor numbers.
#[derive(Default)]
struct Table {
    slots: Vec<Option<Descriptor>>,
    hint: usize,
}

impl Table {
    fn next(&mut self) -> Result<u64> {
        while self.hint < self.slots.len() && self.slots[self.hint].is_some() {
            self.hint += 1;
        }
        if self.hint == self.slots.len() {
            self.slots.try_reserve(1).map_err(|_| ENOMEM)?;
        }
        FD_BASE
            .checked_add(self.hint as u64)
            .filter(|n| *n <= isize::MAX as u64)
            .ok_or(EMFILE)
    }
    fn insert(&mut self, fd: u64, entry: Descriptor) {
        let index = (fd - FD_BASE) as usize;
        if index == self.slots.len() {
            self.slots.push(Some(entry));
        } else {
            self.slots[index] = Some(entry);
        }
        self.hint = index + 1;
    }
    fn get(&self, fd: u64) -> Option<&Descriptor> {
        self.slots.get(fd.checked_sub(FD_BASE)? as usize)?.as_ref()
    }
    fn get_mut(&mut self, fd: u64) -> Option<&mut Descriptor> {
        self.slots
            .get_mut(fd.checked_sub(FD_BASE)? as usize)?
            .as_mut()
    }
    fn remove(&mut self, fd: u64) -> Option<Descriptor> {
        let index = fd.checked_sub(FD_BASE)? as usize;
        let slot = self.slots.get_mut(index)?.take()?;
        self.hint = self.hint.min(index);
        Some(slot)
    }
}

pub fn errno(err: Error) -> isize {
    match err {
        Error::Access => EACCES,
        Error::NotFound | Error::NotDir => ENOENT,
        Error::Exists => EEXIST,
        Error::NoSpace => ENOMEM,
        Error::Busy => EBUSY,
        Error::IsDir => EISDIR,
        Error::NotEmpty => ENOTEMPTY,
        _ => EINVAL,
    }
}

fn alloc_zeroed_vec(len: usize) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    buf.try_reserve_exact(len).map_err(|_| ENOMEM)?;
    buf.resize(len, 0);
    Ok(buf)
}

fn path(mem: &UserSpace, addr: u64, len: u64) -> Result<String> {
    if !(1..=1024).contains(&len) {
        return Err(EINVAL);
    }
    let mut bytes = alloc_zeroed_vec(len as usize)?;
    mem.copy_in(addr as usize, &mut bytes).ok_or(EFAULT)?;
    String::from_utf8(bytes).map_err(|_| EINVAL)
}

pub fn dispatch(task: &mut Task, tasks: &mut Tasks) -> Result<isize> {
    let program = &mut task.program;
    let (mem, ns, f) = (&mut program.memory, &program.ns, &program.frame);
    let files = &mut task.files;
    let (a, b, c, d, e, g) = (f.rdi, f.rsi, f.rdx, f.r10, f.r8, f.r9);
    let call = f.rax;
    match call {
        n if n == Call::Open as u64 || n == Call::Serve as u64 => {
            let name = path(mem, a, b)?;
            let fd = files.entries.next()?;
            let entry = if n == Call::Serve as u64 {
                Descriptor::Server(tasks.hub.serve(ns, &name)?)
            } else {
                if c & !O_CREATE != 0 {
                    return Err(EINVAL);
                }
                if c & O_CREATE != 0 {
                    match ns.create(&name, Kind::File) {
                        Ok(()) | Err(Error::Exists) => (),
                        Err(err) => return Err(errno(err)),
                    }
                }
                let handle = ns.open(&name).map_err(errno)?;
                if let Some((id, _, _)) = handle.service().map_err(errno)? {
                    let client = tasks.hub.connect(id, handle)?;
                    files.pending = Some(Pending::Service(
                        client.request(PendingOp::Open { fd }, &[])?,
                    ));
                    Descriptor::Client(client)
                } else {
                    Descriptor::Local(handle)
                }
            };
            files.entries.insert(fd, entry);
            Ok(fd as isize)
        }
        n if n == Call::Close as u64 => {
            if a < FD_BASE {
                ns.close_ns(a).map_err(|_| EBADF)?;
            } else {
                files.entries.remove(a).ok_or(EBADF)?;
            }
            Ok(0)
        }
        n if n == Call::Read as u64 || n == Call::Write as u64 => {
            let entry = files.entries.get_mut(a).ok_or(EBADF)?;
            if c == 0 {
                return Ok(0);
            }
            if n == Call::Write as u64
                && matches!(entry, Descriptor::Server(_))
                && c > MAX_IO as u64
            {
                return Err(EINVAL);
            }
            let mut len = (c as usize).min(MAX_IO);
            let addr = b as usize;
            if n == Call::Read as u64 {
                if !mem.writable(addr, len) {
                    return Err(EFAULT);
                }
                match entry {
                    Descriptor::Local(file) if file.is_wait() => {
                        match try_read_wait(file, mem, addr, len) {
                            Some(rc) if rc < 0 => Err(rc),
                            Some(rc) => Ok(rc),
                            None => {
                                files.pending = Some(Pending::ProcWait { fd: a, addr, len });
                                Ok(0)
                            }
                        }
                    }
                    Descriptor::Local(file) if file.console().map_err(errno)?.is_some() => {
                        match try_read_console(file, mem, addr, len) {
                            Some(rc) if rc < 0 => Err(rc),
                            Some(rc) => Ok(rc),
                            None => {
                                files.pending = Some(Pending::Console { fd: a, addr, len });
                                Ok(0)
                            }
                        }
                    }
                    Descriptor::Local(file) => {
                        let mut data = alloc_zeroed_vec(len)?;
                        let count = file.read(&mut data).map_err(errno)?;
                        mem.copy_out(addr, &data[..count]).ok_or(EFAULT)?;
                        Ok(count as isize)
                    }
                    Descriptor::Server(port) => match port.try_read(mem, addr, len) {
                        Some(rc) if rc < 0 => Err(rc),
                        Some(rc) => Ok(rc),
                        None => {
                            files.pending = Some(Pending::ServerRead { fd: a, addr, len });
                            Ok(0)
                        }
                    },
                    Descriptor::Client(client) => {
                        files.pending = Some(Pending::Service(client.request(
                            PendingOp::Read {
                                addr,
                                len: len.min(MAX_IO - REPLY_HEADER),
                            },
                            &[],
                        )?));
                        Ok(0)
                    }
                }
            } else {
                if matches!(entry, Descriptor::Client(_)) {
                    len = len.min(MAX_IO - REQUEST_HEADER);
                }
                let mut data = alloc_zeroed_vec(len)?;
                mem.copy_in(addr, &mut data).ok_or(EFAULT)?;
                let count = match entry {
                    Descriptor::Local(file) => file.write(&data).map_err(errno)?,
                    Descriptor::Server(port) => port.write(&data)?,
                    Descriptor::Client(client) => {
                        files.pending = Some(Pending::Service(
                            client.request(PendingOp::Write { len }, &data)?,
                        ));
                        return Ok(0);
                    }
                };
                Ok(count as isize)
            }
        }
        n if n == Call::Stat as u64 => {
            let name = path(mem, a, b)?;
            let info = ns.stat(&name).map_err(errno)?;
            if ns.is_service(&name).map_err(errno)? {
                let handle = ns.open(&name).map_err(errno)?;
                if let Some((id, _, _)) = handle.service().map_err(errno)? {
                    if !mem.writable(c as usize, size_of::<Stat>()) {
                        return Err(EFAULT);
                    }
                    let client = tasks.hub.connect(id, handle)?;
                    files.pending = Some(Pending::Service(
                        client.request(PendingOp::Stat { addr: c as usize }, &[])?,
                    ));
                    return Ok(0);
                }
            }
            let mut bytes = [0u8; size_of::<Stat>()];
            bytes[..8].copy_from_slice(&(info.size as u64).to_le_bytes());
            bytes[8] = match info.kind {
                Kind::File => FILE,
                Kind::Dir => DIR,
            };
            bytes[9] = info.mode as u8;
            mem.copy_out(c as usize, &bytes).ok_or(EFAULT)?;
            Ok(0)
        }
        n if n == Call::Mkdir as u64 => ns
            .create(&path(mem, a, b)?, Kind::Dir)
            .map(|_| 0)
            .map_err(errno),
        n if n == Call::Remove as u64 => ns.remove(&path(mem, a, b)?).map(|_| 0).map_err(errno),
        n if n == Call::NsCreate as u64 => ns.ns_create().map(|id| id as isize).map_err(errno),
        n if n == Call::NsClone as u64 => ns.ns_clone().map(|id| id as isize).map_err(errno),
        n if n == Call::Mount as u64 => {
            let target = ns.target(a).map_err(|_| EBADF)?;
            let mode = match g {
                0 => Mode::Read,
                1 => Mode::Write,
                2 => Mode::Ram,
                _ => return Err(EINVAL),
            };
            ns.mount(&target, &path(mem, b, c)?, &path(mem, d, e)?, mode)
                .map_err(errno)?;
            Ok(0)
        }
        n if n == Call::Unmount as u64 || n == Call::Restrict as u64 => {
            let target = ns.target(a).map_err(|_| EBADF)?;
            let name = path(mem, b, c)?;
            if n == Call::Unmount as u64 {
                target.unmount(&name)
            } else {
                target.restrict(&name)
            }
            .map_err(errno)?;
            Ok(0)
        }
        n if n == Call::Spawn as u64 => {
            let name = path(mem, a, b)?;
            let target = ns.bind(c).map_err(|_| EBADF)?;
            if e > 4096 {
                return Err(EINVAL);
            }
            let args = if e != 0 {
                let mut buf = alloc_zeroed_vec(e as usize)?;
                mem.copy_in(d as usize, &mut buf).ok_or(EFAULT)?;
                if buf.last() != Some(&0) {
                    return Err(EINVAL);
                }
                buf
            } else {
                Vec::new()
            };
            tasks
                .spawn(task.pid, &task.group, ns, target, &name, &args)
                .map(|pid| pid as isize)
        }
        n if n == Call::Mmap as u64 => {
            let len = b as usize;
            if len == 0 || c & !MAP_WRITE != 0 {
                return Err(EINVAL);
            }
            let write = c & MAP_WRITE != 0;
            let mut rollback_server = None;
            let backing = if a == MAP_ANON {
                None
            } else {
                Some(match files.entries.get_mut(a).ok_or(EBADF)? {
                    Descriptor::Local(h) => (h.file_buffer(len, write).map_err(errno)?, h.clone()),
                    Descriptor::Server(port) => {
                        let (buf, h, created) = port.backing(len, write)?;
                        if created {
                            rollback_server = Some(a);
                        }
                        (buf, h)
                    }
                    Descriptor::Client(client) => client.backing(len, write)?,
                })
            };
            match mem.mmap(len, write, backing) {
                Some(addr) => Ok(addr as isize),
                None => {
                    if let Some(fd) = rollback_server {
                        if let Some(Descriptor::Server(port)) = files.entries.get_mut(fd) {
                            port.rollback_backing();
                        }
                    }
                    Err(ENOMEM)
                }
            }
        }
        n if n == Call::Munmap as u64 => mem.unmap(a as usize, b as usize).map(|_| 0).ok_or(EINVAL),
        _ => Err(ENOSYS),
    }
}
