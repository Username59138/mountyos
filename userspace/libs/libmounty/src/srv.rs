// SPDX-License-Identifier: MIT
//! Freestanding helpers for MountyOS `serve` daemon endpoints.
#![forbid(unsafe_code)]

use crate::{abi, io::Fd, sys};

/// Decoded client request read from a `serve` endpoint descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request<'a> {
    pub id: u64,
    pub op: u64,
    pub object: u64,
    pub mode: u64,
    pub len: usize,
    pub data: &'a [u8],
}

impl<'a> Request<'a> {
    /// Parse a wire-format `serve` request packet (`REQUEST_HEADER` + payload).
    pub fn parse(packet: &'a [u8]) -> Option<Self> {
        if packet.len() < abi::REQUEST_HEADER {
            return None;
        }
        let id = u64::from_le_bytes(packet[0..8].try_into().ok()?);
        let op = u64::from_le_bytes(packet[8..16].try_into().ok()?);
        let object = u64::from_le_bytes(packet[16..24].try_into().ok()?);
        let mode = u64::from_le_bytes(packet[24..32].try_into().ok()?);
        let len = u64::from_le_bytes(packet[32..40].try_into().ok()?) as usize;
        Some(Self {
            id,
            op,
            object,
            mode,
            len,
            data: &packet[abi::REQUEST_HEADER..],
        })
    }

    /// Return the trailing payload as a UTF-8 path (for `REQ_OPEN` / `REQ_STAT`).
    pub fn path(&self) -> Option<&'a str> {
        core::str::from_utf8(self.data).ok()
    }
}

/// Encode a 16-byte `Stat` payload (`size` + `kind`; the kernel fills `mode`).
pub fn encode_stat(size: u64, kind: u8) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[0..8].copy_from_slice(&size.to_le_bytes());
    out[8] = kind;
    out
}

/// Encode a `serve` reply (`id`, signed `status`, optional payload) into `buf`.
pub fn encode_reply(buf: &mut [u8], id: u64, status: isize, payload: &[u8]) -> Option<usize> {
    let total = 16usize.checked_add(payload.len())?;
    if total > buf.len() || total > abi::MAX_IO {
        return None;
    }
    buf[0..8].copy_from_slice(&id.to_le_bytes());
    buf[8..16].copy_from_slice(&status.to_le_bytes());
    buf[16..total].copy_from_slice(payload);
    Some(total)
}

/// Owned `serve` endpoint descriptor. Closing it withdraws the VFS mount.
pub struct Endpoint(Fd);

impl Endpoint {
    pub fn serve(path: &str) -> Result<Self, isize> {
        sys::serve(path).map(Fd::from_raw).map(Self)
    }

    pub fn raw(&self) -> u64 {
        self.0.raw()
    }

    /// Read and decode the next request into `buf`.
    pub fn recv<'a>(&self, buf: &'a mut [u8]) -> Result<Request<'a>, isize> {
        loop {
            match self.0.read(buf) {
                Ok(n) => return Request::parse(&buf[..n]).ok_or(abi::EIO),
                Err(abi::EAGAIN) => continue,
                Err(e) => return Err(e),
            }
        }
    }

    /// Reply with status only (no payload), e.g. for `REQ_OPEN`, `REQ_WRITE`, or errors.
    pub fn reply_status(&self, id: u64, status: isize) -> Result<(), isize> {
        let mut buf = [0u8; 16];
        let n = encode_reply(&mut buf, id, status, &[]).ok_or(abi::EINVAL)?;
        self.0.write_all(&buf[..n])
    }

    /// Reply to `REQ_STAT` with file/directory metadata.
    pub fn reply_stat(&self, id: u64, size: u64, kind: u8) -> Result<(), isize> {
        let stat = encode_stat(size, kind);
        let mut buf = [0u8; 32];
        let n = encode_reply(&mut buf, id, 0, &stat).ok_or(abi::EINVAL)?;
        self.0.write_all(&buf[..n])
    }

    /// Reply to `REQ_READ` with data bytes using caller-provided scratch buffer.
    pub fn reply_bytes(&self, scratch: &mut [u8], id: u64, data: &[u8]) -> Result<(), isize> {
        let n = encode_reply(scratch, id, data.len() as isize, data).ok_or(abi::EINVAL)?;
        self.0.write_all(&scratch[..n])
    }
}
