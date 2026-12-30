// SPDX-License-Identifier: GPL-3.0-only
//! Freestanding user program built separately from the kernel.
#![no_std]
#![no_main]
#[allow(dead_code)]
#[path = "../abi/src/syscall.rs"]
mod abi;
use abi::{Call, Stat};
use core::{
    arch::asm,
    ptr,
    sync::atomic::{AtomicU64, Ordering},
};

static mut INITIAL: u64 = 41;
static mut BSS: u64 = 0;

fn call(number: u64, a: usize, b: usize, c: usize) -> isize {
    let result: isize;
    unsafe {
        asm!("syscall", inlateout("rax") number => result,
             in("rdi") a, in("rsi") b, in("rdx") c,
             lateout("rcx") _, lateout("r11") _);
    }
    result
}

fn exit(code: usize) -> ! {
    call(Call::Exit as u64, code, 0, 0);
    unsafe { asm!("ud2", options(noreturn)) }
}

#[no_mangle]
pub extern "C" fn _start(case: usize, args: usize, size: usize) -> ! {
    if args != 0 {
        // The loader provides this exact byte range on the private stack.
        let bytes = unsafe { core::slice::from_raw_parts(args as *const u8, size) };
        match (case, bytes) {
            (2, b"spin\0child\0") => spin_child(),
            (1, b"client\0") => client(),
            (1, b"restrict\0") => mapping_fault(true),
            (1, b"hide\0") => mapping_fault(false),
            (1, b"closing\0") => {
                if named(Call::Open, "/closing/item", 0) != abi::EPIPE {
                    exit(73);
                }
                exit(0)
            }
            (1, b"exit42\0") => exit(42),
            (1, b"orphan_parent\0") => {
                if spawn(0, b"orphan_child\0") != 10 {
                    exit(91);
                }
                exit(0)
            }
            (1, b"orphan_child\0") => loop {
                core::hint::spin_loop();
            },
            (1, b"smp0\0") => smp_worker(0),
            (1, b"smp1\0") => smp_worker(1),
            _ => exit(90),
        }
    }
    if case == 10 {
        resources();
    }
    if case == 9 {
        parent();
    }
    let cs: u16;
    unsafe { asm!("mov {0:x}, cs", out(reg) cs) };
    if cs & 3 != 3 {
        exit(10);
    }
    // Each case runs as a separate user image under the boot harness.
    unsafe {
        match case {
            8 => exit(37),
            1 => asm!("hlt"), // privileged instruction
            2 => asm!("mov rax, [rax]", inout("rax") 0xffff_ffff_8000_0000u64 => _),
            3 => asm!("mov byte ptr [rax], 0", in("rax") _start as usize),
            4 => asm!("call rsp"),
            5 => loop {
                core::hint::spin_loop();
            },
            6 => asm!("mov rax, [rax]", inout("rax") 0x0000_7fff_fffe_e000u64 => _),
            _ => {}
        }
        let data = &raw mut INITIAL;
        let bss = &raw mut BSS;
        if ptr::read_volatile(data) != 41 || ptr::read_volatile(bss) != 0 {
            exit(11);
        }
        ptr::write_volatile(data, 42);
        ptr::write_volatile(bss, 123);
    }
    let mut info = Stat {
        size: 0,
        kind: 0,
        mode: 0,
        reserved: [0; 6],
    };
    let out = &raw mut info as usize;
    let path = b"/ns/self";
    let p = path.as_ptr() as usize;
    let stat = Call::Stat as u64;
    let n = path.len();
    if call(u64::MAX, 0, 0, 0) != abi::ENOSYS {
        exit(12);
    }
    // Use the root for output validation even when /ns is absent.
    if call(stat, p, 0, out) != abi::EINVAL || call(stat, p, 1025, out) != abi::EINVAL {
        exit(16);
    }
    if call(stat, usize::MAX, n, out) != abi::EFAULT
        || call(stat, 0xffff_ffff_8000_0000, n, out) != abi::EFAULT
        || call(stat, p, 1, p) != abi::EFAULT
        || call(stat, p, 1, 0x0000_7fff_ffff_eff8) != abi::EFAULT
    {
        exit(13);
    }
    let result = call(stat, p, n, out);
    if case == 7 {
        if result != abi::ENOENT {
            exit(14);
        }
    } else if result != 0 || info.kind != abi::DIR || info.mode != 1 {
        exit(15);
    }
    exit(0)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    exit(99)
}

