// SPDX-License-Identifier: GPL-3.0-only
//! Checked ELF64 parser for static, little-endian x86-64 executables.
#![forbid(unsafe_code)]
use alloc::vec::Vec;
use core::ops::Range;

const PAGE: usize = 4096;
pub const STACK_TOP: usize = 0x0000_7fff_ffff_f000;
pub const STACK_SIZE: usize = 16 * PAGE;
const IMAGE_END: usize = STACK_TOP - STACK_SIZE - PAGE;
const MAX_PAGES: usize = 4096;
pub const MAX_FILE: usize = 256 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Format,
    Unsupported,
    Bounds,
    Permissions,
    Overlap,
    Entry,
    Limit,
}

#[derive(Debug)]
pub struct Segment<'a> {
    pub start: usize,
    pub size: usize,
    pub data: &'a [u8],
    pub write: bool,
    pub exec: bool,
    pages: Range<usize>,
}

#[derive(Debug)]
pub struct Image<'a> {
    pub entry: usize,
    pub segments: Vec<Segment<'a>>,
}

fn field<const N: usize>(data: &[u8], offset: usize) -> Result<[u8; N], Error> {
    data.get(offset..offset + N)
        .ok_or(Error::Bounds)?
        .try_into()
        .map_err(|_| Error::Bounds)
}

pub fn parse(data: &[u8]) -> Result<Image<'_>, Error> {
    if data.len() > MAX_FILE {
        return Err(Error::Limit);
    }
    let h = data.get(..64).ok_or(Error::Bounds)?;
    if &h[..7] != b"\x7fELF\x02\x01\x01"
        || u32::from_le_bytes(field(h, 20)?) != 1
        || u16::from_le_bytes(field(h, 52)?) != 64
        || u16::from_le_bytes(field(h, 54)?) != 56
    {
        return Err(Error::Format);
    }
    if u16::from_le_bytes(field(h, 16)?) != 2 || u16::from_le_bytes(field(h, 18)?) != 62 {
        return Err(Error::Unsupported);
    }
    let entry = usize::from_le_bytes(field(h, 24)?);
    let offset = usize::from_le_bytes(field(h, 32)?);
    let n = u16::from_le_bytes(field(h, 56)?) as usize;
    if !(1..=64).contains(&n) || offset < 64 {
        return Err(Error::Format);
    }
    let table = data
        .get(offset..)
        .and_then(|b| b.get(..n * 56))
        .ok_or(Error::Bounds)?;
    let mut segments: Vec<Segment> = Vec::new();
    segments.try_reserve_exact(n).map_err(|_| Error::Limit)?;
    let mut pages_left = MAX_PAGES;
    let mut valid_entry = false;
    for ph in table.chunks_exact(56) {
        let flags = u32::from_le_bytes(field(ph, 4)?);
        match u32::from_le_bytes(field(ph, 0)?) {
            1 => {}
            2 | 3 | 7 => return Err(Error::Unsupported), // dynamic, interpreter, TLS
            0x6474e551 if flags & 1 != 0 => return Err(Error::Permissions),
            _ => continue,
        }
        let offset = usize::from_le_bytes(field(ph, 8)?);
        let start = usize::from_le_bytes(field(ph, 16)?);
        let filesz = usize::from_le_bytes(field(ph, 32)?);
        let size = usize::from_le_bytes(field(ph, 40)?);
        let align = usize::from_le_bytes(field(ph, 48)?);
        if filesz > size {
            return Err(Error::Bounds);
        }
        if size == 0 {
            continue;
        }
        if align > 1 && (!align.is_power_of_two() || offset % align != start % align) {
            return Err(Error::Format);
        }
        let end = start.checked_add(size).ok_or(Error::Bounds)?;
        if start < PAGE || end > IMAGE_END {
            return Err(Error::Bounds);
        }
        let bytes = data
            .get(offset..)
            .and_then(|s| s.get(..filesz))
            .ok_or(Error::Bounds)?;
        let write = flags & 2 != 0;
        let exec = flags & 1 != 0;
        if flags & 4 == 0 || (write && exec) {
            return Err(Error::Permissions);
        }
        let pages = start / PAGE..end.div_ceil(PAGE);
        pages_left = pages_left.checked_sub(pages.len()).ok_or(Error::Limit)?;
        if segments
            .iter()
            .any(|s| s.pages.start < pages.end && pages.start < s.pages.end)
        {
            return Err(Error::Overlap);
        }
        valid_entry |= exec && (start..start + filesz).contains(&entry);
        segments.push(Segment {
            start,
            size,
            data: bytes,
            write,
            exec,
            pages,
        });
    }
    if !valid_entry {
        return Err(Error::Entry);
    }
    Ok(Image { entry, segments })
}
