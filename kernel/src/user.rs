// SPDX-License-Identifier: GPL-3.0-only
//! Multi-core user processes. Ring 3 execution runs in parallel across all
//! online CPUs while VFS/namespace/syscall state is serialized under `RUN_LOCK`.
//! Each user trap restores the kernel CR3 before dispatch, rotation, or teardown.
use crate::{
    apic, console, elf, hal,
    interrupts::Frame,
    mm::{self, UserSpace},
    sched, smp,
    sync::IrqCell,
    syscall::{self, Files},
    vfs::{self, Kind, Namespace},
};
use alloc::{collections::VecDeque, format, string::String, vec::Vec};
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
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

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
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

impl Program {
    fn load(source: &Namespace, path: &str, ns: Namespace, arg: u64) -> Result<Self, LoadError> {
        let stat = source.stat(path)?;
        if stat.kind != Kind::File || stat.size < 64 {
            return Err(LoadError::InvalidFile);
        }
        let mut file = source.open(path)?;
        let mut elf_bytes = Vec::new();
        elf_bytes
            .try_reserve_exact(stat.size)
            .map_err(|_| LoadError::NoMemory)?;
        elf_bytes.resize(stat.size, 0);
        if file.read(&mut elf_bytes)? != stat.size {
            return Err(LoadError::InvalidFile);
        }
        let image = elf::parse(&elf_bytes).map_err(|error| match error {
            elf::Error::NoMemory => LoadError::NoMemory,
            other => LoadError::Elf(other),
        })?;
        let mut memory = UserSpace::new().ok_or(LoadError::NoMemory)?;
        let mut mem_bytes = elf::STACK_SIZE;
        let entry = image.entry;
        for seg in image.segments {
            mem_bytes += seg.size;
            memory
                .map(seg.start, seg.size, seg.data, seg.write, seg.exec)
                .ok_or(LoadError::NoMemory)?;
        }
        // Release the ELF file buffer before allocating the user stack pages.
        drop(elf_bytes);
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
        let frame = Frame::user(entry, elf::STACK_TOP - 8, arg);
        Ok(Self {
            ns,
            memory,
            frame,
            bytes: mem_bytes,
        })
    }

