// SPDX-License-Identifier: GPL-3.0-only
//! Lexer for MountyOS sh (strings, f-strings, absolute paths, operators).
use alloc::{format, string::String, vec::Vec};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum FTokenPart {
    Lit(String),
    Expr(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Token {
    Int(i64),
    Str(String),
    FStr(Vec<FTokenPart>),
    Ident(String),
    Path(String),
    Def,
    Return,
    If,
    Else,
    For,
    In,
    While,
    Loop,
    Break,
    Continue,
    True,
    False,
    None,
    And,
    Or,
    Not,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Eq,
    EqEq,
    BangEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Comma,
    Semi,
    PipeGt,
    Newline,
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn is_path_char(c: char) -> bool {
    !c.is_whitespace()
        && !matches!(
            c,
            '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';' | '"' | '#' | '=' | '|'
        )
}

fn parse_string_escape(
    chars: &mut core::iter::Peekable<core::str::Chars<'_>>,
) -> Result<char, String> {
    match chars.next() {
        Some('n') => Ok('\n'),
        Some('r') => Ok('\r'),
        Some('t') => Ok('\t'),
        Some('\\') => Ok('\\'),
        Some('"') => Ok('"'),
        Some('0') => Ok('\0'),
        Some(c) => Err(format!("unknown escape \\{c}")),
        None => Err(String::from("unterminated string escape")),
    }
}

fn lex_string(chars: &mut core::iter::Peekable<core::str::Chars<'_>>) -> Result<String, String> {
    let mut out = String::new();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Ok(out),
            '\\' => out.push(parse_string_escape(chars)?),
            other => out.push(other),
        }
    }
    Err(String::from("unterminated string"))
}

fn lex_fstring(
    chars: &mut core::iter::Peekable<core::str::Chars<'_>>,
) -> Result<Vec<FTokenPart>, String> {
    let mut parts = Vec::new();
    let mut lit = String::new();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                if !lit.is_empty() {
                    parts.push(FTokenPart::Lit(lit));
                }
                return Ok(parts);
            }
            '\\' => lit.push(parse_string_escape(chars)?),
            '{' => {
                if chars.peek() == Some(&'{') {
                    chars.next();
                    lit.push('{');
                    continue;
                }
                if !lit.is_empty() {
                    parts.push(FTokenPart::Lit(core::mem::take(&mut lit)));
                }
                let mut expr = String::new();
                let mut depth = 1usize;
                let mut in_str = false;
                let mut esc = false;
                while let Some(ec) = chars.next() {
                    if in_str {
                        expr.push(ec);
                        if esc {
                            esc = false;
                        } else if ec == '\\' {
                            esc = true;
                        } else if ec == '"' {
                            in_str = false;
                        }
                        continue;
                    }
                    match ec {
                        '"' => {
                            in_str = true;
                            expr.push(ec);
                        }
                        '{' => {
                            depth += 1;
                            expr.push(ec);
                        }
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                            expr.push(ec);
                        }
                        other => expr.push(other),
                    }
                }
                if depth != 0 {
                    return Err(String::from("unterminated {expr} in f-string"));
                }
                parts.push(FTokenPart::Expr(expr));
            }
            '}' => {
                if chars.peek() == Some(&'}') {
                    chars.next();
                    lit.push('}');
                } else {
                    return Err(String::from("unmatched '}' in f-string"));
                }
            }
            other => lit.push(other),
        }
    }
    Err(String::from("unterminated f-string"))
}

