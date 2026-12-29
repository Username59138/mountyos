// SPDX-License-Identifier: MIT
//! Pure path and manifest resolution for direct executables and app directories.
#![forbid(unsafe_code)]

use core::fmt::Write;

#[cfg(feature = "alloc")]
use alloc::{format, string::String};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    NotFound,
    InvalidApp,
    InvalidManifest,
    BufferTooSmall,
}

pub trait Probe {
    fn kind(&mut self, path: &str) -> Option<Kind>;
    fn read_manifest(&mut self, path: &str, out: &mut [u8]) -> Option<usize>;
}

/// Extract `entry <name>` from a manifest file. Rejects path separators or `..`
/// so an app manifest cannot point outside its own `base/` directory.
pub fn parse_manifest_entry(text: &str) -> Result<Option<&str>, Error> {
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("entry") {
            let Some(first) = rest.chars().next() else {
                continue;
            };
            if !first.is_ascii_whitespace() {
                continue;
            }
            let entry = rest.trim();
            if entry.is_empty()
                || entry == "."
                || entry == ".."
                || entry.contains('/')
                || entry.contains('\0')
            {
                return Err(Error::InvalidManifest);
            }
            return Ok(Some(entry));
        }
    }
    Ok(None)
}

/// Stack-backed path formatter usable without `alloc` (e.g. from `init`).
pub struct PathBuf<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> PathBuf<N> {
    pub const fn new() -> Self {
        Self {
            buf: [0; N],
            len: 0,
        }
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
}

impl<const N: usize> Write for PathBuf<N> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        if self.len + s.len() > N {
            return Err(core::fmt::Error);
        }
        self.buf[self.len..self.len + s.len()].copy_from_slice(s.as_bytes());
        self.len += s.len();
        Ok(())
    }
}

/// Resolve an absolute path (either a direct binary like `/apps/sh/base/main`
/// or an app directory like `/apps/sh`) into `out` without heap allocation.
pub fn resolve_abs_into<const N: usize>(
    probe: &mut impl Probe,
    target: &str,
    out: &mut PathBuf<N>,
) -> Result<bool, Error> {
    let trimmed = if target == "/" {
        "/"
    } else {
        target.trim_end_matches('/')
    };
    let kind = probe.kind(trimmed).ok_or(Error::NotFound)?;
    if kind == Kind::File {
        out.clear();
        out.write_str(trimmed).map_err(|_| Error::BufferTooSmall)?;
        return Ok(false);
    }
    let mut manifest_path = PathBuf::<256>::new();
    write!(manifest_path, "{trimmed}/base/manifest").map_err(|_| Error::BufferTooSmall)?;
    let mut manifest_bytes = [0u8; 512];
    let entry = if let Some(n) = probe.read_manifest(manifest_path.as_str(), &mut manifest_bytes) {
        let text =
            core::str::from_utf8(&manifest_bytes[..n]).map_err(|_| Error::InvalidManifest)?;
        parse_manifest_entry(text)?.unwrap_or("main")
    } else {
        "main"
    };
    out.clear();
    write!(out, "{trimmed}/base/{entry}").map_err(|_| Error::BufferTooSmall)?;
    if probe.kind(out.as_str()) == Some(Kind::File) {
        Ok(true)
    } else {
        Err(Error::InvalidApp)
    }
}

#[cfg(feature = "alloc")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    File(String),
    App {
        app_dir: String,
        base_dir: String,
        binary: String,
    },
}

#[cfg(feature = "alloc")]
impl Resolved {
    pub fn binary(&self) -> &str {
        match self {
            Self::File(p) => p,
            Self::App { binary, .. } => binary,
        }
    }
}

#[cfg(feature = "alloc")]
fn resolve_abs(probe: &mut impl Probe, target: &str) -> Result<Resolved, Error> {
    let trimmed = if target == "/" {
        "/"
    } else {
        target.trim_end_matches('/')
    };
    let mut binary = PathBuf::<512>::new();
    let is_app = resolve_abs_into(probe, trimmed, &mut binary)?;
    if is_app {
        Ok(Resolved::App {
            app_dir: String::from(trimmed),
            base_dir: format!("{trimmed}/base"),
            binary: String::from(binary.as_str()),
        })
    } else {
        Ok(Resolved::File(String::from(binary.as_str())))
    }
}

/// Resolve either an absolute path (`/apps/echo` or `/apps/echo/base/main`) or a
/// short name (`echo`) across `search_dirs` (e.g. `["/apps"]`).
#[cfg(feature = "alloc")]
pub fn resolve(
    probe: &mut impl Probe,
    target: &str,
    search_dirs: &[&str],
) -> Result<Resolved, Error> {
    if target.is_empty() || target.contains('\0') {
        return Err(Error::NotFound);
    }
    if target.starts_with('/') {
        return resolve_abs(probe, target);
    }
    if target.contains('/') {
        return Err(Error::NotFound);
    }
    for dir in search_dirs {
        let base = dir.trim_end_matches('/');
        let candidate = if base.is_empty() {
            format!("/{target}")
        } else {
            format!("{base}/{target}")
        };
        match resolve_abs(probe, &candidate) {
            Ok(found) => return Ok(found),
            Err(Error::NotFound) => continue,
            Err(err) => return Err(err),
        }
    }
    Err(Error::NotFound)
}

pub struct OsProbe;

impl Probe for OsProbe {
    fn kind(&mut self, path: &str) -> Option<Kind> {
        let st = libmounty::sys::stat(path).ok()?;
        match st.kind {
            libmounty::abi::FILE => Some(Kind::File),
            libmounty::abi::DIR => Some(Kind::Dir),
            _ => None,
        }
    }

    fn read_manifest(&mut self, path: &str, out: &mut [u8]) -> Option<usize> {
        let fd = libmounty::io::Fd::open(path, false).ok()?;
        let mut total = 0usize;
        while total < out.len() {
            match fd.read(&mut out[total..]) {
                Ok(0) => break,
                Ok(n) => total += n,
                Err(_) => return None,
            }
        }
        Some(total)
    }
}
