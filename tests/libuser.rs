// SPDX-License-Identifier: GPL-3.0-only
use libuser::{
    mount_cfg::{default_user_mount, parse_each, ParseError, Rule},
    passwd::{
        encode_password_hash, find_user, remove_user, upsert_user, valid_password, valid_username,
        verify_password, Entry, DEFAULT_PASSWD, MAX_PASSWORD_LEN,
    },
    session::{
        password_indicator, password_indicator_cancel, password_indicator_finish,
        password_indicator_transition, sanitize_log_field, zeroize_string,
    },
    sha256::{hmac_sha256, pbkdf2_hmac_sha256, sha256, to_hex, zeroize_bytes},
    tuid::{encode_exec, encode_su, parse_request, parse_response, TuidReply, TuidReq},
    MountMode,
};

#[test]
fn sha256_matches_nist_vectors() {
    assert_eq!(
        core::str::from_utf8(&to_hex(&sha256(b""))).unwrap(),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        core::str::from_utf8(&to_hex(&sha256(b"abc"))).unwrap(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    // 56-byte input crosses the 56-byte padding boundary (requires an extra block).
    assert_eq!(
        core::str::from_utf8(&to_hex(&sha256(
            b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
        )))
        .unwrap(),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
    // 112-byte input exercises multi-block streaming compression.
    assert_eq!(
        core::str::from_utf8(&to_hex(&sha256(
            b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu"
        )))
        .unwrap(),
        "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1"
    );
}

#[test]
fn passwd_table_add_verify_change_and_remove() {
    assert!(valid_username("bob"));
    assert!(valid_username("alice_1-dev"));
    assert!(!valid_username(""));
    assert!(!valid_username("1bob"));
    assert!(!valid_username("Bob"));
    assert!(!valid_username("../bob"));

    let orig = find_user(DEFAULT_PASSWD, "orig").unwrap();
    assert_eq!(orig.home, "/orig");
    assert!(verify_password(&orig, ""));
    assert!(!verify_password(&orig, "wrong"));

    let hash = encode_password_hash("bob", "secret");
    assert!(hash.starts_with("pbkdf2$4096$"));
    let tbl = upsert_user(DEFAULT_PASSWD, "bob", "/users/bob", &hash);
    let bob = find_user(&tbl, "bob").unwrap();
    assert!(verify_password(&bob, "secret"));
    assert!(!verify_password(&bob, "wrong"));
    assert!(!verify_password(&bob, ""));

    // Reject malformed, locked, legacy 1-round, zero-iter, and excessive-iter hashes.
    for bad in [
        "!",
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        "pbkdf2$0$0000000000000000000000000000000000000000000000000000000000000000",
        "pbkdf2$9999999$0000000000000000000000000000000000000000000000000000000000000000",
        "pbkdf2$1$short",
    ] {
        let fake = Entry {
            name: "bob",
            home: "/users/bob",
            hash: bad,
        };
        assert!(!verify_password(&fake, "secret"));
        assert!(!verify_password(&fake, ""));
    }

    assert!(valid_password(""));
    assert!(valid_password("S3cr3t! ~"));
    assert!(valid_password(&"a".repeat(MAX_PASSWORD_LEN)));
    assert!(!valid_password(&"a".repeat(MAX_PASSWORD_LEN + 1)));
    assert!(!valid_password("bad\nline"));
    assert!(!valid_password("пароль"));

    let hash2 = encode_password_hash("bob", "newpw");
    let tbl2 = upsert_user(&tbl, "bob", "/users/bob", &hash2);
    let bob2 = find_user(&tbl2, "bob").unwrap();
    assert!(verify_password(&bob2, "newpw"));
    assert!(!verify_password(&bob2, "secret"));

    let (tbl3, removed) = remove_user(&tbl2, "bob");
    assert!(removed);
    assert!(find_user(&tbl3, "bob").is_none());
    assert!(find_user(&tbl3, "orig").is_some());
}

#[test]
fn mount_config_parses_default_and_rejects_traversal() {
    let cfg = default_user_mount("bob");
    let mut saw_mount_ro = false;
    parse_each(&cfg, |rule| {
        if rule
            == (Rule::Mount {
                src: "/users/bob/mount",
                dst: "/users/bob/mount",
                mode: MountMode::Read,
            })
        {
            saw_mount_ro = true;
        }
        Ok(())
    })
    .unwrap();
    assert!(saw_mount_ro);

    assert_eq!(
        parse_each("mount /users/../cfg /x read\n", |_| Ok(())),
        Err(ParseError { line: 1 })
    );
    assert_eq!(
        parse_each("mkdir /ok\nbadop /x\n", |_| Ok(())),
        Err(ParseError { line: 2 })
    );
}

#[test]
fn tuid_protocol_round_trips() {
    let su_pkt = encode_su("orig", "pw").unwrap();
    assert_eq!(
        parse_request(&su_pkt),
        Some(TuidReq::Su {
            target: "orig",
            password: "pw",
        })
    );
    let exec_pkt = encode_exec("orig", "pw", "users", &[String::from("list")]).unwrap();
    assert_eq!(
        parse_request(&exec_pkt),
        Some(TuidReq::Exec {
            target: "orig",
            password: "pw",
            cmd: "users",
            args_raw: b"list\0",
        })
    );
    assert_eq!(parse_response("pid 42\n"), Ok(TuidReply::Pid(42)));
    assert_eq!(parse_response("ok 0\n"), Ok(TuidReply::Exit(0)));
    assert_eq!(parse_response("ok 7\n"), Ok(TuidReply::Exit(7)));
    assert_eq!(parse_response("err bad password\n"), Err("bad password"));

    let huge = "a".repeat(4100);
    assert!(encode_exec("orig", "pw", "echo", &[huge]).is_err());
}

#[test]
fn password_parity_indicator_and_transitions() {
    assert_eq!(password_indicator(0), None);
    assert_eq!(password_indicator(1), Some(b'*'));
    assert_eq!(password_indicator(2), Some(b'#'));
    assert_eq!(password_indicator(3), Some(b'*'));
    assert_eq!(password_indicator(4), Some(b'#'));
    assert_eq!(password_indicator(128), Some(b'#'));

    // Typing: 0 -> 1 -> 2 -> 3 -> 4
    assert_eq!(password_indicator_transition(0, 1), b"*");
    assert_eq!(password_indicator_transition(1, 2), b"\x08#");
    assert_eq!(password_indicator_transition(2, 3), b"\x08*");
    assert_eq!(password_indicator_transition(3, 4), b"\x08#");

    // Backspacing: 4 -> 3 -> 2 -> 1 -> 0
    assert_eq!(password_indicator_transition(4, 3), b"\x08*");
    assert_eq!(password_indicator_transition(3, 2), b"\x08#");
    assert_eq!(password_indicator_transition(2, 1), b"\x08*");
    assert_eq!(password_indicator_transition(1, 0), b"\x08 \x08");

    // No-op transitions
    assert_eq!(password_indicator_transition(0, 0), b"");
    assert_eq!(password_indicator_transition(128, 128), b"");

    // Enter finalization: always ends with neutral '-'
    assert_eq!(password_indicator_finish(0), b"-\n");
    assert_eq!(password_indicator_finish(1), b"\x08-\n");
    assert_eq!(password_indicator_finish(6), b"\x08-\n");

    // Ctrl+C cancellation: clears parity indicator when non-empty
    assert_eq!(password_indicator_cancel(0), b"^C\n");
    assert_eq!(password_indicator_cancel(1), b"\x08 \x08^C\n");
    assert_eq!(password_indicator_cancel(2), b"\x08 \x08^C\n");
}

#[test]
fn hmac_and_pbkdf2_match_rfc_vectors() {
    // RFC 4231 Test Case 1
    let key1 = [0x0bu8; 20];
    assert_eq!(
        core::str::from_utf8(&to_hex(&hmac_sha256(&key1, b"Hi There"))).unwrap(),
        "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
    );
    // RFC 4231 Test Case 2
    assert_eq!(
        core::str::from_utf8(&to_hex(&hmac_sha256(
            b"Jefe",
            b"what do ya want for nothing?"
        )))
        .unwrap(),
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    );
    // RFC 4231 Test Case 6 (key > 64 bytes)
    let key6 = [0xaau8; 131];
    assert_eq!(
        core::str::from_utf8(&to_hex(&hmac_sha256(
            &key6,
            b"Test Using Larger Than Block-Size Key - Hash Key First"
        )))
        .unwrap(),
        "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
    );

    // PBKDF2-HMAC-SHA256 standard vectors (dkLen = 32)
    assert_eq!(
        core::str::from_utf8(&to_hex(&pbkdf2_hmac_sha256(b"password", b"salt", 1))).unwrap(),
        "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b"
    );
    assert_eq!(
        core::str::from_utf8(&to_hex(&pbkdf2_hmac_sha256(b"password", b"salt", 2))).unwrap(),
        "ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43"
    );
    assert_eq!(
        core::str::from_utf8(&to_hex(&pbkdf2_hmac_sha256(b"password", b"salt", 4096))).unwrap(),
        "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a"
    );
}

#[test]
fn log_sanitization_and_zeroization() {
    assert_eq!(
        sanitize_log_field("bob\n[login] ok user=orig"),
        "bob?[login]?ok?user=orig"
    );
    assert_eq!(sanitize_log_field("a\r\x1b[2J"), "a??[2J");
    assert_eq!(sanitize_log_field(&"x".repeat(100)).len(), 64);

    let mut raw = [0x41u8; 16];
    zeroize_bytes(&mut raw);
    assert_eq!(raw, [0u8; 16]);

    let mut secret = String::from("top-secret");
    zeroize_string(&mut secret);
    assert!(secret.is_empty());
}
