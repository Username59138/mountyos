// SPDX-License-Identifier: GPL-3.0-only
//! Contextual namespace control. Mounts share the interface, never the
//! caller's child table. Only control handles keep a child grant alive.
use super::{Error, Kind, Mode, Namespace, Result, Stat, MAX_PATH};
use alloc::{
    collections::BTreeMap,
    format,
    rc::{Rc, Weak},
    string::{String, ToString},
    vec,
    vec::Vec,
};
use core::{
    cell::{Cell, RefCell},
    fmt::Write,
};

#[derive(Default)]
pub(super) struct Directory {
    next: Cell<u64>,
    children: RefCell<BTreeMap<u64, Weak<Child>>>,
}

struct Child {
    owner: Weak<Directory>,
    id: u64,
    ns: Namespace,
}

impl Drop for Child {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.upgrade() {
            owner.children.borrow_mut().remove(&self.id);
        }
    }
}

impl Directory {
    fn insert(self: &Rc<Self>, ns: Namespace) -> Result<Rc<Child>> {
        let id = self.next.get().checked_add(1).ok_or(Error::Limit)?;
        self.next.set(id);
        let child = Rc::new(Child {
            owner: Rc::downgrade(self),
            id,
            ns,
        });
        self.children.borrow_mut().insert(id, Rc::downgrade(&child));
        Ok(child)
    }

