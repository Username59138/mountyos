// SPDX-License-Identifier: GPL-3.0-only
extern crate alloc;
#[path = "../kernel/src/vfs/mod.rs"]
mod vfs;

use vfs::{Error::*, Kind::*, Mode::*, Namespace, Stat};

fn put(ns: &Namespace, path: &str, data: &[u8]) {
    ns.create(path, File).unwrap();
    assert_eq!(ns.open(path).unwrap().write(data), Ok(data.len()));
}

fn get(ns: &Namespace, path: &str) -> Vec<u8> {
    let mut bytes = vec![0; ns.stat(path).unwrap().size];
    assert_eq!(ns.open(path).unwrap().read(&mut bytes), Ok(bytes.len()));
    bytes
}

#[test]
fn files_dirs_and_offsets() {
    let ns = Namespace::new();
    assert!(ns.open("/").unwrap().readdir().unwrap().is_empty());
    ns.create("/doc", Dir).unwrap();
    put(&ns, "/doc/текст", b"01234");
    let mut fd = ns.open("/doc/текст").unwrap();
    let mut buf = [0; 2];
    assert_eq!(fd.read(&mut buf), Ok(2));
    assert_eq!(&buf, b"01");
    assert_eq!(fd.write(b"XY"), Ok(2));
    assert_eq!(fd.read(&mut buf), Ok(1));
    assert_eq!(buf[0], b'4');
    assert_eq!(fd.read(&mut buf), Ok(0));
    assert_eq!(get(&ns, "/doc/текст"), b"01XY4");
    assert_eq!(
        ns.stat("/doc/текст"),
        Ok(Stat {
            kind: File,
            mode: Write,
            size: 5
        })
    );
    assert_eq!(ns.create("/doc", Dir), Err(Exists));
    assert_eq!(fd.readdir(), Err(NotDir));
    assert_eq!(ns.open("/doc").unwrap().read(&mut buf), Err(IsDir));
    assert_eq!(ns.remove("/doc"), Err(NotEmpty));
    assert_eq!(ns.create("/absent/x", File), Err(NotFound));
    assert_eq!(ns.create("/doc/текст/x", Dir), Err(NotDir));
    ns.remove("/doc/текст").unwrap();
    ns.remove("/doc").unwrap();
}

#[test]
fn no_ambiguous_paths_or_prefix_matches() {
    let fs = Namespace::new();
    for path in ["", ".", "a", "/.", "/a/..", "/a//b", "//", "/a/", "/a\0b"] {
        assert_eq!(fs.create(path, File), Err(Invalid));
    }
    assert_eq!(fs.create(&format!("/{}", "x".repeat(256)), Dir), Err(Limit));
    fs.create("/a", Dir).unwrap();
    fs.create("/ab", Dir).unwrap();
    fs.mount(&fs, "/a", "/r", Read).unwrap();
    put(&fs, "/rr", b"ok");
    fs.unmount("/a").unwrap();
    assert_eq!(fs.stat("/r"), Err(NotFound));
    assert!(fs.stat("/ab").is_ok());
}

#[test]
fn all_nine_delegations() {
    for parent in [Read, Write, Ram] {
        for child in [Read, Write, Ram] {
            let (fs, a, b) = (Namespace::new(), Namespace::new(), Namespace::new());
            put(&fs, "/f", b"xyz");
            fs.mount(&a, "/", "/a", parent).unwrap();
            let mount = a.mount(&b, "/a", "/b", child);
            if parent == Read && child == Write {
                assert_eq!(mount, Err(Access));
                assert_eq!(b.stat("/b"), Err(NotFound));
                continue;
            }
            mount.unwrap();
            assert_eq!(b.stat("/b/f").unwrap().mode, child);
            let mut fd = b.open("/b/f").unwrap();
            if child == Read {
                assert_eq!(fd.write(b"B"), Err(Access));
                assert_eq!(b.remove("/b/f"), Err(Access));
                assert_eq!(b.create("/b/g", File), Err(Access));
            } else {
                fd.write(b"B").unwrap();
                assert_eq!(get(&b, "/b/f"), b"Byz");
            }
            assert_eq!(
                get(&a, "/a/f"),
                if child == Write { b"Byz" } else { b"xyz" }
            );
            assert_eq!(
                get(&fs, "/f"),
                if parent == Write && child == Write {
                    b"Byz"
                } else {
                    b"xyz"
                }
            );
        }
    }
}

