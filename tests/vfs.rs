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
    assert_eq!(ns.open("/doc").unwrap().read(&mut buf), Ok(2));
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
fn namespace_views_are_local_and_real_file_trees() {
    let owner = Namespace::bootstrap();
    let id = owner.ns_create().unwrap();
    assert_eq!(id, 1);
    assert_eq!(owner.open("/ns").unwrap().readdir().unwrap(), ["1", "self"]);
    for path in [
        "/ns/new",
        "/ns/clone",
        "/ns/01",
        "/ns/0",
        "/ns/+1",
        "/ns/self/ctl",
        "/ns/1/mounts",
    ] {
        assert_eq!(owner.stat(path), Err(NotFound));
    }
    owner.create("/ns/1/cfg", Dir).unwrap();
    put(&owner, "/ns/1/cfg/settings", b"data");
    let child = owner.bind(id).unwrap();
    assert_eq!(get(&child, "/cfg/settings"), b"data");
    assert_eq!(owner.stat("/cfg"), Err(NotFound));
    assert_eq!(owner.open("/ns/1").unwrap().readdir().unwrap(), ["cfg"]);
    owner.remove("/ns/1/cfg/settings").unwrap();
    assert_eq!(child.stat("/cfg/settings"), Err(NotFound));
    assert!(matches!(Namespace::bootstrap().bind(id), Err(NotFound)));
}

#[test]
fn closing_child_id_revokes_paths_but_bound_images_survive() {
    let owner = Namespace::bootstrap();
    let id = owner.ns_create().unwrap();
    put(&owner, "/ns/1/file", b"data");
    let mut old = owner.open("/ns/1/file").unwrap();
    let a = owner.bind(id).unwrap();
    let b = owner.bind(id).unwrap();
    owner.close_ns(id).unwrap();
    assert_eq!(owner.stat("/ns/1"), Err(NotFound));
    assert_eq!(old.read(&mut [0]), Err(Access));
    assert_eq!(owner.ns_create(), Ok(2));
    assert_eq!(a.mount(&b, "/file", "/other", Write), Ok(()));
    assert_eq!(get(&a, "/other"), b"data");
    assert_eq!(a.mount(&b, "/", "/", Write), Err(Busy));
}

#[test]
fn ns_portal_checks_each_grant_and_never_retargets_handles() {
    let ns = Namespace::bootstrap();
    ns.ns_create().unwrap();
    put(&ns, "/ns/1/f", b"data");
    ns.mount(&ns, "/ns", "/ro", Read).unwrap();
    assert_eq!(ns.stat("/ro/1/f").unwrap().mode, Read);
    assert_eq!(ns.open("/ro/1/f").unwrap().write(b"x"), Err(Access));
    assert_eq!(ns.remove("/ro/1/f"), Err(Access));
    assert_eq!(ns.create("/ro/1/new", File), Err(Access));
    assert_eq!(ns.mount(&ns, "/ns/1/f", "/bad", Write), Err(Access));
    assert_eq!(ns.mount(&ns, "/ns", "/ram", Ram), Err(Access));
    let mut old = ns.open("/ns/1/f").unwrap();
    ns.restrict("/ns").unwrap();
    assert_eq!(old.write(b"x"), Err(Access));
    ns.unmount("/ns").unwrap();
    assert_eq!(old.read(&mut [0]), Err(Access));
}

#[test]
fn private_child_lists_and_explicit_clone() {
    let ns = Namespace::bootstrap();
    put(&ns, "/file", b"ok");
    let id = ns.ns_clone().unwrap();
    let peer = ns.bind(0).unwrap();
    let child = ns.bind(id).unwrap();
    assert_eq!(peer.stat("/ns/1"), Err(NotFound));
    child.ns_create().unwrap();
    assert_eq!(ns.stat("/ns/1/ns/1"), Err(NotFound));
    peer.mount(&peer, "/file", "/alias", Write).unwrap();
    assert_eq!(get(&ns, "/ns/self/alias"), b"ok");
    assert_eq!(child.stat("/alias"), Err(NotFound));
    ns.unmount("/file").unwrap();
    assert_eq!(child.stat("/file"), Err(NotFound));
}