pub(super) fn lex(input: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let mut chars = input.chars().peekable();
    let mut prev_value = false;

    while let Some(&c) = chars.peek() {
        match c {
            ' ' | '\t' | '\r' => {
                chars.next();
            }
            '#' => {
                while let Some(ch) = chars.next() {
                    if ch == '\n' {
                        tokens.push(Token::Newline);
                        prev_value = false;
                        break;
                    }
                }
            }
            '\n' => {
                chars.next();
                tokens.push(Token::Newline);
                prev_value = false;
            }
            '"' => {
                chars.next();
                tokens.push(Token::Str(lex_string(&mut chars)?));
                prev_value = true;
            }
            '/' if !prev_value => {
                let mut path = String::new();
                while let Some(&pc) = chars.peek() {
                    if is_path_char(pc) {
                        path.push(pc);
                        chars.next();
                    } else {
                        break;
                    }
                }
                tokens.push(Token::Path(path));
                prev_value = true;
            }
            '~' if !prev_value => {
                chars.next();
                if chars.peek() == Some(&'/') {
                    let mut path = String::from("~");
                    while let Some(&pc) = chars.peek() {
                        if is_path_char(pc) {
                            path.push(pc);
                            chars.next();
                        } else {
                            break;
                        }
                    }
                    tokens.push(Token::Path(path));
                    prev_value = true;
                } else {
                    return Err(String::from("unexpected character '~'"));
                }
            }
            '/' => {
                chars.next();
                tokens.push(Token::Slash);
                prev_value = false;
            }
            '+' => {
                chars.next();
                tokens.push(Token::Plus);
                prev_value = false;
            }
            '-' => {
                chars.next();
                tokens.push(Token::Minus);
                prev_value = false;
            }
            '*' => {
                chars.next();
                tokens.push(Token::Star);
                prev_value = false;
            }
            '%' => {
                chars.next();
                tokens.push(Token::Percent);
                prev_value = false;
            }
            '(' => {
                chars.next();
                tokens.push(Token::LParen);
                prev_value = false;
            }
            ')' => {
                chars.next();
                tokens.push(Token::RParen);
                prev_value = true;
            }
            '[' => {
                chars.next();
                tokens.push(Token::LBracket);
                prev_value = false;
            }
            ']' => {
                chars.next();
                tokens.push(Token::RBracket);
                prev_value = true;
            }
            '{' => {
                chars.next();
                tokens.push(Token::LBrace);
                prev_value = false;
            }
            '}' => {
                chars.next();
                tokens.push(Token::RBrace);
                prev_value = false;
            }
            ',' => {
                chars.next();
                tokens.push(Token::Comma);
                prev_value = false;
            }
            ';' => {
                chars.next();
                tokens.push(Token::Semi);
                prev_value = false;
            }
            '|' => {
                chars.next();
                if chars.peek() == Some(&'>') {
                    chars.next();
                    tokens.push(Token::PipeGt);
                    prev_value = false;
                } else {
                    return Err(String::from("unexpected '|', use '|>' for pipe"));
                }
            }
            '=' => {
                chars.next();
                if chars.peek() == Some(&'=') {
                    chars.next();
                    tokens.push(Token::EqEq);
                } else {
                    tokens.push(Token::Eq);
                }
                prev_value = false;
            }
            '!' => {
                chars.next();
                if chars.peek() == Some(&'=') {
                    chars.next();
                    tokens.push(Token::BangEq);
                    prev_value = false;
                } else {
                    return Err(String::from("unexpected '!', use 'not' or '!='"));
                }
            }
            '<' => {
                chars.next();
                if chars.peek() == Some(&'=') {
                    chars.next();
                    tokens.push(Token::LtEq);
                } else {
                    tokens.push(Token::Lt);
                }
                prev_value = false;
            }
            '>' => {
                chars.next();
                if chars.peek() == Some(&'=') {
                    chars.next();
                    tokens.push(Token::GtEq);
                } else {
                    tokens.push(Token::Gt);
                }
                prev_value = false;
            }
            d if d.is_ascii_digit() => {
                let mut text = String::new();
                while let Some(&ch) = chars.peek() {
                    if ch.is_ascii_digit() {
                        text.push(ch);
                        chars.next();
                    } else {
                        break;
                    }
                }
                let value = text
                    .parse::<i64>()
                    .map_err(|_| format!("integer overflow: {text}"))?;
                tokens.push(Token::Int(value));
                prev_value = true;
            }
            ch if is_ident_start(ch) => {
                let mut ident = String::new();
                while let Some(&ic) = chars.peek() {
                    if is_ident_char(ic) {
                        ident.push(ic);
                        chars.next();
                    } else {
                        break;
                    }
                }
                if ident == "f" && chars.peek() == Some(&'"') {
                    chars.next();
                    tokens.push(Token::FStr(lex_fstring(&mut chars)?));
                    prev_value = true;
                    continue;
                }
                let (tok, is_val) = match ident.as_str() {
                    "def" => (Token::Def, false),
                    "return" => (Token::Return, false),
                    "if" => (Token::If, false),
                    "else" => (Token::Else, false),
                    "for" => (Token::For, false),
                    "in" => (Token::In, false),
                    "while" => (Token::While, false),
                    "loop" => (Token::Loop, false),
                    "break" => (Token::Break, false),
                    "continue" => (Token::Continue, false),
                    "true" => (Token::True, true),
                    "false" => (Token::False, true),
                    "none" => (Token::None, true),
                    "and" => (Token::And, false),
                    "or" => (Token::Or, false),
                    "not" => (Token::Not, false),
                    _ => (Token::Ident(ident), true),
                };
                tokens.push(tok);
                prev_value = is_val;
            }
            other => return Err(format!("unexpected character '{other}'")),
        }
    }
    Ok(tokens)
}
