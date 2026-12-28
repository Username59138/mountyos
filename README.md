# MountyOS

A small, Plan 9-inspired operating system built around namespaces and capabilities.

**0.0.1 · Kernel bring-up** — Limine loads a freestanding x86-64 kernel.
It manages physical and virtual memory and preempts kernel threads on one CPU.
User processes, VFS, namespaces and userspace services are still design work.

![MountyOS 0.0.1 booting in QEMU](docs/boot.png)

## What runs at boot

- The kernel installs its own GDT, TSS and 256 IDT gates. An `int3` checks
  that an exception can return. Double faults, NMIs and machine checks have
  separate emergency stacks.
- The physical allocator tracks complete 4 KiB frames in Limine's usable
  regions above the first MiB. It reserves its bitmap and clears frames on allocation.
- A new four-level page table keeps the upper-half boot mappings and reserves
  a separate slot for kernel allocations. The kernel tests mapping, translation,
  rollback and unmapping before initializing its fixed 1 MiB heap.
- The 8259 PIC delivers PIT ticks at about 100 Hz. IRQ0 is the only enabled
  device interrupt. The round-robin scheduler supports up to eight workers
  with guarded 64 KiB stacks and a separate idle context.

Two test threads each wait for the other to start without yielding. The kernel
checks their stack contents and verifies that all stack frames were reclaimed
before printing `MOUNTY_BOOT_OK`. The current target needs four-level paging,
NX and a PC-compatible PIC and PIT. Only the bootstrap processor runs.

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
The suite exercises the text renderer on the host. QEMU checks normal and
panic boots with and without VGA, plus a serial input round trip. The panic
test builds a separate `build/panic.iso`. The exception tests trigger a CPU
divide error in `build/divide.iso` and [read a freshly unmapped page](docs/fault.png) in
`build/fault.iso`. They check the register dump and compare CR2 with the
unmapped address. Use `make clean` to remove build outputs.

## Design

The kernel provides mechanisms for process isolation. The distribution
chooses which resources each process sees. The two specifications are in Russian.

- [Kernel and ABI](docs/KERNEL.md) covers the proposed system calls, mount modes and revocation.
- [Userspace](docs/USERSPACE.md) describes services, user profiles and the Mount Package Manager.
- [Shared ABI](abi/src/lib.rs) contains the initial mount mode values.

The boot path starts in [assembly](kernel/arch/x86_64/entry.S), enters
[Rust](kernel/src/main.rs) and uses a small [C HAL](kernel/arch/x86_64/hal.c)
for the Limine protocol, UART and framebuffer access.

## License

[GPL-3.0-only](LICENSES/GPL-3.0-only.txt) covers the kernel and system
programs. The shared ABI and MountyOS libraries use [MIT](LICENSES/MIT.txt).
See [LICENSE](LICENSE) for scope.
