# Mounty Kernel architecture and ABI

**Status** · Draft specification. The signatures describe what each operation does. Only the numeric values of the `w` modes are fixed.

**Related document** · [MountyOS userspace](USERSPACE.md)

**Implemented in 0.0.1** · On x86-64, the kernel sets up per-CPU GDT, TSS, IST, `GS_BASE`/`swapgs` and a shared IDT, handles exceptions, reads the Limine memory map, maps xAPIC MMIO with a PIT-calibrated 100 Hz periodic LAPIC timer, and brings up secondary CPUs via Limine SMP (up to 16 cores) with cross-CPU TLB shootdown IPIs. The [memory manager](../kernel/src/mm/) allocates 4 KiB physical pages, manages kernel mappings and grows and shrinks the kernel heap on demand. The [VFS](../kernel/src/vfs/) runs in memory (serialized under `RUN_LOCK`) and supports namespaces, `/proc` groups and an early `/cons` console node (COM1 IRQ4 + PS/2 IRQ1). The [multi-core user scheduler](../kernel/src/user.rs) runs static ELF64 programs in parallel across all online CPUs with private address spaces, unpacks a USTAR `tar` initramfs (`initramfs.tar`), implements the 17 calls in section 6 and launches persistent [init](../userspace/init/main.rs) as PID 1 supervising `logd`, `tuidd`, `/apps/login` and `/apps/sh`.

Mounty Kernel provides memory, CPU time and access to resources through the virtual filesystem (VFS). It checks where a process obtained access and which operations the grant permits. The distribution decides who can see a home directory and which profile a browser receives.

## 1. Kernel responsibilities

| Subsystem | Responsibilities |
| --- | --- |
| Memory | Physical pages, address spaces, mappings and reclamation |
| Processes | Loading executables, scheduling, context switching and termination |
| VFS | Path resolution, namespaces, delegation, masks and copy-on-write layers |
| Service communication | Registering handlers, delivering requests and returning results to clients |

Architecture-specific code handles interrupts, exceptions and other low-level operations these subsystems require. Device drivers, disk filesystems, networking, graphics and audio belong in userspace.

**Architectural constraints**

- The kernel tracks no users, account groups, UIDs, GIDs, superuser privileges, ACLs or `rwx` bits. The ABI excludes `chmod`, `chown` and `setuid`.
- Processes start through `spawn`. There is no `fork` system call.
- Services use the VFS for control. The kernel provides neither `ioctl` nor BSD sockets.
- The `w` modes exclude write-only and append-only access. Each service defines how it handles reads and writes.
- The kernel has no knowledge of packages, profiles, manifests, `.privacy` or application directories. There is no special `app` node or automatic `/self` mount.
- Linux compatibility falls outside the kernel's scope.

## 2. Objects and namespaces

The VFS recognizes two node types. A `file` holds a stream of bytes. A `dir` maps names to child nodes. An executable image lives in a regular file. Before starting a process, the kernel checks access to the file and validates the image format.

A **namespace** contains a mount table, path masks and references to its RAM layers. Processes choose a table explicitly at launch. Each caller has a separate, local directory of namespace IDs.

| Operation | Result |
| --- | --- |
| `ns_create()` | A fresh RAM root without inherited mounts |
| `ns_clone()` | A separate table referencing the current sources |
| `mount(id, src, dst, w)` | A grant from the caller's source path into the target |
| `unmount(id, dst)` | Remove a mount or mask a path |
| `restrict(id, dst)` | Lower a mount and its nested mounts to read-only |
| `spawn(file, id, args)` | Start a program bound to the selected live table |
| `close(id)` | Release the caller's child ID and invalidate paths through it |

`NS_SELF` is zero. It selects the calling process's live namespace. Two processes bound to the same table see each other's changes, including restrictions and unmounts. Cloning preserves source dependencies. A grant records the source mount, the relative path, node identity and requested mode.

### Direct access through /ns

The bootstrap namespace includes `/ns`. Its entries are `self` and the positive decimal IDs that the caller holds. An empty namespace has no such mount. A launcher can grant the directory as a whole with mode 0 or 1. Mode 2 is invalid.