#[test]
fn merged_listing_and_opaque_replacement() {
    let (fs, view) = (Namespace::new(), Namespace::new());
    put(&fs, "/a", b"old");
    put(&fs, "/b", b"hidden");
    fs.mount(&view, "/", "/", Ram).unwrap();
    view.open("/a").unwrap().write(b"new").unwrap();
    view.remove("/b").unwrap();
    put(&view, "/c", b"added");
    assert_eq!(view.open("/").unwrap().readdir().unwrap(), ["a", "c"]);
    view.create("/b", Dir).unwrap();
    put(&view, "/b/local", b"new");
    assert_eq!(view.open("/b").unwrap().readdir().unwrap(), ["local"]);
    assert_eq!(get(&fs, "/a"), b"old");
    assert_eq!(get(&fs, "/b"), b"hidden");
    assert_eq!(fs.stat("/c"), Err(NotFound));
}

#[test]
fn masks_are_local_and_survive_recreation() {
    let fs = Namespace::new();
    fs.create("/d", Dir).unwrap();
    put(&fs, "/d/key", b"private");
    let a = fs.clone_ns().unwrap();
    let b = fs.clone_ns().unwrap();
    a.unmount("/d").unwrap();
    assert_eq!(a.stat("/d/key"), Err(NotFound));
    a.create("/d", Dir).unwrap();
    assert!(a.open("/d").unwrap().readdir().unwrap().is_empty());
    put(&a, "/d/key", b"local");
    assert_eq!(get(&b, "/d/key"), b"private");
    a.remove("/d/key").unwrap();
    assert_eq!(a.stat("/d/key"), Err(NotFound));
    assert_eq!(get(&fs, "/d/key"), b"private");
    b.restrict("/").unwrap();
    b.unmount("/d/key").unwrap();
    assert_eq!(b.create("/d/key", File), Err(Access));
}

#[test]
fn revoke_through_clones_and_renamed_subtrees() {
    let (alice, public, first, last) = (
        Namespace::new(),
        Namespace::new(),
        Namespace::new(),
        Namespace::new(),
    );
    alice.create("/.ssh", Dir).unwrap();
    put(&alice, "/.ssh/key", b"alice");
    alice.mount(&public, "/", "/alice", Write).unwrap();
    let bob = public.clone_ns().unwrap();
    bob.mount(&first, "/alice/.ssh", "/saved", Write).unwrap();
    last.create("/secret", Dir).unwrap();
    first.mount(&last, "/saved", "/secret/saved", Read).unwrap();
    let mut old = last.open("/secret/saved/key").unwrap();
    public.unmount("/alice/.ssh").unwrap();
    assert_eq!(first.stat("/saved"), Err(NotFound));
    assert_eq!(last.stat("/secret/saved/key"), Err(NotFound));
    assert_eq!(old.read(&mut [0; 1]), Err(Access));
    assert!(last.open("/secret").unwrap().readdir().unwrap().is_empty());
    public.create("/alice/.ssh", Dir).unwrap();
    assert_eq!(first.stat("/saved"), Err(NotFound));
    assert_eq!(get(&alice, "/.ssh/key"), b"alice");
}

#[test]
fn downgrade_direct_writes_preserve_ram_writes() {
    let (fs, publisher, ram, writer) = (
        Namespace::new(),
        Namespace::new(),
        Namespace::new(),
        Namespace::new(),
    );
    put(&fs, "/f", b"abc");
    fs.mount(&publisher, "/f", "/pub", Write).unwrap();
    let direct = publisher.clone_ns().unwrap();
    let mut fd = direct.open("/pub").unwrap();
    publisher.mount(&ram, "/pub", "/ram", Ram).unwrap();
    ram.mount(&writer, "/ram", "/out", Write).unwrap();
    publisher.restrict("/pub").unwrap();
    assert_eq!(fd.write(b"x"), Err(Access));
    assert_eq!(fd.read(&mut [0; 1]), Ok(1));
    assert_eq!(direct.mount(&ram, "/pub", "/other", Write), Err(Access));
    writer.open("/out").unwrap().write(b"y").unwrap();
    assert_eq!(get(&ram, "/ram"), b"ybc");
    assert_eq!(get(&fs, "/f"), b"abc");
    publisher.unmount("/pub").unwrap();
    assert_eq!(direct.stat("/pub"), Err(NotFound));
}

