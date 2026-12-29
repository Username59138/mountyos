// SPDX-License-Identifier: GPL-3.0-only
extern crate alloc;
#[path = "../kernel/src/elf.rs"]
mod elf;
use elf::{parse, Error::*};

fn word(bytes: &mut [u8], offset: usize, n: usize) {
    bytes[offset..offset + 8].copy_from_slice(&n.to_le_bytes());
}

fn image() -> Vec<u8> {
    let mut b = vec![0; 257];
    b[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    b[16] = 2;
    b[18] = 62;
    b[20] = 1;
    word(&mut b, 24, 0x40100);
    word(&mut b, 32, 64);
    b[52] = 64;
    b[54] = 56;
    b[56] = 1;
    b[64] = 1;
    b[68] = 5;
    word(&mut b, 72, 256);
    word(&mut b, 80, 0x40100);
    word(&mut b, 96, 1);
    word(&mut b, 104, 64);
    word(&mut b, 112, 4096);
    b[256] = 0xc3;
    b
}

#[test]
fn valid_segment_preserves_offset_and_bss_length() {
    let data = image();
    let bin = parse(&data).unwrap();
    let seg = &bin.segments[0];
    assert_eq!(bin.entry, seg.start);
    assert_eq!(seg.data, [0xc3]);
    assert_eq!(seg.size, 64);
    assert!(seg.exec && !seg.write);
}

#[test]
fn all_truncations_and_overflowing_offsets_fail() {
    let data = image();
    for end in 0..data.len() {
        assert!(parse(&data[..end]).is_err());
    }
    for at in [32, 72, 80, 96, 104] {
        let mut b = data.clone();
        word(&mut b, at, usize::MAX);
        assert!(parse(&b).is_err());
    }
}

#[test]
fn rejects_incompatible_images_and_dynamic_loading() {
    for (at, value) in [
        (0, 0),
        (4, 1),
        (5, 2),
        (6, 2),
        (16, 3),
        (18, 3),
        (20, 0),
        (52, 0),
        (54, 55),
        (56, 65),
        (64, 2),
        (64, 3),
        (64, 7),
    ] {
        let mut b = image();
        b[at] = value;
        assert!(parse(&b).is_err(), "offset {at}");
    }
}

#[test]
fn validates_alignment_and_lengths() {
    for (at, value, expected) in [(112, 3, Format), (72, 255, Format), (104, 0, Bounds)] {
        let mut b = image();
        word(&mut b, at, value);
        assert_eq!(parse(&b).unwrap_err(), expected);
    }
}

#[test]
fn accepts_large_files_segments_and_header_tables() {
    let mut b = image();
    b.resize(300 * 1024, 0);
    word(&mut b, 104, 32 << 20);
    assert_eq!(parse(&b).unwrap().segments[0].size, 32 << 20);
    b[56] = 80;
    word(&mut b, 72, 4096 + 256);
    b[256] = 0;
    b[4096 + 256] = 0xc3;
    assert!(parse(&b).is_ok());
}

#[test]
fn rejects_kernel_null_and_stack_mappings() {
    for base in [
        0,
        0xffff_ffff_8000_0000,
        elf::STACK_TOP - elf::STACK_SIZE - 4096,
        elf::STACK_TOP,
    ] {
        let mut b = image();
        word(&mut b, 80, base + 256);
        word(&mut b, 24, base + 256);
        assert_eq!(parse(&b).unwrap_err(), Bounds);
    }
}

#[test]
fn checks_entry_permissions_and_executable_stack() {
    for (flags, expected) in [(7, Permissions), (1, Permissions), (6, Entry)] {
        let mut b = image();
        b[68] = flags;
        assert_eq!(parse(&b).unwrap_err(), expected);
    }
    let mut b = image();
    word(&mut b, 24, 0x40101); // entry falls in BSS
    assert_eq!(parse(&b).unwrap_err(), Entry);
    let mut b = image();
    b[56] = 2;
    b[120..124].copy_from_slice(&0x6474e551_u32.to_le_bytes());
    b[124] = 7;
    assert_eq!(parse(&b).unwrap_err(), Permissions);
}

#[test]
fn rejects_disjoint_segments_sharing_a_page() {
    let mut b = image();
    b[56] = 2;
    b.copy_within(64..120, 120);
    word(&mut b, 136, 0x40200);
    word(&mut b, 168, 1);
    b[124] = 6;
    assert_eq!(parse(&b).unwrap_err(), Overlap);
}