For example, after `ns_create()` returns 1, the caller can use `mkdir("/ns/1/cfg")` and `open("/ns/1/cfg/settings", O_CREATE)`. A child launched with ID 1 sees the file at `/cfg/settings`. A program bound to that table can have children of its own. Their IDs stay private to that program. Neither a shared table nor a nested path through `/ns/1/ns` imports those grants.

Path resolution checks every crossing and combines read-only limits with the destination's access mode. Open descriptors remember the route as well as the final node identity. Closing ID 1 removes the caller's path and invalidates dependent descriptors. Existing tasks retain their live tables. Namespace operations use IDs directly, so hiding `/ns` removes browsing access while the caller retains its explicit handles.

### Implementation limits in 0.0.1

- The internal Rust VFS interface is serialized under `RUN_LOCK` while Ring 3 processes execute in parallel across CPUs. Boot creates a RAM-backed root with `/ns` mounted. Data disappears on reset. The distribution supplies its own directory layout.
- `Namespace::new` creates an empty namespace. `clone_ns` copies the mount table. The method `source.mount(&target, src, dst, mode)` mounts a file or directory along with any existing nested mounts. The destination's parent directory must exist. Unmount nested mounts first.
- `create` creates a file or directory. `open` returns a handle with its own offset for `read` and `write`. The `readdir` method lists visible names without duplicates. Dropping the handle closes it. The syscall layer serializes directory entries as NUL-terminated names.
- Each derived mount holds a source reference, a relative path and the original node's identity. Mount tables and open handles store paths. The filesystem tree stores individual name components. A `W_RAM` layer copies the entire file on the first write.
- Paths must be absolute UTF-8 strings without empty components, `.`, `..` or NUL bytes. Current limits are 255 bytes per name, 1,024 bytes and 32 components per path including the source, and 16 links per chain including the root and base layer. VFS metadata and ordinary file bytes use the dynamic kernel heap. Mapped buffers use dedicated frames. Quotas and complete handling of metadata allocation failures are still pending.

## 3. Access modes and delegation

| Value | Name | Read source | Write destination |
| --- | --- | --- | --- |
| 0 | `W_READ` | The visible view | Writes, creation and removal are denied |
| 1 | `W_WRITE` | The visible view | The granted source, including a parent's RAM layer |
| 2 | `W_RAM` | The local layer first, then the source | A new local layer in RAM |

The numeric values select write behavior. Neither `min` nor `max` captures the delegation rules.

### Mount delegation matrix

At mount time, the kernel checks the caller's effective access to the source.

| Source | Request `W_READ` | Request `W_WRITE` | Request `W_RAM` |
| --- | --- | --- | --- |
| `W_READ` | Read | `EACCES` | Create a new RAM layer |
| `W_WRITE` | Read | Write to the source | Create a new RAM layer |
| `W_RAM` | Read the parent's view | Write to the parent's RAM layer | Stack another RAM layer on top |

For example, an editor opens a configuration through `W_RAM` and grants a child process `W_WRITE` on that subtree. Both see changes in the same layer. The configuration on disk stays intact. If the child requests `W_RAM`, its subsequent edits are visible only through the second layer.

## 4. Copy-on-write and masks

A RAM layer stores modified data, new nodes and markers that hide entries (whiteouts). When a process exits, the kernel releases its references. The layer is freed once no process, mount, handle or mapping holds a reference to it.

| Operation | Rule |
| --- | --- |
| Lookup, `open` for reading, `stat` | Search from the top layer down. A whiteout stops the search with `ENOENT`. Masking a directory hides its contents too |
| Directory listing | Merge names across layers, omit hidden entries and remove duplicates |
| `remove` under `W_RAM` | Remove the node from the upper view. A whiteout keeps any lower entry with the same name hidden |
| Creation over a mask | If writes are allowed, create the new node locally in RAM even when the surrounding directory uses `W_WRITE` |
| Removing a local replacement | Keep the hidden original inaccessible |