fn six(op: Call, v: [usize; 6]) -> isize {
    let rc: isize;
    unsafe {
        asm!("syscall",inlateout("rax") op as u64=>rc,
        in("rdi")v[0],in("rsi")v[1],in("rdx")v[2],in("r10")v[3],
        in("r8")v[4],in("r9")v[5],lateout("rcx")_,lateout("r11")_);
    }
    rc
}
fn named(op: Call, name: &str, x: usize) -> isize {
    call(op as u64, name.as_ptr() as usize, name.len(), x)
}
fn check(rc: isize, code: usize) -> usize {
    if rc < 0 {
        exit(code);
    }
    rc as usize
}
fn open(name: &str, create: bool) -> usize {
    check(
        named(
            Call::Open,
            name,
            if create { abi::O_CREATE as usize } else { 0 },
        ),
        21,
    )
}
fn close(fd: usize) {
    check(call(Call::Close as u64, fd, 0, 0), 22);
}
fn write(fd: usize, data: &[u8]) -> isize {
    call(Call::Write as u64, fd, data.as_ptr() as usize, data.len())
}
fn read(fd: usize, data: &mut [u8]) -> isize {
    call(
        Call::Read as u64,
        fd,
        data.as_mut_ptr() as usize,
        data.len(),
    )
}
fn mount(ns: usize, src: &str, dst: &str, mode: usize) {
    check(
        six(
            Call::Mount,
            [
                ns,
                src.as_ptr() as usize,
                src.len(),
                dst.as_ptr() as usize,
                dst.len(),
                mode,
            ],
        ),
        23,
    );
}
fn edit(op: Call, ns: usize, path: &str) {
    check(call(op as u64, ns, path.as_ptr() as usize, path.len()), 24);
}
fn spawn(ns: usize, args: &[u8]) -> usize {
    let name = "/probe";
    check(
        six(
            Call::Spawn,
            [
                name.as_ptr() as usize,
                name.len(),
                ns,
                args.as_ptr() as usize,
                args.len(),
                0,
            ],
        ),
        25,
    )
}
fn map(fd: usize, len: usize) -> usize {
    check(
        call(Call::Mmap as u64, fd, len, abi::MAP_WRITE as usize),
        26,
    )
}
fn unmap(addr: usize, len: usize) {
    check(call(Call::Munmap as u64, addr, len, 0), 27);
}
fn stat(path: &str) -> isize {
    let mut out = [0u8; 16];
    named(Call::Stat, path, out.as_mut_ptr() as usize)
}