#[test]
fn proc_membership_and_authority_follow_mounts() {
    let sys = vfs::Group::new();
    let own = vfs::Group::new();
    let admin = Namespace::new();
    let user = Namespace::bootstrap();
    sys.publish(&admin, "/system").unwrap();
    user.create("/proc", Dir).unwrap();
    admin.mount(&user, "/system", "/proc/sys", Read).unwrap();
    own.publish(&user, "/proc/bob").unwrap();
    sys.insert(1, 0, 4096).unwrap();
    own.insert(2, 1, 8192).unwrap();
    assert_eq!(user.open("/proc/sys").unwrap().readdir().unwrap(), ["1"]);
    assert_eq!(get(&user, "/proc/sys/1/status"), b"pid 1\nparent 0\n");
    assert_eq!(user.remove("/proc/sys/1"), Err(Access));
    assert_eq!(
        user.open("/proc/sys/1/priority").unwrap().write(b"8"),
        Err(Access)
    );
    assert_eq!(user.mount(&user, "/proc", "/cow", Ram), Err(Access));
    assert_eq!(
        user.mount(&user, "/proc/sys", "/bypass", Write),
        Err(Access)
    );
    assert_eq!(user.create("/proc/bob/3", Dir), Err(Access));
    assert_eq!(user.remove("/proc/bob/2/priority"), Err(Access));
    assert_eq!(
        user.open("/proc/bob/2/status").unwrap().write(b"fake"),
        Err(Access)
    );
    assert_eq!(get(&user, "/proc/bob/2/memory"), b"8192\n");
    let mut fd = user.open("/proc/bob/2/priority").unwrap();
    assert_eq!(fd.write(b"9"), Err(Invalid));
    fd.write(b"5\n").unwrap();
    assert_eq!(own.quantum(2), Some(5));
    user.remove("/proc/bob/2").unwrap();
    assert_eq!(fd.write(b"4"), Err(Access));
    assert_eq!(own.quantum(2), None);
    user.unmount("/proc/sys/1").unwrap();
    assert_eq!(user.stat("/proc/sys/1"), Err(NotFound));
    assert_eq!(sys.quantum(1), Some(1));
    sys.retire(1, "exit 0\n");
    assert_eq!(sys.quantum(1), None);
}

#[test]
fn service_grants_are_typed_and_revocable() {
    let server = Namespace::new();
    server.serve("/echo", 7).unwrap();
    let client = Namespace::new();
    server.mount(&client, "/echo", "/s", Read).unwrap();
    let fd = client.open("/s/path").unwrap();
    assert_eq!(fd.service(), Ok(Some((7, "/path", Read))));
    assert_eq!(server.mount(&client, "/echo", "/cow", Ram), Err(Access));
    server.unmount("/echo").unwrap();
    assert_eq!(fd.service(), Err(Access));
}

#[test]
fn nested_namespace_access_respects_both_read_only_boundaries() {
    let owner = Namespace::bootstrap();
    put(&owner, "/original", b"v1");
    let id = owner.ns_create().unwrap();
    let target = owner.target(id).unwrap();
    owner.mount(&target, "/original", "/input", Read).unwrap();
    owner.mount(&target, "/original", "/copy", Ram).unwrap();
    let mut ro = owner.open("/ns/1/input").unwrap();
    assert_eq!(ro.write(b"x"), Err(Access));
    assert_eq!(owner.remove("/ns/1/input"), Err(Busy));
    owner.open("/ns/1/copy").unwrap().write(b"v2").unwrap();
    assert_eq!(get(&owner, "/original"), b"v1");
    assert_eq!(get(&owner.bind(id).unwrap(), "/copy"), b"v2");
    owner.unmount("/original").unwrap();
    assert_eq!(ro.read(&mut [0]), Err(Access));
    assert_eq!(owner.stat("/ns/1/copy"), Err(NotFound));
}

