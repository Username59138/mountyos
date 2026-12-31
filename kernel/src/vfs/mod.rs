// SPDX-License-Identifier: GPL-3.0-only
//! Kernel-local VFS. A namespace and its handles stay on one owner thread.
//! Callers can only resolve paths within a supplied namespace.
#![forbid(unsafe_code)]
#[cfg(not(test))]
mod boot;
#[cfg(not(test))]
pub use boot::init;
mod mount;
mod nsfs;
mod procfs;
pub use procfs::Group;
mod ram;
mod sysfs;

use alloc::{collections::BTreeMap, rc::Rc, string::String, vec::Vec};
use core::cell::RefCell;
use mount::{Backend, Lookup, Mount};
pub use mounty_abi::MountMode as Mode;
use ram::Node;

const MAX_PATH: usize = 1024;
// Bound recursion when dropping a tree on a 64 KiB kernel stack.
const MAX_COMPONENTS: usize = 32;
// Bound per-namespace mount tables against exponential mount amplification.
const MAX_MOUNTS: usize = 256;
type Result<T> = core::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Limit,
    NotFound,
    Exists,
    Access,
    NotDir,
    IsDir,
    NotEmpty,
    Busy,
    NoSpace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Stat {
    pub kind: Kind,
    pub size: usize,
    pub mode: Mode,
}

// Internally the root is the empty prefix. Every other component includes
// its leading slash, so concatenating two relative mount paths is exact.
fn key(path: &str) -> Result<&str> {
    if path == "/" {
        return Ok("");
    }
    if path.len() > MAX_PATH {
        return Err(Error::Limit);
    }
    let parts = path.strip_prefix('/').ok_or(Error::Invalid)?.split('/');
    for (i, name) in parts.enumerate() {
        if i >= MAX_COMPONENTS {
            return Err(Error::Limit);
        }
        if matches!(name, "" | "." | "..") || name.contains('\0') {
            return Err(Error::Invalid);
        }
        if name.len() > 255 {
            return Err(Error::Limit);
        }
    }
    Ok(path)
}

fn below(path: &str, base: &str) -> bool {
    path.strip_prefix(base)
        .is_some_and(|tail| tail.starts_with('/'))
}

fn parent(path: &str) -> Result<&str> {
    path.rsplit_once('/').map(|(dir, _)| dir).ok_or(Error::Busy)
}

type MountTable = BTreeMap<String, Rc<Mount>>;

/// One caller's view of a live mount table. Child controls are caller-local.
#[derive(Clone)]
pub struct Namespace {
    controls: Rc<nsfs::Directory>,
    mounts: Rc<RefCell<MountTable>>,
}

impl Namespace {
    /// A private empty RAM root, with no inherited mounts or files.
    pub fn new() -> Self {
        let table = MountTable::from([(String::new(), Mount::root(Backend::Ram))]);
        Self::from_table(table)
    }

    fn from_table(table: MountTable) -> Self {
        Self {
            controls: Rc::default(),
            mounts: Rc::new(RefCell::new(table)),
        }
    }

    /// Only the bootstrap namespace receives the control mount implicitly.
    pub fn bootstrap() -> Self {
        let ns = Self::new();
        ns.route("").0.mask("/ns");
        ns.mounts
            .borrow_mut()
            .insert("/ns".into(), Mount::root(Backend::Ns));
        ns
    }

    pub fn clone_ns(&self) -> Result<Self> {
        let mut table = BTreeMap::new();
        for (path, grant) in self.mounts.borrow().iter() {
            if !path.is_empty() {
                match self.walk(path) {
                    Ok(found) if found.node.is_some() => (),
                    Ok(_) | Err(Error::NotFound | Error::NotDir) => continue,
                    Err(e) => return Err(e),
                }
            }
            if table.len() >= MAX_MOUNTS {
                return Err(Error::Limit);
            }
            match grant.derive("", None) {
                Ok(copy) => {
                    table.insert(path.clone(), copy);
                }
                Err(Error::NotFound) if !path.is_empty() => (),
                Err(e) => return Err(e),
            }
        }
        Ok(Self::from_table(table))
    }