fn parent() -> ! {
    if named(Call::Remove, "/proc/sys/1", 0) != abi::EACCES {
        exit(30);
    }
    if named(Call::Open, "/ns/new", 0) != abi::ENOENT
        || named(Call::Open, "/ns/self/ctl", 0) != abi::ENOENT
        || named(Call::Open, "/proc/spawn", 0) != abi::ENOENT
    {
        exit(68);
    }
    if named(Call::Open, "/probe", 2) != abi::EINVAL
        || call(Call::Close as u64, 0, 0, 0) != abi::EBADF
    {
        exit(69);
    }
    let ns = check(call(Call::NsCreate as u64, 0, 0, 0), 31);
    check(named(Call::Mkdir, "/ns/1/cfg", 0), 32);
    let fd = open("/ns/1/cfg/settings", true);
    if write(fd, b"test") != 4 {
        exit(33);
    }
    close(fd);
    if spawn(ns, b"spin\0child\0") != 3 {
        exit(34);
    }
    while stat("/ns/1/cfg/ready") == abi::ENOENT {}
    let pri = open("/proc/bob/3/priority", false);
    if write(pri, b"2") != 1 {
        exit(35);
    }
    close(pri);
    check(named(Call::Remove, "/proc/bob/3", 0), 36);
    if stat("/proc/bob/3") != abi::ENOENT {
        exit(37);
    }
    close(ns);
    if stat("/ns/1/cfg") != abi::ENOENT || named(Call::Spawn, "/probe", ns) != abi::EBADF {
        exit(70);
    }
    let dir = open("/ns", false);
    let mut list = [0u8; 8];
    if read(dir, &mut list) != 5 || &list[..5] != b"self\0" {
        exit(71);
    }
    close(dir);

    let page = map(abi::MAP_ANON as usize, 4097);
    unsafe {
        if ptr::read_volatile((page + 4096) as *const u8) != 0 {
            exit(38);
        }
        ptr::write_volatile((page + 4096) as *mut u8, 17);
    }
    if call(Call::Munmap as u64, page, 4096, 0) != abi::EINVAL {
        exit(39);
    }
    unmap(page, 4097);
    let f = open("/file", true);
    if write(f, b"abc") != 3 {
        exit(40);
    }
    close(f);
    let clone = check(call(Call::NsClone as u64, 0, 0, 0), 41);
    mount(clone, "/file", "/private", 2);
    let f = open("/ns/2/private", false);
    let at = map(f, 3);
    close(f);
    unsafe {
        ptr::write_volatile(at as *mut u8, b'z');
    }
    let mut out = [0; 3];
    let f = open("/ns/2/private", false);
    if read(f, &mut out) != 3 || out != *b"zbc" {
        exit(42);
    }
    close(f);
    let f = open("/file", false);
    if call(Call::Read as u64, f, usize::MAX, 3) != abi::EFAULT {
        exit(72);
    }
    if read(f, &mut out) != 3 || out != *b"abc" {
        exit(43);
    }
    close(f);
    unmap(at, 3);
    close(clone);
    let srv = check(named(Call::Serve, "/echo", 0), 44);
    let shared = map(srv, 4096);
    unsafe {
        ptr::write_volatile(shared as *mut u8, 77);
    }
    if spawn(0, b"client\0") != 4 {
        exit(45);
    }
    let mut packet = [0u8; 256];
    for op in [
        abi::REQ_STAT,
        abi::REQ_OPEN,
        abi::REQ_WRITE,
        abi::REQ_READ,
        abi::REQ_CLOSE,
    ] {
        let n = loop {
            let rc = read(srv, &mut packet);
            if rc != abi::EAGAIN {
                break check(rc, 46);
            }
        };
        if n < 40 || u64::from_le_bytes(packet[8..16].try_into().unwrap()) != op {
            exit(47);
        }
        let mut reply = [0u8; 32];
        reply[..8].copy_from_slice(&packet[..8]);
        let len = match op {
            abi::REQ_STAT => {
                reply[24] = abi::FILE;
                32
            }
            abi::REQ_OPEN => {
                if &packet[40..n] != b"/item" {
                    exit(48);
                }
                16
            }
            abi::REQ_WRITE => {
                if &packet[40..n] != b"ping" {
                    exit(49);
                }
                reply[8] = 4;
                16
            }
            abi::REQ_READ => {
                reply[8] = 4;
                reply[16..20].copy_from_slice(b"pong");
                20
            }
            abi::REQ_CLOSE => break,
            _ => exit(50),
        };
        if write(srv, &reply[..len]) != len as isize {
            exit(51);
        }
    }
    if unsafe { ptr::read_volatile(shared as *const u8) } != 88 {
        exit(52);
    }
    close(srv);
    for args in [b"restrict\0".as_slice(), b"hide\0"] {
        let ns = check(call(Call::NsClone as u64, 0, 0, 0), 53);
        spawn(ns, args);
        close(ns);
    }
    // A server can disappear while a client waits for its open reply.
    let server = check(named(Call::Serve, "/closing", 0), 74);
    spawn(0, b"closing\0");
    loop {
        let n = read(server, &mut packet);
        if n == abi::EAGAIN {
            continue;
        }
        if n < 40 || packet[8] != abi::REQ_OPEN as u8 {
            exit(75);
        }
        break;
    }
    close(server);
    // Blocking /proc/.../wait receives child exit status.
    if spawn(0, b"exit42\0") != 8 {
        exit(76);
    }
    let w8 = open("/proc/bob/8/wait", false);
    let mut status = [0u8; 32];
    let n = read(w8, &mut status);
    if n != 8 || &status[..8] != b"exit 42\n" || read(w8, &mut status) != 0 {
        exit(77);
    }
    close(w8);
    // Orphan reparenting and blocking wait on forced removal.
    if spawn(0, b"orphan_parent\0") != 9 {
        exit(78);
    }
    let w9 = open("/proc/bob/9/wait", false);
    let n = read(w9, &mut status);
    if n != 7 || &status[..7] != b"exit 0\n" {
        exit(79);
    }
    close(w9);
    let s10 = open("/proc/bob/10/status", false);
    let n = read(s10, &mut status);
    if n != 16 || &status[..16] != b"pid 10\nparent 0\n" {
        exit(92);
    }
    close(s10);
    let w10 = open("/proc/bob/10/wait", false);
    check(named(Call::Remove, "/proc/bob/10", 0), 93);
    let n = read(w10, &mut status);
    if n != 8 || &status[..8] != b"removed\n" {
        exit(94);
    }
    close(w10);
    // /cons mounted as read-only stdin and writable stdout.
    check(named(Call::Mkdir, "/io", 0), 95);
    mount(0, "/cons", "/io/stdin", 0);
    mount(0, "/cons", "/io/stdout", 1);
    if six(
        Call::Mount,
        [
            0,
            "/cons".as_ptr() as usize,
            5,
            "/io/cow".as_ptr() as usize,
            7,
            2,
        ],
    ) != abi::EACCES
    {
        exit(96);
    }
    let stdin = open("/io/stdin", false);
    if write(stdin, b"no") != abi::EACCES {
        exit(97);
    }
    close(stdin);
    let stdout = open("/io/stdout", false);
    let msg = b"[ok] Console: /cons stdin/stdout mounts verified\n";
    if write(stdout, msg) != msg.len() as isize {
        exit(98);
    }
    close(stdout);
    edit(Call::Unmount, 0, "/io/stdin");
    edit(Call::Unmount, 0, "/io/stdout");
    check(named(Call::Remove, "/io", 0), 99);
    exit(0)
}

