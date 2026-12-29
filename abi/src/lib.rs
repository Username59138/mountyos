// SPDX-License-Identifier: MIT
//! Shared MountyOS ABI values.
#![no_std]
#![forbid(unsafe_code)]

/// Mount modes identify write destinations. Their order has no meaning.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MountMode {
    Read = 0,
    Write = 1,
    Ram = 2,
}

pub mod syscall;
