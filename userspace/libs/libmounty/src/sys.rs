// SPDX-License-Identifier: MIT
//! Typed wrappers over the MountyOS x86-64 syscall ABI.
use mounty_abi::{
    syscall::{self as abi, Call, Stat},
    MountMode,
};

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
mod raw {
    use core::arch::asm;

    #[inline(always)]
    pub unsafe fn call3(num: u64, a: usize, b: usize, c: usize) -> isize {
        let rc: isize;
        // SAFETY: caller upholds syscall argument validity for `num`.
        unsafe {
            asm!(
                "syscall",
                inlateout("rax") num => rc,
                in("rdi") a,
                in("rsi") b,
                in("rdx") c,
                lateout("rcx") _,
                lateout("r11") _,
            );
        }
        rc
    }

    #[inline(always)]
    pub unsafe fn call6(num: u64, v: [usize; 6]) -> isize {
        let rc: isize;
        // SAFETY: caller upholds syscall argument validity for `num`.
        unsafe {
            asm!(
                "syscall",
                inlateout("rax") num => rc,
                in("rdi") v[0],
                in("rsi") v[1],
                in("rdx") v[2],
                in("r10") v[3],
                in("r8") v[4],
                in("r9") v[5],
                lateout("rcx") _,
                lateout("r11") _,
            );
        }
        rc
    }

    #[inline(always)]
    pub unsafe fn exit(code: i32) -> ! {
        // SAFETY: Exit terminates the current process and never returns.
        unsafe {
            asm!(
                "syscall",
                "ud2",
                in("rax") super::Call::Exit as u64,
                in("rdi") code as isize as usize,
                options(noreturn),
            );
        }
    }
}

#[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
mod raw {
    pub unsafe fn call3(_: u64, _: usize, _: usize, _: usize) -> isize {
        super::abi::ENOSYS
    }
    pub unsafe fn call6(_: u64, _: [usize; 6]) -> isize {
        super::abi::ENOSYS
    }
    pub unsafe fn exit(_: i32) -> ! {
        loop {}
    }
}

fn check(rc: isize) -> Result<usize, isize> {
    if rc < 0 {
        Err(rc)
    } else {
        Ok(rc as usize)
    }
}

fn check_unit(rc: isize) -> Result<(), isize> {
    check(rc).map(|_| ())
}

pub fn open(path: &str, flags: u64) -> Result<u64, isize> {
    // SAFETY: path slice is valid for this syscall.
    let rc = unsafe {
        raw::call3(
            Call::Open as u64,
            path.as_ptr() as usize,
            path.len(),
            flags as usize,
        )
    };
    check(rc).map(|v| v as u64)
}

pub fn read(fd: u64, buf: &mut [u8]) -> Result<usize, isize> {
    // SAFETY: buf is a valid writable slice for this syscall.
    let rc = unsafe {
        raw::call3(
            Call::Read as u64,
            fd as usize,
            buf.as_mut_ptr() as usize,
            buf.len(),
        )
    };
    check(rc)
}

pub fn write(fd: u64, buf: &[u8]) -> Result<usize, isize> {
    // SAFETY: buf is a valid readable slice for this syscall.
    let rc = unsafe {
        raw::call3(
            Call::Write as u64,
            fd as usize,
            buf.as_ptr() as usize,
            buf.len(),
        )
    };
    check(rc)
}

pub fn close(fd_or_ns: u64) -> Result<(), isize> {
    // SAFETY: scalar close argument.
    check_unit(unsafe { raw::call3(Call::Close as u64, fd_or_ns as usize, 0, 0) })
}

pub fn stat(path: &str) -> Result<Stat, isize> {
    let mut out = Stat {
        size: 0,
        kind: 0,
        mode: 0,
        reserved: [0; 6],
    };
    // SAFETY: path and out pointers are valid for this syscall.
    let rc = unsafe {
        raw::call3(
            Call::Stat as u64,
            path.as_ptr() as usize,
            path.len(),
            &raw mut out as usize,
        )
    };
    check_unit(rc)?;
    Ok(out)
}

