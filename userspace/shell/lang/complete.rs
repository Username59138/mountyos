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
            '(' | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | ','
                | ';'
                | '"'
                | '#'
                | '='
                | '<'
                | '>'
                | '+'
                | '*'
                | '%'
                | '!'
        )
}

enum CursorContext<'a> {
    Comment,
    Quoted(&'a str),
    Code(&'a str),
}

/// Classify the cursor position while respecting comments, string escapes, and f-string `{...}`.
fn cursor_context(before: &str) -> CursorContext<'_> {
    #[derive(Clone, Copy)]
    enum Frame {
        Str { start: usize },
        FStr { start: usize, brace_depth: usize },
    }

    let mut stack: Vec<Frame> = Vec::new();
    let mut esc = false;
    let mut code_start = 0usize;
    let mut prev_ident_f = false;
    let mut chars = before.char_indices().peekable();

    while let Some((idx, c)) = chars.next() {
        match stack.last_mut() {
            Some(Frame::Str { .. }) => {
                if esc {
                    esc = false;
                } else if c == '\\' {
                    esc = true;
                } else if c == '"' {
                    stack.pop();
                }
            }
            Some(Frame::FStr {
                start,
                brace_depth: 0,
            }) => {
                if esc {
                    esc = false;
                } else if c == '\\' {
                    esc = true;
                } else if c == '"' {
                    stack.pop();
                } else if c == '{' {
                    if chars.peek().is_some_and(|&(_, next)| next == '{') {
                        chars.next();
                    } else if let Some(Frame::FStr { brace_depth, .. }) = stack.last_mut() {
                        *brace_depth = 1;
                        code_start = idx + 1;
                        prev_ident_f = false;
                    }
                } else if c == '}' && chars.peek().is_some_and(|&(_, next)| next == '}') {
                    chars.next();
                } else {
                    let _ = start;
                }
            }
            Some(Frame::FStr { brace_depth, .. }) => match c {
                '#' => return CursorContext::Comment,
                '"' => {
                    if prev_ident_f {
                        stack.push(Frame::FStr {
                            start: idx + 1,
                            brace_depth: 0,
                        });
                    } else {
                        stack.push(Frame::Str { start: idx + 1 });
                    }
                    prev_ident_f = false;
                }
                '{' => {
                    *brace_depth += 1;
                    prev_ident_f = false;
                }
                '}' => {
                    *brace_depth -= 1;
                    if *brace_depth == 0 {
                        if let Some(Frame::FStr { start, .. }) = stack.last_mut() {
                            *start = idx + 1;
                        }
                    }
                    prev_ident_f = false;
                }
                _ => {
                    prev_ident_f = c == 'f'
                        && before[..idx]
                            .chars()
                            .next_back()
                            .is_none_or(|p| !is_ident_char(p));
                }
            },
            None => match c {
                '#' => return CursorContext::Comment,
                '"' => {
                    if prev_ident_f {
                        stack.push(Frame::FStr {
                            start: idx + 1,
                            brace_depth: 0,
                        });
                    } else {
                        stack.push(Frame::Str { start: idx + 1 });
                    }
                    prev_ident_f = false;
                }
                _ => {
                    prev_ident_f = c == 'f'
                        && before[..idx]
                            .chars()
                            .next_back()
                            .is_none_or(|p| !is_ident_char(p));
                }
            },
        }
    }

    match stack.last() {
        Some(Frame::Str { start }) => CursorContext::Quoted(&before[*start..]),
        Some(Frame::FStr {
            start,
            brace_depth: 0,
        }) => CursorContext::Quoted(&before[*start..]),
        Some(Frame::FStr { .. }) => CursorContext::Code(&before[code_start..]),
        None => CursorContext::Code(before),
    }
}