    fn route<'a>(&self, path: &'a str) -> (Rc<Mount>, &'a str) {
        let table = self.mounts.borrow();
        let mut prefix = path;
        loop {
            if let Some(grant) = table.get(prefix) {
                return (grant.clone(), &path[prefix.len()..]);
            }
            prefix = parent(prefix).expect("namespace always has a root");
        }
    }

    fn find(&self, path: &str) -> Result<Lookup> {
        let (grant, tail) = self.route(path);
        if matches!(grant.backend, Backend::Ns | Backend::Service(_)) && !tail.is_empty() {
            return Err(Error::Access);
        }
        grant.lookup(tail, None)
    }

    fn directory(&self, path: &str) -> Result<()> {
        let node = self.find(path)?.node.ok_or(Error::NotFound)?;
        if node.kind() == Kind::Dir {
            Ok(())
        } else {
            Err(Error::NotDir)
        }
    }

    fn walk(&self, path: &str) -> Result<Lookup> {
        for (i, _) in path.match_indices('/') {
            self.directory(&path[..i])?;
        }
        self.find(path)
    }

    pub fn mount(&self, target: &Self, src: &str, dst: &str, mode: Mode) -> Result<()> {
        let (src, dst) = (key(src)?, key(dst)?);
        let root = self.walk(src)?.node.ok_or(Error::NotFound)?;
        if dst.is_empty() {
            if root.kind() != Kind::Dir {
                return Err(Error::NotDir);
            }
            if Rc::ptr_eq(&self.mounts, &target.mounts) || !target.list("")?.is_empty() {
                return Err(Error::Busy);
            }
        } else {
            let dir = target.walk(parent(dst)?)?.node.ok_or(Error::NotFound)?;
            if dir.kind() != Kind::Dir {
                return Err(Error::NotDir);
            }
        }
        let (outer, relative) = target.route(dst);
        if outer.backend != Backend::Ram {
            return Err(Error::Access);
        }
        if (!dst.is_empty() && relative.is_empty()) || target.has_mounts(dst) {
            return Err(Error::Busy);
        }

        // Prepare the whole visible subtree before publishing any entry.
        // Never expose a covered lower directory under a nested mount.
        let (source, tail) = self.route(src);
        if source.backend != Backend::Ram && dst.is_empty() {
            return Err(Error::Invalid);
        }
        let existing = target.mounts.borrow().len();
        let replacing_root = usize::from(dst.is_empty());
        let mut additions = BTreeMap::new();
        if existing - replacing_root + 1 > MAX_MOUNTS {
            return Err(Error::Limit);
        }
        additions.insert(String::from(dst), source.derive(tail, Some(mode))?);
        for (path, grant) in self.mounts.borrow().iter() {
            if below(path, src) {
                match self.walk(path) {
                    Ok(found) if found.node.is_some() => (),
                    Ok(_) | Err(Error::NotFound | Error::NotDir) => continue,
                    Err(e) => return Err(e),
                }
                let mut name = String::from(dst);
                name.push_str(&path[src.len()..]);
                key(&name)?;
                if existing - replacing_root + additions.len() >= MAX_MOUNTS {
                    return Err(Error::Limit);
                }
                match grant.derive("", Some(mode)) {
                    Ok(copy) => {
                        additions.insert(name, copy);
                    }
                    Err(Error::NotFound) => continue,
                    Err(e) => return Err(e),
                }
            }
        }
        if additions
            .values()
            .any(|grant| grant.depends_on(&outer, relative))
        {
            return Err(Error::Busy);
        }
        if dst.is_empty() {
            outer.detach();
        } else {
            outer.mask(relative);
        }
        target.mounts.borrow_mut().append(&mut additions);
        Ok(())
    }

    fn has_mounts(&self, path: &str) -> bool {
        self.mounts.borrow().keys().any(|name| below(name, path))
    }

    pub fn unmount(&self, path: &str) -> Result<()> {
        let path = key(path)?;
        if self.has_mounts(path) {
            return Err(Error::Busy);
        }
        let (grant, tail) = self.route(path);
        if tail.is_empty() {
            grant.detach();
            let mut table = self.mounts.borrow_mut();
            if path.is_empty() {
                table.insert(String::new(), Mount::root(Backend::Ram));
            } else {
                table.remove(path);
            }
        } else {
            self.walk(path)?.node.ok_or(Error::NotFound)?;
            grant.mask(tail);
        }
        Ok(())
    }

    /// Monotonic downgrade of a published mount and its nested mounts.
    pub fn restrict(&self, path: &str) -> Result<()> {
        let path = key(path)?;
        let table = self.mounts.borrow();
        table.get(path).ok_or(Error::NotFound)?.restrict();
        for (name, grant) in table.iter() {
            if below(name, path) {
                grant.restrict();
            }
        }
        Ok(())
    }

    pub fn create(&self, path: &str, kind: Kind) -> Result<()> {
        let view = self.locate(key(path)?)?;
        if view.grant.backend != Backend::Ram || view.readonly {
            return Err(Error::Access);
        }
        let found = view.lookup()?;
        if found.node.is_some() {
            return Err(Error::Exists);
        }
        found.set(Some(Node::new(kind)))
    }

    pub fn remove(&self, path: &str) -> Result<()> {
        let view = self.locate(key(path)?)?;
        let ns = &view.ns;
        let path = view.path;
        if view.tail.is_empty() || ns.has_mounts(path) {
            return Err(Error::Busy);
        }
        let found = view.lookup()?;
        let node = found.node.as_ref().ok_or(Error::NotFound)?;
        found.writable()?;
        match view.grant.backend {
            Backend::Proc => return procfs::remove(&view.grant, view.tail),
            Backend::Ram => (),
            _ => return Err(Error::Access),
        }
        if node.kind() == Kind::Dir && !ns.list(path)?.is_empty() {
            return Err(Error::NotEmpty);
        }
        found.remove()
    }

    pub fn stat(&self, path: &str) -> Result<Stat> {
        let view = self.locate(key(path)?)?;
        let found = view.lookup()?;
        let node = found.node.ok_or(Error::NotFound)?;
        let size = if view.grant.backend == Backend::Sys && node.kind() == Kind::File {
            sysfs::size(view.tail)?
        } else {
            node.len()
        };
        Ok(Stat {
            kind: node.kind(),
            size,
            mode: found.mode,
        })
    }

    pub fn is_service(&self, path: &str) -> Result<bool> {
        let view = self.locate(key(path)?)?;
        Ok(matches!(view.grant.backend, Backend::Service(_)))
    }

    fn install(&self, path: &str, mount: Rc<Mount>) -> Result<()> {
        let path = key(path)?;
        let parent_node = self.walk(parent(path)?)?.node.ok_or(Error::NotFound)?;
        if parent_node.kind() != Kind::Dir {
            return Err(Error::NotDir);
        }
        let (outer, tail) = self.route(path);
        if outer.backend != Backend::Ram {
            return Err(Error::Access);
        }
        if tail.is_empty() || self.has_mounts(path) {
            return Err(Error::Busy);
        }
        if self.mounts.borrow().len() >= MAX_MOUNTS {
            return Err(Error::Limit);
        }
        let found = self.walk(path)?;
        found.writable()?;
        if found.node.is_some() {
            return Err(Error::Exists);
        }
        outer.mask(tail);
        self.mounts.borrow_mut().insert(path.into(), mount);
        Ok(())
    }

    pub fn serve(&self, path: &str, id: u64) -> Result<()> {
        self.install(path, Mount::root(Backend::Service(id)))
    }

    pub fn console(&self, path: &str) -> Result<()> {
        self.install(path, Mount::root_file(Backend::Cons))
    }

    pub fn sysfs(&self, path: &str) -> Result<()> {
        self.install(path, Mount::root_sys())
    }

    fn list(&self, path: &str) -> Result<Vec<String>> {
        self.directory(path)?;
        let (grant, tail) = self.route(path);
        let mut names = Vec::new();
        grant.lookup(tail, Some(&mut names))?;
        for mounted in self.mounts.borrow().keys() {
            if let Some((dir, name)) = mounted.rsplit_once('/') {
                if dir == path {
                    names.try_reserve(1).map_err(|_| Error::NoSpace)?;
                    names.push(name.into());
                }
            }
        }
        names.sort_unstable();
        names.dedup();
        let mut child = String::from(path);
        child.push('/');
        let mut visible = Vec::new();
        visible
            .try_reserve(names.len())
            .map_err(|_| Error::NoSpace)?;
        for name in names {
            child.truncate(path.len() + 1);
            child.push_str(&name);
            match self.find(&child) {
                Ok(item) if item.node.is_some() => visible.push(name),
                Ok(_) | Err(Error::NotFound) => (),
                Err(e) => return Err(e),
            }
        }
        Ok(visible)
    }

    pub fn open(&self, path: &str) -> Result<Handle> {
        let view = self.locate(key(path)?)?;
        if let Some(wait) = procfs::open_wait(&view)? {
            return Ok(Handle {
                ns: self.clone(),
                path: path.into(),
                route: view.route,
                id: Rc::new(()),
                pos: 0,
                wait: Some(wait),
                snapshot: None,
            });
        }
        let found = view.lookup()?;
        let node = found.node.ok_or(Error::NotFound)?;
        let snapshot = if view.grant.backend == Backend::Sys && node.kind() == Kind::File {
            Some(Rc::new(sysfs::render(view.tail)?))
        } else {
            None
        };
        Ok(Handle {
            ns: self.clone(),
            path: path.into(),
            route: view.route,
            id: node.id,
            pos: 0,
            wait: None,
            snapshot,
        })
    }
}

