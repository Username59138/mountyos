// SPDX-License-Identifier: GPL-3.0-only
//! A small, allocation-free boot screen. Each glyph contains seven 5-bit rows.
use crate::hal::rect;

const INK: u32 = 0x091524;
const SNOW: u32 = 0xf0f6ff;
const MINT: u32 = 0x58e6bf;

fn glyph(byte: u8) -> [u8; 7] {
    match byte {
        b'M' => [17, 27, 21, 21, 17, 17, 17],
        b'O' => [14, 17, 17, 17, 17, 17, 14],
        b'U' => [17, 17, 17, 17, 17, 17, 14],
        b'N' => [17, 25, 25, 21, 19, 19, 17],
        b'T' => [31, 4, 4, 4, 4, 4, 4],
        b'Y' => [17, 17, 10, 4, 4, 4, 4],
        b'S' => [15, 16, 16, 14, 1, 1, 30],
        b'P' => [30, 17, 17, 30, 16, 16, 16],
        b'A' => [14, 17, 17, 31, 17, 17, 17],
        b'I' => [14, 4, 4, 4, 4, 4, 14],
        b'C' => [15, 16, 16, 16, 16, 16, 15],
        b'0' => [14, 17, 19, 21, 25, 17, 14],
        b'1' => [4, 12, 4, 4, 4, 4, 14],
        b'2' => [14, 17, 1, 2, 4, 8, 31],
        b'3' => [30, 1, 1, 14, 1, 1, 30],
        b'4' => [2, 6, 10, 18, 31, 2, 2],
        b'5' => [31, 16, 16, 30, 1, 1, 30],
        b'6' => [14, 16, 16, 30, 17, 17, 14],
        b'7' => [31, 1, 2, 4, 8, 8, 8],
        b'8' => [14, 17, 17, 14, 17, 17, 14],
        b'9' => [14, 17, 17, 15, 1, 1, 14],
        b'.' => [0, 0, 0, 0, 0, 0, 4],
        _ => [0; 7],
    }
}

fn label(text: &str, center: u32, top: u32, scale: u32, color: u32) {
    let width = (text.len() as u32 * 6 - 1) * scale;
    let left = center.saturating_sub(width / 2);
    for (i, ch) in text.bytes().enumerate() {
        for (row, bits) in glyph(ch).into_iter().enumerate() {
            for col in 0..5 {
                if bits & (16 >> col) != 0 {
                    let x = left + (i as u32 * 6 + col) * scale;
                    rect(x, top + row as u32 * scale, scale, scale, color);
                }
            }
        }
    }
}

pub fn draw(width: u32, height: u32, version: &str) {
    rect(0, 0, width, height, INK);
    let s = (width / 112).min(height / 86).clamp(1, 7);
    let (x, y) = (width / 2, height / 2);
    // Two peaks, with the smaller one behind the main ridge.
    for i in 0..15 * s {
        if i >= 5 * s {
            let r = i - 5 * s;
            rect(x + 7 * s - r, y - 21 * s + i, r * 2 + 1, 1, 0x297ea0);
        }
        let color = if i < 5 * s { SNOW } else { MINT };
        rect(x - 4 * s - i, y - 21 * s + i, 2 * i + 1, 1, color);
    }
    label("MOUNTYOS", x, y, s, SNOW);
    label(version, x, y + 12 * s, (s + 1) / 2, MINT);
}

pub fn panic_banner() {
    rect(0, 0, u32::MAX, 40, 0xad2940);
    label("PANIC", 60, 10, 3, SNOW);
}