pub fn remove(path: &str) -> Result<(), isize> {
    // SAFETY: path slice is valid for this syscall.
    check_unit(unsafe { raw::call3(Call::Remove as u64, path.as_ptr() as usize, path.len(), 0) })
}

pub fn mkdir(path: &str) -> Result<(), isize> {
    // SAFETY: path slice is valid for this syscall.
    check_unit(unsafe { raw::call3(Call::Mkdir as u64, path.as_ptr() as usize, path.len(), 0) })
}

pub fn ns_create() -> Result<u64, isize> {
    // SAFETY: no pointer arguments.
    check(unsafe { raw::call3(Call::NsCreate as u64, 0, 0, 0) }).map(|v| v as u64)
}

pub fn ns_clone() -> Result<u64, isize> {
    // SAFETY: no pointer arguments.
    check(unsafe { raw::call3(Call::NsClone as u64, 0, 0, 0) }).map(|v| v as u64)
}

pub fn mount(ns: u64, src: &str, dst: &str, mode: MountMode) -> Result<(), isize> {
    // SAFETY: src and dst slices are valid for this syscall.
    let rc = unsafe {
        raw::call6(
            Call::Mount as u64,
            [
                ns as usize,
                src.as_ptr() as usize,
                src.len(),
                dst.as_ptr() as usize,
                dst.len(),
                mode as usize,
            ],
        )
    };
    check_unit(rc)
}

pub fn unmount(ns: u64, dst: &str) -> Result<(), isize> {
    // SAFETY: dst slice is valid for this syscall.
    check_unit(unsafe {
        raw::call3(
            Call::Unmount as u64,
            ns as usize,
            dst.as_ptr() as usize,
            dst.len(),
        )
    })
}

pub fn restrict(ns: u64, dst: &str) -> Result<(), isize> {
    // SAFETY: dst slice is valid for this syscall.
    check_unit(unsafe {
        raw::call3(
            Call::Restrict as u64,
            ns as usize,
            dst.as_ptr() as usize,
            dst.len(),
        )
    })
}

pub fn spawn(path: &str, ns: u64, args: &[u8]) -> Result<u64, isize> {
    // SAFETY: path and args slices are valid for this syscall.
    let rc = unsafe {
        raw::call6(
            Call::Spawn as u64,
            [
                path.as_ptr() as usize,
                path.len(),
                ns as usize,
                args.as_ptr() as usize,
                args.len(),
                0,
            ],
        )
    };
    check(rc).map(|v| v as u64)
}

pub fn exit(code: i32) -> ! {
    // SAFETY: terminates the process cleanly.
    unsafe { raw::exit(code) }
}

pub fn mmap(fd: u64, len: usize, flags: u64) -> Result<*mut u8, isize> {
    // SAFETY: scalar mmap parameters; kernel validates address space.
    let rc = unsafe { raw::call3(Call::Mmap as u64, fd as usize, len, flags as usize) };
    check(rc).map(|addr| addr as *mut u8)
}

/// Unmap a previously mapped region.
///
/// # Safety
/// No live references, pointers, or allocator structures may remain pointing
/// into `[addr, addr + len)`.
pub unsafe fn munmap(addr: *mut u8, len: usize) -> Result<(), isize> {
    // SAFETY: caller guarantees no live references remain in the unmapped range.
    check_unit(unsafe { raw::call3(Call::Munmap as u64, addr as usize, len, 0) })
}

pub fn serve(path: &str) -> Result<u64, isize> {
    // SAFETY: path slice is valid for this syscall.
    let rc = unsafe { raw::call3(Call::Serve as u64, path.as_ptr() as usize, path.len(), 0) };
    check(rc).map(|v| v as u64)
}

pub fn mmap_anon(len: usize, writable: bool) -> Result<*mut u8, isize> {
    let flags = if writable { abi::MAP_WRITE } else { 0 };
    mmap(abi::MAP_ANON, len, flags)
}
