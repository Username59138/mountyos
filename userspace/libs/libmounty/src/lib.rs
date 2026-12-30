// SPDX-License-Identifier: MIT
//! Freestanding userspace library for the MountyOS kernel ABI.
#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]

pub use mounty_abi::{syscall as abi, MountMode};

pub mod args;
pub mod heap;
pub mod io;
pub mod srv;
pub mod sys;

pub use heap::Heap;