A local `unmount` mask belongs to the target namespace. A deletion marker in a shared `W_RAM` layer affects everyone using that layer. Both use the same marker representation with different scopes. A mask grants no write access on a `W_READ` branch.

## 5. Revocation and changes to grants

**Revocation follows the source of a grant.** This applies to clones, initially empty namespaces, repeated mounts and chains spanning multiple processes. An independent grant to the same object remains valid.

Suppose Bob can see Alice's directory through a public view. He creates an empty namespace and mounts the currently visible `.ssh` subdirectory at `/saved`. When the owner of the public view hides `.ssh`, Bob loses access to the original directory through `/saved` as well. Alice retains access through her private mount.

| Change to the shared source | Effect on the recipient |
| --- | --- |
| `W_WRITE` becomes `W_READ` | Direct writes stop. Reads still work |
| The same downgrade beneath `W_RAM` | The recipient can still write to its RAM layer. Delegated writes to that layer still work |
| A path is hidden | New attempts to access the original node through dependent paths return `ENOENT` |
| Data was already copied independently | The recipient keeps the copy. Attempts to fetch missing data from the revoked source are denied |

In 0.0.1, `restrict` downgrades a mount and its nested mounts to `W_READ`. Before each operation, an open handle rechecks the chain of grants, the mount and the node's identity. After revocation or file replacement, operations through the stale handle return `Error::Access`. A downgrade alone preserves read access.

The multi-core user scheduler serializes VFS/namespace mutations under `RUN_LOCK` and rechecks each task's mapped backing objects on syscall return and reschedule. A revoked path removes the mapping. A read-only downgrade clears the writable page bit. Kernel page unmaps broadcast cross-CPU TLB shootdown IPIs.

## 6. Kernel ABI

The [shared ABI](../abi/src/syscall.rs) and [dispatcher](../kernel/src/syscall.rs) use a provisional x86-64 convention. `RAX` holds the call number and signed result. Arguments occupy `RDI`, `RSI`, `RDX`, `R10`, `R8`, `R9`. The instruction clobbers `RCX` and `R11`. Negative values represent errors. Unknown calls return `-ENOSYS`. In this table, each path or argument pointer is followed by its byte count.

| # | Register arguments | Result |
| --- | --- | --- |
| 1 | `open(path, n, flags)` | FD. Zero opens an existing node. `O_CREATE = 1` creates a missing RAM file |
| 2 | `read(fd, buf, len)` | Byte count. Directories return NUL-separated names with a trailing NUL |
| 3 | `write(fd, buf, len)` | Byte count |
| 4 | `close(fd_or_ns)` | Release a descriptor or child ID |
| 5 | `stat(path, n, out)` | Write a 16-byte record |
| 6 | `remove(path, n)` | Delete a node or terminate a process |
| 7 | `mkdir(path, n)` | Create one directory |
| 8 | `ns_create()` | New local namespace ID |
| 9 | `ns_clone()` | Local ID for a copy of the mount table |
| 10 | `mount(id, src, n, dst, m, w)` | Delegate a subtree with mode 0, 1 or 2 |
| 11 | `unmount(id, dst, n)` | Detach a mount or mask a path |
| 12 | `restrict(id, dst, n)` | Downgrade to mode 0 |
| 13 | `spawn(path, n, id, args, size)` | New PID |
| 14 | `exit(code)` | Terminate with a signed 32-bit status |
| 15 | `mmap(fd, len, flags)` | Address of a non-executable region |
| 16 | `munmap(addr, len)` | Release an entire region by its original address and length |
| 17 | `serve(path, n)` | Server FD for a new virtual subtree |

Operations without a value return zero. File descriptors start at 2³². Descriptor and child ID tables grow on demand. Closing a descriptor frees its slot for reuse. Paths are absolute UTF-8 bytes without a terminating NUL. I/O transfers at most 4,096 bytes per call. Callers must handle short transfers. The kernel checks user buffers through the process's page tables. Bad addresses return `-EFAULT`. The stat layout is a little-endian 64-bit size, one byte each for kind (file 1, directory 2) and mode, then six zero bytes.

