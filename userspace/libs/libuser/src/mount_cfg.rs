// SPDX-License-Identifier: MIT
//! Pure parser and generator for declarative `/users/<name>/mount` files.
#![forbid(unsafe_code)]

use libmounty::MountMode;

#[cfg(feature = "alloc")]
use alloc::{format, string::String};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule<'a> {
    Mkdir(&'a str),
    Mount {
        src: &'a str,
        dst: &'a str,
        mode: MountMode,
    },
    Unmount(&'a str),
    Restrict(&'a str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParseError {
    pub line: usize,
}

fn valid_abs(path: &str) -> bool {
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
        .any(|s| s.is_empty() || s == "." || s == "..")
}

fn parse_mode(tok: &str) -> Option<MountMode> {
    match tok {
        "read" | "r" | "w=0" | "0" => Some(MountMode::Read),
        "write" | "w" | "w=1" | "1" => Some(MountMode::Write),
        "ram" | "cow" | "2" => Some(MountMode::Ram),
        _ => None,
    }
}

pub fn parse_line(line: &str) -> Result<Option<Rule<'_>>, ()> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return Ok(None);
    }
    let mut parts = trimmed.split_ascii_whitespace();
    let Some(op) = parts.next() else {
        return Ok(None);
    };
    let rule = match op {
        "mkdir" => {
            let dst = parts.next().ok_or(())?;
            if parts.next().is_some() || !valid_abs(dst) {
                return Err(());
            }
            Rule::Mkdir(dst)
        }
        "mount" => {
            let src = parts.next().ok_or(())?;
            let dst = parts.next().ok_or(())?;
            let mode = match parts.next() {
                None => MountMode::Read,
                Some(m) => parse_mode(m).ok_or(())?,
            };
            if parts.next().is_some() || !valid_abs(src) || !valid_abs(dst) {
                return Err(());
            }
            Rule::Mount { src, dst, mode }
        }
        "unmount" => {
            let dst = parts.next().ok_or(())?;
            if parts.next().is_some() || !valid_abs(dst) {
                return Err(());
            }
            Rule::Unmount(dst)
        }
        "restrict" => {
            let dst = parts.next().ok_or(())?;
            if parts.next().is_some() || !valid_abs(dst) {
                return Err(());
            }
            Rule::Restrict(dst)
        }
        _ => return Err(()),
    };
    Ok(Some(rule))
}

/// Iterate and validate every rule in a mount config file.
pub fn parse_each<'a>(
    text: &'a str,
    mut f: impl FnMut(Rule<'a>) -> Result<(), ParseError>,
) -> Result<(), ParseError> {
    for (idx, raw) in text.lines().enumerate() {
        let line = idx + 1;
        match parse_line(raw) {
            Ok(Some(rule)) => f(rule)?,
            Ok(None) => (),
            Err(()) => return Err(ParseError { line }),
        }
    }
    Ok(())
}

/// Standard mount configuration written by `users("add", "<name>")` to `/users/<name>/mount`.
/// Note: `/users/<name>/mount` itself is mounted read-only (`w=0`) on top of `/users/<name>`
/// so the user can read their mount rules without modifying them.
#[cfg(feature = "alloc")]
pub fn default_user_mount(name: &str) -> String {
    format!(
        "\
# MountyOS namespace rules for {name} (mounted read-only in user session)
mkdir /apps
mkdir /users
mkdir /users/{name}
mkdir /tmp
mkdir /proc
mkdir /srv
mkdir /ns
mkdir /io
mount /apps /apps read
mount /users/{name} /users/{name} write
mount /users/{name}/mount /users/{name}/mount read
mount /proc/sys /proc/sys read
mount /sys /sys read
mount /srv/log /srv/log write
mount /srv/tuid /srv/tuid write
mount /ns /ns write
mount /io/stdin /io/stdin read
mount /io/stdout /io/stdout write
"
    )
}