fn spin_child() -> ! {
    if stat("/ns") != abi::ENOENT || stat("/probe") != abi::ENOENT {
        exit(60);
    }
    let mut data = [0; 4];
    if read(open("/cfg/settings", false), &mut data) != 4 || data != *b"test" {
        exit(61);
    }
    open("/cfg/ready", true);
    loop {
        core::hint::spin_loop();
    }
}

fn client() -> ! {
    if stat("/echo/item") != 0 {
        exit(62);
    }
    let fd = open("/echo/item", false);
    let buf = map(fd, 4096);
    unsafe {
        if ptr::read_volatile(buf as *const u8) != 77 {
            exit(63);
        }
        ptr::write_volatile(buf as *mut u8, 88);
    }
    if write(fd, b"ping") != 4 {
        exit(64);
    }
    let mut data = [0; 4];
    if read(fd, &mut data) != 4 || data != *b"pong" {
        exit(65);
    }
    close(fd);
    exit(0)
}

fn mapping_fault(restrict: bool) -> ! {
    mount(0, "/file", "/alias", 1);
    let fd = open("/alias", false);
    let page = map(fd, 3);
    if restrict {
        edit(Call::Restrict, 0, "/alias");
        unsafe {
            ptr::write_volatile(page as *mut u8, 1);
        }
    } else {
        edit(Call::Unmount, 0, "/alias");
        unsafe {
            ptr::read_volatile(page as *const u8);
        }
    }
    exit(66)
}

// Keep all resources live across each previous capacity boundary.
fn resources() -> ! {
    let mut descriptors = [0usize; 48];
    let mut namespaces = [0usize; 48];
    let mut pages = [0usize; 48];
    let anon = abi::MAP_ANON as usize;
    for i in 0..48 {
        descriptors[i] = open("/probe", false);
        namespaces[i] = check(call(Call::NsCreate as u64, 0, 0, 0), 80);
        pages[i] = map(anon, 4096);
        unsafe {
            ptr::write_volatile(pages[i] as *mut u8, i as u8);
        }
    }
    close(descriptors[8]);
    let replacement = open("/probe", false);
    if replacement != descriptors[8] {
        exit(81);
    }
    if stat("/ns/48") != 0 {
        exit(82);
    }
    let mut size = (17 << 20) + 1;
    let result = call(Call::Mmap as u64, anon, size, abi::MAP_WRITE as usize);
    let low_memory = result == abi::ENOMEM;
    let large = if low_memory {
        size = 8193;
        map(anon, size)
    } else {
        check(result, 89)
    };
    unsafe {
        ptr::write_volatile((large + size - 1) as *mut u8, 93);
        if call(Call::Mmap as u64, anon, usize::MAX, 0) != abi::ENOMEM {
            exit(83);
        }
        if ptr::read_volatile((large + size - 1) as *const u8) != 93 {
            exit(84);
        }
    }
    unmap(large, size);
    for i in 0..48 {
        if unsafe { ptr::read_volatile(pages[i] as *const u8) } != i as u8 {
            exit(85);
        }
        unmap(pages[i], 4096);
        close(descriptors[i]);
        close(namespaces[i]);
    }
    let mut ports = [0usize; 20];
    for (i, fd) in ports.iter_mut().enumerate() {
        let name = [b'/', b's', b'a' + i as u8];
        *fd = check(
            named(Call::Serve, core::str::from_utf8(&name).unwrap(), 0),
            86,
        );
    }
    let server = check(named(Call::Serve, "/closing", 0), 87);
    for _ in 0..20 {
        spawn(0, b"closing\0");
    }
    // Every child remains blocked until all twenty opens have arrived.
    let mut packet = [0u8; 128];
    for _ in 0..20 {
        loop {
            let rc = read(server, &mut packet);
            if rc == abi::EAGAIN {
                continue;
            }
            if rc < 40 || packet[8] != abi::REQ_OPEN as u8 {
                exit(88);
            }
            break;
        }
    }
    close(server);
    for fd in ports {
        close(fd);
    }
    exit(low_memory as usize)
}

fn smp_worker(id: usize) -> ! {
    let fd = open("/smp_buf", false);
    let page = map(fd, 4096);
    // SAFETY: 4 KiB page-aligned writable mapping backed by a shared RAM file.
    let slots = unsafe { &*(page as *const [AtomicU64; 4]) };
    slots[id].store(1, Ordering::Release);
    while slots[1 - id].load(Ordering::Acquire) == 0 {
        core::hint::spin_loop();
    }
    for _ in 0..50_000 {
        slots[2].fetch_add(1, Ordering::Relaxed);
    }
    unmap(page, 4096);
    close(fd);
    exit(0)
}
