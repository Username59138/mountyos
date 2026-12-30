// SPDX-License-Identifier: GPL-3.0-only
//! A sparse tree. Only modified paths need entries in an upper layer.
use super::{Error, Kind, Result};
use alloc::{collections::BTreeMap, rc::Rc, string::String, vec::Vec};
use core::cell::RefCell;

#[derive(Default)]
struct Data {
    bytes: Vec<u8>,
    #[cfg(not(test))]
    pages: Option<Rc<crate::mm::Buffer>>,
}

impl Data {
    fn len(&self) -> usize {
        #[cfg(not(test))]
        if let Some(buf) = &self.pages {
            return buf.len();
        }
        self.bytes.len()
    }
    fn read(&self, pos: usize, out: &mut [u8]) {
        #[cfg(not(test))]
        if let Some(buf) = &self.pages {
            return buf.read(pos, out);
        }
        out.copy_from_slice(&self.bytes[pos..pos + out.len()]);
    }
}

#[derive(Clone)]
pub(super) struct Node {
    pub id: Rc<()>,
    data: Option<Rc<RefCell<Data>>>,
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
            data.read(pos, &mut buf[..n]);
        }
        Ok(n)
    }

    #[cfg(not(test))]
    pub fn buffer(&self) -> Result<Rc<crate::mm::Buffer>> {
        let mut data = self.data.as_ref().ok_or(Error::IsDir)?.borrow_mut();
        if let Some(buf) = &data.pages {
            return Ok(buf.clone());
        }
        let buf = crate::mm::Buffer::new(data.len()).ok_or(Error::NoSpace)?;
        buf.write(0, &data.bytes);
        data.bytes = Vec::new();
        data.pages = Some(buf.clone());
        Ok(buf)
    }

    #[cfg(not(test))]
    pub fn mapped(&self, buf: &Rc<crate::mm::Buffer>) -> bool {
        self.data.as_ref().is_some_and(|data| {
            data.borrow()
                .pages
                .as_ref()
                .is_some_and(|p| Rc::ptr_eq(p, buf))
        })
    }

    // Copy up on the first write only. Preserve the logical node identity
    // for other open handles to this view, never for a remove + recreate.
    pub fn write(&self, pos: usize, buf: &[u8], copy: bool) -> Result<Self> {
        let data = self.data.as_ref().ok_or(Error::IsDir)?;
        let end = pos.checked_add(buf.len()).ok_or(Error::NoSpace)?;
        let size = end.max(data.borrow().len());
        let target = if copy { Rc::default() } else { data.clone() };
        {
            let mut out = target.borrow_mut();
            #[cfg(not(test))]
            if let Some(pages) = &out.pages {
                if end <= pages.len() {
                    pages.write(pos, buf);
                    return Ok(self.clone());
                }
                if Rc::strong_count(pages) > 1 {
                    return Err(Error::Busy);
                }
                let mut bytes = Vec::new();
                bytes.try_reserve_exact(size).map_err(|_| Error::NoSpace)?;
                bytes.resize(pages.len(), 0);
                pages.read(0, &mut bytes);
                out.bytes = bytes;
                out.pages = None;
            }
            let len = out.len();
            out.bytes
                .try_reserve(size - len)
                .map_err(|_| Error::NoSpace)?;
            out.bytes.resize(size, 0);
            if copy {
                let src = data.borrow();
                src.read(0, &mut out.bytes[..src.len()]);
            }
            out.bytes[pos..end].copy_from_slice(buf);
        }
        Ok(Self {
            id: self.id.clone(),
            data: Some(target),
        })
    }

    pub fn replace(&self, bytes: &[u8]) -> Result<()> {
        let mut out = self.data.as_ref().ok_or(Error::IsDir)?.borrow_mut();
        #[cfg(not(test))]
        if out.pages.is_some() {
            return Err(Error::Busy);
        }
        if bytes.len() > out.bytes.capacity() {
            let mut next = Vec::new();
            next.try_reserve_exact(bytes.len())
                .map_err(|_| Error::NoSpace)?;
            next.extend_from_slice(bytes);
            out.bytes = next;
        } else {
            out.bytes.clear();
            out.bytes.extend_from_slice(bytes);
        }
        Ok(())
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