#[test]
fn proc_grants_remain_revocable_through_aliases_and_nested_ids() {
    let ns = Namespace::bootstrap();
    let group = vfs::Group::new();
    group.publish(&ns, "/tasks").unwrap();
    let id = ns.ns_clone().unwrap();
    let target = ns.target(id).unwrap();
    ns.mount(&target, "/tasks", "/alias", Write).unwrap();
    ns.mount(&ns, "/ns", "/ro", Read).unwrap();
    group.insert(42, 1, 123).unwrap();
    assert_eq!(ns.remove("/ro/1/alias/42"), Err(Access));
    let mut priority = ns.open("/ns/1/alias/42/priority").unwrap();
    ns.restrict("/tasks").unwrap();
    assert_eq!(priority.write(b"2"), Err(Access));
    assert_eq!(ns.remove("/ns/1/alias/42"), Err(Access));
    assert_eq!(group.quantum(42), Some(1));
    ns.unmount("/tasks").unwrap();
    assert_eq!(priority.read(&mut [0]), Err(Access));
    assert_eq!(group.quantum(42), Some(1));
}

#[test]
fn multiple_bindings_revalidate_handles_after_a_shared_table_change() {
    let ns = Namespace::bootstrap();
    let a = ns.bind(0).unwrap();
    let b = ns.bind(0).unwrap();
    put(&ns, "/file", b"data");
    a.mount(&a, "/file", "/alias", Write).unwrap();
    let mut opened = b.open("/alias").unwrap();
    ns.restrict("/alias").unwrap();
    assert_eq!(opened.write(b"x"), Err(Access));
    assert_eq!(get(&b, "/alias"), b"data");
    a.unmount("/alias").unwrap();
    a.mount(&a, "/file", "/alias", Write).unwrap();
    assert_eq!(opened.read(&mut [0]), Err(Access));
    assert_eq!(b.stat("/alias").unwrap().mode, Write);
}

#[test]
fn proc_reparents_orphans_and_delivers_wait_status() {
    let ns = Namespace::bootstrap();
    let group = vfs::Group::new();
    ns.create("/proc", Dir).unwrap();
    group.publish(&ns, "/proc/sys").unwrap();
    group.insert(1, 0, 4096).unwrap();
    group.insert(2, 1, 4096).unwrap();
    group.insert(3, 2, 4096).unwrap();
    group.insert(4, 1, 4096).unwrap();

    assert_eq!(ns.stat("/proc/sys/3/wait").unwrap().mode, Read);
    assert_eq!(ns.remove("/proc/sys/3/wait"), Err(Access));
    let mut w3 = ns.open("/proc/sys/3/wait").unwrap();
    assert!(w3.is_wait());
    assert_eq!(w3.write(b"x"), Err(Access));
    let mut buf = [0u8; 32];
    assert_eq!(w3.try_wait(&mut buf), Ok(None));

    // Retiring PID 2 reparents its live child PID 3 to PID 1.
    group.retire(2, "exit 0\n");
    assert_eq!(get(&ns, "/proc/sys/3/status"), b"pid 3\nparent 1\n");

    // Read-only /proc view can observe exit status without consuming it from the owner.
    let ro_id = ns.ns_create().unwrap();
    let ro = ns.target(ro_id).unwrap();
    ns.mount(&ro, "/proc/sys", "/p", Read).unwrap();
    let mut w2_ro = ro.open("/p/2/wait").unwrap();
    assert_eq!(w2_ro.try_wait(&mut buf), Ok(Some(7)));
    assert_eq!(&buf[..7], b"exit 0\n");
    ns.close_ns(ro_id).unwrap();

    // Race-free wait: opening wait after exit still delivers the status once.
    let mut w2 = ns.open("/proc/sys/2/wait").unwrap();
    assert_eq!(w2.try_wait(&mut buf), Ok(Some(7)));
    assert_eq!(&buf[..7], b"exit 0\n");
    assert_eq!(w2.try_wait(&mut buf), Ok(Some(0)));
    assert!(ns.open("/proc/sys/2/wait").is_err());

    // Pre-opened waiter receives exit status when PID 3 retires.
    group.retire(3, "exit 42\n");
    assert_eq!(w3.try_wait(&mut buf), Ok(Some(8)));
    assert_eq!(&buf[..8], b"exit 42\n");
    assert_eq!(w3.try_wait(&mut buf), Ok(Some(0)));

    // Revocation and masking invalidate active wait handles.
    let id = ns.ns_create().unwrap();
    let child = ns.target(id).unwrap();
    ns.mount(&child, "/proc/sys", "/p", Read).unwrap();
    let mut w4_alias = ns.open(&format!("/ns/{id}/p/4/wait")).unwrap();
    let mut w4_masked = child.open("/p/4/wait").unwrap();
    child.unmount("/p/4").unwrap();
    assert_eq!(w4_masked.try_wait(&mut buf), Err(Access));
    ns.close_ns(id).unwrap();
    assert_eq!(w4_alias.try_wait(&mut buf), Err(Access));
}

