# MountyOS userspace

The kernel runs a [freestanding Ring 3 probe](../tests/ring3.rs) during boot.
The distribution has no running processes yet.

The first distribution program will be `init`. System programs and services will live
in individual directories here. Rust libraries under `libs/` will use
the public [ABI](../abi/src/lib.rs). See the [userspace design](../docs/USERSPACE.md).
