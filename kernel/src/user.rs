// SPDX-License-Identifier: GPL-3.0-only
//! Single-CPU user processes. Each entry returns to the kernel CR3 before
//! dispatch, rotation or teardown.
use crate::{
    console, elf, hal,
    interrupts::Frame,
    mm::{self, UserSpace},
    sched,
    syscall::{self, Files},
    vfs::{self, Kind, Namespace},
};
use alloc::{collections::VecDeque, format, string::String, vec::Vec};
use mounty_abi::syscall as abi;

#[derive(Debug, PartialEq, Eq)]
enum LoadError {
    Fs(vfs::Error),
    Elf(elf::Error),
    InvalidFile,
    NoMemory,
}
impl From<vfs::Error> for LoadError {
    fn from(e: vfs::Error) -> Self {
        Self::Fs(e)
    }
}

pub(crate) struct Program {
    pub ns: Namespace,
    pub memory: UserSpace,
    pub frame: Frame,
    bytes: usize,
}

#[derive(Debug, PartialEq, Eq)]
enum Stop {
    Exit(i32),
    Fault(u64, u64),
    InvalidReturn,
    Timeout,
    Removed,
}

impl Stop {
    fn reason(&self) -> String {
        match self {
            Self::Exit(code) => format!("exit {code}\n"),
            Self::Fault(vector, error) => format!("fault {vector} {error}\n"),
            Self::InvalidReturn => String::from("invalid\n"),
            Self::Timeout => String::from("timeout\n"),
            Self::Removed => String::from("removed\n"),
        }
    }
}

enum Step {
    Ran,
    Blocked,
    Stop(Stop),
}

impl Program {
    fn load(source: &Namespace, path: &str, ns: Namespace, arg: u64) -> Result<Self, LoadError> {
        let stat = source.stat(path)?;
        if stat.kind != Kind::File || stat.size < 64 {
            return Err(LoadError::InvalidFile);
        }
        let mut file = source.open(path)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(stat.size)
            .map_err(|_| LoadError::NoMemory)?;
        bytes.resize(stat.size, 0);
        if file.read(&mut bytes)? != stat.size {
            return Err(LoadError::InvalidFile);
        }
        let image = elf::parse(&bytes).map_err(|error| match error {
            elf::Error::NoMemory => LoadError::NoMemory,
            other => LoadError::Elf(other),
        })?;
        let mut memory = UserSpace::new().ok_or(LoadError::NoMemory)?;
        let mut bytes = elf::STACK_SIZE;
        for seg in image.segments {
            bytes += seg.size;
            memory
                .map(seg.start, seg.size, seg.data, seg.write, seg.exec)
                .ok_or(LoadError::NoMemory)?;
        }
        memory
            .map(
                elf::STACK_TOP - elf::STACK_SIZE,
                elf::STACK_SIZE,
                &[],
                true,
                false,
            )
            .ok_or(LoadError::NoMemory)?;
        // SysV function entry alignment. A return lands at unmapped page zero.
        let frame = Frame::user(image.entry, elf::STACK_TOP - 8, arg);
        Ok(Self {
            ns,
            memory,
            frame,
            bytes,
        })
    }

    fn run(self) -> Stop {
        let mut tasks = Tasks::default();
        tasks.add(self, 0, &vfs::Group::new()).unwrap();
        tasks.drain(Some(20), |_, _| {})
    }
}

pub(crate) struct Task {
    pub program: Program,
    pub files: Files,
    pub pid: u64,
    pub group: vfs::Group,
    ticks: u64,
}

#[derive(Default)]
pub(crate) struct Tasks {
    pub hub: syscall::Hub,
    ready: VecDeque<Task>,
    next: u64,
}

impl Tasks {
    fn add(&mut self, program: Program, parent: u64, group: &vfs::Group) -> Result<u64, isize> {
        // Reserve room for the new task and the running parent before
        // publishing a PID. Rotation after a successful spawn cannot allocate.
        self.ready.try_reserve(2).map_err(|_| abi::ENOMEM)?;
        let pid = self
            .next
            .checked_add(1)
            .filter(|n| *n <= isize::MAX as u64)
            .ok_or(abi::EAGAIN)?;
        group
            .insert(pid, parent, program.bytes)
            .map_err(syscall::errno)?;
        self.next = pid;
        self.ready.push_back(Task {
            program,
            pid,
            files: Files::default(),
            group: group.clone(),
            ticks: 0,
        });
        Ok(pid)
    }

