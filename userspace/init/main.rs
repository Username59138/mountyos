// SPDX-License-Identifier: GPL-3.0-only
//! Persistent PID 1 supervisor: prepares the initial directories, binds
//! `/io/stdin` and `/io/stdout`, adopts orphaned processes, and supervises `/apps/sh`.
#![no_std]
#![no_main]

use core::fmt::Write;
use libmounty::{
    abi,
    io::{self, Fd, Ns},
    sys, MountMode,
};
use libmpm::resolve::{resolve_abs_into, OsProbe, PathBuf};

const SHELL_APP: &str = "/apps/sh";

struct StackBuf<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> StackBuf<N> {
    const fn new() -> Self {
        Self {
            bytes: [0; N],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

impl<const N: usize> Write for StackBuf<N> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let rem = N - self.len;
        let take = s.len().min(rem);
        self.bytes[self.len..self.len + take].copy_from_slice(&s.as_bytes()[..take]);
        self.len += take;
        if take == s.len() {
            Ok(())
        } else {
            Err(core::fmt::Error)
        }
    }
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn count_adopted_orphans() -> usize {
    let Ok(dir) = Fd::open("/proc/sys", false) else {
        return 0;
    };
    let mut listing = [0u8; 512];
    let Ok(n) = dir.read(&mut listing) else {
        return 0;
    };
    let mut orphans = 0usize;
    for raw in listing[..n].split(|&b| b == 0) {
        if raw.is_empty() || raw == b"1" {
            continue;
        }
        let Ok(pid_str) = core::str::from_utf8(raw) else {
            continue;
        };
        let mut path = StackBuf::<64>::new();
        if write!(path, "/proc/sys/{pid_str}/status").is_err() {
            continue;
        }
        let Ok(fd) = Fd::open(path.as_str(), false) else {
            continue;
        };
        let mut status = [0u8; 64];
        if let Ok(k) = fd.read(&mut status) {
            if contains_bytes(&status[..k], b"parent 1\n") {
                orphans += 1;
            }
        }
    }
    orphans
}

fn wait_pid(pid: u64, out: &mut [u8]) -> usize {
    let mut path = StackBuf::<64>::new();
    if write!(path, "/proc/sys/{pid}/wait").is_err() {
        return 0;
    }
    let Ok(fd) = Fd::open(path.as_str(), false) else {
        return 0;
    };
    let mut total = 0usize;
    while total < out.len() {
        match fd.read(&mut out[total..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => total += n,
        }
    }
    total
}

fn run_shell(stdout: &mut Fd, stdin: &Fd) {
    let mut bin = PathBuf::<128>::new();
    let is_app = match resolve_abs_into(&mut OsProbe, SHELL_APP, &mut bin) {
        Ok(is_app) => is_app,
        Err(_) => {
            let _ = writeln!(stdout, "[init] failed to resolve {SHELL_APP}");
            let _ = writeln!(stdout, "[init] press any key to retry");
            let mut b = [0u8; 1];
            let _ = stdin.read(&mut b);
            return;
        }
    };
    let Ok(sh_ns) = Ns::clone_self() else {
        let _ = writeln!(stdout, "[init] failed to clone namespace for {SHELL_APP}");
        let _ = writeln!(stdout, "[init] press any key to retry");
        let mut b = [0u8; 1];
        let _ = stdin.read(&mut b);
        return;
    };
    let _ = sh_ns.unmount("/cons");
    if is_app {
        let mut self_dir = StackBuf::<64>::new();
        if write!(self_dir, "/ns/{}/self", sh_ns.id()).is_ok() {
            match sys::mkdir(self_dir.as_str()) {
                Ok(()) | Err(abi::EEXIST) => {
                    let mut base_dir = StackBuf::<128>::new();
                    if write!(base_dir, "{SHELL_APP}/base").is_ok() {
                        let _ = sh_ns.mount(base_dir.as_str(), "/self/base", MountMode::Read);
                    }
                }
                Err(_) => (),
            }
        }
    }
    let pid = match sys::spawn(bin.as_str(), sh_ns.id(), &[]) {
        Ok(pid) => pid,
        Err(err) => {
            let _ = writeln!(stdout, "[init] failed to spawn {SHELL_APP} ({err})");
            let _ = writeln!(stdout, "[init] press any key to retry");
            let mut b = [0u8; 1];
            let _ = stdin.read(&mut b);
            return;
        }
    };
    drop(sh_ns);

    let mut status = [0u8; 64];
    let n = wait_pid(pid, &mut status);
    let reason = core::str::from_utf8(&status[..n])
        .unwrap_or("unknown")
        .trim_end();
    let _ = writeln!(stdout, "[init] {SHELL_APP} (pid {pid}) stopped: {reason}");
    let orphans = count_adopted_orphans();
    if orphans > 0 {
        let _ = writeln!(stdout, "[init] supervising {orphans} adopted orphan(s)");
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    for name in ["/apps", "/cfg", "/srv", "/users", "/tmp", "/io"] {
        match sys::mkdir(name) {
            Ok(()) | Err(abi::EEXIST) => (),
            Err(_) => sys::exit(1),
        }
    }
    if sys::mount(abi::NS_SELF, "/cons", io::STDIN_PATH, MountMode::Read).is_err()
        || sys::mount(abi::NS_SELF, "/cons", io::STDOUT_PATH, MountMode::Write).is_err()
    {
        sys::exit(2);
    }

    let Ok(mut stdout) = io::open_stdout() else {
        sys::exit(3);
    };
    let Ok(stdin) = io::open_stdin() else {
        sys::exit(4);
    };

    let _ = writeln!(stdout, "[ok] init: PID 1 running");
    let _ = writeln!(stdout);
    let _ = writeln!(stdout, "MOUNTY_BOOT_OK");

    let mut scratch = [0u8; 64];
    loop {
        if sys::stat(SHELL_APP).is_ok() {
            run_shell(&mut stdout, &stdin);
        } else {
            // No shell installed yet: sleep on console input while PID 1 stays alive.
            let _ = stdin.read(&mut scratch);
            let _ = count_adopted_orphans();
        }
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    sys::exit(99)
}
