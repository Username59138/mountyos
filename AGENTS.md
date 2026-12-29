# AGENTS.md

Guidance for coding agents working in the MountyOS repository.

## Project Overview

MountyOS is a small, Plan 9-inspired `x86-64` operating system built around mount namespaces and capabilities, written in `no_std` Rust with a small C/assembly HAL and booted via Limine (v8.7.0).

Read the design specifications before making architectural or ABI changes:
- `docs/KERNEL.md` — kernel architecture, namespace/revocation semantics, and draft syscall ABI.
- `docs/USERSPACE.md` — planned distribution components, session layout, `.privacy`, `mpm`, and `/srv` conventions.

### Core Architectural Constraints (Do Not Violate)
- **No traditional Unix identity/ACLs in the kernel:** no UIDs, GIDs, groups, superuser/root privileges, `rwx` bits, `chmod`, `chown`, or `setuid`.
- **No `fork`, `ioctl`, or BSD sockets:** processes start via `spawn`; services use VFS paths and `serve`.
- **Mechanism, not policy:** the kernel has no knowledge of packages, manifests, profiles, `.privacy`, or automatic `/self` mounts.
- **Zero external crate dependencies:** the workspace uses only `core`, `alloc`, and the local `mounty-abi` crate.
- **No Linux compatibility layer in kernel scope.**

## Repository Layout

| Path | Purpose | License |
| --- | --- | --- |
| `abi/` | Shared ABI (`#![no_std]`, `#![forbid(unsafe_code)]`): `MountMode`, syscall numbers, error codes, `Stat`, `serve` protocol, `user.ld` | `MIT` |
| `kernel/arch/x86_64/` | Entry (`entry.S`), GDT/TSS/IDT & Ring 3 trampolines (`interrupts.S`, `cpu.c`), Limine/UART/framebuffer/PIC/PIT (`hal.c`), `link.ld` | `GPL-3.0-only` |
| `kernel/src/` | Core `no_std` kernel (`#![deny(unsafe_op_in_unsafe_fn)]`) | `GPL-3.0-only` |
| `kernel/src/mm/` | Frame bitmap PMM (`frames.rs`), 4-level paging (`paging.rs`), per-process lower half & `Buffer`/`mmap` (`paging/user.rs`), slab + page-run heap (`heap.rs`) | `GPL-3.0-only` |
| `kernel/src/vfs/` | Single-threaded in-memory VFS (`#![forbid(unsafe_code)]`): `mod.rs`, `mount.rs`, `ram.rs`, `nsfs.rs`, `procfs.rs`, `boot.rs` | `GPL-3.0-only` |
| `kernel/src/elf.rs` | Checked static ELF64 parser (`#![forbid(unsafe_code)]`) | `GPL-3.0-only` |
| `kernel/src/sched.rs` | Single-CPU preemptive kernel thread scheduler (PIT IRQ0 ~100 Hz) | `GPL-3.0-only` |
| `kernel/src/user.rs` | Ring 3 process loader, task queue, preemption, boot probes, and PID 1 launch | `GPL-3.0-only` |
| `kernel/src/syscall.rs`, `kernel/src/syscall/service.rs` | Syscall dispatcher (17 calls) and userspace `serve` hub/mailboxes | `GPL-3.0-only` |
| `userspace/init/main.rs` | Freestanding PID 1 boot module (creates initial directories and exits) | `GPL-3.0-only` |
| `userspace/libs/` | Future MountyOS userspace libraries | `MIT` |
| `tests/` | Host unit tests (`vfs.rs`, `elf.rs`, `terminal.rs`), Ring 3 boot probe (`ring3.rs`), QEMU boot harness (`boot.py`) | `GPL-3.0-only` |

## Build and Verification

Toolchain is pinned in `rust-toolchain.toml` (`1.88.0`, target `x86_64-unknown-none`, `rustfmt`).

### Fast Host Checks (No QEMU Required)
```sh
cargo fmt --all -- --check
make test-vfs
make test-elf
rustc --edition 2021 --test tests/terminal.rs -o build/terminal-tests && build/terminal-tests
```

### Full Build and QEMU Suite (Matches `.github/workflows/boot.yml`)
```sh
make image
make test             # host tests + QEMU boot (256M, 64M serial-only, 16M OOM serial-only)
make test-tty         # serial echo round-trip (build/tty.iso)
make test-panic       # panic handler with and without VGA (build/panic.iso)
make test-exceptions  # divide error and unmapped page fault CR2 checks
python3 tests/boot.py build/mountyos.iso --uefi /path/to/OVMF_CODE_4M.fd
```

