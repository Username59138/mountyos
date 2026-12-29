// SPDX-License-Identifier: GPL-3.0-only
//! Synchronous user-image execution before process management is available.
use crate::{
    console, elf, hal,
    interrupts::Frame,
    mm::{self, UserSpace},
    sched,
    syscall::{self, Action},
    vfs::{self, Kind, Namespace},
};
use alloc::vec::Vec;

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

struct Program {
    ns: Namespace,
    memory: UserSpace,
    frame: Frame,
}

#[derive(Debug, PartialEq, Eq)]
enum Stop {
    Exit(i32),
    Fault(u64, u64),
    InvalidReturn,
    Timeout,
}

impl Program {
    fn load(
        source: &Namespace,
        path: &str,
        ctl: &vfs::Handle<'_>,
        arg: u64,
    ) -> Result<Self, LoadError> {
        let ns = ctl.bind_namespace()?;
        let stat = source.stat(path)?;
        if stat.kind != Kind::File || !(64..=elf::MAX_FILE).contains(&stat.size) {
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
        let image = elf::parse(&bytes).map_err(LoadError::Elf)?;
        let mut memory = UserSpace::new().ok_or(LoadError::NoMemory)?;
        for seg in image.segments {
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
        Ok(Self { ns, memory, frame })
    }

    fn run(&mut self) -> Stop {
        let mut ticks = 0;
        // The BSP has one entry stack. IRQ0 may interrupt CPL3, but kernel
        // scheduling must not run with a user page table installed.
        hal::without_irqs(|| loop {
            let frame = &mut self.frame;
            if frame.cs != 0x33 || frame.ss != 0x2b || frame.rip >= 1 << 47 || frame.rsp >= 1 << 47
            {
                return Stop::InvalidReturn;
            }
            // Preserve arithmetic flags and DF, force IF, clear IOPL/NT/TF.
            frame.flags = (frame.flags & 0xcd5) | 0x202;
            // SAFETY: private live root, canonical lower-half addresses and
            // fixed user selectors. Every trap restores the kernel CR3 first.
            unsafe { hal::user_enter(self.memory.root(), frame) };
            match frame.vector {
                256 => match syscall::dispatch(frame, &mut self.memory, &self.ns) {
                    Action::Return(result) => frame.rax = result as u64,
                    Action::Exit(code) => return Stop::Exit(code),
                },
                32 => {
                    // SAFETY: IRQ0 was acknowledged by the CPU on entry.
                    unsafe { hal::timer_eoi() };
                    sched::tick();
                    ticks += 1;
                    if ticks >= 20 {
                        return Stop::Timeout;
                    }
                }
                vector => return Stop::Fault(vector, frame.error),
            }
        })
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
    let current = ns.open("/ns/self/ctl").unwrap();
    source.create("/probe", Kind::File).unwrap();
    source.open("/probe").unwrap().write(PROBE).unwrap();
    // A bad image must fail before any private mappings are published.
    source.create("/invalid", Kind::File).unwrap();
    source.open("/invalid").unwrap().write(&[0; 64]).unwrap();
    assert!(matches!(
        Program::load(&source, "/invalid", &current, 0),
        Err(LoadError::Elf(elf::Error::Format))
    ));
    let load = |ctl: &vfs::Handle<'_>, case| {
        Program::load(&source, "/probe", ctl, case).expect("ELF load")
    };
    {
        let empty = source.open("/ns/new").unwrap();
        let mut a = load(&current, 0);
        let mut b = load(&empty, 7);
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
        let mut shared = source.open("/ns/new").unwrap();
        let mut a = load(&shared, 0);
        shared.write(b"mount /ns /ns 1").unwrap();
        let mut b = load(&shared, 7);
        assert_eq!(a.run(), Stop::Exit(0));
        shared.write(b"unmount /ns").unwrap();
        drop(shared);
        assert_eq!(b.run(), Stop::Exit(0));
        console::ok();
        println!("Ring 3: shared namespace mount and unmount verified");
    }
    for (case, expected) in [
        (8, Stop::Exit(37)),
        (1, Stop::Fault(13, 0)),  // HLT at CPL3
        (2, Stop::Fault(14, 5)),  // supervisor page
        (3, Stop::Fault(14, 7)),  // write to RX
        (4, Stop::Fault(14, 21)), // execute on NX stack
        (5, Stop::Timeout),
        (6, Stop::Fault(14, 4)), // unmapped guard
    ] {
        assert_eq!(load(&current, case).run(), expected, "user case {case}");
    }
}
