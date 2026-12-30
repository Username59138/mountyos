// SPDX-License-Identifier: MIT
//! Wire protocol for `/srv/tuid` (used by `tuidd`, `/apps/tuid`, and `/apps/su`).
#![forbid(unsafe_code)]

use libmounty::abi;

#[cfg(feature = "alloc")]
use alloc::{string::String, vec::Vec};

pub const TUID_SRV: &str = "/srv/tuid";
pub const MAX_REQ_BYTES: usize = abi::MAX_IO - abi::REQUEST_HEADER;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TuidReq<'a> {
    Su {
        target: &'a str,
        password: &'a str,
    },
    Exec {
        target: &'a str,
        password: &'a str,
        cmd: &'a str,
        args_raw: &'a [u8],
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TuidReply {
    Exit(i32),
    Pid(u64),
}

/// Parse a NUL-separated request packet sent to `/srv/tuid`:
/// - `su\0<target>\0<password>\0`
/// - `exec\0<target>\0<password>\0<cmd>\0[<arg>\0...]`
pub fn parse_request(data: &[u8]) -> Option<TuidReq<'_>> {
    if data.len() > MAX_REQ_BYTES {
        return None;
    }
    let (kind, rest) = split_nul(data)?;
    let (target, rest) = split_nul(rest)?;
    let (password, rest) = split_nul(rest)?;
    if target.is_empty() {
        return None;
    }
    match kind {
        "su" if rest.is_empty() => Some(TuidReq::Su { target, password }),
        "exec" => {
            let (cmd, args_raw) = split_nul(rest)?;
            if cmd.is_empty() {
                return None;
            }
            Some(TuidReq::Exec {
                target,
                password,
                cmd,
                args_raw,
            })
        }
        _ => None,
    }
}

fn split_nul(bytes: &[u8]) -> Option<(&str, &[u8])> {
    let pos = bytes.iter().position(|&b| b == 0)?;
    let field = core::str::from_utf8(&bytes[..pos]).ok()?;
    Some((field, &bytes[pos + 1..]))
}

#[cfg(feature = "alloc")]
pub fn encode_su(target: &str, password: &str) -> Result<Vec<u8>, &'static str> {
    if target.contains('\0') || password.contains('\0') {
        return Err("NUL byte in request");
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"su\0");
    out.extend_from_slice(target.as_bytes());
    out.push(0);
    out.extend_from_slice(password.as_bytes());
    out.push(0);
    if out.len() > MAX_REQ_BYTES {
        return Err("request exceeds maximum size");
    }
    Ok(out)
}

#[cfg(feature = "alloc")]
pub fn encode_exec(
    target: &str,
    password: &str,
    cmd: &str,
    args: &[String],
) -> Result<Vec<u8>, &'static str> {
    if target.contains('\0') || password.contains('\0') || cmd.contains('\0') {
        return Err("NUL byte in request");
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"exec\0");
    out.extend_from_slice(target.as_bytes());
    out.push(0);
    out.extend_from_slice(password.as_bytes());
    out.push(0);
    out.extend_from_slice(cmd.as_bytes());
    out.push(0);
    for a in args {
        if a.contains('\0') {
            return Err("NUL byte in argument");
        }
        out.extend_from_slice(a.as_bytes());
        out.push(0);
    }
    if out.len() > MAX_REQ_BYTES {
        return Err("request exceeds maximum size");
    }
    Ok(out)
}

pub fn parse_response(text: &str) -> Result<TuidReply, &str> {
    let trimmed = text.trim();
    if let Some(rest) = trimmed.strip_prefix("pid ") {
        rest.parse::<u64>()
            .map(TuidReply::Pid)
            .map_err(|_| "invalid pid")
    } else if let Some(rest) = trimmed.strip_prefix("ok ") {
        rest.parse::<i32>()
            .map(TuidReply::Exit)
            .map_err(|_| "invalid exit status")
    } else if let Some(msg) = trimmed.strip_prefix("err ") {
        Err(msg)
    } else {
        Err("invalid tuid response")
    }
}
