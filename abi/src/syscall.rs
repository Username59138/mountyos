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
    Spawn = 7,
    Exit = 8,
    Mmap = 9,
    Munmap = 10,
    Serve = 11,
}

pub const ENOENT: isize = -2;
pub const EACCES: isize = -13;
pub const EFAULT: isize = -14;
pub const EINVAL: isize = -22;
pub const ENOSYS: isize = -38;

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
