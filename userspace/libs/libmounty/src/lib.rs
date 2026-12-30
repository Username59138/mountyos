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

/// Overwrite `buf` with zeros using volatile stores and a compiler fence so
/// the compiler cannot eliminate the wipe as a dead store.
pub fn zeroize(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        // SAFETY: `b` is a valid, exclusively borrowed mutable reference.
        unsafe { core::ptr::write_volatile(b, 0) };
    }
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
}

/// Overwrite a `u32` slice with zeros using volatile stores and a compiler fence.
pub fn zeroize_u32(buf: &mut [u32]) {
    for w in buf.iter_mut() {
        // SAFETY: `w` is a valid, exclusively borrowed mutable reference.
        unsafe { core::ptr::write_volatile(w, 0) };
    }
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
}