#[test]
fn console_mount_enforces_modes_and_revocation() {
    let ns = Namespace::new();
    ns.console("/cons").unwrap();
    let st = ns.stat("/cons").unwrap();
    assert_eq!(st.kind, File);
    assert_eq!(st.mode, Write);

    let child = Namespace::new();
    child.create("/io", Dir).unwrap();
    ns.mount(&child, "/cons", "/io/stdin", Read).unwrap();
    ns.mount(&child, "/cons", "/io/stdout", Write).unwrap();
    assert_eq!(ns.mount(&child, "/cons", "/io/cow", Ram), Err(Access));

    let mut stdin = child.open("/io/stdin").unwrap();
    let mut stdout = child.open("/io/stdout").unwrap();
    assert_eq!(stdin.console(), Ok(Some(Read)));
    assert_eq!(stdout.console(), Ok(Some(Write)));
    assert_eq!(stdin.write(b"no"), Err(Access));
    assert_eq!(stdout.write(b"ok"), Ok(2));

    ns.unmount("/cons").unwrap();
    assert_eq!(stdin.console(), Err(Access));
    assert_eq!(stdout.write(b"no"), Err(Access));
}

#[test]
fn revoking_ancestor_dir_invalidates_sparse_upper_layer_grants() {
    let fs = Namespace::new();
    fs.create("/d", Dir).unwrap();
    put(&fs, "/d/f", b"orig");

    let ram = Namespace::new();
    fs.mount(&ram, "/", "/r", Ram).unwrap();
    ram.open("/r/d/f").unwrap().write(b"copy").unwrap();

    let b = Namespace::new();
    ram.mount(&b, "/r/d/f", "/bf", Read).unwrap();
    assert_eq!(get(&b, "/bf"), b"copy");

    // Hiding or replacing the ancestor directory `/d` in `fs` must also revoke `/bf`.
    fs.unmount("/d").unwrap();
    assert_eq!(ram.stat("/r/d/f"), Err(NotFound));
    assert_eq!(b.stat("/bf"), Err(NotFound));
}

#[test]
fn unreachable_nested_mounts_are_not_leaked_on_mount_or_clone() {
    let fs = Namespace::new();
    fs.create("/d", Dir).unwrap();
    fs.create("/d/sub", Dir).unwrap();

    let secret = Namespace::new();
    put(&secret, "/key", b"top-secret");

    let a = Namespace::new();
    fs.mount(&a, "/", "/", Write).unwrap();
    secret.mount(&a, "/key", "/d/sub/key", Read).unwrap();
    assert_eq!(get(&a, "/d/sub/key"), b"top-secret");

    // Hide `/d` in `fs`: `/d/sub/key` is no longer reachable in `a`.
    fs.unmount("/d").unwrap();
    assert_eq!(a.stat("/d/sub/key"), Err(NotFound));

    // Mounting or cloning `a:/` must not copy the unreachable `/d/sub/key` mount.
    let sandbox = Namespace::new();
    a.mount(&sandbox, "/", "/box", Ram).unwrap();
    sandbox.create("/box/d", Dir).unwrap();
    sandbox.create("/box/d/sub", Dir).unwrap();
    assert_eq!(sandbox.stat("/box/d/sub/key"), Err(NotFound));

    let cloned = a.clone_ns().unwrap();
    assert_eq!(cloned.stat("/d/sub/key"), Err(NotFound));
}

#[test]
fn mount_table_amplification_is_bounded() {
    let ns = Namespace::new();
    let mut hit_limit = false;
    for i in 0..12 {
        let dst = format!("/m{i}");
        match ns.mount(&ns, "/", &dst, Read) {
            Ok(()) => (),
            Err(Limit) => {
                hit_limit = true;
                break;
            }
            Err(other) => panic!("unexpected mount error at step {i}: {other:?}"),
        }
    }
    assert!(
        hit_limit,
        "expected mount amplification to hit Error::Limit"
    );
}