    pub fn spawn(
        &mut self,
        parent: u64,
        group: &vfs::Group,
        source: &Namespace,
        ns: Namespace,
        path: &str,
        args: &[u8],
    ) -> Result<u64, isize> {
        let argc = args.iter().filter(|&&b| b == 0).count();
        let mut program = Program::load(source, path, ns, argc as u64).map_err(|e| match e {
            LoadError::Fs(e) => syscall::errno(e),
            LoadError::NoMemory => abi::ENOMEM,
            _ => abi::EINVAL,
        })?;
        let addr = (elf::STACK_TOP - args.len()) & !15;
        if !args.is_empty() {
            program.memory.copy_out(addr, args).ok_or(abi::EFAULT)?;
            program.frame.rsi = addr as u64;
            program.frame.rdx = args.len() as u64;
        }
        program.frame.rsp = (addr - 8) as u64;
        self.add(program, parent, group)
    }

    fn slice(&mut self, task: &mut Task, limit: Option<u64>) -> Step {
        let Some(mut quantum) = task.group.quantum(task.pid) else {
            return Step::Stop(Stop::Removed);
        };
        let program = &mut task.program;
        program.memory.revalidate();
        if !task.files.resume(&mut program.memory, &mut program.frame) {
            return Step::Blocked;
        }
        // Bound syscall-heavy slices even if a pending PIT IRQ is delayed.
        for _ in 0..32 {
            let frame = &mut task.program.frame;
            if frame.cs != 0x33 || frame.ss != 0x2b || frame.rip >= 1 << 47 || frame.rsp >= 1 << 47
            {
                return Step::Stop(Stop::InvalidReturn);
            }
            frame.flags = (frame.flags & 0xcd5) | 0x202;
            // SAFETY: private live root and canonical lower-half frame. No
            // nested user entry. Every trap first restores the kernel CR3.
            unsafe { hal::user_enter(task.program.memory.root(), frame) };
            match frame.vector {
                256 if frame.rax == abi::Call::Exit as u64 => {
                    return Step::Stop(Stop::Exit(frame.rdi as i32))
                }
                256 => {
                    let removing = frame.rax == abi::Call::Remove as u64;
                    let result = syscall::dispatch(task, self).unwrap_or_else(|e| e);
                    task.program.frame.rax = result as u64;
                    if removing && task.group.quantum(task.pid).is_none() {
                        return Step::Stop(Stop::Removed);
                    }
                    if task.files.waiting() || result == abi::EAGAIN {
                        return Step::Ran;
                    }
                    task.program.memory.revalidate();
                }
                32 => {
                    // SAFETY: the CPU entered through IRQ0, with interrupts masked.
                    unsafe { hal::timer_eoi() };
                    sched::tick();
                    if !crate::apic::enabled() {
                        task.ticks += 1;
                        if limit.is_some_and(|max| task.ticks >= max) {
                            return Step::Stop(Stop::Timeout);
                        }
                        quantum -= 1;
                        if quantum == 0 {
                            return Step::Ran;
                        }
                    }
                }
                crate::apic::VEC_TIMER => {
                    crate::apic::on_timer_irq();
                    task.ticks += 1;
                    if limit.is_some_and(|max| task.ticks >= max) {
                        return Step::Stop(Stop::Timeout);
                    }
                    quantum -= 1;
                    if quantum == 0 {
                        return Step::Ran;
                    }
                }
                crate::apic::VEC_IPI_WAKE => crate::apic::on_wake_ipi(),
                crate::apic::VEC_IPI_TLB => crate::apic::on_tlb_ipi(),
                crate::apic::VEC_SPURIOUS => (),
                33 => {
                    console::poll_keyboard();
                    // SAFETY: the CPU entered through IRQ1, with interrupts masked.
                    unsafe { hal::timer_eoi() };
                }
                36 => {
                    console::poll_serial();
                    // SAFETY: the CPU entered through IRQ4, with interrupts masked.
                    unsafe { hal::timer_eoi() };
                }
                vector => return Step::Stop(Stop::Fault(vector, frame.error)),
            }
        }
        Step::Ran
    }

    fn drain(&mut self, limit: Option<u64>, mut observe: impl FnMut(u64, &Stop)) -> Stop {
        let mut first = None;
        let mut blocked = 0usize;
        while let Some(mut task) = self.ready.pop_front() {
            match hal::without_irqs(|| self.slice(&mut task, limit)) {
                Step::Stop(stop) => {
                    blocked = 0;
                    task.group.retire(task.pid, &stop.reason());
                    observe(task.pid, &stop);
                    if task.pid == 1 {
                        first = Some(stop);
                    }
                }
                Step::Ran => {
                    blocked = 0;
                    self.ready.push_back(task);
                }
                Step::Blocked => {
                    self.ready.push_back(task);
                    blocked += 1;
                    if blocked >= self.ready.len() {
                        blocked = 0;
                        // SAFETY: mask IRQs across the emptiness check so an
                        // input IRQ cannot race with `sti; hlt`.
                        let flags = unsafe { hal::irq_save() };
                        if console::has_input() {
                            unsafe { hal::irq_restore(flags) };
                        } else {
                            unsafe { hal::wait_interrupt() };
                        }
                    }
                }
            }
        }
        first.expect("initial task")
    }
}

