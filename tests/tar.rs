// SPDX-License-Identifier: GPL-3.0-only
extern crate alloc;
#[path = "../kernel/src/tar.rs"]
mod tar;
use tar::{parse, EntryKind::*, Error::*};

fn make_header(prefix: &str, name: &str, kind: u8, size: usize) -> [u8; 512] {
    let mut h = [0u8; 512];
    h[..name.len()].copy_from_slice(name.as_bytes());
    h[100..108].copy_from_slice(b"0000644\0");
    h[108..116].copy_from_slice(b"0000000\0");
    h[116..124].copy_from_slice(b"0000000\0");
    let size_str = format!("{size:011o}\0");
    h[124..136].copy_from_slice(size_str.as_bytes());
    h[136..148].copy_from_slice(b"00000000000\0");
    h[148..156].fill(b' ');
    h[156] = kind;
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    h[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
    let sum: usize = h.iter().map(|&b| b as usize).sum();
    let chk = format!("{sum:06o}\0 ");
    h[148..156].copy_from_slice(chk.as_bytes());
    h
}

fn push_entry(archive: &mut Vec<u8>, prefix: &str, name: &str, kind: u8, data: &[u8]) {
    archive.extend_from_slice(&make_header(prefix, name, kind, data.len()));
    archive.extend_from_slice(data);
    let rem = data.len() % 512;
    if rem != 0 {
        archive.resize(archive.len() + (512 - rem), 0);
    }
}

fn finish(archive: &mut Vec<u8>) {
    archive.resize(archive.len() + 1024, 0);
}

#[test]
fn parses_files_directories_prefixes_and_dot_root() {
    let mut archive = Vec::new();
    push_entry(&mut archive, "", "./", b'5', &[]);
    push_entry(&mut archive, "", "./apps/", b'5', &[]);
    push_entry(&mut archive, "", "./init", b'0', b"ELF_INIT");
    push_entry(&mut archive, "apps", "sh", 0, &[0xab; 513]);
    finish(&mut archive);

    let entries = parse(&archive).unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].path, "/apps");
    assert_eq!(entries[0].kind, Dir);
    assert!(entries[0].data.is_empty());
    assert_eq!(entries[1].path, "/init");
    assert_eq!(entries[1].kind, File);
    assert_eq!(entries[1].data, b"ELF_INIT");
    assert_eq!(entries[2].path, "/apps/sh");
    assert_eq!(entries[2].kind, File);
    assert_eq!(entries[2].data.len(), 513);
    assert!(entries[2].data.iter().all(|&b| b == 0xab));
}

#[test]
fn rejects_bad_magic_and_checksum() {
    let mut archive = Vec::new();
    push_entry(&mut archive, "", "init", b'0', b"ok");
    finish(&mut archive);

    let mut bad_chk = archive.clone();
    bad_chk[0] = b'x';
    assert_eq!(parse(&bad_chk), Err(Checksum));

    let mut bad_magic = archive.clone();
    bad_magic[257..263].copy_from_slice(b"nope!!\0"[..6].as_ref());
    assert_eq!(parse(&bad_magic), Err(Format));
}

#[test]
fn rejects_traversal_unsupported_types_and_truncations() {
    let mut traversal = Vec::new();
    push_entry(&mut traversal, "", "../escape", b'0', b"bad");
    finish(&mut traversal);
    assert_eq!(parse(&traversal), Err(Path));

    let mut symlink = Vec::new();
    push_entry(&mut symlink, "", "link", b'2', &[]);
    finish(&mut symlink);
    assert_eq!(parse(&symlink), Err(Unsupported));

    let mut truncated = Vec::new();
    push_entry(&mut truncated, "", "init", b'0', b"hello");
    truncated.truncate(512 + 3);
    assert_eq!(parse(&truncated), Err(Bounds));
}

#[test]
fn parses_empty_archive_and_zero_byte_files() {
    let empty = vec![0u8; 1024];
    assert_eq!(parse(&empty).unwrap().len(), 0);

    let mut archive = Vec::new();
    push_entry(&mut archive, "", "empty.txt", b'0', &[]);
    finish(&mut archive);
    let entries = parse(&archive).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].path, "/empty.txt");
    assert_eq!(entries[0].kind, File);
    assert!(entries[0].data.is_empty());
}