    fn get(&self, id: u64) -> Result<Rc<Child>> {
        self.children
            .borrow()
            .get(&id)
            .and_then(Weak::upgrade)
            .ok_or(Error::NotFound)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Entry {
    Root,
    New,
    Clone,
    Dir,
    Ctl,
    Status,
    Mounts,
}

pub(super) struct File {
    entry: Entry,
    id: Option<u64>,
    lease: Option<Rc<Child>>,
}

impl File {
    // Lookup is side-effect free. Only opening a factory allocates a child.
    pub fn lookup(owner: &Namespace, tail: &str) -> Result<Self> {
        let mut id = None;
        let entry = match tail {
            "" => Entry::Root,
            "/new" => Entry::New,
            "/clone" => Entry::Clone,
            _ => {
                let mut parts = tail[1..].split('/');
                let name = parts.next().ok_or(Error::NotFound)?;
                if name != "self" {
                    if name.starts_with('0') || !name.bytes().all(|c| c.is_ascii_digit()) {
                        return Err(Error::NotFound);
                    }
                    let n = name.parse().map_err(|_| Error::NotFound)?;
                    owner.controls.get(n)?;
                    id = Some(n);
                }
                let entry = match parts.next() {
                    None => Entry::Dir,
                    Some("ctl") => Entry::Ctl,
                    Some("status") => Entry::Status,
                    Some("mounts") => Entry::Mounts,
                    _ => return Err(Error::NotFound),
                };
                if parts.next().is_some() {
                    return Err(Error::NotDir);
                }
                entry
            }
        };
        Ok(Self {
            entry,
            id,
            lease: None,
        })
    }

    pub fn open(mut self, owner: &Namespace, mode: Mode) -> Result<Self> {
        match self.entry {
            Entry::New | Entry::Clone => {
                if mode != Mode::Write {
                    return Err(Error::Access);
                }
                let ns = if self.entry == Entry::Clone {
                    owner.clone_ns()?
                } else {
                    Namespace::new()
                };
                let child = owner.controls.insert(ns)?;
                self.entry = Entry::Ctl;
                self.id = Some(child.id);
                self.lease = Some(child);
            }
            Entry::Ctl => {
                if let Some(id) = self.id {
                    self.lease = Some(owner.controls.get(id)?);
                }
            }
            _ => {}
        }
        Ok(self)
    }

    fn label(&self) -> String {
        self.id.map_or_else(|| "self".into(), |n| n.to_string())
    }

    fn text(&self, owner: &Namespace) -> Result<String> {
        let child = self.id.map(|id| owner.controls.get(id)).transpose()?;
        let ns = child.as_ref().map_or(owner, |child| &child.ns);
        match self.entry {
            Entry::Ctl => Ok(format!("{}\n", self.label())),
            Entry::Status | Entry::Mounts => {
                let mut text = String::new();
                let mut count = 0;
                for path in ns.mounts.borrow().keys() {
                    let info = match ns.walk(path) {
                        Ok(info) => info,
                        Err(Error::NotFound | Error::NotDir) => continue,
                        Err(e) => return Err(e),
                    };
                    count += 1;
                    if self.entry == Entry::Mounts {
                        let name = if path.is_empty() { "/" } else { path };
                        // Keep each entry on one line even for arbitrary RAM names.
                        for c in name.chars() {
                            if c.is_control() || c == '\\' {
                                text.extend(c.escape_default());
                            } else {
                                text.push(c);
                            }
                        }
                        writeln!(text, "\tw={}", info.mode as u8).unwrap();
                    }
                }
                if self.entry == Entry::Status {
                    writeln!(text, "id {}\nmounts {count}", self.label()).unwrap();
                }
                Ok(text)
            }
            Entry::Root | Entry::Dir => Err(Error::IsDir),
            Entry::New | Entry::Clone => Ok(String::new()),
        }
    }

    pub fn stat(&self, owner: &Namespace, mode: Mode) -> Result<Stat> {
        let dir = matches!(self.entry, Entry::Root | Entry::Dir);
        let writable = matches!(
            self.entry,
            Entry::Root | Entry::Ctl | Entry::New | Entry::Clone
        );
        Ok(Stat {
            kind: if dir { Kind::Dir } else { Kind::File },
            mode: if writable { mode } else { Mode::Read },
            size: if dir { 0 } else { self.text(owner)?.len() },
        })
    }

    pub fn list(&self, owner: &Namespace) -> Result<Vec<String>> {
        match self.entry {
            Entry::Root => {
                let mut names = vec![String::from("clone"), "new".into(), "self".into()];
                names.extend(
                    owner
                        .controls
                        .children
                        .borrow()
                        .keys()
                        .map(ToString::to_string),
                );
                names.sort_unstable();
                Ok(names)
            }
            Entry::Dir => {
                if let Some(id) = self.id {
                    owner.controls.get(id)?;
                }
                Ok(vec!["ctl".into(), "mounts".into(), "status".into()])
            }
            _ => Err(Error::NotDir),
        }
    }

    pub fn read(&self, owner: &Namespace, pos: usize, buf: &mut [u8]) -> Result<usize> {
        let text = self.text(owner)?;
        let bytes = text.as_bytes().get(pos..).unwrap_or_default();
        let n = bytes.len().min(buf.len());
        buf[..n].copy_from_slice(&bytes[..n]);
        Ok(n)
    }

    pub(super) fn target<'a>(&'a self, owner: &'a Namespace, mode: Mode) -> Result<&'a Namespace> {
        if self.entry != Entry::Ctl || mode != Mode::Write {
            return Err(Error::Access);
        }
        Ok(self.lease.as_ref().map_or(owner, |child| &child.ns))
    }

    pub fn write(&self, owner: &Namespace, mode: Mode, buf: &[u8]) -> Result<usize> {
        let target = self.target(owner, mode)?;
        if buf.len() > 2 * MAX_PATH + 16 {
            return Err(Error::Limit);
        }
        let text = core::str::from_utf8(buf).map_err(|_| Error::Invalid)?;
        let line = text.strip_suffix('\n').unwrap_or(text);
        if line.chars().any(|c| c.is_control() && c != '\t') {
            return Err(Error::Invalid);
        }
        // Tabs allow paths with spaces. One complete command per write.
        let sep = if line.contains('\t') { '\t' } else { ' ' };
        let mut fields = line.split(sep);
        match (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) {
            (Some("mount"), Some(src), Some(dst), Some(w), None) => {
                let mode = match w {
                    "0" => Mode::Read,
                    "1" => Mode::Write,
                    "2" => Mode::Ram,
                    _ => return Err(Error::Invalid),
                };
                owner.mount(target, src, dst, mode)?;
            }
            (Some("unmount"), Some(path), None, None, None) => target.unmount(path)?,
            (Some("restrict"), Some(path), Some("0"), None, None) => target.restrict(path)?,
            _ => return Err(Error::Invalid),
        }
        Ok(buf.len())
    }
}