/// Format a filename for safe insertion into the ASCII line editor without allowing
/// quote breakouts, syntax injection, control characters, or UTF-8 cursor desync.
fn safe_insert_name(name: &str, quoted: bool) -> Option<String> {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if quoted {
            match c {
                '\\' => out.push_str("\\\\"),
                '"' => out.push_str("\\\""),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                ' '..='~' => out.push(c),
                _ => return None,
            }
        } else if ('!'..='~').contains(&c) && !is_path_delim(c) {
            out.push(c);
        } else {
            return None;
        }
    }
    Some(out)
}

/// Replace any non-printable ASCII characters before printing completion candidates
/// so untrusted filenames cannot inject ANSI escape sequences into the terminal.
pub fn sanitize_display(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if (' '..='~').contains(&c) {
            out.push(c);
        } else {
            out.push('?');
        }
    }
    out
}

fn unescape_quoted_prefix(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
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

fn complete_path<H: Host>(partial: &str, quoted: bool, shell: &mut Shell<H>) -> Completion {
    let decoded = if quoted {
        unescape_quoted_prefix(partial)
    } else {
        String::from(partial)
    };
    let (display_dir, resolved_dir, name_prefix) = match partial.rfind('/') {
        Some(idx) => {
            let dir_slice = &partial[..=idx];
            let decoded_dir = if quoted {
                unescape_quoted_prefix(dir_slice)
            } else {
                String::from(dir_slice)
            };
            let Ok(resolved) = shell.resolve_path(&decoded_dir) else {
                return Completion::None;
            };
            let prefix = match decoded.rfind('/') {
                Some(di) => &decoded[di + 1..],
                None => "",
            };
            (dir_slice, resolved, prefix)
        }
        None => ("", String::from(shell.cwd()), decoded.as_str()),
    };

    let Ok(mut entries) = shell.host.ls(&resolved_dir) else {
        return Completion::None;
    };
    entries.sort_unstable();
    entries.dedup();

    let mut matches: Vec<(String, String, bool)> = Vec::new();
    for name in entries {
        if !name.starts_with(name_prefix) {
            continue;
        }
        let Some(safe_name) = safe_insert_name(&name, quoted) else {
            continue;
        };
        let child_path = if resolved_dir == "/" {
            format!("/{name}")
        } else {
            format!("{resolved_dir}/{name}")
        };
        let is_dir = shell.host.stat(&child_path).is_ok_and(|st| st.is_dir);
        matches.push((name, safe_name, is_dir));
    }

    match matches.len() {
        0 => Completion::None,
        1 => {
            let (_, safe_name, is_dir) = matches.remove(0);
            let mut full = String::from(display_dir);
            full.push_str(&safe_name);
            Completion::Unique {
                replace_len: partial.len(),
                text: full,
                is_dir,
            }
        }
        _ => {
            let full_names: Vec<String> = matches
                .iter()
                .map(|(_, safe_name, _)| {
                    let mut s = String::from(display_dir);
                    s.push_str(safe_name);
                    s
                })
                .collect();
            let prefix = longest_common_prefix(&full_names);
            let display: Vec<String> = matches
                .into_iter()
                .map(|(raw_name, _, is_dir)| {
                    let mut s = sanitize_display(&raw_name);
                    if is_dir {
                        s.push('/');
                    }
                    s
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
                    if entry.starts_with(partial)
                        && !entry.is_empty()
                        && entry.chars().all(is_ident_char)
                    {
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
    match cursor_context(before_cursor) {
        CursorContext::Comment => Completion::None,
        CursorContext::Quoted(partial) => complete_path(partial, true, shell),
        CursorContext::Code(code) => {
            let token_start = code.rfind(is_path_delim).map_or(0, |i| {
                i + code[i..].chars().next().map_or(1, char::len_utf8)
            });
            let token = &code[token_start..];
            if token.starts_with('/') || token.starts_with("~/") {
                return complete_path(token, false, shell);
            }
            if token.chars().all(is_ident_char) {
                return complete_command(token, shell);
            }
            Completion::None
        }
    }
}
