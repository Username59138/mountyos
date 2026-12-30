// SPDX-License-Identifier: MIT
//! Provisional x86-64 ABI. RAX carries the number and signed result.
//! Arguments in RDI, RSI, RDX, R10, R8, R9. RCX and R11 are clobbered.
#[repr(u64)]
#[derive(Clone, Copy)]
pub enum Call {
    Open = 1,
    Read = 2,
    Write = 3,
    Close = 4,
    Stat = 5,
    Remove = 6,
    Mkdir = 7,
    NsCreate = 8,
    NsClone = 9,
    Mount = 10,
    Unmount = 11,
    Restrict = 12,
    Spawn = 13,
    Exit = 14,
    Mmap = 15,
    Munmap = 16,
    Serve = 17,
}

pub const ENOENT: isize = -2;
pub const EIO: isize = -5;
pub const EBADF: isize = -9;
pub const EAGAIN: isize = -11;
pub const ENOMEM: isize = -12;
pub const EACCES: isize = -13;
pub const EFAULT: isize = -14;
pub const EBUSY: isize = -16;
pub const EEXIST: isize = -17;
pub const EISDIR: isize = -21;
pub const EINVAL: isize = -22;
pub const EMFILE: isize = -24;
pub const EPIPE: isize = -32;
pub const ENOSYS: isize = -38;
pub const ENOTEMPTY: isize = -39;

// stat(path, path_len, out): UTF-8 bytes without NUL. The output is 16 bytes.
#[repr(C)]
pub struct Stat {
    pub size: u64,
    pub kind: u8,
    pub mode: u8,
    pub reserved: [u8; 6],
}
pub const FILE: u8 = 1;
pub const DIR: u8 = 2;
const _: () = assert!(size_of::<Stat>() == 16);

pub const NS_SELF: u64 = 0;
pub const FD_BASE: u64 = 1 << 32;
pub const O_CREATE: u64 = 1;
pub const MAP_ANON: u64 = u64::MAX;
pub const MAP_WRITE: u64 = 1;

// serve: five little-endian u64 fields followed by the path or write bytes.
// Replies carry request ID, signed result and optional read/stat bytes.
pub const REQ_OPEN: u64 = 1;
pub const REQ_READ: u64 = 2;
pub const REQ_WRITE: u64 = 3;
pub const REQ_STAT: u64 = 4;
pub const REQ_CLOSE: u64 = 5;
pub const REQUEST_HEADER: usize = 40;
pub const REPLY_HEADER: usize = 16;
pub const MAX_IO: usize = 4096;
