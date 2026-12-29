# MountyOS

A small, Plan 9-inspired operating system built around namespaces and capabilities.

**0.0.1 · Kernel bring-up** — Limine loads a freestanding x86-64 kernel.
It manages physical and virtual memory and preempts kernel threads on one CPU.
The in-memory VFS supports mount namespaces, delegation and copy-on-write.
The kernel runs static ELF64 programs in Ring 3, preempts user processes
and implements the 17 calls in the [draft ABI](docs/KERNEL.md#6-kernel-abi).
A small [init](userspace/init/main.rs) creates the first distribution directories.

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
- The 8259 PIC delivers PIT ticks at about 100 Hz. IRQ0 is the only enabled
  device interrupt. The round-robin scheduler grows its worker table on demand
  and assigns each worker a guarded 64 KiB stack.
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
- After these isolated checks, PID 1 initializes the RAM filesystem and exits.
  The kernel then idles or enters the optional TTY echo test.

Two test threads each wait for the other to start without yielding. The kernel
checks their stack contents and verifies that all stack frames were reclaimed
before printing `MOUNTY_BOOT_OK`. The current target needs four-level paging,
NX, SYSCALL and a PC-compatible PIC and PIT. Only the bootstrap processor runs.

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

The [VFS](kernel/src/vfs/) runs on a single owner thread. A namespace starts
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
read-only and its own group writable. Each PID exposes `status`, `memory`
and `priority`. Removing a writable PID directory terminates that process.
Unmounting a PID hides its path. Applications can implement graceful shutdown
through their own service protocols.

## Ring 3 and the draft ABI

Each process has private lower-half page tables, a guarded 64 KiB stack and
a descriptor table. The user scheduler rotates runnable processes on the
bootstrap CPU. The system supports anonymous, file and service mappings.
A server registers a path with `serve` and uses its descriptor to handle
client operations. The [kernel specification](docs/KERNEL.md#6-kernel-abi)
describes the wire format, limits and current error behavior.

This is an experimental single-CPU kernel. It has no persistent
storage, interactive shell, account manager or dynamic linker.

## Early TTY

Kernel code can use `print!` and `println!` with Rust formatting. They write to
COM1 and, when available, a 32-bit RGB framebuffer. The screen supports printable
ASCII, line wrapping, scrolling, tabs, carriage return and backspace. The serial
output retains UTF-8. Output continues over COM1 without a graphics adapter.

Run `make tty` to build `build/tty.iso` and start an interactive serial echo
test in your host terminal. Type text to see it echoed. Ctrl-D halts the guest
and Ctrl-C exits QEMU. This diagnostic image polls COM1. The default ISO
idles with `hlt` between timer interrupts. Keyboard drivers,
a userspace TTY service and a shell are future work.

### Kernel panic

A Rust panic reports the reason and source location, then halts. The panic
path bypasses the normal terminal lock. A second panic falls back to a
fixed serial message. The test image intentionally triggers the screen below.

![Panic diagnostics in QEMU](docs/panic.png)

## Verify

```sh
cargo fmt --all -- --check
make test
python3 tests/boot.py build/mountyos.iso --uefi /usr/share/OVMF/OVMF_CODE_4M.fd
make test-tty
make test-panic
make test-exceptions
```

Tests use QEMU software emulation and Python 3.11 or later. Each run has
a 30-second boot deadline. Adjust the OVMF path for your distribution.
Run `make test-vfs` for the host-only filesystem tests. They cover all nine
mount mode combinations, nested mounts, whiteouts, stale handles, revocation,
shared mount tables, child namespace paths and process group permissions.
Run `make test-elf` to check malformed images, segment bounds, entry points
and page permissions. `make test` runs both suites and the text renderer tests. QEMU checks normal and
panic boots with and without VGA, plus a serial input round trip. The panic
test builds a separate `build/panic.iso`. The exception tests trigger a CPU
divide error in `build/divide.iso` and [read a freshly unmapped page](docs/fault.png) in
`build/fault.iso`. They check the register dump and compare CR2 with the
unmapped address. Use `make clean` to remove build outputs.

## Design

The kernel provides mechanisms for process isolation. The distribution
chooses which resources each process sees.

- [Kernel and ABI](docs/KERNEL.md) covers the system calls, mount modes and revocation.
- [Userspace](docs/USERSPACE.md) describes services, user profiles and the Mount Package Manager.
- [Shared ABI](abi/src/lib.rs) defines mount modes and the draft syscall interface.

The boot path starts in [assembly](kernel/arch/x86_64/entry.S), enters
[Rust](kernel/src/main.rs) and uses a small [C HAL](kernel/arch/x86_64/hal.c)
for the Limine protocol, UART and framebuffer access.

## License

[GPL-3.0-only](LICENSES/GPL-3.0-only.txt) covers the kernel and system
programs. The shared ABI and MountyOS libraries use [MIT](LICENSES/MIT.txt).
See [LICENSE](LICENSE) for scope.
