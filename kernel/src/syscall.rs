// SPDX-License-Identifier: GPL-3.0-only
//! The user CR3 is already inactive here. Access user bytes only through
//! the owning address space, including on failure paths.
use crate::{
    interrupts::Frame,
    mm::UserSpace,
    vfs::{Error, Kind, Namespace},
};
use mounty_abi::syscall::{self as abi, Call};

pub enum Action {
    Return(isize),
    Exit(i32),
}

pub fn dispatch(frame: &Frame, memory: &mut UserSpace, ns: &Namespace) -> Action {
    match frame.rax {
        n if n == Call::Exit as u64 => Action::Exit(frame.rdi as i32),
        n if n == Call::Stat as u64 => Action::Return(
            stat(
                memory,
                ns,
                frame.rdi as usize,
                frame.rsi as usize,
                frame.rdx as usize,
            )
            .map_or_else(|errno| errno, |_| 0),
        ),
        _ => Action::Return(abi::ENOSYS),
    }
}

fn stat(
    memory: &mut UserSpace,
    ns: &Namespace,
    addr: usize,
    len: usize,
    out: usize,
) -> Result<(), isize> {
    let mut path = [0; 1024];
    if len == 0 || len > path.len() {
        return Err(abi::EINVAL);
    }
    memory.copy_in(addr, &mut path[..len]).ok_or(abi::EFAULT)?;
    let path = core::str::from_utf8(&path[..len]).map_err(|_| abi::EINVAL)?;
    let info = ns.stat(path).map_err(|err| match err {
        Error::Access => abi::EACCES,
        Error::NotFound | Error::NotDir => abi::ENOENT,
        _ => abi::EINVAL,
    })?;
    // Serialize explicitly so no kernel padding can escape to userspace.
    let mut bytes = [0u8; size_of::<abi::Stat>()];
    bytes[..8].copy_from_slice(&(info.size as u64).to_le_bytes());
    bytes[8] = match info.kind {
        Kind::File => abi::FILE,
        Kind::Dir => abi::DIR,
    };
    bytes[9] = info.mode as u8;
    memory.copy_out(out, &bytes).ok_or(abi::EFAULT)
}
