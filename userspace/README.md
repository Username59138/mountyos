# MountyOS userspace

Implemented freestanding Rust components (packed into `build/initramfs.tar` as USTAR `tar` and unpacked into the bootstrap RAM VFS before launching PID 1):

- [libmounty](libs/libmounty/) (`MIT`): syscall wrappers, RAII `Fd`/`Ns`, `/io/stdin` & `/io/stdout` helpers, `Args` iterator and optional `mmap`-backed `Heap` allocator.
- [libmpm](libs/libmpm/) (`MIT`): resolves and launches both direct executables (`/apps/echo/base/main`) and app directories (`/apps/echo` -> `/apps/echo/base/main`, mounting `/self/base` read-only).
- [init](init/main.rs): persistent PID 1 supervisor that creates initial directories, binds `/io/stdin` and `/io/stdout` from `/cons`, supervises `/apps/sh` via `libmpm` and `/proc/sys/<pid>/wait`, and tracks adopted orphans.
- [shell](shell/main.rs) (`/apps/sh/base/main`): interactive non-POSIX shell with `def` functions, f-strings, `for`/`while`/`loop`, `output="exit-code"|"text"|"both"`, `clear()`, cursor editing and command history. The language engine lives in [shell/lang/](shell/lang/mod.rs) (`#![forbid(unsafe_code)]`) and is host-tested in [tests/shell.rs](../tests/shell.rs).
- [utils/echo.rs](utils/echo.rs) (`/apps/echo/base/main`): minimal external utility writing arguments to `/io/stdout` (supports `--exit <code>`).

All userspace binaries share [abi/user.ld](../abi/user.ld) and [abi/src/syscall.rs](../abi/src/syscall.rs). See the [userspace design](../docs/USERSPACE.md).
