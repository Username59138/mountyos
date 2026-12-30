// SPDX-License-Identifier: GPL-3.0-only
//! The scheduler owns membership. Only a group mount grants process access.
use super::{mount::Lookup, nsfs, Backend, Error, Kind, Mount, Namespace, Node, Result};
use alloc::{
    collections::{BTreeMap, VecDeque},
    format,
    rc::Rc,
    string::String,
};
use core::cell::RefCell;

const MAX_EXITED: usize = 64;

struct Live {
    parent: u64,
    status: Node,
    done: Rc<RefCell<Option<String>>>,
}

#[derive(Default)]
pub(super) struct State {
    live: BTreeMap<u64, Live>,
    exited: VecDeque<(u64, u64, Rc<RefCell<Option<String>>>)>,
}

#[derive(Clone)]
pub(super) struct Waiter {
    pub done: Rc<RefCell<Option<String>>>,
    pub tail_len: usize,
}

#[derive(Clone)]
pub struct Group {
    mount: Rc<Mount>,
    state: Rc<RefCell<State>>,
}

impl Group {
    pub fn new() -> Self {
        let state = Rc::new(RefCell::new(State::default()));
        Self {
            mount: Mount::root_proc(state.clone()),
            state,
        }
    }

    pub fn publish(&self, ns: &Namespace, path: &str) -> Result<()> {
        ns.install(path, self.mount.derive("", None)?)
    }

    pub fn insert(&self, pid: u64, parent: u64, bytes: usize) -> Result<()> {
        let path = format!("/{pid}");
        if self.state.borrow().live.contains_key(&pid)
            || self.mount.lookup(&path, None)?.node.is_some()
        {
            return Err(Error::Exists);
        }
        let status = file(format!("pid {pid}\nparent {parent}\n").as_bytes())?;
        let memory = file(format!("{bytes}\n").as_bytes())?;
        let priority = file(b"1\n")?;
        let wait = Node::new(Kind::File);
        let done = Rc::new(RefCell::new(None));
        self.state.borrow_mut().live.insert(
            pid,
            Live {
                parent,
                status: status.clone(),
                done,
            },
        );
        let mut layer = self.mount.base_layer().borrow_mut();
        layer.set(&path, Some(Node::new(Kind::Dir)), false);
        for (name, node) in [
            ("status", status),
            ("memory", memory),
            ("priority", priority),
            ("wait", wait),
        ] {
            layer.set(&format!("{path}/{name}"), Some(node), false);
        }
        Ok(())
    }

    pub fn retire(&self, pid: u64, reason: &str) {
        self.mount
            .base_layer()
            .borrow_mut()
            .unlink(&format!("/{pid}"));
        let mut state = self.state.borrow_mut();
        let Some(entry) = state.live.remove(&pid) else {
            return;
        };
        *entry.done.borrow_mut() = Some(String::from(reason));
        state.exited.retain(|(_, parent, _)| *parent != pid);
        let adopter = if state.live.contains_key(&1) { 1 } else { 0 };
        for (&child_pid, child) in state.live.iter_mut() {
            if child.parent == pid {
                child.parent = adopter;
                let text = format!("pid {child_pid}\nparent {adopter}\n");
                let _ = child.status.replace(text.as_bytes());
            }
        }
        if entry.parent != 0 && state.live.contains_key(&entry.parent) {
            state.exited.retain(|(id, _, _)| *id != pid);
            if state.exited.len() >= MAX_EXITED {
                state.exited.pop_front();
            }
            state.exited.push_back((pid, entry.parent, entry.done));
        }
    }

    pub fn quantum(&self, pid: u64) -> Option<u8> {
        let mut path_buf = [0u8; 32];
        let path = fmt_priority_path(pid, &mut path_buf);
        let node = self.mount.lookup(path, None).ok()?.node?;
        let mut value = [0];
        if node.read(0, &mut value).ok()? != 1 {
            return None;
        }
        value[0].checked_sub(b'0').filter(|&q| (1..=8).contains(&q))
    }
}

fn fmt_priority_path(mut pid: u64, buf: &mut [u8; 32]) -> &str {
    const SUFFIX: &[u8] = b"/priority";
    let mut digits = [0u8; 20];
    let mut len = 0;
    loop {
        digits[len] = b'0' + (pid % 10) as u8;
        len += 1;
        pid /= 10;
        if pid == 0 {
            break;
        }
    }
    buf[0] = b'/';
    for i in 0..len {
        buf[1 + i] = digits[len - 1 - i];
    }
    let tail = 1 + len;
    buf[tail..tail + SUFFIX.len()].copy_from_slice(SUFFIX);
    core::str::from_utf8(&buf[..tail + SUFFIX.len()]).expect("ASCII priority path")
}

fn file(bytes: &[u8]) -> Result<Node> {
    Node::new(Kind::File).write(0, bytes, false)
}

fn parse_wait_pid(tail: &str) -> Option<u64> {
    let digits = tail.strip_prefix('/')?.strip_suffix("/wait")?;
    if digits.is_empty() || digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

pub(super) fn open_wait(view: &nsfs::View<'_>) -> Result<Option<Waiter>> {
    if view.grant.backend != Backend::Proc {
        return Ok(None);
    }
    let Some(pid) = parse_wait_pid(view.tail) else {
        return Ok(None);
    };
    let mount_path = &view.path[..view.path.len() - view.tail.len()];
    let mount_found = view.ns.walk(mount_path)?;
    mount_found.node.ok_or(Error::NotFound)?;
    if view.grant.is_masked(view.tail) {
        return Err(Error::NotFound);
    }
    let writable = !view.readonly && mount_found.mode != super::Mode::Read;
    let state = view.grant.proc_state().ok_or(Error::NotFound)?;
    if let Some(live) = state.borrow().live.get(&pid) {
        return Ok(Some(Waiter {
            done: live.done.clone(),
            tail_len: view.tail.len(),
        }));
    }
    let mut state = state.borrow_mut();
    if let Some(index) = state.exited.iter().position(|(id, _, _)| *id == pid) {
        let done = if writable {
            state.exited.remove(index).unwrap().2
        } else {
            state.exited[index].2.clone()
        };
        return Ok(Some(Waiter {
            done,
            tail_len: view.tail.len(),
        }));
    }
    Err(Error::NotFound)
}

pub(super) fn remove(grant: &Mount, tail: &str) -> Result<()> {
    if tail[1..].contains('/') {
        return Err(Error::Access);
    }
    grant.base_layer().borrow_mut().unlink(tail);
    Ok(())
}

pub(super) fn priority(found: &Lookup, tail: &str, data: &[u8]) -> Result<()> {
    if !tail.ends_with("/priority") {
        return Err(Error::Access);
    }
    let [digit @ b'1'..=b'8'] = data.strip_suffix(b"\n").unwrap_or(data) else {
        return Err(Error::Invalid);
    };
    found.write(0, &[*digit, b'\n'])
}