#[test]
fn stale_descriptor_never_redirects() {
    let fs = Namespace::new();
    put(&fs, "/f", b"old");
    let mut stale = fs.open("/f").unwrap();
    fs.remove("/f").unwrap();
    put(&fs, "/f", b"new");
    assert_eq!(stale.write(b"!"), Err(Access));
    assert_eq!(stale.read(&mut [0; 1]), Err(Access));
    assert_eq!(get(&fs, "/f"), b"new");
}

#[test]
fn nested_mounts_preserve_boundaries() {
    let (fs, from, to) = (Namespace::new(), Namespace::new(), Namespace::new());
    put(&fs, "/real", b"real");
    put(&from, "/covered", b"private");
    fs.mount(&from, "/real", "/covered", Read).unwrap();
    assert_eq!(from.mount(&to, "/", "/bad", Write), Err(Access));
    assert_eq!(to.stat("/bad"), Err(NotFound));
    from.mount(&to, "/", "/tree", Read).unwrap();
    assert_eq!(get(&to, "/tree/covered"), b"real");
    assert_eq!(to.unmount("/tree"), Err(Busy));
    from.unmount("/covered").unwrap();
    assert_eq!(to.stat("/tree/covered"), Err(NotFound));
    assert_eq!(from.stat("/covered"), Err(NotFound));
}

#[test]
fn masked_child_does_not_make_the_source_directory_empty() {
    let source = Namespace::new();
    source.create("/d", Dir).unwrap();
    put(&source, "/d/key", b"hidden");
    let view = source.clone_ns().unwrap();
    view.unmount("/d/key").unwrap();
    assert!(view.open("/d").unwrap().readdir().unwrap().is_empty());
    assert_eq!(view.remove("/d"), Err(NotEmpty));
    assert_eq!(get(&source, "/d/key"), b"hidden");
}

#[test]
fn replacing_a_mount_revokes_old_handles_even_for_the_same_file() {
    let (source, view) = (Namespace::new(), Namespace::new());
    put(&source, "/f", b"data");
    source.mount(&view, "/f", "/alias", Read).unwrap();
    let mut stale = view.open("/alias").unwrap();
    view.unmount("/alias").unwrap();
    source.mount(&view, "/f", "/alias", Write).unwrap();
    assert_eq!(stale.write(b"x"), Err(Access));
    assert_eq!(stale.read(&mut [0; 1]), Err(Access));
    assert_eq!(get(&view, "/alias"), b"data");
}

#[test]
fn shared_whiteouts_and_separate_upper_layer() {
    let (fs, ram, writer, private) = (
        Namespace::new(),
        Namespace::new(),
        Namespace::new(),
        Namespace::new(),
    );
    put(&fs, "/f", b"base");
    fs.mount(&ram, "/", "/", Ram).unwrap();
    ram.mount(&writer, "/", "/", Write).unwrap();
    ram.mount(&private, "/", "/", Ram).unwrap();
    private.open("/f").unwrap().write(b"mine").unwrap();
    writer.remove("/f").unwrap();
    assert_eq!(ram.stat("/f"), Err(NotFound));
    put(&ram, "/f", b"replacement");
    assert_eq!(get(&writer, "/f"), b"replacement");
    assert_eq!(get(&private, "/f"), b"mine");
    assert_eq!(get(&fs, "/f"), b"base");
}

#[test]
fn bounded_chains_and_self_mounts() {
    let fs = Namespace::new();
    put(&fs, "/f", b"base");
    fs.mount(&fs, "/f", "/a", Write).unwrap();
    assert_eq!(get(&fs, "/a"), b"base");
    let mut next = fs.clone_ns().unwrap();
    for _ in 0..32 {
        match next.clone_ns() {
            Ok(ns) => next = ns,
            Err(Limit) => {
                assert_eq!(get(&next, "/a"), b"base");
                return;
            }
            Err(other) => panic!("unexpected error {other:?}"),
        }
    }
    panic!("unbounded delegation");
}

