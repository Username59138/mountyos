// SPDX-License-Identifier: GPL-3.0-only
//! A sparse tree. Only modified paths need entries in an upper layer.
use super::{Error, Kind, Result};
use alloc::{collections::BTreeMap, rc::Rc, string::String, vec::Vec};
use core::cell::RefCell;

#[derive(Clone)]
pub(super) struct Node {
    pub id: Rc<()>,
    data: Option<Rc<RefCell<Vec<u8>>>>,
}

impl Node {
    pub fn new(kind: Kind) -> Self {
        Self {
            id: Rc::new(()),
            data: (kind == Kind::File).then(Default::default),
        }
    }

    pub fn kind(&self) -> Kind {
        if self.data.is_some() {
            Kind::File
        } else {
            Kind::Dir
        }
    }

    pub fn len(&self) -> usize {
        self.data.as_ref().map_or(0, |v| v.borrow().len())
    }

    pub fn read(&self, pos: usize, buf: &mut [u8]) -> Result<usize> {
        let data = self.data.as_ref().ok_or(Error::IsDir)?.borrow();
        let n = buf.len().min(data.len().saturating_sub(pos));
        if n != 0 {
            buf[..n].copy_from_slice(&data[pos..pos + n]);
        }
        Ok(n)
    }

    // Copy up on the first write only. Preserve the logical node identity
    // for other open handles to this view, never for a remove + recreate.
    pub fn write(&self, pos: usize, buf: &[u8], copy: bool) -> Result<Self> {
        let data = self.data.as_ref().ok_or(Error::IsDir)?;
        let end = pos.checked_add(buf.len()).ok_or(Error::NoSpace)?;
        let size = end.max(data.borrow().len());
        let target = if copy {
            Rc::new(RefCell::new(Vec::new()))
        } else {
            data.clone()
        };
        {
            let mut out = target.borrow_mut();
            let len = out.len();
            out.try_reserve_exact(size - len)
                .map_err(|_| Error::NoSpace)?;
            if copy {
                out.extend_from_slice(&data.borrow());
            }
            out.resize(size, 0);
            out[pos..end].copy_from_slice(buf);
        }
        Ok(Self {
            id: self.id.clone(),
            data: Some(target),
        })
    }
}

enum Change {
    Node(Node),
    Whiteout,
}

#[derive(Default)]
pub(super) struct Layer {
    change: Option<Change>,
    children: BTreeMap<String, Layer>,
    // A namespace mask keeps subsequent creations local, even on W_WRITE.
    masked: bool,
}

impl Layer {
    pub fn set(&mut self, path: &str, node: Option<Node>, mask: bool) {
        let mut slot = self;
        for part in path.split('/').filter(|s| !s.is_empty()) {
            slot = slot.children.entry(part.into()).or_default();
        }
        slot.masked |= mask;
        slot.change = Some(node.map_or(Change::Whiteout, Change::Node));
        slot.children.clear();
    }

    // A base filesystem has nothing below it to mask.
    pub fn unlink(&mut self, path: &str) {
        let (dir, name) = path.rsplit_once('/').expect("cannot remove root");
        let mut slot = self;
        for part in dir.split('/').filter(|s| !s.is_empty()) {
            slot = slot.children.get_mut(part).expect("existing parent");
        }
        slot.children.remove(name);
    }

    // A newly created directory is opaque. A sparse path that only holds
    // changes to descendants merges with the lower directory instead.
    pub fn lookup(
        &self,
        path: &str,
        node: &mut Option<Node>,
        names: &mut Option<&mut Vec<String>>,
    ) -> bool {
        let mut slot = self;
        let mut masked = false;
        let mut parts = path.split('/').filter(|s| !s.is_empty());
        loop {
            masked |= slot.masked;
            if slot.change.is_some() {
                *node = None;
                if let Some(names) = names {
                    names.clear();
                }
            }
            let Some(name) = parts.next() else { break };
            let Some(child) = slot.children.get(name) else {
                return masked;
            };
            slot = child;
        }
        if let Some(Change::Node(value)) = &slot.change {
            *node = Some(value.clone());
        }
        if let Some(names) = names {
            names.extend(slot.children.keys().cloned());
        }
        masked
    }
}
