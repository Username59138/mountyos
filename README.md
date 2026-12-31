# MountyOS

A small, Plan 9-inspired operating system built around namespaces and capabilities.

**0.0.1 · Kernel bring-up & early userspace** — Limine loads a freestanding x86-64 kernel
and a USTAR `tar` initramfs.
It manages physical and virtual memory, boots secondary CPUs via Limine SMP and xAPIC
timers/IPIs, and runs static ELF64 Ring 3 processes in parallel across all online cores
with the 17 calls in the [draft ABI](docs/KERNEL.md#6-kernel-abi).
The in-memory VFS supports mount namespaces, delegation, copy-on-write and a console node (`/cons`).
A persistent [init](userspace/init/main.rs) (PID 1) starts system services (`logd` at `/srv/log`,
`tuidd` at `/srv/tuid`) and supervises interactive user sessions via `/apps/login` and a non-POSIX
[shell](userspace/shell/main.rs) (`/apps/sh`) built on [libmounty](userspace/libs/libmounty/),
[libmpm](userspace/libs/libmpm/) and [libuser](userspace/libs/libuser/).

![MountyOS 0.0.1 booting in QEMU](docs/boot.png)

## What runs at boot

- The kernel installs its own GDT, TSS and 256 IDT gates. An `int3` checks
  that an exception can return. Double faults, NMIs and machine checks have
  separate emergency stacks.
- The physical allocator tracks complete 4 KiB frames in Limine's usable
  regions above the first MiB. It reserves its bitmap and clears frames on allocation.
- A new four-level page table keeps the upper-half boot mappings and reserves
  a separate slot for kernel allocations. The kernel tests mapping, translation,
  rollback and unmapping before enabling the dynamic kernel heap.
- The 8259 PIC delivers PIT ticks at about 100 Hz (IRQ0), PS/2 keyboard input (IRQ1)
  and COM1 serial input (IRQ4). After verifying kernel thread preemption on the BSP,
  the kernel maps the xAPIC MMIO page, calibrates the per-CPU 100 Hz LAPIC timer against
  the PIT, brings up secondary CPUs via Limine SMP (with per-CPU GDT/TSS/IST/`GS_BASE`),
  and verifies parallel execution and cross-CPU TLB shootdown IPIs.
- The VFS exercises directory listings, file handles, read-only mounts,
  RAM overlays and revocation. After checking that all temporary allocations
  have been freed, the kernel creates the bootstrap namespace with `/ns` mounted.
- A [Rust test program](tests/ring3.rs) runs in separate user address spaces
  with both separate and shared namespaces. It checks live mount changes,
  initialized data, zeroed BSS and system call results.
  Separate runs verify that privilege and page faults
  stop the user image and that a spinning image reaches its timer limit.
  The kernel checks for leaked frames and heap allocations afterward.
- A parent prepares files in a child namespace, starts a spinning child,
  regains the CPU and removes the child through its process group. A second
  child exchanges requests and shared pages with a userspace service.
- After these isolated checks, the kernel unpacks `initramfs.tar` into the RAM VFS,
  publishes `/proc/sys`, `/sys` (version, CPU, memory, uptime, CMOS RTC time) and `/cons`,
  and launches persistent PID 1 (`/init`).
  `init` creates the initial directories (including `/orig`, `/users`, `/cfg`, `/srv`),
  binds `/io/stdin` and `/io/stdout`, starts `logd` (`/srv/log`) and `tuidd` (`/srv/tuid`),
  prints `MOUNTY_BOOT_OK`, adopts orphaned processes and supervises `/apps/login`.

Two test threads each wait for the other to start without yielding. The kernel
checks their stack contents and verifies that all stack frames were reclaimed
before printing `MOUNTY_BOOT_OK`. The current target needs four-level paging,
NX, SYSCALL, xAPIC (or legacy PIC/PIT fallback) and up to 16 SMP CPUs.

## Build and run

Install [rustup](https://rustup.rs/) and run the commands for your host
from the repository root. Both BSD make and GNU Make use the same Makefile.

### Debian 13 or Ubuntu 24.04 (x86-64)

```sh
sudo apt-get install build-essential curl ca-certificates xorriso qemu-system-x86 python3 ovmf
make image
make run
```

### FreeBSD (amd64)

Use the system `make`, `tar` and `cc`. Install the additional build tools
as root with `pkg install curl xorriso`. Make sure the Rustup versions of
`cargo` and `rustc` are on your PATH, then run as your regular user.

```sh
make image
```

QEMU is optional for building the ISO. To boot it locally, install the
`qemu` package and run `make run`. CI checks BSD make and bsdtar on Linux.

### Build output

Rustup reads `rust-toolchain.toml` and installs Rust 1.88.0 with the
`x86_64-unknown-none` target. Make downloads the Limine v8.7.0 binary
distribution, verifies its SHA-256 digest and builds the host utility.
The first build needs internet access. The image is `build/mountyos.iso`.

## In-memory VFS

The [VFS](kernel/src/vfs/) is serialized under `RUN_LOCK` while user processes
execute in parallel across CPU cores. A namespace starts
with an empty RAM directory. Mounts can delegate a file or a directory as
read-only, writable or copy-on-write. A RAM overlay copies a file on its first
write. Removing or masking an entry hides it from lookup and directory listings.
The kernel keeps the origin of each mount and checks it on every operation,
including reads and writes through existing handles.

File data disappears on reset. Small kernel allocations share size-class
pages. Large allocations receive contiguous virtual address ranges backed
by individual physical frames. Empty pages return to the physical allocator.
Process, descriptor, namespace and mapping tables grow with demand.
The boot tests exercise a mapping larger than 16 MiB and check recovery
from insufficient memory on a 16 MiB VM.

### Namespace and process access

The [namespace directory](kernel/src/vfs/nsfs.rs) lists `self` and the
caller's child IDs. The entries lead directly into live filesystem trees.
With the first local ID, a launcher can make `/ns/1/cfg`, create
`/ns/1/cfg/settings` and start a program that reads `/cfg/settings`.

- `ns_create()` allocates an empty RAM root. `ns_clone()` copies the current
  mount table and preserves source revocation.
- `spawn` binds to the supplied live namespace. Use `NS_SELF` to share the
  current table. Each process gets a private list of child IDs.
- `mount`, `unmount` and `restrict` take a target namespace ID. Closing an ID
  revokes paths through it. Running children retain their bindings.

Process groups appear as directories. A session can receive `/proc/sys`
read-only and its own group writable. Each PID exposes `status`, `memory`,
`priority` and read-only `wait` (blocks until exit and returns the stop status).
Retiring a parent reparents its live children to PID 1. Removing a writable PID
directory terminates that process. Unmounting a PID hides its path. Applications
can implement graceful shutdown through their own service protocols.

## Ring 3 and the draft ABI

Each process has private lower-half page tables, a guarded 64 KiB stack and
a descriptor table. The multi-core user scheduler runs Ring 3 processes in parallel
across all online CPUs (up to 16) while serializing VFS/namespace/syscall state
and synchronizing kernel unmaps via cross-CPU TLB shootdown IPIs. The boot suite
verifies shared-memory Ring 3 atomics across cores (`-smp 4`).
The system supports anonymous, file and service mappings.
A server registers a path with `serve` and uses its descriptor to handle
client operations. The [kernel specification](docs/KERNEL.md#6-kernel-abi)
describes the wire format, limits and current error behavior.

This is an experimental SMP x86-64 kernel with an early userspace (`/apps/login`, `/apps/sh`,
user accounts, `/srv/log`, `/srv/tuid`, `mpm` and core utilities).
It has no persistent disk storage, networking or dynamic linker yet.

## Console, users and interactive shell (`/apps/login`, `/apps/sh`)

Kernel output and `/cons` write to COM1 and, when available, a 32-bit RGB framebuffer
with ANSI CSI support (clear screen, erase-to-EOL, cursor motion) and an underline cursor.
Input arrives simultaneously from the PS/2 keyboard (IRQ1, Set 1 US QWERTY with arrows,
Home/End, Delete, Shift/Caps/Ctrl) and COM1 (IRQ4).

`init` starts `logd` (`/srv/log`, mirrored to `/cfg/log`) and `tuidd` (`/srv/tuid`), binds
`/cons` into `/io/stdin` (`W_READ`) and `/io/stdout` (`W_WRITE`), and launches `/apps/login`.
The default bootstrap account is `orig` (home `/orig`, empty password, full unfiltered namespace).
Regular users are created with `users("add", "bob")`, authenticated via SHA-256 hashes in
`/cfg/passwd`, and receive isolated namespaces assembled from `/users/<name>/mount` (mounted
read-only at `w=0` inside the user's session). Privilege switching works without `setuid` via
`tuid` ("That User Is Doing") and `su` over `/srv/tuid`.

The shell (`/apps/sh`) uses a small non-POSIX expression language:

```js
to_hello = "world"
def hello(x) { return f"Hello, {x}!" }
echo(hello(to_hello))
out = /apps/echo("from_elf")
rc = /apps/echo("--exit", "7", output="exit-code")
grep("H", input=cat("hello.txt"))
users("add", "bob")
tuid("orig", "status")
```

Run `make run` (defaults to `SMP=2`, override with `make run SMP=4`) to boot into `login:`
(type `orig` and press Enter for the empty password, directly in the QEMU window or host terminal).
See [docs/SHELL.md](docs/SHELL.md) for the full language syntax, installed `/apps` utilities
(`mpm`, `sysinfo`, `mountyfetch`, `users`, `orig`, `tuid`, `su`, `cat`, `wc`, `head`, `grep`), built-ins and keybindings.
Run `make tty` to build the standalone diagnostic `build/tty.iso` serial echo image.

### Kernel panic

A Rust panic reports the reason and source location, then halts. The panic
path bypasses the normal terminal lock. A second panic falls back to a
fixed serial message. The test image intentionally triggers the screen below.

![Panic diagnostics in QEMU](docs/panic.png)

## Verify

```sh
make fmt-check
make test
make test-shell
python3 tests/boot.py build/mountyos.iso --uefi /usr/share/OVMF/OVMF_CODE_4M.fd
make test-tty
make test-panic
make test-exceptions
```

Tests use QEMU software emulation and Python 3.11 or later. Each run has
a 30-second boot deadline. Adjust the OVMF path for your distribution.
Host-only targets (`make test-vfs`, `make test-elf`, `make test-tar`, `make test-libmounty`,
`make test-libmpm`, `make test-libuser`, `make test-shell-lang`) cover VFS delegations/revocation/procfs/console,
ELF64 validation, USTAR initramfs parsing, `libmounty` args/heap/srv, `libmpm` manifest/resolution,
`libuser` SHA-256/passwd/mount rules/tuid protocol, the `sh` language engine and the framebuffer
terminal renderer. `make test` runs all host suites plus QEMU boots at 256M (1-CPU and 4-CPU SMP),
64M and 16M OOM. `make test-shell` drives `login`, `/apps/sh`, `logd`, `mpm`, pure filters
(`wc`/`head`/`grep`), user creation (`bob`), read-only `/users/bob/mount` enforcement and nested
`su`/`tuid` over COM1 on both 1 CPU and 4 CPUs.

## Design

The kernel provides mechanisms for process isolation. The distribution
chooses which resources each process sees.

- [Kernel and ABI](docs/KERNEL.md) covers the system calls, mount modes and revocation.
- [Userspace](docs/USERSPACE.md) describes services, user profiles and the Mount Package Manager.
- [Shell](docs/SHELL.md) documents `/apps/sh` syntax, built-ins, `libmpm` calls and line-editor shortcuts.
- [Shared ABI](abi/src/lib.rs) defines mount modes and the draft syscall interface.

The boot path starts in [assembly](kernel/arch/x86_64/entry.S), enters
[Rust](kernel/src/main.rs) and uses a small [C HAL](kernel/arch/x86_64/hal.c)
for the Limine protocol, UART and framebuffer access.

## License

[GPL-3.0-only](LICENSES/GPL-3.0-only.txt) covers the kernel and system
programs. The shared ABI and MountyOS libraries use [MIT](LICENSES/MIT.txt).
See [LICENSE](LICENSE) for scope.