#[test]
fn cross_namespace_self_cover_is_atomic() {
    let (a, b) = (Namespace::new(), Namespace::new());
    a.create("/dir", Dir).unwrap();
    put(&a, "/dir/f", b"data");
    a.mount(&b, "/dir", "/export", Write).unwrap();
    assert_eq!(b.mount(&a, "/export/f", "/dir", Read), Err(Busy));
    assert_eq!(get(&a, "/dir/f"), b"data");
    assert_eq!(get(&b, "/export/f"), b"data");
}

#[test]
fn nsfs_factories_have_no_stat_side_effects_and_ids_are_local() {
    let owner = Namespace::bootstrap();
    let other = Namespace::bootstrap();
    assert_eq!(owner.open("/").unwrap().readdir().unwrap(), ["ns"]);
    assert_eq!(owner.stat("/ns/new").unwrap().kind, File);
    assert_eq!(owner.stat("/ns/clone").unwrap().kind, File);
    assert_eq!(
        owner.open("/ns").unwrap().readdir().unwrap(),
        ["clone", "new", "self"]
    );
    let mut child = owner.open("/ns/new").unwrap();
    let mut byte = [0];
    for c in b"1\n" {
        assert_eq!(child.read(&mut byte), Ok(1));
        assert_eq!(byte[0], *c);
    }
    assert_eq!(child.read(&mut byte), Ok(0));
    assert_eq!(
        owner.open("/ns/1").unwrap().readdir().unwrap(),
        ["ctl", "mounts", "status"]
    );
    assert_eq!(get(&owner, "/ns/1/mounts"), b"/\tw=1\n");
    assert_eq!(get(&owner, "/ns/1/status"), b"id 1\nmounts 1\n");
    assert_eq!(get(&owner, "/ns/self/status"), b"id self\nmounts 2\n");
    for path in ["/ns/01", "/ns/+1", "/ns/0", "/ns/1/root", "/ns/2/ctl"] {
        assert_eq!(owner.stat(path), Err(NotFound));
    }
    assert_eq!(other.stat("/ns/1/ctl"), Err(NotFound));
    let clone = owner.clone_ns().unwrap();
    assert_eq!(clone.stat("/ns/1"), Err(NotFound));
    let _local = clone.open("/ns/clone").unwrap();
    assert_eq!(get(&clone, "/ns/1/mounts"), b"/\tw=1\n/ns\tw=1\n");
    assert_eq!(get(&owner, "/ns/1/mounts"), b"/\tw=1\n");
    assert_eq!(other.stat("/ns/1"), Err(NotFound));
}

#[test]
fn nsfs_control_lifetime_and_no_id_reuse() {
    let owner = Namespace::bootstrap();
    let first = owner.open("/ns/new").unwrap();
    let mut second = owner.open("/ns/1/ctl").unwrap();
    let mut status = owner.open("/ns/1/status").unwrap();
    drop(first);
    second.write(b"mount /ns /admin 0\n").unwrap();
    assert_eq!(get(&owner, "/ns/1/mounts"), b"/\tw=1\n/admin\tw=0\n");
    drop(second);
    assert_eq!(owner.stat("/ns/1"), Err(NotFound));
    let _next = owner.open("/ns/new").unwrap();
    assert_eq!(status.read(&mut [0; 16]), Err(NotFound));
    assert_eq!(
        owner.open("/ns").unwrap().readdir().unwrap(),
        ["2", "clone", "new", "self"]
    );
}

#[test]
fn nsfs_commands_apply_to_the_child_and_use_the_callers_access() {
    let owner = Namespace::bootstrap();
    put(&owner, "/a file", b"data");
    owner.mount(&owner, "/a file", "/ro", Read).unwrap();
    let mut ctl = owner.open("/ns/new").unwrap();
    assert_eq!(ctl.write(b"mount /ro /bad 1"), Err(Access));
    ctl.write(b"mount /ro /cow 2").unwrap();
    ctl.write(b"mount\t/a file\t/copy here\t1\n").unwrap();
    assert_eq!(
        get(&owner, "/ns/1/mounts"),
        b"/\tw=1\n/copy here\tw=1\n/cow\tw=2\n"
    );
    ctl.write(b"restrict\t/copy here\t0").unwrap();
    ctl.write(b"unmount /cow").unwrap();
    assert_eq!(get(&owner, "/ns/1/mounts"), b"/\tw=1\n/copy here\tw=0\n");
    assert_eq!(owner.stat("/copy here"), Err(NotFound));
    assert_eq!(owner.stat("/a file").unwrap().mode, Write);
    owner.unmount("/a file").unwrap();
    assert_eq!(get(&owner, "/ns/1/mounts"), b"/\tw=1\n");
}