### Processes and scheduling

The [ELF loader](../kernel/src/elf.rs) accepts static little-endian x86-64 executables with a standard program header table. It rejects dynamic linking, interpreters, TLS, executable stacks, writable executable segments and overlapping pages. The image is read in the caller's namespace. Each child starts with a private lower half, a guarded 64 KiB stack, an empty FD table and its own namespace ID directory. The kernel adds no implicit path to the executable.

Arguments occupy at most 4,096 bytes of consecutive NUL-terminated strings. Empty input is valid. The entry point gets the count in `RDI`, a pointer to the bytes in `RSI` and their combined size in `RDX`. The stack follows System V function-entry alignment. The current integer-only runner disables FPU and SIMD access.

A growable run queue dispatches runnable tasks across all online CPUs (up to 16). Ring 3 execution runs in parallel across cores without holding `RUN_LOCK`, while syscalls, VFS/namespace mutations and scheduling boundaries synchronize under `RUN_LOCK`. Each CPU's periodic ~100 Hz Local APIC timer (with legacy PIT IRQ0 fallback) preempts user execution after one to eight ticks; cross-CPU wake and revocation IPIs (`VEC_IPI_WAKE`) wake idle cores and force immediate revalidation on `remove`, `unmount`, `restrict` or child-namespace `close`. Blocked service clients, `/cons` readers and `/proc/.../wait` readers yield to other tasks; when no task is runnable, idle cores halt (`hlt`) until the next interrupt or IPI. User traps restore the kernel page table before scheduling or freeing frames. Faults, `exit` and forced termination reclaim the task's descriptors and private mappings. Only boot probes have time limits. After the probes, the kernel unpacks the USTAR `tar` Limine module (`initramfs.tar`), publishes `/proc/sys` and `/cons`, and starts persistent [init](../userspace/init/main.rs) with PID 1.

### Process directories

The scheduler assigns each process to its parent's group independently of the namespace passed to `spawn`. The kernel publishes a group as a mount. A launcher can grant the same group under different paths and modes. The boot tests use `/proc/sys` read-only and `/proc/bob` writable in a sample session. The initial system namespace has administrative access to its system group. Creating new groups from userspace remains future work.

Each PID directory contains read-only `status` (PID and parent PID), read-only `memory` (initial segment and stack bytes), `priority` (one decimal digit from 1 through 8, optionally followed by a newline) and read-only `wait` (blocks on `read` until the process stops and returns its status line such as `exit 0\n`, `removed\n` or `fault ...\n`; recently exited children remain waitable once by their live parent to avoid a `spawn`-to-`open` race). Retiring a parent reparents its live children in the group to PID 1 (or 0 if PID 1 is absent) and updates their `status` file in place. The priority determines the timer quantum. A caller with write access can remove the PID directory even though it has children. This immediately removes it from the group and prevents further execution. The scheduler reclaims its resources at the next scheduling boundary. Unmounting a PID only hides its path. Process groups reject RAM overlays, fabricated entries and deletion of individual metadata files. Graceful shutdown is an application protocol.

### Early console (`/cons`) and system info (`/sys`)

Until device drivers move to userspace, the kernel publishes a file mount at `/cons` and a read-only virtual directory at `/sys` in the initial namespace before launching PID 1. Writes to `/cons` go to COM1 and the framebuffer terminal (which handles basic ANSI CSI clear/erase/cursor sequences and draws an underline cursor). Reads pull from a 1 KiB ring buffer fed by COM1 (IRQ4) and the PS/2 keyboard (IRQ1, Set 1 decoding with ANSI sequences for arrow/edit keys) and block when empty. Like other non-RAM backends, `/cons` and `/sys` reject `W_RAM` overlays, sub-path delegation and `mmap`. `/cons` can be delegated as read-only (`/io/stdin`) or writable (`/io/stdout`); `/sys` is always `W_READ` and exposes `version`, `cpu`, `mem`, `uptime` (100 Hz ticks/seconds) and `time` (CMOS RTC UTC snapshot). Each `open` of a `/sys/*` file takes a consistent snapshot while still revalidating revocation and masks on every `read`.