/// A descriptor keeps its original route and identity across namespace changes.
#[derive(Clone)]
pub struct Handle {
    ns: Namespace,
    path: String,
    route: Vec<Rc<Mount>>,
    id: Rc<()>,
    pos: usize,
    wait: Option<procfs::Waiter>,
    snapshot: Option<Rc<Vec<u8>>>,
}

impl Handle {
    fn same_route(&self, route: &[Rc<Mount>]) -> bool {
        self.route.len() == route.len()
            && self.route.iter().zip(route).all(|(a, b)| Rc::ptr_eq(a, b))
    }

    fn check(&self) -> Result<(nsfs::View<'_>, Lookup)> {
        if self.wait.is_some() {
            return Err(Error::Access);
        }
        let view = self
            .ns
            .locate(key(&self.path)?)
            .map_err(|_| Error::Access)?;
        if !self.same_route(&view.route) {
            return Err(Error::Access);
        }
        let found = view.lookup().map_err(|_| Error::Access)?;
        if !found
            .node
            .as_ref()
            .is_some_and(|n| Rc::ptr_eq(&self.id, &n.id))
        {
            return Err(Error::Access);
        }
        Ok((view, found))
    }

    pub fn is_wait(&self) -> bool {
        self.wait.is_some()
    }

    pub fn try_wait(&mut self, buf: &mut [u8]) -> Result<Option<usize>> {
        let Some(wait) = &self.wait else {
            return Err(Error::Invalid);
        };
        let split = self.path.len() - wait.tail_len;
        let (mount_path, tail) = self.path.split_at(split);
        let view = self
            .ns
            .locate(key(mount_path)?)
            .map_err(|_| Error::Access)?;
        if !self.same_route(&view.route) {
            return Err(Error::Access);
        }
        if view.lookup().map_err(|_| Error::Access)?.node.is_none() || view.grant.is_masked(tail) {
            return Err(Error::Access);
        }
        let done = wait.done.borrow();
        let Some(status) = done.as_deref() else {
            return Ok(None);
        };
        let bytes = status.as_bytes();
        let start = self.pos.min(bytes.len());
        let n = buf.len().min(bytes.len() - start);
        buf[..n].copy_from_slice(&bytes[start..start + n]);
        drop(done);
        self.pos += n;
        Ok(Some(n))
    }