#[test]
fn nsfs_rejects_malformed_or_batched_commands_without_mutation() {
    let ns = Namespace::bootstrap();
    let mut ctl = ns.open("/ns/self/ctl").unwrap();
    let before = get(&ns, "/ns/self/mounts");
    for cmd in [
        &b""[..],
        b"restrict /ns 1",
        b"unmount /ns\nunmount /",
        b"unmount /ns extra",
        b"mount /ns /x 3",
        b"mount /ns /x 1 extra",
        b"unmount /ns\0",
        b"\xff",
        b"unknown",
    ] {
        assert_eq!(ctl.write(cmd), Err(Invalid));
    }
    assert_eq!(get(&ns, "/ns/self/mounts"), before);
    assert_eq!(ns.create("/ns/fake", File), Err(Access));
    assert_eq!(ns.remove("/ns/new"), Err(Access));
    assert_eq!(ns.mount(&ns, "/ns", "/ns/fake", Write), Err(Access));
    assert_eq!(ns.open("/ns/self/mounts").unwrap().write(b"x"), Err(Access));
    assert_eq!(ns.open("/ns/self/status").unwrap().write(b"x"), Err(Access));
}

#[test]
fn nsfs_delegation_is_contextual_and_revocable() {
    let (parent, child) = (Namespace::bootstrap(), Namespace::new());
    let _parent_only = parent.open("/ns/new").unwrap();
    assert_eq!(child.stat("/ns"), Err(NotFound));
    assert_eq!(parent.mount(&child, "/ns", "/unsafe", Ram), Err(Access));
    assert_eq!(
        parent.mount(&child, "/ns/1/ctl", "/control", Write),
        Err(Access)
    );
    parent.mount(&child, "/ns", "/admin", Write).unwrap();
    assert_eq!(child.stat("/admin/1"), Err(NotFound));
    assert_eq!(get(&child, "/admin/self/mounts"), b"/\tw=1\n/admin\tw=1\n");
    let mut ctl = child.open("/admin/self/ctl").unwrap();
    let mut factory = child.open("/admin/new").unwrap();
    parent.restrict("/ns").unwrap();
    assert_eq!(ctl.write(b"unmount /admin"), Err(Access));
    assert_eq!(factory.write(b"restrict / 0"), Err(Access));
    assert!(matches!(child.open("/admin/clone"), Err(Access)));
    assert!(matches!(child.open("/admin/new"), Err(Access)));
    assert_eq!(get(&child, "/admin/self/mounts"), b"/\tw=1\n/admin\tw=0\n");
    parent.unmount("/ns").unwrap();
    assert_eq!(child.stat("/admin"), Err(NotFound));
    assert_eq!(ctl.read(&mut [0; 8]), Err(Access));
    assert_eq!(factory.write(b"unmount /"), Err(Access));
}

#[test]
fn nsfs_clone_self_can_drop_control_without_affecting_parent() {
    let parent = Namespace::bootstrap();
    let mut cloned = parent.open("/ns/clone").unwrap();
    assert_eq!(get(&parent, "/ns/1/mounts"), b"/\tw=1\n/ns\tw=1\n");
    cloned.write(b"unmount /ns").unwrap();
    assert_eq!(get(&parent, "/ns/1/mounts"), b"/\tw=1\n");
    let mut self_ctl = parent.open("/ns/self/ctl").unwrap();
    self_ctl.write(b"unmount /ns\n").unwrap();
    assert_eq!(parent.stat("/ns"), Err(NotFound));
    assert_eq!(cloned.write(b"restrict / 0"), Err(Access));
    assert_eq!(self_ctl.write(b"restrict / 0"), Err(Access));
    assert!(parent.open("/").unwrap().readdir().unwrap().is_empty());
}

