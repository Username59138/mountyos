// SPDX-License-Identifier: MIT
//! Mount Package Manager launch library.
//! Resolves both direct executables (e.g. `/apps/echo/base/main`) and
//! application directories (e.g. `/apps/echo` -> `/apps/echo/base/main`).
#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]

#[cfg(feature = "alloc")]
extern crate alloc;

pub mod manifest;
pub mod resolve;
#[cfg(feature = "alloc")]
pub mod run;

pub use libmounty::MountMode;
pub use manifest::{Manifest, ResourceRequest};
pub use resolve::{parse_manifest_entry, Error, Kind, Probe};
#[cfg(feature = "alloc")]
pub use resolve::{resolve, OsProbe, Resolved};
#[cfg(feature = "alloc")]
pub use run::{run, DataMode, OutputMode, RunOptions, RunResult};
