// SPDX-License-Identifier: GPL-3.0-only
//! Namespace IDs are local to the caller. A binding shares only the live table.
use super::{Backend, Error, Mode, Mount, Namespace, Result};
use alloc::{
    rc::Rc,
    string::{String, ToString},
    vec::Vec,
};
use core::cell::{Cell, RefCell};

const MAX_NS: usize = 256;

#[derive(Default)]
pub(super) struct Directory {
    next: Cell<u64>,
    entries: RefCell<Vec<(u64, Namespace)>>,
}

impl Namespace {
    pub fn ns_create(&self) -> Result<u64> {
        self.register(Self::new())
    }
    pub fn ns_clone(&self) -> Result<u64> {
        self.register(self.clone_ns()?)
    }

    fn register(&self, ns: Self) -> Result<u64> {
        let mut entries = self.controls.entries.borrow_mut();
        if entries.len() >= MAX_NS {
            return Err(Error::Limit);
        }
        entries.try_reserve(1).map_err(|_| Error::NoSpace)?;
        let id = self.controls.next.get() + 1;
        if id >= mounty_abi::syscall::FD_BASE {
            return Err(Error::Limit);
        }
        self.controls.next.set(id);
        entries.push((id, ns));
        Ok(id)
    }

    pub fn close_ns(&self, id: u64) -> Result<()> {
        let mut entries = self.controls.entries.borrow_mut();
        let index = entries
            .binary_search_by_key(&id, |entry| entry.0)
            .map_err(|_| Error::NotFound)?;
        entries.remove(index);
        Ok(())
    }

    pub fn target(&self, id: u64) -> Result<Self> {
        if id == 0 {
            return Ok(self.clone());
        }
        let entries = self.controls.entries.borrow();
        let index = entries
            .binary_search_by_key(&id, |entry| entry.0)
            .map_err(|_| Error::NotFound)?;
        Ok(entries[index].1.clone())
    }

    // Spawn shares the table and gives the new caller a fresh ID directory.
    pub fn bind(&self, id: u64) -> Result<Self> {
        Ok(Self {
            mounts: self.target(id)?.mounts,
            controls: Rc::default(),
        })
    }

    pub(super) fn names(&self) -> Result<Vec<String>> {
        let entries = self.controls.entries.borrow();
        let mut names = Vec::new();
        names
            .try_reserve_exact(entries.len() + 1)
            .map_err(|_| Error::NoSpace)?;
        for (id, _) in entries.iter() {
            names.push(id.to_string());
        }
        names.push("self".into());
        Ok(names)
    }

    // Each crossing consumes a component of the already bounded input path.
    // Re-walk the route on every FD operation so closing an ID or replacing
    // an intermediate mount also invalidates handles opened through it.
    pub(super) fn locate<'a>(&self, mut path: &'a str) -> Result<View<'a>> {
        let mut ns = self.clone();
        let mut route = Vec::new();
        let mut readonly = false;
        loop {
            let (grant, tail) = ns.route(path);
            route.push(grant.clone());
            if grant.backend != Backend::Ns || tail.is_empty() {
                return Ok(View {
                    ns,
                    path,
                    tail,
                    grant,
                    route,
                    readonly,
                });
            }
            let prefix = &path[..path.len() - tail.len()];
            let found = ns.walk(prefix)?;
            found.node.ok_or(Error::NotFound)?;
            readonly |= found.mode == Mode::Read;
            let name = tail[1..].split('/').next().ok_or(Error::Invalid)?;
            if name != "self" {
                if name.starts_with('0') || !name.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(Error::NotFound);
                }
                ns = ns.target(name.parse().map_err(|_| Error::NotFound)?)?;
            }
            path = &tail[name.len() + 1..];
        }
    }
}

pub(super) struct View<'a> {
    pub ns: Namespace,
    pub path: &'a str,
    pub tail: &'a str,
    pub grant: Rc<Mount>,
    pub route: Vec<Rc<Mount>>,
    pub readonly: bool,
}
impl View<'_> {
    pub fn lookup(&self) -> Result<super::Lookup> {
        let base = if matches!(self.grant.backend, Backend::Service(_)) {
            &self.path[..self.path.len() - self.tail.len()]
        } else {
            self.path
        };
        let mut found = self.ns.walk(base)?;
        if self.readonly
            || (self.grant.backend == Backend::Proc
                && (self.tail.ends_with("/status")
                    || self.tail.ends_with("/memory")
                    || self.tail.ends_with("/wait")))
        {
            found.mode = Mode::Read;
        }
        Ok(found)
    }
}