#[test]
fn self_binding_shares_live_mounts_but_not_child_controls() {
    let owner = Namespace::bootstrap();
    put(&owner, "/file", b"bytes");
    let _private = owner.open("/ns/new").unwrap();
    let peer = owner
        .open("/ns/self/ctl")
        .unwrap()
        .bind_namespace()
        .unwrap();
    assert_eq!(peer.stat("/ns/1"), Err(NotFound));
    let _other = peer.open("/ns/clone").unwrap();
    assert_eq!(get(&owner, "/ns/1/mounts"), b"/\tw=1\n");
    assert_eq!(get(&peer, "/ns/1/mounts"), b"/\tw=1\n/ns\tw=1\n");

    owner.mount(&owner, "/file", "/alias", Write).unwrap();
    let mut fd = peer.open("/alias").unwrap();
    peer.restrict("/alias").unwrap();
    assert_eq!(owner.stat("/alias").unwrap().mode, Read);
    assert_eq!(fd.write(b"x"), Err(Access));
    owner.unmount("/alias").unwrap();
    assert_eq!(fd.read(&mut [0]), Err(Access));
    assert_eq!(peer.stat("/alias"), Err(NotFound));
    peer.unmount("/file").unwrap();
    assert_eq!(owner.stat("/file"), Err(NotFound));
}

#[test]
fn repeated_bindings_keep_the_table_after_control_close() {
    let owner = Namespace::bootstrap();
    put(&owner, "/file", b"original");
    let mut ctl = owner.open("/ns/new").unwrap();
    let a = ctl.bind_namespace().unwrap();
    let b = owner.open("/ns/1/ctl").unwrap().bind_namespace().unwrap();
    ctl.write(b"mount /file /work 2").unwrap();
    drop(ctl);
    assert_eq!(owner.stat("/ns/1"), Err(NotFound));
    a.open("/work").unwrap().write(b"modified").unwrap();
    drop(a);
    assert_eq!(get(&b, "/work"), b"modified");
    assert_eq!(get(&owner, "/file"), b"original");
    owner.unmount("/file").unwrap();
    assert_eq!(b.stat("/work"), Err(NotFound));
}

#[test]
fn explicit_clone_has_its_own_table_and_preserves_source_revocation() {
    let owner = Namespace::bootstrap();
    put(&owner, "/file", b"data");
    owner.mount(&owner, "/file", "/shared", Write).unwrap();
    let ctl = owner.open("/ns/clone").unwrap();
    let a = ctl.bind_namespace().unwrap();
    let b = ctl.bind_namespace().unwrap();
    owner.mount(&owner, "/file", "/later", Read).unwrap();
    assert_eq!(a.stat("/later"), Err(NotFound));
    a.mount(&a, "/shared", "/local", Write).unwrap();
    assert_eq!(get(&b, "/local"), b"data");
    assert_eq!(owner.stat("/local"), Err(NotFound));
    owner.restrict("/shared").unwrap();
    assert_eq!(b.stat("/local").unwrap().mode, Read);
    owner.unmount("/shared").unwrap();
    assert_eq!(a.stat("/shared"), Err(NotFound));
    assert_eq!(b.stat("/local"), Err(NotFound));
}

#[test]
fn binding_requires_a_live_writable_control_handle() {
    let owner = Namespace::bootstrap();
    put(&owner, "/ctl", b"");
    assert!(matches!(
        owner.open("/ctl").unwrap().bind_namespace(),
        Err(Invalid)
    ));
    for path in ["/ns", "/ns/self/status", "/ns/self/mounts"] {
        assert!(matches!(
            owner.open(path).unwrap().bind_namespace(),
            Err(Access)
        ));
    }
    let ctl = owner.open("/ns/new").unwrap();
    let attached = ctl.bind_namespace().unwrap();
    owner.mount(&owner, "/ns", "/readonly", Read).unwrap();
    let ro = owner.open("/readonly/1/ctl").unwrap();
    assert!(matches!(ro.bind_namespace(), Err(Access)));
    owner.restrict("/ns").unwrap();
    assert!(matches!(ctl.bind_namespace(), Err(Access)));
    owner.unmount("/ns").unwrap();
    assert!(matches!(ctl.bind_namespace(), Err(Access)));
    assert!(attached.stat("/").is_ok());
}
