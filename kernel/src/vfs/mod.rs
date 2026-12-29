// SPDX-License-Identifier: GPL-3.0-only
//! Kernel-local VFS. A namespace and its handles stay on one owner thread.
//! No syscall ABI or implicit access to a global filesystem.
#![forbid(unsafe_code)]
#[cfg(not(test))]
mod boot;
#[cfg(not(test))]
pub use boot::init;
mod mount;
mod nsfs;
mod ram;

use alloc::{collections::BTreeMap, rc::Rc, string::String, vec::Vec};
use core::cell::RefCell;
use mount::{Lookup, Mount};
pub use mounty_abi::MountMode as Mode;
use ram::Node;

const MAX_PATH: usize = 1024;
// Bound recursion when dropping a tree on a 64 KiB kernel stack.
const MAX_COMPONENTS: usize = 32;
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
pub struct Namespace {
    controls: Rc<nsfs::Directory>,
    mounts: Rc<RefCell<MountTable>>,
}

impl Namespace {
    /// A private empty RAM root, with no inherited mounts or files.
    pub fn new() -> Self {
        let table = MountTable::from([(String::new(), Mount::root(false))]);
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
            .insert("/ns".into(), Mount::root(true));
        ns
    }

    pub fn clone_ns(&self) -> Result<Self> {
        let mut table = BTreeMap::new();
        for (path, grant) in self.mounts.borrow().iter() {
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
        if grant.control && !tail.is_empty() {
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
        if outer.control {
            return Err(Error::Access);
        }
        if (!dst.is_empty() && relative.is_empty()) || target.has_mounts(dst) {
            return Err(Error::Busy);
        }

        // Prepare the whole visible subtree before publishing any entry.
        // Never expose a covered lower directory under a nested mount.
        let (source, tail) = self.route(src);
        if source.control && dst.is_empty() {
            return Err(Error::Invalid);
        }
        let mut additions = BTreeMap::new();
        additions.insert(String::from(dst), source.derive(tail, Some(mode))?);
        for (path, grant) in self.mounts.borrow().iter() {
            if below(path, src) {
                let mut name = String::from(dst);
                name.push_str(&path[src.len()..]);
                key(&name)?;
                additions.insert(name, grant.derive("", Some(mode))?);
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
                table.insert(String::new(), Mount::root(false));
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
        let path = key(path)?;
        let found = self.walk(path)?;
        if found.node.is_some() {
            return Err(Error::Exists);
        }
        found.writable()?;
        found.set(Some(Node::new(kind)))
    }

    pub fn remove(&self, path: &str) -> Result<()> {
        let path = key(path)?;
        if self.mounts.borrow().contains_key(path) || self.has_mounts(path) {
            return Err(Error::Busy);
        }
        let found = self.walk(path)?;
        let node = found.node.as_ref().ok_or(Error::NotFound)?;
        found.writable()?;
        if node.kind() == Kind::Dir && !self.list(path)?.is_empty() {
            return Err(Error::NotEmpty);
        }
        found.remove()
    }

    // Check the mount and all its ancestors before dispatching virtual paths.
    fn resolve<'a>(&self, path: &'a str) -> Result<(&'a str, Lookup, Option<nsfs::File>)> {
        let (grant, tail) = self.route(path);
        if grant.control {
            let base = &path[..path.len() - tail.len()];
            let found = self.walk(base)?;
            let file = nsfs::File::lookup(self, tail)?;
            Ok((base, found, Some(file)))
        } else {
            Ok((path, self.walk(path)?, None))
        }
    }

    pub fn stat(&self, path: &str) -> Result<Stat> {
        let (_, found, virtual_file) = self.resolve(key(path)?)?;
        if let Some(file) = virtual_file {
            return file.stat(self, found.mode);
        }
        let node = found.node.ok_or(Error::NotFound)?;
        Ok(Stat {
            kind: node.kind(),
            size: node.len(),
            mode: found.mode,
        })
    }

    fn list(&self, path: &str) -> Result<Vec<String>> {
        self.directory(path)?;
        let (grant, tail) = self.route(path);
        let mut names = Vec::new();
        grant.lookup(tail, Some(&mut names))?;
        for mounted in self.mounts.borrow().keys() {
            if let Some((dir, name)) = mounted.rsplit_once('/') {
                if dir == path {
                    names.push(name.into());
                }
            }
        }
        names.sort_unstable();
        names.dedup();
        let mut child = String::from(path);
        child.push('/');
        let mut visible = Vec::new();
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

    pub fn open(&self, path: &str) -> Result<Handle<'_>> {
        let (path, found, file) = self.resolve(key(path)?)?;
        let id = found.node.ok_or(Error::NotFound)?.id;
        let virtual_file = file.map(|f| f.open(self, found.mode)).transpose()?;
        Ok(Handle {
            ns: self,
            virtual_file,
            path: path.into(),
            grant: self.route(path).0,
            id,
            pos: 0,
        })
    }
}

/// Dropping a handle closes it. Each operation rechecks both the grant
/// and the node identity, including through renamed mount chains.
pub struct Handle<'a> {
    ns: &'a Namespace,
    virtual_file: Option<nsfs::File>,
    path: String,
    grant: Rc<Mount>,
    id: Rc<()>,
    pos: usize,
}

impl Handle<'_> {
    fn check(&self) -> Result<Lookup> {
        if !Rc::ptr_eq(&self.grant, &self.ns.route(&self.path).0) {
            return Err(Error::Access);
        }
        let found = self.ns.walk(&self.path).map_err(|_| Error::Access)?;
        if !found
            .node
            .as_ref()
            .is_some_and(|n| Rc::ptr_eq(&self.id, &n.id))
        {
            return Err(Error::Access);
        }
        Ok(found)
    }

    /// Bind an image to the live table without inheriting the caller's controls.
    pub fn bind_namespace(&self) -> Result<Namespace> {
        let mode = self.check()?.mode;
        let target = self
            .virtual_file
            .as_ref()
            .ok_or(Error::Invalid)?
            .target(self.ns, mode)?;
        Ok(Namespace {
            controls: Rc::default(),
            mounts: Rc::clone(&target.mounts),
        })
    }

    pub fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        let found = self.check()?;
        let n = match &self.virtual_file {
            Some(file) => file.read(self.ns, self.pos, buf)?,
            None => found.node.ok_or(Error::Access)?.read(self.pos, buf)?,
        };
        self.pos += n;
        Ok(n)
    }

    pub fn write(&mut self, buf: &[u8]) -> Result<usize> {
        let found = self.check()?;
        if let Some(file) = &self.virtual_file {
            return file.write(self.ns, found.mode, buf);
        }
        found.write(self.pos, buf)?;
        self.pos += buf.len();
        Ok(buf.len())
    }

    pub fn readdir(&self) -> Result<Vec<String>> {
        self.check()?;
        match &self.virtual_file {
            Some(file) => file.list(self.ns),
            None => self.ns.list(&self.path),
        }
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
