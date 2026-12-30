// SPDX-License-Identifier: MIT
//! Zero-allocation iterator over NUL-separated spawn arguments.
use core::slice;

#[derive(Clone, Copy)]
pub struct Args<'a> {
    rest: &'a [u8],
}

impl<'a> Args<'a> {
    /// SAFETY: if `len != 0`, `ptr` must point to `len` readable bytes valid for `'a`.
    pub unsafe fn from_raw(argc: usize, ptr: *const u8, len: usize) -> Self {
        if argc == 0 || ptr.is_null() || len == 0 {
            return Self { rest: &[] };
        }
        // SAFETY: kernel maps the argument block on the user stack for the process lifetime.
        Self {
            rest: unsafe { slice::from_raw_parts(ptr, len) },
        }
    }

    pub fn from_bytes(bytes: &'a [u8]) -> Self {
        Self { rest: bytes }
    }

    pub fn next_bytes(&mut self) -> Option<&'a [u8]> {
        if self.rest.is_empty() {
            return None;
        }
        match self.rest.iter().position(|&b| b == 0) {
            Some(pos) => {
                let item = &self.rest[..pos];
                self.rest = &self.rest[pos + 1..];
                Some(item)
            }
            None => {
                let item = self.rest;
                self.rest = &[];
                Some(item)
            }
        }
    }

    pub fn next_str(&mut self) -> Option<Result<&'a str, core::str::Utf8Error>> {
        self.next_bytes().map(core::str::from_utf8)
    }
}

impl<'a> Iterator for Args<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<Self::Item> {
        let bytes = self.next_bytes()?;
        Some(core::str::from_utf8(bytes).unwrap_or(""))
    }
}