    pub fn console(&self) -> Result<Option<Mode>> {
        if self.wait.is_some() {
            return Ok(None);
        }
        let (view, found) = self.check()?;
        Ok((view.grant.backend == Backend::Cons).then_some(found.mode))
    }

    #[cfg(not(test))]
    pub fn file_buffer(&self, len: usize, write: bool) -> Result<Rc<crate::mm::Buffer>> {
        let (view, found) = self.check()?;
        if view.grant.backend != Backend::Ram {
            return Err(Error::Access);
        }
        let node = found.node.as_ref().ok_or(Error::Access)?;
        if len == 0 || node.len() != len {
            return Err(Error::Invalid);
        }
        if write {
            found.writable()?;
            found.copy_up()?;
        }
        self.check()?.1.node.ok_or(Error::Access)?.buffer()
    }

    #[cfg(not(test))]
    pub fn mapping_access(&self, buf: &Rc<crate::mm::Buffer>) -> Option<bool> {
        let (view, found) = self.check().ok()?;
        if view.grant.backend == Backend::Ram && !found.node?.mapped(buf) {
            return None;
        }
        Some(found.mode != Mode::Read)
    }

    pub fn service(&self) -> Result<Option<(u64, &str, Mode)>> {
        if self.wait.is_some() {
            return Ok(None);
        }
        let (view, found) = self.check()?;
        Ok(match view.grant.backend {
            Backend::Service(id) => Some((id, view.tail, found.mode)),
            _ => None,
        })
    }