const PROBE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ring3.elf"));

pub fn init(ns: &Namespace) {
    // SAFETY: GDT, TSS and IDT installed, one CPU, no active user frames.
    assert!(unsafe { hal::syscall_init() }, "SYSCALL not supported");
    let before = (mm::free_frames(), mm::used_bytes());
    exercise(ns);
    assert_eq!(
        (mm::free_frames(), mm::used_bytes()),
        before,
        "user image leak"
    );
    console::ok();
    println!("User faults: privilege, supervisor, RX, NX, guard and timeout verified");
}

fn exercise(ns: &Namespace) {
    let source = Namespace::bootstrap();

    source.create("/probe", Kind::File).unwrap();
    source.open("/probe").unwrap().write(PROBE).unwrap();
    // A bad image must fail before any private mappings are published.
    source.create("/invalid", Kind::File).unwrap();
    source.open("/invalid").unwrap().write(&[0; 64]).unwrap();
    assert!(matches!(
        Program::load(&source, "/invalid", ns.bind(0).unwrap(), 0),
        Err(LoadError::Elf(elf::Error::Format))
    ));
    let load = |target, case| Program::load(&source, "/probe", target, case).expect("ELF load");
    {
        let mut a = load(ns.bind(0).unwrap(), 0);
        let b = load(Namespace::new(), 7);
        assert_ne!(a.memory.root(), b.memory.root());
        let addr = elf::STACK_TOP - 4098;
        a.memory.copy_out(addr, b"abcd").unwrap();
        let mut bytes = [0; 4];
        b.memory.copy_in(addr, &mut bytes).unwrap();
        assert_eq!(&bytes, &[0; 4]);
        a.memory.copy_in(addr, &mut bytes).unwrap();
        assert_eq!(&bytes, b"abcd");
        // A bad second page must leave the entire user buffer unchanged.
        let last = elf::STACK_TOP - 4;
        assert!(a.memory.copy_out(last, b"stopped").is_none());
        a.memory.copy_in(last, &mut bytes).unwrap();
        assert_eq!(bytes, [0; 4]);
        console::ok();
        println!("ELF64: separate address spaces and private stacks verified");
        assert_eq!(a.run(), Stop::Exit(0));
        assert_eq!(b.run(), Stop::Exit(0));
        console::ok();
        println!("Ring 3: SYSCALL stat, exit, EFAULT and ENOSYS verified");
    }
    {
        // Each image must see a change made after it was loaded.
        // Case 0 requires /ns and case 7 requires ENOENT for the same path.
        let id = source.ns_create().unwrap();
        let shared = source.target(id).unwrap();
        let a = load(source.bind(id).unwrap(), 0);
        source
            .mount(&shared, "/ns", "/ns", vfs::Mode::Write)
            .unwrap();
        let b = load(source.bind(id).unwrap(), 7);
        assert_eq!(a.run(), Stop::Exit(0));
        shared.unmount("/ns").unwrap();
        source.close_ns(id).unwrap();
        assert_eq!(b.run(), Stop::Exit(0));
        console::ok();
        println!("Ring 3: shared namespace mount and unmount verified");
    }
    exercise_processes(&source);
    exercise_resources(&source);
    for (case, expected) in [
        (8, Stop::Exit(37)),
        (1, Stop::Fault(13, 0)),  // HLT at CPL3
        (2, Stop::Fault(14, 5)),  // supervisor page
        (3, Stop::Fault(14, 7)),  // write to RX
        (4, Stop::Fault(14, 21)), // execute on NX stack
        (5, Stop::Timeout),
        (6, Stop::Fault(14, 4)), // unmapped guard
    ] {
        assert_eq!(
            load(ns.bind(0).unwrap(), case).run(),
            expected,
            "user case {case}"
        );
    }
}

#[cfg(not(feature = "tty-echo"))]
fn ensure_parents(ns: &Namespace, path: &str) {
    for (i, _) in path.match_indices('/') {
        if i == 0 {
            continue;
        }
        match ns.create(&path[..i], Kind::Dir) {
            Ok(()) | Err(vfs::Error::Exists) => (),
            Err(err) => panic!("initramfs parent {path}: {err:?}"),
        }
    }
}

