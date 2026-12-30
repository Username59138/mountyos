// SPDX-License-Identifier: GPL-3.0-only
//! Checked USTAR tar parser for boot initramfs archives.
#![forbid(unsafe_code)]
use alloc::{string::String, vec::Vec};

const BLOCK: usize = 512;
const MAX_PATH: usize = 1024;
const MAX_COMPONENTS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Format,
    Checksum,
    Bounds,
    Path,
    Unsupported,
    NoMemory,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Entry<'a> {
    pub path: String,
    pub kind: EntryKind,
    pub data: &'a [u8],
}

fn cstr(field: &[u8]) -> Result<&str, Error> {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    core::str::from_utf8(&field[..end]).map_err(|_| Error::Path)
}

fn parse_octal(field: &[u8]) -> Result<usize, Error> {
    let text = cstr(field).map_err(|_| Error::Format)?.trim();
    if text.is_empty() {
        return Ok(0);
    }
    let mut value = 0usize;
    for byte in text.bytes() {
        if !(b'0'..=b'7').contains(&byte) {
            return Err(Error::Format);
        }
        value = value
            .checked_mul(8)
            .and_then(|v| v.checked_add((byte - b'0') as usize))
            .ok_or(Error::Bounds)?;
    }
    Ok(value)
}

fn verify_checksum(header: &[u8]) -> Result<(), Error> {
    let expected = parse_octal(&header[148..156])?;
    let mut sum = 0usize;
    for (i, &byte) in header.iter().enumerate() {
        sum += if (148..156).contains(&i) {
            b' ' as usize
        } else {
            byte as usize
        };
    }
    if sum != expected {
        return Err(Error::Checksum);
    }
    Ok(())
}

fn normalize_path(prefix: &str, name: &str) -> Result<Option<String>, Error> {
    let mut raw = String::new();
    let cap = prefix.len() + name.len() + 2;
    raw.try_reserve(cap).map_err(|_| Error::NoMemory)?;
    if !prefix.is_empty() {
        raw.push_str(prefix);
        if !prefix.ends_with('/') && !name.starts_with('/') {
            raw.push('/');
        }
    }
    raw.push_str(name);
    let mut s = raw.as_str();
    loop {
        if let Some(rest) = s.strip_prefix("./") {
            s = rest;
        } else if let Some(rest) = s.strip_prefix('/') {
            s = rest;
        } else {
            break;
        }
    }
    s = s.trim_end_matches('/');
    if s.is_empty() || s == "." {
        return Ok(None);
    }
    if s.len() + 1 > MAX_PATH {
        return Err(Error::Path);
    }
    for (i, part) in s.split('/').enumerate() {
        if i >= MAX_COMPONENTS {
            return Err(Error::Path);
        }
        if matches!(part, "" | "." | "..") || part.contains('\0') || part.len() > 255 {
            return Err(Error::Path);
        }
    }
    let mut out = String::new();
    out.try_reserve_exact(s.len() + 1)
        .map_err(|_| Error::NoMemory)?;
    out.push('/');
    out.push_str(s);
    Ok(Some(out))
}

pub fn parse(data: &[u8]) -> Result<Vec<Entry<'_>>, Error> {
    let mut entries = Vec::new();
    let mut offset = 0usize;
    while offset < data.len() {
        let header = data.get(offset..offset + BLOCK).ok_or(Error::Bounds)?;
        if header.iter().all(|&b| b == 0) {
            break;
        }
        let is_posix_ustar = &header[257..263] == b"ustar\0";
        if !is_posix_ustar && &header[257..263] != b"ustar " {
            return Err(Error::Format);
        }
        verify_checksum(header)?;
        let size = parse_octal(&header[124..136])?;
        let kind = match header[156] {
            0 | b'0' => EntryKind::File,
            b'5' => {
                if size != 0 {
                    return Err(Error::Format);
                }
                EntryKind::Dir
            }
            _ => return Err(Error::Unsupported),
        };
        let name = cstr(&header[0..100])?;
        // Only POSIX USTAR uses bytes 345..500 as a path prefix; old GNU tar stores atime/ctime there.
        let prefix = if is_posix_ustar {
            cstr(&header[345..500])?
        } else {
            ""
        };
        let data_start = offset + BLOCK;
        let data_end = data_start.checked_add(size).ok_or(Error::Bounds)?;
        let payload = data.get(data_start..data_end).ok_or(Error::Bounds)?;
        let padded = size.checked_add(BLOCK - 1).ok_or(Error::Bounds)? & !(BLOCK - 1);
        offset = data_start.checked_add(padded).ok_or(Error::Bounds)?;
        if offset > data.len() {
            return Err(Error::Bounds);
        }
        match normalize_path(prefix, name)? {
            Some(path) => {
                entries.try_reserve(1).map_err(|_| Error::NoMemory)?;
                entries.push(Entry {
                    path,
                    kind,
                    data: payload,
                });
            }
            None if kind == EntryKind::Dir => (),
            None => return Err(Error::Path),
        }
    }
    Ok(entries)
}