    fn run(self) -> Stop {
        let mut tasks = Tasks::default();
        tasks.add(self, 0, &vfs::Group::new()).unwrap();
        tasks.drain(Some(20))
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
    live: usize,
    next: u64,
}

impl Tasks {
    fn add(&mut self, program: Program, parent: u64, group: &vfs::Group) -> Result<u64, isize> {
        // Reserve room for every live task (including in-flight tasks on all CPUs)
        // plus the new task so re-enqueueing in complete_task never allocates.
        let need = (self.live + 1).saturating_sub(self.ready.len());
        self.ready.try_reserve(need).map_err(|_| abi::ENOMEM)?;
        let pid = self
            .next
            .checked_add(1)
            .filter(|n| *n <= isize::MAX as u64)
            .ok_or(abi::EAGAIN)?;
        group
            .insert(pid, parent, program.bytes)
            .map_err(syscall::errno)?;
        self.next = pid;
        self.live += 1;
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
        if args.len() > elf::STACK_SIZE - 16 {
            return Err(abi::EINVAL);
        }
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

    fn drain(self, limit: Option<u64>) -> Stop {
        self.drain_inner(limit, false, |_, _| {})
    }

    fn drain_observe(self, limit: Option<u64>, observe: impl FnMut(u64, &Stop)) -> Stop {
        self.drain_inner(limit, true, observe)
    }

    fn drain_inner(
        self,
        limit: Option<u64>,
        record_events: bool,
        mut observe: impl FnMut(u64, &Stop),
    ) -> Stop {
        RUN_LOCK.with(|slot| {
            assert!(slot.0.is_none(), "nested user scheduler drain");
            slot.0 = Some(SharedRun {
                tasks: self,
                limit,
                in_flight: [const { None }; smp::MAX_CPUS],
                active: 0,
                first: None,
                events: Vec::new(),
                record_events,
            });
        });
        notify_workers(false);
        let cpu = hal::cpu_id() as usize;
        loop {
            match pick_task(cpu) {
                Pick::Run {
                    root,
                    frame,
                    quantum,
                    ticks,
                    limit,
                    preempt_epoch,
                } => {
                    let outcome = hal::without_irqs(|| {
                        run_user_burst(root, frame, quantum, ticks, limit, preempt_epoch)
                    });
                    complete_task(cpu, outcome);
                }
                Pick::Idle(epoch) => idle_wait(epoch),
                Pick::Done(_) => break,
            }
        }
        let (first, events) = RUN_LOCK.with(|slot| {
            let run = slot.0.take().expect("active user scheduler run");
            assert!(
                run.tasks.ready.is_empty() && run.active == 0,
                "user scheduler drained with active tasks"
            );
            (run.first, run.events)
        });
        for (pid, stop) in events {
            observe(pid, &stop);
        }
        first.expect("initial task")
    }
}

struct SharedRun {
    tasks: Tasks,
    limit: Option<u64>,
    in_flight: [Option<Task>; smp::MAX_CPUS],
    active: usize,
    first: Option<Stop>,
    events: Vec<(u64, Stop)>,
    record_events: bool,
}

struct RunSlot(Option<SharedRun>);

// SAFETY: All access to `SharedRun` (including non-Send `Rc`/`RefCell` VFS state
// inside `Tasks` and `Task`) is strictly serialized by `RUN_LOCK`. No reference
// escapes the lock, and `SharedRun` is dropped on BSP once `active == 0`.
unsafe impl Send for RunSlot {}

static RUN_LOCK: IrqCell<RunSlot> = IrqCell::new(RunSlot(None));
static WAKE_EPOCH: AtomicU64 = AtomicU64::new(0);
static PREEMPT_EPOCH: AtomicU64 = AtomicU64::new(0);
static IDLE_CPUS: AtomicU32 = AtomicU32::new(0);

enum Pick {
    Run {
        root: usize,
        frame: Frame,
        quantum: u8,
        ticks: u64,
        limit: Option<u64>,
        preempt_epoch: u64,
    },
    Idle(u64),
    Done(u64),
}

enum TrapOutcome {
    Syscall { frame: Frame, ticks: u64 },
    Preempted { frame: Frame, ticks: u64 },
    Stop(Stop),
}

fn notify_workers(force_ipi: bool) {
    if force_ipi {
        PREEMPT_EPOCH.fetch_add(1, Ordering::Release);
    }
    WAKE_EPOCH.fetch_add(1, Ordering::Release);
    if smp::online_cpus() > 1 && (force_ipi || IDLE_CPUS.load(Ordering::Acquire) > 0) {
        apic::broadcast_ipi(apic::VEC_IPI_WAKE);
    }
}

fn finish_stop(run: &mut SharedRun, task: Task, stop: Stop) -> bool {
    let pid = task.pid;
    let group = task.group.clone();
    let had_servers = task.files.has_servers();
    // Reclaim the task's memory and server mounts before allocating exit status.
    drop(task);
    run.tasks.live = run.tasks.live.saturating_sub(1);
    group.retire(pid, &stop.reason());
    if pid == 1 {
        run.first = Some(stop);
    }
    if run.record_events {
        run.events.push((pid, stop));
    }
    had_servers
}

fn valid_user_frame(frame: &Frame) -> bool {
    frame.cs == 0x33 && frame.ss == 0x2b && frame.rip < (1 << 47) && frame.rsp < (1 << 47)
}

fn pick_task(cpu: usize) -> Pick {
    let mut retired = false;
    let mut force_ipi = false;
    let pick = RUN_LOCK.with(|slot| {
        let Some(run) = slot.0.as_mut() else {
            return Pick::Idle(WAKE_EPOCH.load(Ordering::Acquire));
        };
        let mut checked = 0usize;
        let mut total = run.tasks.ready.len();
        while checked < total {
            let Some(mut task) = run.tasks.ready.pop_front() else {
                break;
            };
            let Some(quantum) = task.group.quantum(task.pid) else {
                force_ipi |= finish_stop(run, task, Stop::Removed);
                retired = true;
                checked = 0;
                total = run.tasks.ready.len();
                continue;
            };
            task.program.memory.revalidate();
            if !task
                .files
                .resume(&mut task.program.memory, &mut task.program.frame)
            {
                run.tasks.ready.push_back(task);
                checked += 1;
                continue;
            }
            let frame = task.program.frame;
            if !valid_user_frame(&frame) {
                force_ipi |= finish_stop(run, task, Stop::InvalidReturn);
                retired = true;
                checked = 0;
                total = run.tasks.ready.len();
                continue;
            }
            let root = task.program.memory.root();
            let ticks = task.ticks;
            let limit = run.limit;
            let preempt_epoch = PREEMPT_EPOCH.load(Ordering::Acquire);
            run.in_flight[cpu] = Some(task);
            run.active += 1;
            return Pick::Run {
                root,
                frame,
                quantum,
                ticks,
                limit,
                preempt_epoch,
            };
        }
        let epoch = WAKE_EPOCH.load(Ordering::Acquire);
        if run.tasks.ready.is_empty() && run.active == 0 {
            Pick::Done(epoch)
        } else {
            Pick::Idle(epoch)
        }
    });
    if retired {
        notify_workers(force_ipi);
    }
    pick
}

fn run_user_burst(
    root: usize,
    mut frame: Frame,
    mut quantum: u8,
    mut ticks: u64,
    limit: Option<u64>,
    preempt_epoch: u64,
) -> TrapOutcome {
    loop {
        if PREEMPT_EPOCH.load(Ordering::Acquire) != preempt_epoch {
            return TrapOutcome::Preempted { frame, ticks };
        }
        if !valid_user_frame(&frame) {
            return TrapOutcome::Stop(Stop::InvalidReturn);
        }
        frame.flags = (frame.flags & 0xcd5) | 0x202;
        // SAFETY: private live root owned by this CPU's in-flight slot and
        // canonical lower-half frame. Every trap first restores the kernel CR3.
        unsafe { hal::user_enter(root, &mut frame) };
        match frame.vector {
            256 if frame.rax == abi::Call::Exit as u64 => {
                return TrapOutcome::Stop(Stop::Exit(frame.rdi as i32));
            }
            256 => {
                return TrapOutcome::Syscall { frame, ticks };
            }
            32 => {
                // SAFETY: the CPU entered through IRQ0, with interrupts masked.
                unsafe { hal::timer_eoi() };
                sched::tick();
                if !apic::enabled() {
                    ticks += 1;
                    if limit.is_some_and(|max| ticks >= max) {
                        return TrapOutcome::Stop(Stop::Timeout);
                    }
                    quantum = quantum.saturating_sub(1);
                    if quantum == 0 {
                        return TrapOutcome::Preempted { frame, ticks };
                    }
                }
            }
            39 => {
                // Spurious master 8259 PIC IRQ7: only send EOI if bit 7 is set in ISR.
                // SAFETY: interrupts are masked on trap return.
                if unsafe { hal::pic_irq7_in_service() } {
                    unsafe { hal::timer_eoi() };
                }
            }
            apic::VEC_TIMER => {
                apic::on_timer_irq();
                ticks += 1;
                if limit.is_some_and(|max| ticks >= max) {
                    return TrapOutcome::Stop(Stop::Timeout);
                }
                quantum = quantum.saturating_sub(1);
                if quantum == 0 {
                    return TrapOutcome::Preempted { frame, ticks };
                }
            }
            apic::VEC_IPI_HALT => {
                apic::eoi();
                hal::halt();
            }
            apic::VEC_IPI_WAKE => {
                apic::on_wake_ipi();
                if PREEMPT_EPOCH.load(Ordering::Acquire) != preempt_epoch {
                    return TrapOutcome::Preempted { frame, ticks };
                }
            }
            apic::VEC_IPI_TLB => apic::on_tlb_ipi(),
            apic::VEC_SPURIOUS => (),
            33 => {
                console::poll_keyboard();
                // SAFETY: the CPU entered through IRQ1, with interrupts masked.
                unsafe { hal::timer_eoi() };
                notify_workers(false);
            }
            36 => {
                console::poll_serial();
                // SAFETY: the CPU entered through IRQ4, with interrupts masked.
                unsafe { hal::timer_eoi() };
                notify_workers(false);
            }
            vector => return TrapOutcome::Stop(Stop::Fault(vector, frame.error)),
        }
    }
}

fn complete_task(cpu: usize, outcome: TrapOutcome) {
    let mut wake = false;
    let mut force_ipi = false;
    RUN_LOCK.with(|slot| {
        let run = slot.0.as_mut().expect("active user scheduler run");
        let mut task = run.in_flight[cpu].take().expect("in-flight task");
        run.active -= 1;
        match outcome {
            TrapOutcome::Stop(stop) => {
                force_ipi |= finish_stop(run, task, stop);
                wake = true;
            }
            TrapOutcome::Preempted { frame, ticks } => {
                task.program.frame = frame;
                task.ticks = ticks;
                if task.group.quantum(task.pid).is_none() {
                    force_ipi |= finish_stop(run, task, Stop::Removed);
                    wake = true;
                } else {
                    run.tasks.ready.push_back(task);
                }
            }
            TrapOutcome::Syscall { frame, ticks } => {
                task.program.frame = frame;
                task.ticks = ticks;
                if task.group.quantum(task.pid).is_none() {
                    force_ipi |= finish_stop(run, task, Stop::Removed);
                    wake = true;
                    return;
                }
                let call = frame.rax;
                let arg0 = frame.rdi;
                let removing = call == abi::Call::Remove as u64;
                let closing_server = call == abi::Call::Close as u64 && task.files.is_server(arg0);
                let result = syscall::dispatch(&mut task, &mut run.tasks).unwrap_or_else(|e| e);
                task.program.frame.rax = result as u64;
                if task.group.quantum(task.pid).is_none() {
                    finish_stop(run, task, Stop::Removed);
                    wake = true;
                    force_ipi = true;
                } else {
                    let blocked = task.files.waiting();
                    task.program.memory.revalidate();
                    run.tasks.ready.push_back(task);
                    let revoking = result == 0
                        && (removing
                            || call == abi::Call::Mount as u64
                            || call == abi::Call::Unmount as u64
                            || call == abi::Call::Restrict as u64
                            || (call == abi::Call::Close as u64
                                && (arg0 < abi::FD_BASE || closing_server)));
                    if revoking {
                        wake = true;
                        force_ipi = true;
                    } else if blocked
                        || call == abi::Call::Spawn as u64
                        || call == abi::Call::Write as u64
                        || call == abi::Call::Close as u64
                    {
                        wake = true;
                    }
                }
            }
        }
    });
    if wake {
        notify_workers(force_ipi);
    }
}

pub fn notify_input() {
    notify_workers(false);
}

fn idle_wait(seen_epoch: u64) {
    IDLE_CPUS.fetch_add(1, Ordering::AcqRel);
    // SAFETY: mask IRQs across epoch check so an IPI or input IRQ cannot
    // race with `sti; hlt`.
    let flags = unsafe { hal::irq_save() };
    if WAKE_EPOCH.load(Ordering::Acquire) != seen_epoch {
        unsafe { hal::irq_restore(flags) };
    } else {
        unsafe { hal::wait_interrupt() };
    }
    IDLE_CPUS.fetch_sub(1, Ordering::AcqRel);
}

pub fn ap_worker_loop() -> ! {
    let cpu = hal::cpu_id() as usize;
    loop {
        match pick_task(cpu) {
            Pick::Run {
                root,
                frame,
                quantum,
                ticks,
                limit,
                preempt_epoch,
            } => {
                let outcome = hal::without_irqs(|| {
                    run_user_burst(root, frame, quantum, ticks, limit, preempt_epoch)
                });
                complete_task(cpu, outcome);
            }
            Pick::Idle(epoch) | Pick::Done(epoch) => idle_wait(epoch),
        }
    }
}

const PROBE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ring3.elf"));

pub fn init(ns: &Namespace) {
    // SAFETY: per-CPU GDT, TSS and IDT installed on BSP; no active user frames yet.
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
    exercise_smp(&source);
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
        let dir = &path[..i];
        match ns.create(dir, Kind::Dir) {
            Ok(()) => (),
            Err(vfs::Error::Exists) => {
                assert_eq!(
                    ns.stat(dir).expect("initramfs stat parent").kind,
                    Kind::Dir,
                    "initramfs parent {dir} is not a directory"
                );
            }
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
                Ok(()) => (),
                Err(vfs::Error::Exists) => {
                    assert_eq!(
                        ns.stat(&entry.path).expect("initramfs stat dir").kind,
                        Kind::Dir,
                        "initramfs dir {} collides with file",
                        entry.path
                    );
                }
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
    ns.sysfs("/sys").unwrap();
    ns.console("/cons").unwrap();
    let count = unpack_initramfs(ns, archive);
    console::ok();
    println!("initramfs: unpacked {count} entries");
    let mut tasks = Tasks::default();
    assert_eq!(
        tasks.spawn(0, &sys, ns, ns.bind(0).unwrap(), "/init", &[]),
        Ok(1)
    );
    let stop = tasks.drain(None);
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
    tasks.drain_observe(Some(100), |pid, stop| {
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
        tasks.drain_observe(Some(200), |pid, result| {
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

fn exercise_smp(source: &Namespace) {
    let before = (mm::free_frames(), mm::used_bytes());
    {
        let ns = Namespace::new();
        ns.create("/smp_buf", Kind::File).unwrap();
        ns.open("/smp_buf").unwrap().write(&[0u8; 4096]).unwrap();
        let group = vfs::Group::new();
        let mut tasks = Tasks::default();
        assert_eq!(
            tasks.spawn(0, &group, source, ns.bind(0).unwrap(), "/probe", b"smp0\0"),
            Ok(1)
        );
        assert_eq!(
            tasks.spawn(0, &group, source, ns.bind(0).unwrap(), "/probe", b"smp1\0"),
            Ok(2)
        );
        let mut count = 0usize;
        tasks.drain_observe(Some(100), |pid, stop| {
            assert_eq!(stop, &Stop::Exit(0), "smp worker {pid}");
            count += 1;
        });
        assert_eq!(count, 2);
        let mut raw = [0u8; 24];
        assert_eq!(ns.open("/smp_buf").unwrap().read(&mut raw).unwrap(), 24);
        let sum = u64::from_le_bytes(raw[16..24].try_into().unwrap());
        assert_eq!(sum, 100_000, "SMP Ring 3 atomic counter mismatch");
    }
    assert_eq!(
        (mm::free_frames(), mm::used_bytes()),
        before,
        "SMP Ring 3 probe leak"
    );
    console::ok();
    println!("SMP Ring 3: parallel shared-memory atomics verified");
}