#[test]
fn sysfs_is_readonly_delegatable_and_revocable() {
    let root = Namespace::new();
    root.sysfs("/sys").unwrap();
    assert_eq!(
        root.open("/sys").unwrap().readdir().unwrap(),
        ["cpu", "mem", "time", "uptime", "version"]
    );
    let st = root.stat("/sys").unwrap();
    assert_eq!(st.kind, Dir);
    assert_eq!(st.mode, Read);
    assert_eq!(root.is_service("/sys/time"), Ok(false));
    root.serve("/srv_check", 99).unwrap();
    assert_eq!(root.is_service("/srv_check"), Ok(true));
    root.unmount("/srv_check").unwrap();

    let time_st = root.stat("/sys/time").unwrap();
    assert_eq!(time_st.kind, File);
    assert_eq!(time_st.mode, Read);
    assert_eq!(get(&root, "/sys/time"), b"2027-01-01 00:00:00 UTC\n");
    assert_eq!(get(&root, "/sys/version"), b"MountyOS 0.0.1 (x86_64)\n");
    assert_eq!(get(&root, "/sys/cpu"), b"online 4\nmax 16\napic xapic\n");
    assert_eq!(get(&root, "/sys/uptime"), b"ticks 1234\nseconds 12.34\n");

    // Partial chunked reads work consistently from the handle snapshot.
    let mut fd = root.open("/sys/time").unwrap();
    let mut chunk = [0u8; 4];
    assert_eq!(fd.read(&mut chunk), Ok(4));
    assert_eq!(&chunk, b"2027");
    assert_eq!(fd.write(b"nope"), Err(Access));

    // Read-only, non-RAM invariants: cannot create, remove, write, overlay, or sub-path mount.
    assert_eq!(root.create("/sys/extra", File), Err(Access));
    assert_eq!(root.remove("/sys/time"), Err(Access));
    let child = Namespace::new();
    assert_eq!(root.mount(&child, "/sys", "/sys", Write), Err(Access));
    assert_eq!(root.mount(&child, "/sys", "/sys", Ram), Err(Access));
    assert_eq!(root.mount(&child, "/sys/time", "/time", Read), Err(Access));

    // Read-only delegation succeeds, and masking or unmounting revokes open handles.
    root.mount(&child, "/sys", "/sys", Read).unwrap();
    let mut child_fd = child.open("/sys/time").unwrap();
    assert_eq!(child_fd.read(&mut chunk), Ok(4));
    assert_eq!(&chunk, b"2027");

    child.unmount("/sys/time").unwrap();
    assert_eq!(child.stat("/sys/time"), Err(NotFound));
    assert_eq!(child_fd.read(&mut chunk), Err(Access));
    assert_eq!(
        child.open("/sys").unwrap().readdir().unwrap(),
        ["cpu", "mem", "uptime", "version"]
    );
    // Original namespace is unaffected by child's local mask.
    assert!(root.stat("/sys/time").is_ok());

    // Revoking parent mount invalidates child too.
    let mut child_cpu = child.open("/sys/cpu").unwrap();
    root.unmount("/sys").unwrap();
    assert_eq!(child.stat("/sys/cpu"), Err(NotFound));
    assert_eq!(child_cpu.read(&mut chunk), Err(Access));
    assert_eq!(fd.read(&mut chunk), Err(Access));

    // Accessing /sys through /ns/<id> portal and revoking via close_ns.
    let owner = Namespace::bootstrap();
    owner.sysfs("/sys").unwrap();
    let id = owner.ns_create().unwrap();
    let target = owner.target(id).unwrap();
    owner.mount(&target, "/sys", "/sys", Read).unwrap();
    let mut portal_fd = owner.open("/ns/1/sys/version").unwrap();
    assert_eq!(portal_fd.read(&mut chunk), Ok(4));
    assert_eq!(&chunk, b"Moun");
    owner.close_ns(id).unwrap();
    assert_eq!(owner.stat("/ns/1/sys/version"), Err(NotFound));
    assert_eq!(portal_fd.read(&mut chunk), Err(Access));
    // Child namespace bound to `target` still keeps its own /sys mount.
    assert!(target.stat("/sys/version").is_ok());
}
