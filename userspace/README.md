# MountyOS userspace

The first boot image stops in the kernel. No userspace process runs yet.

The first program will be `init`. System programs and services will live
in individual directories here. Rust libraries under `libs/` will use
the public [ABI](../abi/src/lib.rs). See the [userspace design](../docs/USERSPACE.md).
