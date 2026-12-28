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
