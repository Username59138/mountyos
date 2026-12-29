# Mounty Kernel architecture and ABI

**Status** · Draft specification. The signatures describe what each operation does. Only the numeric values of the `w` modes are fixed.

**Related document** · [MountyOS userspace](USERSPACE.md)

**Implemented in 0.0.1** · On x86-64, the kernel sets up the GDT, TSS and IDT, handles exceptions and reads the Limine memory map. The [memory manager](../kernel/src/mm/) allocates 4 KiB physical pages, manages kernel mappings and reserves 1 MiB for the heap. The [scheduler](../kernel/src/sched.rs) uses the PIT to switch between up to eight kernel threads on a single CPU. Kernel threads share one address space. The [VFS](../kernel/src/vfs/) runs in memory and supports namespaces. The kernel can load a static ELF64 image into a private address space, enter Ring 3 and handle `stat` and `exit`. User process management remains at the design stage.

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

- The kernel tracks no users, groups, UIDs, GIDs, superuser privileges, ACLs or `rwx` bits. The ABI excludes `chmod`, `chown` and `setuid`.
- Processes start through `spawn`. There is no `fork` system call.
- Services use the VFS for control. The kernel provides neither `ioctl` nor BSD sockets.
- The `w` modes exclude write-only and append-only access. Each service defines how it handles reads and writes.
- The kernel has no knowledge of packages, profiles, manifests, `.privacy` or application directories. There is no special `app` node or automatic `/self` mount.
- Linux compatibility falls outside the kernel's scope.

## 2. Objects and namespaces

The VFS recognizes two node types. A `file` holds a stream of bytes. A `dir` maps names to child nodes. An executable image lives in a regular file. Before starting a process, the kernel checks access to the file and validates the image format.

A **namespace (NS)** contains a mount table and local path masks. When the control interface is mounted, `/ns/self` refers to the current namespace. A namespace handle lets its holder configure that namespace. A PID alone grants no such authority.

| Operation | Result |
| --- | --- |
| `open("/ns/self/ctl")` | A handle to the caller's live mount table |
| `open("/ns/new")` | An empty namespace with no inherited mounts |
| `open("/ns/clone")` | An independent copy of the current mount table referencing the same sources |
| `write(ctl, "mount src dst w")` | Makes a source from the current namespace available at `dst` in the target namespace |
| `write(ctl, "unmount dst")` | Removes a local mount or masks the path |
| `spawn(file, ns, args)` | Attaches the new process to the prepared namespace by reference (planned) |

Bindings to the same namespace share the mount table, path masks and RAM layers. Mounts, unmounts and restrictions take effect for every binding on its next lookup. Anyone with a writable `/ns/self/ctl` in that namespace can change the shared table.

Opening `/ns/clone` explicitly copies the table and preserves the origin of each grant. Changing a local mount point in one copy leaves the other tables intact. Restricting a shared source affects every reference that depends on it.

For each derived reference, the VFS must track the source mount, the relative path within it, the destination and the requested `w` mode. The reference also keeps any associated RAM layer alive. The in-memory representation is an implementation detail.

### The `/ns` control interface

The kernel mounts `/ns` in the bootstrap namespace. Each caller has a private directory of child controls, even when several callers share a mount table. The `self` entry resolves to the caller's live namespace. An empty namespace starts without this interface. The creator can grant it separately with `mount /ns /ns 1`.

| Path | Behavior |
| --- | --- |
| `/ns` | Lists `new`, `clone`, `self` and the IDs of accessible children |
| `/ns/new`, `/ns/clone` | Opening either file creates a namespace and returns its `ctl` handle. Calling `stat` creates nothing |
| `/ns/self/ctl`, `/ns/<id>/ctl` | A read returns `self` or the local ID followed by a newline. A write executes a command |
| `/ns/<id>/mounts` | Lists mount paths in the target namespace and their effective `w` modes, one entry per line |
| `/ns/<id>/status` | Reports the local ID and number of accessible mounts |

