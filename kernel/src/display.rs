// SPDX-License-Identifier: GPL-3.0-only
//! Allocation-free framebuffer terminal for early boot, shell and fatal errors.
use crate::{font, hal};
use core::fmt::{self, Write};
use hal::rect;

const INK: u32 = 0x091524;
const SNOW: u32 = 0xe7f0fe;
const MINT: u32 = 0x58e6bf;
const RED: u32 = 0xff7c83;

#[derive(Clone, Copy)]
enum Esc {
    Plain,
    Esc,
    Csi {
        params: [u16; 4],
        count: usize,
        cur: u16,
        has_digit: bool,
        private: bool,
    },
}

pub struct Tty {
    width: u32,
    height: u32,
    scale: u32,
    top: u32,
    cols: u32,
    rows: u32,
    col: u32,
    row: u32,
    color: u32,
    show_cursor: bool,
    esc: Esc,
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
            width,
            height,
            scale: s,
            top,
            cols: (width - 24 * s) / (6 * s),
            rows: (height - top) / (11 * s),
            col: 0,
            row: 0,
            color: SNOW,
            show_cursor: false,
            esc: Esc::Plain,
        };
        let title = if panic { "KERNEL PANIC" } else { "MountyOS" };
        for (i, ch) in title.chars().enumerate() {
            tty.glyph(ch, (12 + 6 * i as u32) * s, 12 * s, SNOW);
        }
        if width >= 240 * s {
            for (i, ch) in "tty0".chars().enumerate() {
                tty.glyph(ch, width - (36 - i as u32 * 6) * s, 12 * s, color);
            }
        }
        tty
    }

    pub fn enable_cursor(&mut self) {
        self.show_cursor = true;
        self.draw_cursor(true);
    }

    fn draw_cursor(&self, on: bool) {
        if !self.show_cursor || self.cols == 0 || self.rows == 0 {
            return;
        }
        let s = self.scale;
        let col = self.col.min(self.cols - 1);
        let x = (12 + 6 * col) * s;
        let y = self.top + 11 * self.row * s;
        // Sit below the 5x7 glyph rows (0..7) inside the 11-row cell.
        rect(x, y + 8 * s, 5 * s, 2 * s, if on { MINT } else { INK });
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

    fn clear_screen(&mut self) {
        rect(0, self.top, self.width, self.height - self.top, INK);
    }

    fn clear_to_eol(&mut self) {
        let s = self.scale;
        if self.col >= self.cols {
            return;
        }
        let x = (12 + 6 * self.col) * s;
        let y = self.top + 11 * self.row * s;
        rect(x, y, self.width - x, 11 * s, INK);
    }

    fn clear_to_eos(&mut self) {
        self.clear_to_eol();
        let next_y = self.top + 11 * (self.row + 1) * self.scale;
        if next_y < self.height {
            rect(0, next_y, self.width, self.height - next_y, INK);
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

    fn apply_sgr(&mut self, params: [u16; 4], count: usize) {
        if count == 0 {
            self.color = SNOW;
            return;
        }
        for &code in &params[..count] {
            match code {
                0 | 39 => self.color = SNOW,
                1 => (),
                30 => self.color = 0x3b4d63,
                31 => self.color = 0xe0606b,
                32 => self.color = 0x45c49e,
                33 => self.color = 0xe5c07b,
                34 => self.color = 0x4e8ef7,
                35 => self.color = 0xc678dd,
                36 => self.color = 0x4cc9d8,
                37 => self.color = 0xcad6e8,
                90 => self.color = 0x6b7f99,
                91 => self.color = RED,
                92 => self.color = MINT,
                93 => self.color = 0xffdf85,
                94 => self.color = 0x7cb3ff,
                95 => self.color = 0xe09cff,
                96 => self.color = 0x7ce8f5,
                97 => self.color = 0xffffff,
                _ => (),
            }
        }
    }

    fn apply_csi(&mut self, params: [u16; 4], count: usize, cmd: char) {
        let p0 = if count > 0 { params[0] as u32 } else { 0 };
        let p1 = if count > 1 { params[1] as u32 } else { 0 };
        let step = p0.max(1);
        match cmd {
            'm' => self.apply_sgr(params, count),
            'J' => match p0 {
                0 => self.clear_to_eos(),
                2 => self.clear_screen(),
                _ => (),
            },
            'K' => {
                if p0 == 0 {
                    self.clear_to_eol();
                }
            }
            'H' | 'f' => {
                let row = p0.saturating_sub(1);
                let col = p1.saturating_sub(1);
                self.row = row.min(self.rows.saturating_sub(1));
                self.col = col.min(self.cols.saturating_sub(1));
            }
            'A' => self.row = self.row.saturating_sub(step),
            'B' => self.row = (self.row + step).min(self.rows.saturating_sub(1)),
            'C' => self.col = (self.col + step).min(self.cols.saturating_sub(1)),
            'D' => {
                let col = self.col.min(self.cols.saturating_sub(1));
                self.col = col.saturating_sub(step);
            }
            _ => (),
        }
    }

    fn feed(&mut self, ch: char) {
        match self.esc {
            Esc::Plain => match ch {
                '\x1b' => self.esc = Esc::Esc,
                '\n' => self.newline(),
                '\r' => self.col = 0,
                '\t' => {
                    if self.col == self.cols {
                        self.newline();
                    }
                    for _ in 0..(4 - self.col % 4) {
                        self.put(' ');
                    }
                }
                '\x08' if self.col > 0 => self.col -= 1,
                c if c.is_control() => (),
                c => self.put(c),
            },
            Esc::Esc => match ch {
                '[' => {
                    self.esc = Esc::Csi {
                        params: [0; 4],
                        count: 0,
                        cur: 0,
                        has_digit: false,
                        private: false,
                    };
                }
                '\x1b' => self.esc = Esc::Esc,
                _ => self.esc = Esc::Plain,
            },
            Esc::Csi {
                mut params,
                mut count,
                mut cur,
                mut has_digit,
                mut private,
            } => match ch {
                '\x1b' => self.esc = Esc::Esc,
                '0'..='9' => {
                    if !private {
                        cur = cur
                            .saturating_mul(10)
                            .saturating_add((ch as u16) - b'0' as u16);
                        has_digit = true;
                    }
                    self.esc = Esc::Csi {
                        params,
                        count,
                        cur,
                        has_digit,
                        private,
                    };
                }
                ';' => {
                    if !private && count < params.len() {
                        params[count] = cur;
                        count += 1;
                    }
                    self.esc = Esc::Csi {
                        params,
                        count,
                        cur: 0,
                        has_digit: false,
                        private,
                    };
                }
                '\x20'..='\x2f' | '\x3c'..='\x3f' => {
                    private = true;
                    self.esc = Esc::Csi {
                        params,
                        count,
                        cur,
                        has_digit,
                        private,
                    };
                }
                '\x40'..='\x7e' => {
                    if !private && (has_digit || count > 0) && count < params.len() {
                        params[count] = cur;
                        count += 1;
                    }
                    self.esc = Esc::Plain;
                    if !private {
                        self.apply_csi(params, count, ch);
                    }
                }
                _ => self.esc = Esc::Plain,
            },
        }
    }

    pub fn status(&mut self, text: &str, failure: bool) {
        self.color = if failure { RED } else { MINT };
        let _ = self.write_str(text);
        self.color = SNOW;
    }
}

impl Write for Tty {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.draw_cursor(false);
        for ch in text.chars() {
            self.feed(ch);
        }
        self.draw_cursor(true);
        Ok(())
    }
}
