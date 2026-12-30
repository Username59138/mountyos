// SPDX-License-Identifier: MIT
//! Pure parser and mutator for `/cfg/passwd` (`name:home:hash`).
#![forbid(unsafe_code)]

use crate::sha256::{ct_eq, hash_password, MAX_PBKDF2_ITERS, PBKDF2_ITERS};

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

pub fn parse_line(line: &str) -> Option<Entry<'_>> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let mut parts = trimmed.splitn(3, ':');
    let name = parts.next()?;
    let home = parts.next()?;
    let hash = parts.next()?;
    if name.is_empty() || !home.starts_with('/') {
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

/// Verify a plaintext password against a stored entry hash.
/// An empty hash allows an empty password (used for initial `orig` bootstrap).
pub fn verify_password(entry: &Entry<'_>, password: &str) -> bool {
    if entry.hash.is_empty() {
        return password.is_empty();
    }
    if entry.hash == "!" {
        return false;
    }
    let Some((iters, hex)) = parse_pbkdf2_hash(entry.hash) else {
        return false;
    };
    let expected = hash_password(entry.name, password, iters);
    ct_eq(hex.as_bytes(), &expected)
}

/// Perform a dummy PBKDF2 computation so unknown-user authentication attempts
/// take the same time as invalid-password attempts.
pub fn verify_dummy_password(password: &str) {
    let digest = hash_password("__unknown__", password, PBKDF2_ITERS);
    core::hint::black_box(digest);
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