The `self` directory also contains `mounts` and `status`. IDs are local to the owner's table and are never reused. Closing the last child `ctl` removes its ID even if `status` remains open. Images already bound to the table keep it alive independently. Management access provides no way to browse the child's data through `/ns/<id>/root`. That interface does not exist.

Each `write` accepts one UTF-8 command with an optional trailing newline. Separate fields with a single space. If paths contain spaces, use tabs between all fields.

- `mount /data /work 2` resolves the source in the caller's namespace and mounts it in the target namespace. The last field selects mode 0, 1 or 2.
- `restrict /work 0` makes the mount and its nested mounts read-only.
- `unmount /work` removes the mount or masks the path.

The control interface can be delegated as a whole in mode 0 or 1. Mode 0 blocks creation, cloning, binding and writes to `ctl`. The kernel rejects mode 2 even when the interface is part of a larger subtree. Copying bytes cannot isolate the side effects of control commands. Unmounting the interface revokes access through previously opened handles.

### Implementation limits in 0.0.1

- The internal Rust interface runs on one kernel thread. Boot creates a RAM-backed root with `/ns` mounted. Data disappears on reset. The distribution supplies its own directory layout.
- `Namespace::new` creates an empty namespace. `clone_ns` copies the mount table. The method `source.mount(&target, src, dst, mode)` mounts a file or directory along with any existing nested mounts. The destination's parent directory must exist. Unmount nested mounts first.
- `create` creates a file or directory. `open` returns a handle with its own offset for `read` and `write`. The `readdir` method lists visible names without duplicates. Dropping the handle closes it. These methods do not yet define a binary ABI.
- Each derived mount holds a source reference, a relative path and the original node's identity. Mount tables and open handles store paths. The filesystem tree stores individual name components. A `W_RAM` layer copies the entire file on the first write.
- Paths must be absolute UTF-8 strings without empty components, `.`, `..` or NUL bytes. Current limits are 255 bytes per name, 1,024 bytes and 32 components per path including the source, and 16 links per chain including the root and base layer. Data and metadata share the 1 MiB kernel heap. Quotas and complete handling of metadata allocation failures are still pending.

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

**Open question** · Multithreaded access will require synchronization between updates to shared sources and operations in progress. Supporting `mmap` will also require revoking pages that are already accessible.

## 6. Kernel ABI

The draft ABI has 11 system calls. Namespace management uses file operations on `/ns`. The signatures below describe the intended behavior. Structure layouts, system call numbers and error conventions remain open.

| # | System call | Purpose |
| --- | --- | --- |
| 1 | `open(path, flags) → fd` | Open a file or directory in the current namespace |
| 2 | `read(fd, buf, len) → n` | Read bytes, directory entries or service requests |
| 3 | `write(fd, buf, len) → n` | Send data to a file or service, or reply to a client |
| 4 | `close(fd)` | Release a file, namespace or service handle |
| 5 | `stat(path) → Stat` | Return the node type, size and effective `w` mode |
| 6 | `remove(path)` | Remove a node from the writable layer |
| 7 | `spawn(file_path, ns, args) → pid` | Load a regular file and attach the process to the live namespace identified by a writable `ctl` handle |
| 8 | `exit(code)` | Terminate the process and release its resources |
| 9 | `mmap(fd, len, flags) → ptr` | Allocate anonymous memory or map a file or service buffer |
| 10 | `munmap(ptr, len)` | Remove a memory mapping |
| 11 | `serve(path) → srv_fd` | Register a handler for a virtual subtree |

### Implemented x86-64 interface in 0.0.1

The [ABI module](../abi/src/syscall.rs) assigns provisional numbers matching the table above. A user program places the call number in `RAX` and up to six arguments in `RDI`, `RSI`, `RDX`, `R10`, `R8` and `R9`. The `syscall` instruction clobbers `RCX` and `R11`. A returning call places a signed result in `RAX`. Failures use negative error numbers.

