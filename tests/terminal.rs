// SPDX-License-Identifier: GPL-3.0-only
//! Run the actual framebuffer terminal on a tiny simulated display.
#[path = "../kernel/src/display.rs"]
mod display;
#[path = "../kernel/src/font.rs"]
mod font;

use display::Tty;
use std::fmt::Write;

mod hal {
    use std::cell::RefCell;
    // 17 columns x 3 rows, plus the fixed header.
    const W: usize = 128;
    const H: usize = 80;
    thread_local! {
        static PIXELS: RefCell<[[u32; W]; H]> = const { RefCell::new([[0; W]; H]) };
    }

    pub fn rect(x: u32, y: u32, w: u32, h: u32, rgb: u32) {
        PIXELS.with_borrow_mut(|screen| {
            for row in &mut screen[y as usize..(y + h) as usize] {
                row[x as usize..(x + w) as usize].fill(rgb);
            }
        });
    }

    pub fn scroll(top: u32, end: u32, rows: u32, bg: u32) {
        PIXELS.with_borrow_mut(|screen| {
            screen.copy_within((top + rows) as usize..end as usize, top as usize);
            screen[(end - rows) as usize..end as usize].fill([bg; W]);
        });
    }

    pub fn screen() -> [[u32; W]; H] {
        PIXELS.with_borrow(|pixels| *pixels)
    }
}

fn render(text: &str) -> [[u32; 128]; 80] {
    Tty::new(128, 80, false).write_str(text).unwrap();
    hal::screen()
}

#[test]
fn full_line_only_wraps_once() {
    assert_eq!(render("01234567890123456X"), render("01234567890123456\nX"));
}

#[test]
fn scroll_preserves_the_header_and_clears_the_bottom_line() {
    assert_eq!(
        render("first\nsecond\nthird\nfourth\n"),
        render("third\nfourth\n")
    );
}

#[test]
fn controls_and_overwrite() {
    assert_eq!(render("a\tb"), render("a   b"));
    assert_eq!(render("abc\rX"), render("Xbc"));
    assert_eq!(render("abc\x08 \x08!"), render("ab!"));
    assert_eq!(render("a\r\nb"), render("a\nb"));
}

#[test]
fn status_is_visible_and_resets_the_color() {
    let mut tty = Tty::new(128, 80, false);
    tty.status("A", false);
    write!(tty, "B").unwrap();
    let status = hal::screen();
    let plain = render("AB");
    assert_ne!(status, plain);
    for y in 40..51 {
        assert_eq!(status[y][18..24], plain[y][18..24]);
    }
}

#[test]
fn ansi_clear_cursor_motion_and_erase_eol() {
    assert_eq!(render("hello\nworld\x1b[2J\x1b[Hok"), render("ok"));
    assert_eq!(render("abcd\x1b[2DX\x1b[K"), render("abX"));
    assert_eq!(render("abcd\x1b[3D\x1b[1CX"), render("abXd"));
    assert_eq!(render("top\nmid\nbot\x1b[2;2H\x1b[0J"), render("top\nm"));
    assert_eq!(
        render("01234567890123456\x1b[1DX"),
        render("012345678901234X6")
    );

    let mut with_cursor = Tty::new(128, 80, false);
    with_cursor.enable_cursor();
    write!(with_cursor, "AB\x1b[D").unwrap();
    let cur = hal::screen();
    let plain = render("AB");
    // Glyph rows 0..7 are untouched by the underline cursor; rows 8..10 show MINT under 'B'.
    for y in 40..47 {
        assert_eq!(cur[y][18..23], plain[y][18..23]);
    }
    assert_ne!(cur[48][18..23], plain[48][18..23]);

    // Private CSI sequences (e.g. cursor hide) must be silently consumed without leaking text.
    assert_eq!(render("ok\x1b[?25l!"), render("ok!"));
    // Esc inside an incomplete CSI starts a fresh escape sequence cleanly.
    assert_eq!(render("old\x1b[1\x1b[2J\x1b[Hnew"), render("new"));
}

#[test]
fn ansi_sgr_colors_and_reset() {
    let colored = render("\x1b[1;92mA\x1b[0mB");
    let plain = render("AB");
    // 'A' is drawn in MINT (differs from SNOW), while 'B' after reset matches plain SNOW.
    assert_ne!(colored, plain);
    for y in 40..47 {
        assert_ne!(colored[y][12..17], plain[y][12..17]);
        assert_eq!(colored[y][18..23], plain[y][18..23]);
    }
    // Empty SGR (`\x1b[m`) also resets color to default SNOW.
    assert_eq!(render("\x1b[96m\x1b[mAB"), plain);
}
