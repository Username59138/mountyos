// SPDX-License-Identifier: GPL-3.0-only
//! Pure, host-testable Tab auto-completion for MountyOS sh.
use super::{builtins::BUILTIN_NAMES, Host, Shell};
use alloc::{format, string::String, vec::Vec};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Completion {
    None,
    Unique {
        replace_len: usize,
        text: String,
        is_dir: bool,
    },
    Common {
        replace_len: usize,
        prefix: String,
        matches: Vec<String>,
    },
}

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn is_path_delim(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';' | '"' | '#' | '=' | '|'
        )
}

/// Returns `Some(partial)` if `before` ends inside an unclosed double-quoted string.
fn open_string_tail(before: &str) -> Option<&str> {
    let mut in_str = false;
    let mut esc = false;
    let mut start = 0usize;
    for (idx, c) in before.char_indices() {
        if in_str {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
        } else if c == '"' {
            in_str = true;
            start = idx + 1;
        }
    }
    in_str.then_some(&before[start..])
}

fn longest_common_prefix(items: &[String]) -> String {
    let Some(first) = items.first() else {
        return String::new();
    };
    let mut prefix: Vec<char> = first.chars().collect();
    for item in &items[1..] {
        let mut common = 0usize;
        for (a, b) in prefix.iter().zip(item.chars()) {
            if *a == b {
                common += 1;
            } else {
                break;
            }
        }
        prefix.truncate(common);
        if prefix.is_empty() {
            break;
        }
    }
    prefix.into_iter().collect()
}

fn complete_path<H: Host>(partial: &str, shell: &mut Shell<H>) -> Completion {
    let (display_dir, dir_for_resolve, name_prefix) = match partial.rfind('/') {
        Some(idx) => {
            let dir_slice = &partial[..=idx];
            let resolve_dir = if dir_slice == "/" {
                "/"
            } else {
                dir_slice.trim_end_matches('/')
            };
            (dir_slice, resolve_dir, &partial[idx + 1..])
        }
        None => ("", "", partial),
    };

    let resolved_dir = if dir_for_resolve.is_empty() {
        String::from(shell.cwd())
    } else {
        match shell.resolve_path(dir_for_resolve) {
            Ok(p) => p,
            Err(_) => return Completion::None,
        }
    };

    let Ok(mut entries) = shell.host.ls(&resolved_dir) else {
        return Completion::None;
    };
    entries.sort_unstable();
    entries.dedup();

    let mut matches: Vec<(String, bool)> = Vec::new();
    for name in entries {
        if !name.starts_with(name_prefix) {
            continue;
        }
        let child_path = if resolved_dir == "/" {
            format!("/{name}")
        } else {
            format!("{resolved_dir}/{name}")
        };
        let is_dir = shell.host.stat(&child_path).is_ok_and(|st| st.is_dir);
        matches.push((name, is_dir));
    }

    match matches.len() {
        0 => Completion::None,
        1 => {
            let (name, is_dir) = matches.remove(0);
            let mut full = String::from(display_dir);
            full.push_str(&name);
            Completion::Unique {
                replace_len: partial.len(),
                text: full,
                is_dir,
            }
        }
        _ => {
            let full_names: Vec<String> = matches
                .iter()
                .map(|(n, _)| {
                    let mut s = String::from(display_dir);
                    s.push_str(n);
                    s
                })
                .collect();
            let prefix = longest_common_prefix(&full_names);
            let display: Vec<String> = matches
                .into_iter()
                .map(|(mut n, is_dir)| {
                    if is_dir {
                        n.push('/');
                    }
                    n
                })
                .collect();
            Completion::Common {
                replace_len: partial.len(),
                prefix,
                matches: display,
            }
        }
    }
}

fn complete_command<H: Host>(partial: &str, shell: &mut Shell<H>) -> Completion {
    let mut candidates: Vec<String> = Vec::new();
    for &b in BUILTIN_NAMES {
        if b.starts_with(partial) {
            candidates.push(String::from(b));
        }
    }
    for f in shell.func_names() {
        if f.starts_with(partial) {
            candidates.push(f);
        }
    }
    for v in shell.var_names() {
        if v.starts_with(partial) {
            candidates.push(v);
        }
    }
    for dir in shell.path_dirs() {
        if let Ok(resolved) = shell.resolve_path(&dir) {
            if let Ok(entries) = shell.host.ls(&resolved) {
                for entry in entries {
                    if entry.starts_with(partial) {
                        candidates.push(entry);
                    }
                }
            }
        }
    }
    candidates.sort_unstable();
    candidates.dedup();

    match candidates.len() {
        0 => Completion::None,
        1 => Completion::Unique {
            replace_len: partial.len(),
            text: candidates.remove(0),
            is_dir: false,
        },
        _ => {
            let prefix = longest_common_prefix(&candidates);
            Completion::Common {
                replace_len: partial.len(),
                prefix,
                matches: candidates,
            }
        }
    }
}

/// Compute tab-completion candidates for the text immediately preceding the cursor.
pub fn complete_line<H: Host>(before_cursor: &str, shell: &mut Shell<H>) -> Completion {
    if let Some(partial) = open_string_tail(before_cursor) {
        return complete_path(partial, shell);
    }

    let token_start = before_cursor.rfind(is_path_delim).map_or(0, |i| {
        i + before_cursor[i..].chars().next().map_or(1, char::len_utf8)
    });
    let token = &before_cursor[token_start..];
    if token.starts_with('/') || token.starts_with("~/") {
        return complete_path(token, shell);
    }
    if token.chars().all(is_ident_char) {
        return complete_command(token, shell);
    }
    Completion::None
}
