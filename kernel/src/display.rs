// SPDX-License-Identifier: GPL-3.0-only
//! Allocation-free framebuffer terminal for early boot and fatal errors.
use crate::{font, hal};
use core::fmt::{self, Write};
use hal::rect;

const INK: u32 = 0x091524;
const SNOW: u32 = 0xe7f0fe;
const MINT: u32 = 0x58e6bf;
const RED: u32 = 0xff7c83;

pub struct Tty {
    scale: u32,
    top: u32,
    cols: u32,
    rows: u32,
    col: u32,
    row: u32,
    color: u32,
}

impl Tty {
    pub fn new(width: u32, height: u32, panic: bool) -> Self {
        // The HAL guarantees at least 128 x 80.
        let s = (width / 480).min(height / 260).clamp(1, 4);
        let top = 40 * s;
        let color = if panic { RED } else { MINT };
        rect(0, 0, width, height, INK);
        rect(0, 0, width, 30 * s, if panic { 0x351b2a } else { 0x102338 });
        rect(0, 30 * s, width, 1, color);
        let tty = Self {
            scale: s,
            top,
            cols: (width - 24 * s) / (6 * s),
            rows: (height - top) / (11 * s),
            col: 0,
            row: 0,
            color: SNOW,
        };
        let title = if panic { "KERNEL PANIC" } else { "MountyOS" };
        let mut left = 12 * s;
        if width >= 240 * s {
            // Keep the mountain mark above the scrolling viewport.
            for i in 0..14 * s {
                let y = 8 * s + i;
                if i >= 5 * s {
                    let r = i - 5 * s;
                    rect(37 * s - r, y, 2 * r + 1, 1, 0x297ea0);
                }
                let snow = i < 4 * s;
                rect(26 * s - i, y, 2 * i + 1, 1, if snow { SNOW } else { color });
            }
            left = 54 * s;
            for (i, ch) in "tty0".chars().enumerate() {
                tty.glyph(ch, width - (36 - i as u32 * 6) * s, 12 * s, color);
            }
        }
        for (i, ch) in title.chars().enumerate() {
            tty.glyph(ch, left + i as u32 * 6 * s, 12 * s, SNOW);
        }
        tty
    }

    fn glyph(&self, ch: char, x: u32, y: u32, color: u32) {
        let s = self.scale;
        for (row, bits) in font::glyph(ch).into_iter().enumerate() {
            for col in 0..5 {
                if bits & (16 >> col) != 0 {
                    rect(x + col * s, y + row as u32 * s, s, s, color);
                }
            }
        }
    }

    fn newline(&mut self) {
        self.col = 0;
        if self.row + 1 < self.rows {
            self.row += 1;
        } else {
            let line = 11 * self.scale;
            hal::scroll(self.top, self.top + self.rows * line, line, INK);
        }
    }

    fn put(&mut self, ch: char) {
        // Delay wrapping until another glyph arrives, so a full line plus
        // newline advances just once.
        if self.col == self.cols {
            self.newline();
        }
        let s = self.scale;
        let x = (12 + 6 * self.col) * s;
        let y = self.top + 11 * self.row * s;
        rect(x, y, 6 * s, 11 * s, INK);
        self.glyph(ch, x, y, self.color);
        self.col += 1;
    }

    pub fn status(&mut self, text: &str, failure: bool) {
        self.color = if failure { RED } else { MINT };
        let _ = self.write_str(text);
        self.color = SNOW;
    }
}

impl Write for Tty {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for ch in text.chars() {
            match ch {
                '\n' => self.newline(),
                '\r' => self.col = 0,
                '\t' => {
                    for _ in 0..(4 - self.col % 4) {
                        self.put(' ');
                    }
                }
                '\x08' if self.col > 0 => self.col -= 1,
                c if c.is_control() => (),
                c => self.put(c),
            }
        }
        Ok(())
    }
}
