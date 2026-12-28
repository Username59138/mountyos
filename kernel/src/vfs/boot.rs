// SPDX-License-Identifier: GPL-3.0-only
use super::{Error, Kind::*, Mode::*, Namespace, Result};
use crate::{console, mm};

pub fn init() -> Namespace {
    let before = mm::used_bytes();
    exercise().expect("VFS boot checks");
    assert_eq!(mm::used_bytes(), before, "VFS allocation leak");
    console::ok();
    println!("VFS test allocations released");
    // No distribution paths, services or profiles are implied by this root.
    Namespace::bootstrap()
}

fn exercise() -> Result<()> {
    let fs = Namespace::new();
    fs.create("/dir", Dir)?;
    fs.create("/dir/file", File)?;
    let mut original = fs.open("/dir/file")?;
    original.write(b"abc")?;
    assert_eq!(fs.stat("/dir/file")?.size, 3);
    assert_eq!(fs.open("/dir")?.readdir()?, ["file"]);
    console::ok();
    println!("VFS: RAM files, directories and handles");

    let public = Namespace::new();
    fs.mount(&public, "/", "/view", Write)?;
    let client = public.clone_ns()?;
    let delegated = Namespace::new();
    client.mount(&delegated, "/view/dir", "/saved", Write)?;
    let mut old = delegated.open("/saved/file")?;
    public.restrict("/view")?;
    assert_eq!(old.write(b"!"), Err(Error::Access));
    assert_eq!(
        client.mount(&delegated, "/view", "/bad", Write),
        Err(Error::Access)
    );
    client.mount(&delegated, "/view/dir", "/tmp", Ram)?;
    delegated.open("/tmp/file")?.write(b"X")?;
    let mut buf = [0; 3];
    delegated.open("/tmp/file")?.read(&mut buf)?;
    assert_eq!(&buf, b"Xbc");
    delegated.remove("/tmp/file")?;
    assert!(delegated.open("/tmp")?.readdir()?.is_empty());
    public.unmount("/view/dir")?;
    assert_eq!(delegated.stat("/saved"), Err(Error::NotFound));
    assert_eq!(old.read(&mut buf), Err(Error::Access));
    fs.open("/dir/file")?.read(&mut buf)?;
    assert_eq!(&buf, b"abc");
    console::ok();
    println!("Namespaces: delegation, CoW and revocation verified");

    let owner = Namespace::bootstrap();
    fs.mount(&owner, "/dir", "/data", Read)?;
    let mut child = owner.open("/ns/new")?;
    let mut id = [0; 2];
    assert_eq!(child.read(&mut id)?, 2);
    assert_eq!(&id, b"1\n");
    child.write(b"mount /data /work 2")?;
    let mut ctl = owner.open("/ns/1/ctl")?;
    drop(child);
    ctl.write(b"restrict /work 0")?;
    let mut text = [0; 64];
    let len = owner.open("/ns/1/mounts")?.read(&mut text)?;
    assert_eq!(&text[..len], b"/\tw=1\n/work\tw=0\n");
    ctl.write(b"unmount /work")?;
    drop(ctl);
    assert_eq!(owner.stat("/ns/1"), Err(Error::NotFound));
    let _clone = owner.open("/ns/clone")?;
    assert_eq!(owner.open("/ns")?.readdir()?, ["2", "clone", "new", "self"]);
    console::ok();
    println!("/ns: new, clone, ctl and handle lifetime verified");
    Ok(())
}