    pub fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        if self.wait.is_some() {
            return self.try_wait(buf)?.ok_or(Error::Busy);
        }
        let (view, found) = self.check()?;
        if view.grant.backend == Backend::Cons {
            #[cfg(not(test))]
            return Ok(crate::console::read_input(buf));
            #[cfg(test)]
            return Ok(0);
        }
        let node = found.node.ok_or(Error::Access)?;
        let n = if let Some(bytes) = &self.snapshot {
            let start = self.pos.min(bytes.len());
            let n = buf.len().min(bytes.len() - start);
            buf[..n].copy_from_slice(&bytes[start..start + n]);
            n
        } else if node.kind() == Kind::Dir {
            let entries = Self::readdir_view(&view)?;
            let total: usize = entries.iter().map(|s| s.len() + 1).sum();
            let mut bytes = Vec::new();
            bytes.try_reserve_exact(total).map_err(|_| Error::NoSpace)?;
            for name in entries {
                bytes.extend_from_slice(name.as_bytes());
                bytes.push(0);
            }
            let start = self.pos.min(bytes.len());
            let n = buf.len().min(bytes.len() - start);
            buf[..n].copy_from_slice(&bytes[start..start + n]);
            n
        } else {
            node.read(self.pos, buf)?
        };
        drop(view);
        self.pos += n;
        Ok(n)
    }

    pub fn write(&mut self, buf: &[u8]) -> Result<usize> {
        let (view, found) = self.check()?;
        found.writable()?;
        match view.grant.backend {
            Backend::Ram => found.write(self.pos, buf)?,
            Backend::Proc => {
                procfs::priority(&found, view.tail, buf)?;
                return Ok(buf.len());
            }
            Backend::Cons => {
                #[cfg(not(test))]
                crate::console::write_bytes(buf);
                return Ok(buf.len());
            }
            _ => return Err(Error::Access),
        }
        self.pos += buf.len();
        Ok(buf.len())
    }

    fn readdir_view(view: &nsfs::View<'_>) -> Result<Vec<String>> {
        match view.grant.backend {
            Backend::Ns => view.ns.names(),
            Backend::Service(_) => Err(Error::Access),
            _ => view.ns.list(view.path),
        }
    }

    pub fn readdir(&self) -> Result<Vec<String>> {
        let (view, _) = self.check()?;
        Self::readdir_view(&view)
    }
}

#[cfg(test)]
#[test]
fn shared_ram_outlives_parent_and_releases_last_reference() {
    let child = Namespace::new();
    let weak = {
        let fs = Namespace::new();
        let ram = Namespace::new();
        fs.mount(&ram, "/", "/tmp", Mode::Ram).unwrap();
        ram.create("/tmp/f", Kind::File).unwrap();
        ram.open("/tmp/f").unwrap().write(b"data").unwrap();
        ram.mount(&child, "/tmp", "/view", Mode::Write).unwrap();
        Rc::downgrade(&ram.route("/tmp").0)
    };
    let mut buf = [0; 4];
    child.open("/view/f").unwrap().read(&mut buf).unwrap();
    assert_eq!(&buf, b"data");
    drop(child);
    assert!(weak.upgrade().is_none());
}
