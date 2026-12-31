// SPDX-License-Identifier: GPL-3.0-only
//! A mount points to a specific earlier grant, never back into a mutable
//! namespace table. This keeps alias chains acyclic even for self-mounts.
use super::{
    ram::{Layer, Node},
    Error, Kind, Mode, Result, MAX_COMPONENTS, MAX_PATH,
};
use alloc::{rc::Rc, string::String, vec::Vec};
use core::cell::{Cell, RefCell};

const MAX_DEPTH: usize = 16;

struct Source {
    grant: Rc<Mount>,
    path: String,
    id: Rc<()>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Backend {
    Ram,
    Ns,
    Proc,
    Sys,
    Cons,
    Service(u64),
}

pub(super) struct Mount {
    pub backend: Backend,
    source: Option<Source>,
    mode: Cell<Option<Mode>>,
    live: Cell<bool>,
    layer: RefCell<Layer>,
    proc: Option<Rc<RefCell<super::procfs::State>>>,
}

pub(super) struct Lookup {
    pub node: Option<Node>,
    pub mode: Mode,
    writer: Rc<Mount>,
    path: String,
}

impl Lookup {
    pub fn writable(&self) -> Result<()> {
        if self.mode == Mode::Read {
            Err(Error::Access)
        } else {
            Ok(())
        }
    }

    pub fn set(&self, node: Option<Node>) -> Result<()> {
        self.writable()?;
        let mut layer = self.writer.layer.borrow_mut();
        if self.writer.source.is_none() && node.is_none() {
            layer.unlink(&self.path);
        } else {
            layer.set(&self.path, node, false);
        }
        Ok(())
    }

    pub fn remove(&self) -> Result<()> {
        self.writable()?;
        // A mask in a derived namespace may hide a non-empty source.
        // Check the actual write destination as well as the caller's view.
        if self
            .node
            .as_ref()
            .is_some_and(|node| node.kind() == Kind::Dir)
        {
            let mut names = Vec::new();
            self.writer.lookup(&self.path, Some(&mut names))?;
            names.sort_unstable();
            names.dedup();
            let mut child = self.path.clone();
            for name in names {
                child.truncate(self.path.len());
                child.push('/');
                child.push_str(&name);
                if self.writer.lookup(&child, None)?.node.is_some() {
                    return Err(Error::NotEmpty);
                }
            }
        }
        self.set(None)
    }

    fn needs_copy(&self) -> bool {
        let mut own = None;
        self.writer
            .layer
            .borrow()
            .lookup(&self.path, &mut own, &mut None);
        own.is_none()
    }

    #[cfg(not(test))]
    pub fn copy_up(&self) -> Result<()> {
        self.writable()?;
        if self.needs_copy() {
            let node = self.node.as_ref().ok_or(Error::NotFound)?;
            self.set(Some(node.write(0, &[], true)?))?;
        }
        Ok(())
    }

    pub fn write(&self, pos: usize, buf: &[u8]) -> Result<()> {
        self.writable()?;
        let node = self.node.as_ref().ok_or(Error::NotFound)?;
        if node.kind() == Kind::Dir {
            return Err(Error::IsDir);
        }
        if buf.is_empty() {
            return Ok(());
        }
        let copy = self.needs_copy();
        let updated = node.write(pos, buf, copy)?;
        if copy {
            self.set(Some(updated))?;
        }
        Ok(())
    }
}

impl Mount {
    fn new(
        source: Option<Source>,
        mode: Option<Mode>,
        backend: Backend,
        proc: Option<Rc<RefCell<super::procfs::State>>>,
    ) -> Rc<Self> {
        Rc::new(Self {
            source,
            backend,
            mode: Cell::new(mode),
            live: Cell::new(true),
            layer: RefCell::default(),
            proc,
        })
    }

    fn root_with(
        backend: Backend,
        kind: Kind,
        proc: Option<Rc<RefCell<super::procfs::State>>>,
    ) -> Rc<Self> {
        let base = Self::new(None, Some(Mode::Write), backend, proc.clone());
        let root = Node::new(kind);
        base.layer.borrow_mut().set("", Some(root.clone()), false);
        // Keep namespace masks separate from the underlying RAM filesystem.
        Self::new(
            Some(Source {
                grant: base,
                path: String::new(),
                id: root.id,
            }),
            None,
            backend,
            proc,
        )
    }

    pub fn root(backend: Backend) -> Rc<Self> {
        Self::root_with(backend, Kind::Dir, None)
    }

    pub fn root_file(backend: Backend) -> Rc<Self> {
        Self::root_with(backend, Kind::File, None)
    }

    pub fn root_proc(state: Rc<RefCell<super::procfs::State>>) -> Rc<Self> {
        Self::root_with(Backend::Proc, Kind::Dir, Some(state))
    }

    pub fn root_sys() -> Rc<Self> {
        let base = Self::new(None, Some(Mode::Read), Backend::Sys, None);
        let root = Node::new(Kind::Dir);
        let id = root.id.clone();
        {
            let mut layer = base.layer.borrow_mut();
            layer.set("", Some(root), false);
            for path in super::sysfs::ENTRIES {
                layer.set(path, Some(Node::new(Kind::File)), false);
            }
        }
        Self::new(
            Some(Source {
                grant: base,
                path: String::new(),
                id,
            }),
            None,
            Backend::Sys,
            None,
        )
    }