| Call | Current behavior |
| --- | --- |
| `stat` (5) | Takes a user pointer to a UTF-8 path, its byte length without a terminator, and a user output pointer. Returns zero on success |
| `exit` (8) | Returns the low 32 bits of the first argument as a signed exit status to the synchronous runner |
| Other numbers | Return `-ENOSYS` |

The `stat` result is 16 bytes. It contains a little-endian 64-bit size, a one-byte kind (1 for a file, 2 for a directory), a one-byte mount mode and six zero bytes. The kernel checks every page of the user buffer before copying. The path length must be between 1 and 1,024 bytes. Invalid memory returns `-EFAULT`. A path absent from the image's namespace returns `-ENOENT`.

### User images in 0.0.1

The [runner](../kernel/src/user.rs) reads the executable through the source namespace. At load time, `Handle::bind_namespace` checks that the target is a live writable `ctl` and gives the image a reference to its mount table for all system calls. The [loader](../kernel/src/elf.rs) accepts static, little-endian x86-64 ELF64 executables with up to 64 program headers, 256 KiB of file data and 4,096 loadable pages. It rejects dynamic linking, interpreters, TLS, executable stacks, writable executable segments and segments sharing a page. The entry must point into file-backed executable bytes.

Each image owns its lower-half page tables. Upper-half kernel mappings remain supervisor-only. The loader zeroes uninitialized data and places a 64 KiB non-executable stack above an unmapped guard page. The test entry follows the System V function-entry stack alignment and receives a test selector in `RDI`.

On the bootstrap CPU, user exceptions and IRQs use the TSS entry stack. The syscall stub switches to that stack before saving registers. Both paths restore the kernel page table before returning to Rust. The runner validates return addresses and selectors, sanitizes flags and resumes with `iretq`. This integer-only runner disables FPU and SIMD access during user execution. It runs one image at a time with a 20-tick budget. Ordinary user faults end that run. Dropping the image reclaims private frames and page tables.

### Process launch and control

The kernel resolves `file_path` in the caller's namespace. It can load the image even if the target namespace is empty. The child receives no automatic access to the executable file or the parent's environment. Inheritance of open descriptors must be explicit.

The design exposes virtual `ctl` and `status` nodes under `/sys/proc/{pid}/`. They let callers request termination, change priority and wait for a process to exit.

The planned `spawn` returns a PID. A launcher can keep the original `ctl` to manage the live namespace or reuse it for another launch. To give each child a separate table, open `/ns/new` or `/ns/clone` for each launch. Revocation at a shared source works independently of the control handle.

### Services

A process registers a subtree through `serve`. The kernel routes `open`, `read`, `write`, `stat` and `close` requests to the handler. An open-object ID lets the service distinguish clients even when their numeric file descriptors match.

The protocol still needs request IDs for concurrent operations, response formats, cancellation rules, error behavior when a daemon stops and directory handling. Services with side effects require separate `W_RAM` semantics. Copying bytes alone cannot isolate the effects of commands or opening connections.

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
3. Define file and directory creation, seeking, atomic subtree replacement and waiting for multiple events.
4. Define how drivers receive access to interrupts, MMIO and DMA within their assigned limits.
5. Choose which architectures and bootloaders to support after x86_64 with Limine. Specify the executable format and binary calling convention.

## 9. Implementation checks

- Requesting `W_WRITE` from `W_READ` returns `EACCES`. Writes to a fresh `W_RAM` layer leave the original intact.
- Deleting and recreating a file over a whiteout leaves the hidden original unchanged.
- Two images bound to one table observe a mount and its removal after loading. Neither inherits the other caller's child controls.
- A mask in one clone leaves the file visible in a sibling clone. Revoking the shared source closes both dependent paths.
- A renamed mount in a new namespace follows the same restrictions as the original.
- A shared RAM layer survives the parent's exit while the child holds a reference. Releasing the last reference returns the memory to the kernel.
- An executable can start in an empty namespace without automatically receiving `/self`, the parent's files or its services.
