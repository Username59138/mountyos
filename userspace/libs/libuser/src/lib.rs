// SPDX-License-Identifier: MIT
//! Shared user accounts, password hashing, `/users/<name>/mount` rules,
//! session namespace assembly, and `/srv/tuid` protocol helpers.
#![no_std]
#![forbid(unsafe_code)]

#[cfg(feature = "alloc")]
extern crate alloc;

pub mod mount_cfg;
pub mod passwd;
#[cfg(feature = "alloc")]
pub mod session;
pub mod sha256;
pub mod tuid;

pub use libmounty::MountMode;