    pub fn proc_state(&self) -> Option<&Rc<RefCell<super::procfs::State>>> {
        self.proc.as_ref()
    }

    pub fn derive(self: &Rc<Self>, path: &str, mode: Option<Mode>) -> Result<Rc<Self>> {
        // A byte overlay cannot isolate the effects of control commands.
        if self.backend != Backend::Ram && (mode == Some(Mode::Ram) || !path.is_empty()) {
            return Err(Error::Access);
        }
        let found = self.lookup(path, None)?;
        if mode == Some(Mode::Write) {
            found.writable()?;
        }
        let id = found.node.ok_or(Error::NotFound)?.id;
        let mut depth = 1;
        let mut cursor = self;
        while let Some(src) = &cursor.source {
            depth += 1;
            if depth >= MAX_DEPTH {
                return Err(Error::Limit);
            }
            cursor = &src.grant;
        }
        Ok(Self::new(
            Some(Source {
                grant: self.clone(),
                path: path.into(),
                id,
            }),
            mode,
            self.backend,
            self.proc.clone(),
        ))
    }

    // Installing a mount masks the destination in its old grant. Reject
    // changes that would immediately invalidate the new source, including
    // a source arriving through another namespace.
    pub fn depends_on(&self, outer: &Rc<Self>, path: &str) -> bool {
        let mut current = self;
        let mut prefix = String::new();
        while let Some(src) = &current.source {
            prefix.insert_str(0, &src.path);
            if Rc::ptr_eq(&src.grant, outer) {
                return prefix == path || super::below(&prefix, path);
            }
            current = &src.grant;
        }
        false
    }

    pub(super) fn base_layer(&self) -> &RefCell<Layer> {
        let mut root = self;
        while let Some(src) = &root.source {
            root = &src.grant;
        }
        &root.layer
    }

    pub fn detach(&self) {
        self.live.set(false);
    }
    pub fn mask(&self, path: &str) {
        self.layer.borrow_mut().set(path, None, true);
    }
    pub fn restrict(&self) {
        self.mode.set(Some(Mode::Read));
    }

    pub fn is_masked(self: &Rc<Self>, path: &str) -> bool {
        let mut cursor = self;
        let mut key = String::from(path);
        let mut dummy = None;
        while let Some(source) = &cursor.source {
            if cursor.layer.borrow().lookup(&key, &mut dummy, &mut None) {
                return true;
            }
            key.insert_str(0, &source.path);
            cursor = &source.grant;
        }
        false
    }

    pub fn lookup(self: &Rc<Self>, path: &str, names: Option<&mut Vec<String>>) -> Result<Lookup> {
        // Check each delegated root (and every intermediate ancestor directory
        // along its source path) against its original node so revoking an
        // ancestor or replacing a file never revives a dependent capability.
        let mut cursor = self;
        while let Some(src) = &cursor.source {
            if src.grant.source.is_none() && src.path.is_empty() {
                if !src.grant.live.get() {
                    return Err(Error::NotFound);
                }
                break;
            }
            for (i, _) in src.path.match_indices('/') {
                let dir = src
                    .grant
                    .project(&src.path[..i], None)?
                    .node
                    .ok_or(Error::NotFound)?;
                if dir.kind() != Kind::Dir {
                    return Err(Error::NotFound);
                }
            }
            let node = src
                .grant
                .project(&src.path, None)?
                .node
                .ok_or(Error::NotFound)?;
            if !Rc::ptr_eq(&src.id, &node.id) {
                return Err(Error::NotFound);
            }
            cursor = &src.grant;
        }
        self.project(path, names)
    }

    fn project(self: &Rc<Self>, path: &str, mut names: Option<&mut Vec<String>>) -> Result<Lookup> {
        let mut chain = Vec::new();
        let mut cursor = self;
        let mut key = String::from(path);
        loop {
            if !cursor.live.get() {
                return Err(Error::NotFound);
            }
            chain.push((cursor, key.len()));
            let Some(source) = &cursor.source else { break };
            if key.len() + source.path.len() > MAX_PATH {
                return Err(Error::Limit);
            }
            key.insert_str(0, &source.path);
            cursor = &source.grant;
        }
        if key.matches('/').count() > MAX_COMPONENTS {
            return Err(Error::Limit);
        }
        let mut writer = cursor;
        let mut write_len = key.len();
        let mut mode = Mode::Write;
        let mut node = None;
        for (grant, len) in chain.into_iter().rev() {
            let path = &key[key.len() - len..];
            let masked = grant.layer.borrow().lookup(path, &mut node, &mut names);
            match grant.mode.get() {
                Some(Mode::Read) => mode = Mode::Read,
                Some(Mode::Write) if mode != Mode::Read => mode = Mode::Write,
                Some(Mode::Ram) => mode = Mode::Ram,
                _ => {}
            }
            if masked || grant.mode.get() == Some(Mode::Ram) {
                writer = grant;
                write_len = len;
            }
        }
        Ok(Lookup {
            node,
            mode,
            writer: writer.clone(),
            path: key[key.len() - write_len..].into(),
        })
    }
}