#[cfg(not(feature = "tty-echo"))]
fn unpack_initramfs(ns: &Namespace, archive: &[u8]) -> usize {
    let entries = crate::tar::parse(archive).expect("invalid initramfs archive");
    let count = entries.len();
    for entry in entries {
        ensure_parents(ns, &entry.path);
        match entry.kind {
            crate::tar::EntryKind::Dir => match ns.create(&entry.path, Kind::Dir) {
                Ok(()) | Err(vfs::Error::Exists) => (),
                Err(err) => panic!("initramfs dir {}: {err:?}", entry.path),
            },
            crate::tar::EntryKind::File => {
                ns.create(&entry.path, Kind::File)
                    .expect("initramfs create file");
                if !entry.data.is_empty() {
                    ns.open(&entry.path)
                        .expect("initramfs open file")
                        .write(entry.data)
                        .expect("initramfs write file");
                }
            }
        }
    }
    count
}

#[cfg(not(feature = "tty-echo"))]
pub fn launch_init(ns: &Namespace) -> ! {
    let archive = hal::initial_image().expect("missing or invalid initramfs module");
    let sys = vfs::Group::new();
    ns.create("/proc", Kind::Dir).unwrap();
    sys.publish(ns, "/proc/sys").unwrap();
    ns.console("/cons").unwrap();
    let count = unpack_initramfs(ns, archive);
    console::ok();
    println!("initramfs: unpacked {count} entries");
    let mut tasks = Tasks::default();
    assert_eq!(
        tasks.spawn(0, &sys, ns, ns.bind(0).unwrap(), "/init", &[]),
        Ok(1)
    );
    let stop = tasks.drain(None, |_, _| {});
    panic!("PID 1 stopped unexpectedly: {stop:?}");
}

fn exercise_processes(source: &Namespace) {
    let (sys, own) = (vfs::Group::new(), vfs::Group::new());
    let admin = Namespace::new();
    sys.publish(&admin, "/system").unwrap();
    source.create("/proc", Kind::Dir).unwrap();
    admin
        .mount(source, "/system", "/proc/sys", vfs::Mode::Read)
        .unwrap();
    own.publish(source, "/proc/bob").unwrap();
    source.console("/cons").unwrap();
    let mut tasks = Tasks::default();
    for (group, case) in [(&sys, 5), (&own, 9)] {
        let program = Program::load(source, "/probe", source.bind(0).unwrap(), case).unwrap();
        tasks.add(program, 0, group).unwrap();
    }
    let mut seen = 0;
    tasks.drain(Some(100), |pid, stop| {
        let expected = match pid {
            1 => Stop::Timeout,
            2 | 4 | 7 | 9 => Stop::Exit(0),
            3 | 10 => Stop::Removed,
            5 => Stop::Fault(14, 7),
            6 => Stop::Fault(14, 4),
            8 => Stop::Exit(42),
            _ => panic!("unexpected pid {pid}"),
        };
        assert_eq!(stop, &expected, "process {pid}");
        seen |= 1u32 << pid;
    });
    assert_eq!(seen, 0b111_1111_1110);
    assert_eq!(source.stat("/closing"), Err(vfs::Error::NotFound));
    assert_eq!(source.stat("/echo"), Err(vfs::Error::NotFound));
    assert!(source
        .open("/proc/bob")
        .unwrap()
        .readdir()
        .unwrap()
        .is_empty());
    console::ok();
    println!("Processes: spawn, preemption, /proc permissions and remove verified");
    console::ok();
    println!("Memory: anonymous, shared, CoW and mapping revocation verified");
    console::ok();
    println!("Services: open, stat, read, write, close and shared buffer verified");
}

fn exercise_resources(source: &Namespace) {
    let before = (mm::free_frames(), mm::used_bytes());
    {
        let ns = source.clone_ns().unwrap();
        let program = Program::load(source, "/probe", ns, 10).unwrap();
        let mut tasks = Tasks::default();
        tasks.add(program, 0, &vfs::Group::new()).unwrap();
        let mut count = 0;
        tasks.drain(Some(200), |pid, result| {
            if pid == 1 && *result == Stop::Exit(1) {
                console::ok();
                println!("Large mmap: ENOMEM and recovery verified");
            } else {
                assert_eq!(result, &Stop::Exit(0), "growth probe {pid}");
                if pid == 1 {
                    console::ok();
                    println!("Large mmap: more than 16 MiB verified");
                }
            }
            count += 1;
        });
        assert_eq!(count, 21);
    }
    assert_eq!(
        (mm::free_frames(), mm::used_bytes()),
        before,
        "growth probe leak"
    );
    console::ok();
    println!("Growth: 21 tasks, 48 FDs, 48 namespaces, 49 mappings and 21 services");
}
