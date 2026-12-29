# MountyOS userspace

[init](init/main.rs) is a freestanding Rust program. The kernel launches it as
PID 1 in the bootstrap namespace after running the isolated boot checks.
It creates the initial distribution directories and exits. Login, service
supervision and a shell are future work.

The image build compiles init as a separate ELF module for Limine.
It shares a [linker script](../abi/user.ld) with the [Ring 3 tests](../tests/ring3.rs). Both use the shared
[ABI](../abi/src/syscall.rs). See the [userspace design](../docs/USERSPACE.md).
