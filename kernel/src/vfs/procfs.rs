// SPDX-License-Identifier: GPL-3.0-only
//! The scheduler owns membership. Only a group mount grants process access.
use super::{Backend, Error, Kind, Mount, Namespace, Node, Result};
use alloc::{format, rc::Rc};

#[derive(Clone)]
pub struct Group(Rc<Mount>);

impl Group {
    pub fn new() -> Self {
        Self(Mount::root(Backend::Proc))
    }

    pub fn publish(&self, ns: &Namespace, path: &str) -> Result<()> {
        ns.install(path, self.0.derive("", None)?)
    }

    pub fn insert(&self, pid: u64, parent: u64, bytes: usize) -> Result<()> {
        let path = format!("/{pid}");
        if self.0.lookup(&path, None)?.node.is_some() {
            return Err(Error::Exists);
        }
        let status = file(format!("pid {pid}\nparent {parent}\n").as_bytes())?;
        let memory = file(format!("{bytes}\n").as_bytes())?;
        let priority = file(b"1\n")?;
        let mut layer = self.0.base_layer().borrow_mut();
        layer.set(&path, Some(Node::new(Kind::Dir)), false);
        for (name, node) in [
            ("status", status),
            ("memory", memory),
            ("priority", priority),
        ] {
            layer.set(&format!("{path}/{name}"), Some(node), false);
        }
        Ok(())
    }

    pub fn retire(&self, pid: u64) {
        self.0.base_layer().borrow_mut().unlink(&format!("/{pid}"));
    }

    pub fn quantum(&self, pid: u64) -> Option<u8> {
        let node = self
            .0
            .lookup(&format!("/{pid}/priority"), None)
            .ok()?
            .node?;
        let mut value = [0];
        node.read(0, &mut value).ok()?;
        Some(value[0] - b'0')
    }
}

fn file(bytes: &[u8]) -> Result<Node> {
    Node::new(Kind::File).write(0, bytes, false)
}

pub(super) fn remove(grant: &Mount, tail: &str) -> Result<()> {
    if tail[1..].contains('/') {
        return Err(Error::Access);
    }
    grant.base_layer().borrow_mut().unlink(tail);
    Ok(())
}

pub(super) fn priority(grant: &Rc<Mount>, tail: &str, data: &[u8]) -> Result<()> {
    if !tail.ends_with("/priority") {
        return Err(Error::Access);
    }
    let [digit @ b'1'..=b'8'] = data.strip_suffix(b"\n").unwrap_or(data) else {
        return Err(Error::Invalid);
    };
    grant.lookup(tail, None)?.write(0, &[*digit, b'\n'])
}
