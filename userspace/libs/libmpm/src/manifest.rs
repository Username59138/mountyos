// SPDX-License-Identifier: MIT
//! Pure `no_alloc` parser for MountyOS `base/manifest` files.
#![forbid(unsafe_code)]

use crate::resolve::Error;
use libmounty::MountMode;

pub const MAX_REQUESTS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceRequest<'a> {
    pub path: &'a str,
    pub mode: MountMode,
    pub optional: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Manifest<'a> {
    pub name: Option<&'a str>,
    pub id: Option<&'a str>,
    pub version: Option<&'a str>,
    pub arch: Option<&'a str>,
    pub entry: &'a str,
    requests: [Option<ResourceRequest<'a>>; MAX_REQUESTS],
    request_count: usize,
}

impl<'a> Manifest<'a> {
    pub fn parse(text: &'a str) -> Result<Self, Error> {
        let mut out = Self {
            name: None,
            id: None,
            version: None,
            arch: None,
            entry: "main",
            requests: [None; MAX_REQUESTS],
            request_count: 0,
        };
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.split_ascii_whitespace();
            let Some(key) = parts.next() else {
                continue;
            };
            match key {
                "name" => {
                    let val = line["name".len()..].trim();
                    if val.is_empty() {
                        return Err(Error::InvalidManifest);
                    }
                    out.name = Some(val);
                }
                "id" => {
                    let val = parts.next().ok_or(Error::InvalidManifest)?;
                    if parts.next().is_some() {
                        return Err(Error::InvalidManifest);
                    }
                    out.id = Some(val);
                }
                "version" => {
                    let val = parts.next().ok_or(Error::InvalidManifest)?;
                    if parts.next().is_some() {
                        return Err(Error::InvalidManifest);
                    }
                    out.version = Some(val);
                }
                "arch" => {
                    let val = parts.next().ok_or(Error::InvalidManifest)?;
                    if parts.next().is_some() {
                        return Err(Error::InvalidManifest);
                    }
                    out.arch = Some(val);
                }
                "entry" => {
                    let entry = parts.next().ok_or(Error::InvalidManifest)?;
                    if parts.next().is_some() || !valid_entry(entry) {
                        return Err(Error::InvalidManifest);
                    }
                    out.entry = entry;
                }
                "request" | "optional" => {
                    let path = parts.next().ok_or(Error::InvalidManifest)?;
                    if !valid_abs_path(path) {
                        return Err(Error::InvalidManifest);
                    }
                    let mode = match parts.next() {
                        None => MountMode::Read,
                        Some(tok) => parse_mode(tok).ok_or(Error::InvalidManifest)?,
                    };
                    if parts.next().is_some() || out.request_count >= MAX_REQUESTS {
                        return Err(Error::InvalidManifest);
                    }
                    out.requests[out.request_count] = Some(ResourceRequest {
                        path,
                        mode,
                        optional: key == "optional",
                    });
                    out.request_count += 1;
                }
                _ => (),
            }
        }
        Ok(out)
    }

    pub fn request_count(&self) -> usize {
        self.request_count
    }

    pub fn requests(&self) -> impl Iterator<Item = ResourceRequest<'a>> + '_ {
        self.requests[..self.request_count]
            .iter()
            .filter_map(|r| *r)
    }
}

/// Extract an explicit `entry <name>` from a manifest using the same rules as `Manifest::parse`.
pub fn parse_entry(text: &str) -> Result<Option<&str>, Error> {
    let mut found = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_ascii_whitespace();
        if parts.next() == Some("entry") {
            let entry = parts.next().ok_or(Error::InvalidManifest)?;
            if parts.next().is_some() || !valid_entry(entry) {
                return Err(Error::InvalidManifest);
            }
            found = Some(entry);
        }
    }
    Ok(found)
}

fn valid_entry(entry: &str) -> bool {
    !entry.is_empty()
        && entry != "."
        && entry != ".."
        && !entry.contains('/')
        && !entry.contains('\0')
}

fn valid_abs_path(path: &str) -> bool {
    if path == "/" {
        return true;
    }
    let Some(rest) = path.strip_prefix('/') else {
        return false;
    };
    if rest.is_empty() || rest.contains('\0') {
        return false;
    }
    !rest
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
}

fn parse_mode(tok: &str) -> Option<MountMode> {
    match tok {
        "w=0" | "read" | "r" => Some(MountMode::Read),
        "w=1" | "write" | "w" => Some(MountMode::Write),
        "ram" | "cow" => Some(MountMode::Ram),
        _ => None,
    }
}
