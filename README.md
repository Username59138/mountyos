# MountyOS

A small, Plan 9-inspired operating system built around namespaces and capabilities.

**0.0.1 · First boot** — Limine loads a freestanding x86-64 kernel. It writes
diagnostics to COM1, draws the screen below on a supported 32-bit RGB framebuffer,
and halts. The static screen is the expected final state. Memory management,
processes, VFS and userspace are still design work.

![MountyOS 0.0.1 booting in QEMU](docs/boot.png)

## Build and run

On x86-64 Linux, install [rustup](https://rustup.rs/) and the host tools.
For Debian 13 or Ubuntu 24.04, run the following from the repository root.

```sh
sudo apt-get install build-essential curl ca-certificates xorriso qemu-system-x86 python3 ovmf
make image
make run
```

Rustup reads `rust-toolchain.toml` and installs Rust 1.88.0 with the
`x86_64-unknown-none` target. Make downloads the Limine v8.7.0 binary
distribution, verifies its SHA-256 digest and builds the host utility.
The first build needs internet access. The image is `build/mountyos.iso`.

## Verify

```sh
cargo fmt --all -- --check
make test
python3 tests/boot.py build/mountyos.iso --uefi /usr/share/OVMF/OVMF_CODE_4M.fd
make test-panic
```

Tests use QEMU software emulation and Python 3.11 or later. Each run has
a 30-second boot deadline. Adjust the OVMF path for your distribution.
Normal boots must report the version, framebuffer dimensions and
`MOUNTY_BOOT_OK`. The panic test builds a separate `build/panic.iso` and
requires an intentional panic instead. Use `make clean` to remove build outputs.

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
