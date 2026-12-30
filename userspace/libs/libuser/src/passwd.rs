// SPDX-License-Identifier: MIT
//! Pure parser and mutator for `/cfg/passwd` (`name:home:hash`).
#![forbid(unsafe_code)]

use crate::sha256::{ct_eq, hash_password, zeroize_bytes, MAX_PBKDF2_ITERS, PBKDF2_ITERS};

#[cfg(feature = "alloc")]
use alloc::{format, string::String, vec::Vec};

pub const PASSWD_PATH: &str = "/cfg/passwd";
pub const ORIG_USER: &str = "orig";
pub const ORIG_HOME: &str = "/orig";
pub const DEFAULT_PASSWD: &str = "orig:/orig:\n";
/// Maximum password length accepted by interactive prompts and account tools.
pub const MAX_PASSWORD_LEN: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry<'a> {
    pub name: &'a str,
    pub home: &'a str,
    pub hash: &'a str,
}

/// Valid usernames: 1..=24 lowercase ASCII letters, digits, `_`, `-`, starting with a letter.
pub fn valid_username(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 24 || !bytes[0].is_ascii_lowercase() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

/// Valid passwords: printable ASCII (`0x20..=0x7e`) up to `MAX_PASSWORD_LEN` bytes,
/// matching what interactive `login`/`su`/`tuid` prompts can enter.
pub fn valid_password(password: &str) -> bool {
    password.len() <= MAX_PASSWORD_LEN && password.bytes().all(|b| (b' '..=b'~').contains(&b))
}

fn valid_home_path(home: &str) -> bool {
    if !home.starts_with('/') || home.contains('\0') || home.contains(':') {
        return false;
    }
    if home == "/" {
        return true;
    }
    let rest = &home[1..];
    !rest
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
}

pub fn parse_line(line: &str) -> Option<Entry<'_>> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let mut parts = trimmed.splitn(3, ':');
    let name = parts.next()?;
    let home = parts.next()?;
    let hash = parts.next()?;
    if !valid_username(name) || !valid_home_path(home) {
        return None;
    }
    Some(Entry { name, home, hash })
}

pub fn find_user<'a>(table: &'a str, name: &str) -> Option<Entry<'a>> {
    table
        .lines()
        .filter_map(parse_line)
        .find(|entry| entry.name == name)
}

/// Parse a stored `pbkdf2$<iters>$<64-hex>` hash field.
fn parse_pbkdf2_hash(field: &str) -> Option<(u32, &str)> {
    let rest = field.strip_prefix("pbkdf2$")?;
    let (iter_str, hex) = rest.split_once('$')?;
    let iters = iter_str.parse::<u32>().ok()?;
    if iters == 0 || iters > MAX_PBKDF2_ITERS || hex.len() != 64 {
        return None;
    }
    Some((iters, hex))
}

pub fn is_valid_pbkdf2_hash(field: &str) -> bool {
    parse_pbkdf2_hash(field).is_some()
}

/// Verify a plaintext password against a stored entry hash.
/// An empty hash allows an empty password (used for initial `orig` bootstrap).
/// Failed checks always run a PBKDF2 computation to equalize rejection timing.
pub fn verify_password(entry: &Entry<'_>, password: &str) -> bool {
    if entry.hash.is_empty() {
        if password.is_empty() {
            return true;
        }
        verify_dummy_password(password);
        return false;
    }
    if entry.hash == "!" {
        verify_dummy_password(password);
        return false;
    }
    let Some((iters, hex)) = parse_pbkdf2_hash(entry.hash) else {
        verify_dummy_password(password);
        return false;
    };
    let mut expected = hash_password(entry.name, password, iters);
    let ok = ct_eq(hex.as_bytes(), &expected);
    zeroize_bytes(&mut expected);
    ok
}

/// Authenticate `user` + `password` against `table` with equalized failure timing.
pub fn authenticate<'a>(table: &'a str, user: &str, password: &str) -> Option<Entry<'a>> {
    let entry = if valid_username(user) {
        find_user(table, user)
    } else {
        None
    };
    let Some(entry) = entry else {
        verify_dummy_password(password);
        return None;
    };
    if verify_password(&entry, password) {
        Some(entry)
    } else {
        None
    }
}

/// Perform a dummy PBKDF2 computation so unknown-user authentication attempts
/// take the same time as invalid-password attempts.
pub fn verify_dummy_password(password: &str) {
    let mut digest = hash_password("__unknown__", password, PBKDF2_ITERS);
    core::hint::black_box(&digest);
    zeroize_bytes(&mut digest);
}

#[cfg(feature = "alloc")]
pub fn encode_password_hash(user: &str, password: &str) -> String {
    if password.is_empty() {
        String::new()
    } else {
        let hex = hash_password(user, password, PBKDF2_ITERS);
        let hex_str = core::str::from_utf8(&hex).unwrap_or("");
        format!("pbkdf2${PBKDF2_ITERS}${hex_str}")
    }
}

#[cfg(feature = "alloc")]
pub fn upsert_user(table: &str, name: &str, home: &str, hash: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut replaced = false;
    for raw in table.lines() {
        if let Some(entry) = parse_line(raw) {
            if entry.name == name {
                lines.push(format!("{name}:{home}:{hash}"));
                replaced = true;
                continue;
            }
        }
        if !raw.trim().is_empty() {
            lines.push(String::from(raw));
        }
    }
    if !replaced {
        lines.push(format!("{name}:{home}:{hash}"));
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

#[cfg(feature = "alloc")]
pub fn remove_user(table: &str, name: &str) -> (String, bool) {
    let mut lines: Vec<String> = Vec::new();
    let mut removed = false;
    for raw in table.lines() {
        if let Some(entry) = parse_line(raw) {
            if entry.name == name {
                removed = true;
                continue;
            }
        }
        if !raw.trim().is_empty() {
            lines.push(String::from(raw));
        }
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    (out, removed)
}