### Portability Requirements
- `Makefile` must work with **both BSD make (`bmake`) and GNU Make**, and with **both `bsdtar` and GNU `tar`**. Avoid GNU-only Makefile extensions.
- C files under `kernel/arch/x86_64/` are built via `kernel/build.rs` with `-O2 -Wall -Wextra -Werror -ffreestanding -fno-stack-protector -fno-pic -fno-pie -m64 -mno-red-zone -mgeneral-regs-only -mcmodel=kernel` and must compile cleanly under both `clang` and `gcc`.

## Critical Invariants and Safety Rules

### Locking, Interrupts, and Kernel Stacks
- **Single-CPU BSP model:** `IrqCell` masks IRQs and panics on recursive borrow. Never block, yield, or re-enable interrupts inside an `IrqCell::with` closure.
- **Strict lock order:** `HEAP -> VM`. Never allocate from the Rust heap while holding `VM` (`mm::with_space`).
- **Stack reclamation:** `sched::switch` runs on the interrupted thread's stack with `IF=0`; never release the currently executing stack before `iretq` switches off it (use the `retired` slot pattern).

### Memory and Leak Discipline
- **Zero-leak boot assertions:** boot probes assert exact `mm::free_frames()` and `mm::used_bytes()` invariants before and after tests (`sched::init`, `mm::heap::check`, `vfs::init`, `user::init`, `exercise_resources`). Any frame or heap leak will fail `make test`.
- **OOM safety:** keep `STACK_PAGES` (16 frames) reserved from user allocations via `mm::user_frames()`. Use `try_reserve` / `try_reserve_exact` on growable user-driven tables and buffers so the 16 MiB QEMU test recovers cleanly with `ENOMEM`.
- **W^X and NX:** never allow writable + executable user mappings. `mmap` regions are always NX.
- **Shared backing buffers:** mapped file and service pages use dedicated `mm::Buffer` frames marked with the software `SHARED` PTE bit so `UserSpace::drop` does not double-free them; never map heap pages into userspace.
- **Page table lifetime:** modify or drop `UserSpace` page tables only while the kernel `CR3` is active. Every Ring 3 trap/syscall restores the kernel `CR3` before touching kernel state.

### VFS and Capabilities
- Keep `abi/`, `kernel/src/vfs/`, and `kernel/src/elf.rs` free of `unsafe` (`#![forbid(unsafe_code)]`).
- **Host-testability:** `tests/vfs.rs`, `tests/elf.rs`, and `tests/terminal.rs` compile kernel modules directly via `#[path = "..."]`. Guard kernel-only dependencies (`crate::mm`, `crate::console`, `boot`) with `#[cfg(not(test))]` so host tests keep compiling without the kernel crate.
- **Acyclic grants & revocation:** mounts point to earlier grants, never back into mutable namespace tables (`Mount::depends_on` prevents cycles). Every handle operation and `UserSpace::revalidate()` re-verifies the route, mount liveness, effective mode, and node identity (`Rc<()>`).
- **Non-RAM backends (`Ns`, `Proc`, `Service`):** reject `Mode::Ram` overlays and sub-path delegation.

### Ring 3, Syscalls, and Boot Markers
- **User memory access:** never dereference user pointers directly; always use `UserSpace::copy_in`, `copy_out`, and `writable` (which validate every page in the range before transferring bytes).
- **Integer-only ABI:** `user_enter` sets `CR0.TS`; FPU/SIMD state is not saved or permitted in kernel or Ring 3.
- **Keep artifacts in sync:**
  - Changing `abi/src/syscall.rs` requires checking `kernel/src/syscall.rs`, `kernel/src/syscall/service.rs`, `tests/ring3.rs`, `userspace/init/main.rs`, and `docs/KERNEL.md`.
  - Note that `kernel/build.rs` compiles `tests/ring3.rs` into `ring3.elf` and embeds it into the kernel binary; `Makefile` compiles `userspace/init/main.rs` into `build/init` as the Limine boot module. Both share `abi/user.ld`.
  - Changing boot log lines (`[ok] ...`, `MOUNTY_BOOT_OK`, `MOUNTY_PANIC*`, fault dumps) requires checking `tests/boot.py`.

## Code Style and Licensing

- **SPDX headers are required on every source file:**
  - `// SPDX-License-Identifier: MIT` in `abi/` and `userspace/libs/`.
  - `// SPDX-License-Identifier: GPL-3.0-only` (or `#` / `/* ... */` per language) everywhere else.
- Keep `unsafe` blocks small, isolated in low-level wrappers, and preceded by a concise `// SAFETY:` comment explaining the upheld invariant.
- Run `cargo fmt --all` before finishing.
- Keep kernel output, comments, and documentation concise and in English.