### Kernel allocation

Small allocations share size-class pages with in-page bitmaps. Large requests use runs of virtual pages. Empty slabs and retired runs return their frames to the physical allocator. Kernel stacks grow from the opposite end of the kernel slot with guard pages. The shared top-level kernel entry remains stable across page reclamation. User mappings leave one kernel stack worth of free frames for kernel operations. Fallible reservations report memory exhaustion. Some Rust metadata allocations can still panic under extreme memory pressure.

### Memory mappings

`MAP_ANON` is the all-ones FD. The kernel supplies zeroed pages. Flags are zero for read-only access or `MAP_WRITE = 1` for writable access. The region table grows on demand. Requests must fit the available memory and user address space. Mappings use dedicated 4 KiB frames and are never executable. A file mapping covers an entire nonempty RAM file at its current size. Growing a mapped file returns `-EBUSY`. The first writable mapping through `W_RAM` copies the file into the overlay. Closing the FD leaves the region alive. The scheduler rechecks its retained grant and backing identity.

### Services

A server registers a fresh path under a writable directory. Clients open paths below the resulting mount. Each service has a growable queue and a server descriptor. `read` on an empty server queue blocks until a request arrives (or the mount is revoked). A client waits for its reply while other tasks run. Closing the server endpoint withdraws the mount. Waiting clients receive `-EPIPE` if the server disappears.

Each server read returns one message. The first 40 bytes contain five little-endian 64-bit fields in order — request ID, operation, open-object ID, effective mode and requested byte count. The remaining bytes hold the relative path for open/stat or the payload for write. The operation numbers are open 1, read 2, write 3, stat 4 and close 5. Close is a one-way notification. Replies contain the request ID, a signed 64-bit result and any read or stat bytes. Open and stat return zero on success. A successful read or write returns the byte count. Client FDs in different processes can share a number while retaining distinct object IDs.

A server can publish one fixed-size shared buffer by mapping its endpoint. Clients map the same length through an open object. All objects on the endpoint share this buffer. Separate endpoints are required for private buffers. Service mounts reject `W_RAM`. Queue backpressure, interrupted clients and recovery from an unresponsive server remain areas for further testing.

## 7. Repository layout and implementation

| Repository path | Contents |
| --- | --- |
| `kernel/src/` | Core kernel logic in `no_std` Rust |
| `kernel/hal/` and `kernel/arch/` | Hardware abstraction, low-level C and assembly |
| `abi/` | Shared definitions for system calls, structures, errors and service protocols |
| `userspace/` | Distribution components in Rust |

Code at the C and assembly boundary must validate memory and calling conventions. Keep `unsafe` blocks in low-level wrappers. The kernel builds independently of the distribution sources. Both sides use the same ABI.

## 8. Decisions before freezing the ABI

1. Distinguish local unmounts from changes to shared sources. Define how to publish new rules atomically and restore access after revocation.
2. Specify how `spawn` passes terminals, channels and descriptors, how to set up the first namespace at boot and how to limit memory, CPU time and process counts.
3. Define seeking, atomic subtree replacement and waiting for multiple events.
4. Define how drivers receive access to interrupts, MMIO and DMA within their assigned limits.
5. Choose which architectures and bootloaders to support after x86_64 with Limine. Specify the executable format and binary calling convention.

## 9. Implementation checks

- Requesting `W_WRITE` from `W_READ` returns `EACCES`. Writes to a fresh `W_RAM` layer leave the original intact.
- Deleting and recreating a file over a whiteout leaves the hidden original unchanged.
- Two images bound to one table observe a mount and its removal after loading. Each retains its own child ID directory.
- A mask in one clone leaves the file visible in a sibling clone. Revoking the shared source closes both dependent paths.
- A renamed mount in a new namespace follows the same restrictions as the original.
- A shared RAM layer survives the parent's exit while the child holds a reference. Releasing the last reference returns the memory to the kernel.
- An executable can start in an empty namespace without automatically receiving `/self`, the parent's files or its services.
