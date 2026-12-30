# MountyOS userspace

Implemented freestanding Rust components (packed into `build/initramfs.tar` as USTAR `tar` and unpacked into the bootstrap RAM VFS before launching PID 1):

- [libmounty](libs/libmounty/) (`MIT`): syscall wrappers, RAII `Fd`/`Ns`, `/io/stdin` & `/io/stdout` helpers, `srv` endpoint codec, `Args` iterator and optional `mmap`-backed `Heap` allocator.
- [libmpm](libs/libmpm/) (`MIT`): `base/manifest` parser, `/self/base` & `/self/data` (`DataMode`), `input=`/`stdin=`/`stdout=` redirection, and launcher resolving both direct executables (`/apps/echo/base/main`) and app directories (`/apps/echo` -> `/apps/echo/base/main`).
- [libuser](libs/libuser/) (`MIT`): SHA-256, `/cfg/passwd`, `/users/<name>/mount` parser, per-user session namespace builder, and `/srv/tuid` protocol.
- [daemons](daemons/): `logd` (`/srv/log` write-only mailbox -> `/cfg/log`) and `tuidd` (`/srv/tuid` non-blocking auth/spawn privilege switcher).
- [init](init/main.rs): persistent PID 1 supervisor that creates initial directories (including `/orig`, `/users`, `/cfg`, `/srv`), binds `/io/stdin` and `/io/stdout` from `/cons`, starts `logd` and `tuidd`, supervises `/apps/login` via `libmpm` and `/proc/sys/<pid>/wait`, and adopts orphans.
- [shell](shell/main.rs) (`/apps/sh/base/main`): interactive non-POSIX shell with `def` functions, f-strings, `for`/`while`/`loop`, `output="exit-code"|"text"|"both"`, `input=`/`stdin=`/`stdout=`, `clear()`, cursor editing and command history. The language engine lives in [shell/lang/](shell/lang/mod.rs) (`#![forbid(unsafe_code)]`) and is host-tested in [tests/shell.rs](../tests/shell.rs).
- [utils](utils/): `/apps/login`, `/apps/users`, `/apps/orig`, `/apps/tuid`, `/apps/su`, `/apps/mpm`, `/apps/echo`, `/apps/cat`, and pure `/io/stdin` filters `/apps/wc`, `/apps/head`, `/apps/grep`.

All userspace binaries share [abi/user.ld](../abi/user.ld) and [abi/src/syscall.rs](../abi/src/syscall.rs). See [docs/USERSPACE.md](../docs/USERSPACE.md) and [docs/SHELL.md](../docs/SHELL.md).
