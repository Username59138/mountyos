// SPDX-License-Identifier: MIT
//! RAII descriptors, namespace handles, and standard I/O helpers.
use crate::{abi, sys, MountMode};
use core::fmt;

pub const STDIN_PATH: &str = "/io/stdin";
pub const STDOUT_PATH: &str = "/io/stdout";

pub struct Fd(u64);

impl Fd {
    pub fn open(path: &str, create: bool) -> Result<Self, isize> {
        let flags = if create { abi::O_CREATE } else { 0 };
        sys::open(path, flags).map(Self)
    }

    pub fn from_raw(fd: u64) -> Self {
        Self(fd)
    }

    pub fn raw(&self) -> u64 {
        self.0
    }

    pub fn read(&self, buf: &mut [u8]) -> Result<usize, isize> {
        sys::read(self.0, buf)
    }

    pub fn write(&self, buf: &[u8]) -> Result<usize, isize> {
        sys::write(self.0, buf)
    }

    pub fn write_all(&self, bytes: &[u8]) -> Result<(), isize> {
        write_all(self.0, bytes)
    }
}

impl Drop for Fd {
    fn drop(&mut self) {
        let _ = sys::close(self.0);
    }
}

impl fmt::Write for Fd {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.write_all(text.as_bytes()).map_err(|_| fmt::Error)
    }
}

pub struct Ns(u64);

impl Ns {
    pub fn create() -> Result<Self, isize> {
        sys::ns_create().map(Self)
    }

    pub fn clone_self() -> Result<Self, isize> {
        sys::ns_clone().map(Self)
    }

    pub fn id(&self) -> u64 {
        self.0
    }

    pub fn mount(&self, src: &str, dst: &str, mode: MountMode) -> Result<(), isize> {
        sys::mount(self.0, src, dst, mode)
    }

    pub fn unmount(&self, dst: &str) -> Result<(), isize> {
        sys::unmount(self.0, dst)
    }

    pub fn restrict(&self, dst: &str) -> Result<(), isize> {
        sys::restrict(self.0, dst)
    }
}

impl Drop for Ns {
    fn drop(&mut self) {
        let _ = sys::close(self.0);
    }
}

pub fn open_stdin() -> Result<Fd, isize> {
    Fd::open(STDIN_PATH, false)
}

pub fn open_stdout() -> Result<Fd, isize> {
    Fd::open(STDOUT_PATH, false)
}

pub fn ensure_dir(path: &str) -> Result<(), isize> {
    match sys::mkdir(path) {
        Ok(()) | Err(abi::EEXIST) => Ok(()),
        Err(e) => Err(e),
    }
}

pub fn write_all(fd: u64, mut bytes: &[u8]) -> Result<(), isize> {
    while !bytes.is_empty() {
        let n = sys::write(fd, bytes)?;
        if n == 0 {
            return Err(abi::EIO);
        }
        bytes = &bytes[n..];
    }
    Ok(())
}

pub fn err_name(code: isize) -> &'static str {
    match code {
        abi::ENOENT => "ENOENT",
        abi::EIO => "EIO",
        abi::EBADF => "EBADF",
        abi::EAGAIN => "EAGAIN",
        abi::ENOMEM => "ENOMEM",
        abi::EACCES => "EACCES",
        abi::EFAULT => "EFAULT",
        abi::EBUSY => "EBUSY",
        abi::EEXIST => "EEXIST",
        abi::EISDIR => "EISDIR",
        abi::EINVAL => "EINVAL",
        abi::EMFILE => "EMFILE",
        abi::EPIPE => "EPIPE",
        abi::ENOSYS => "ENOSYS",
        abi::ENOTEMPTY => "ENOTEMPTY",
        _ => "ERR",
    }
}
