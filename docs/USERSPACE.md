# MountyOS userspace

**Status** · Draft distribution specification. The commands and configuration examples describe intended behavior. Formats marked as proposals may change.

**Related documents** · [Mounty Kernel architecture and ABI](KERNEL.md) · [MountyOS Shell (`/apps/sh`)](SHELL.md)

MountyOS builds each process's environment from the VFS subtrees available to it. For example, a browser receives its program files at `/self/base` and one profile at `/self/data`. Userspace selects the profile, connects services and applies privacy rules.

Currently implemented userspace components:
- [libmounty](../userspace/libs/libmounty/) (`MIT`): freestanding Rust wrappers for all 17 syscalls, RAII `Fd`/`Ns`, `/io/stdin` & `/io/stdout`, `serve` endpoint codec (`srv`), NUL-separated `Args` and an optional `mmap`-backed `Heap` allocator.
- [libmpm](../userspace/libs/libmpm/) (`MIT`): parses `base/manifest`, resolves and launches both direct executables and application directories, and mounts `/self/base` and `/self/data` (`Direct`, `Temp`, `ReadOnly`, `Empty`).
- [libuser](../userspace/libs/libuser/) (`MIT`): pure SHA-256 password hashing, `/cfg/passwd`, declarative `/users/<name>/mount` parser, session namespace builder and `/srv/tuid` wire protocol.
- [init](../userspace/init/main.rs): persistent PID 1 that creates `/apps`, `/cfg`, `/srv`, `/users`, `/orig`, `/tmp`, `/io`, binds `/cons` to `/io/stdin` & `/io/stdout`, starts `logd` (`/srv/log`) and `tuidd` (`/srv/tuid`), supervises `/apps/login` and adopts orphaned processes.
- Daemons: [logd](../userspace/daemons/logd.rs) (`/srv/log` write-only mailbox mirrored to `/cfg/log`) and [tuidd](../userspace/daemons/tuidd.rs) (`/srv/tuid` privilege-switching service for `tuid` and `su`).
- Shell & utilities: [shell](../userspace/shell/) (`/apps/sh`), [login](../userspace/utils/login.rs), [users](../userspace/utils/users.rs), [orig](../userspace/utils/orig.rs), [tuid](../userspace/utils/tuid.rs), [su](../userspace/utils/su.rs), [mpm](../userspace/utils/mpm.rs), [sysinfo](../userspace/utils/sysinfo.rs), [mountyfetch](../userspace/utils/mountyfetch.rs), [echo](../userspace/utils/echo.rs), [cat](../userspace/utils/cat.rs), [wc](../userspace/utils/wc.rs), [head](../userspace/utils/head.rs) and [grep](../userspace/utils/grep.rs).

User accounts, `login`, `userd`, `mpm`/`mpmd` and the remaining distribution components below are planned.

## 1. Distribution components

MountyOS uses Rust for its own userspace. Third-party programs can use any language that supports the Mounty Kernel ABI.

| Repository path | Responsibilities |
| --- | --- |
| `userspace/init/` | Start as the first process, launch system services and grant initial access to resources |
| `userspace/login/` | Sign users in, build the session namespace (NS) and publish permitted subtrees |
| `userspace/userd/` | Manage accounts and home directories, read and validate privacy rules |
| `userspace/shell/` | Interpret commands, expand `~` and launch programs |
| `userspace/mpm/` | Provide commands for managing applications and profiles |
| `userspace/mpmd/` | Install and update packages through `/srv/mpm` |
| `userspace/libs/libmounty/` | Provide Rust wrappers for system calls and the service protocol |
| `userspace/libs/libmpm/` | Read manifests, build application namespaces and call `spawn` |
| `userspace/sudod/` | Run commands with explicitly granted additional authority |
| `userspace/netd/`, `userspace/guid/`, `userspace/audiod/` | Provide networking, graphics and audio |
| `userspace/drivers/`, `userspace/fs/`, `userspace/utils/` | Provide drivers, filesystems and basic utilities |

System components use the kernel interface defined in `abi/`. Regular executables suffice to start `init` and the first daemons. The package manager is optional at this stage.

## 2. Session root

These paths describe what a process sees. The same path can expose different contents in different namespaces.

| Path | Purpose |
| --- | --- |
| `/sys` | Read-only kernel and hardware snapshots (`version`, `cpu`, `mem`, `uptime`, `time`) |
| `/ns` | Live filesystem roots for the caller and its accessible child namespaces |
| `/proc` | Process groups mounted with the access granted to this session |
| `/srv` | Service endpoints granted to the session or application |
| `/apps` | Directories for installed programs and accessible profiles |
| `/cfg` | System configuration |
| `/users` | Home directories filtered by visibility rules |
| `/io` | Standard I/O endpoints mounted per process (`/io/stdin` read-only, `/io/stdout` writable) |
| `/self` | The application environment assembled by the launcher |

At startup, `init` grants daemons the resources they need. At sign-in, `login` obtains account information from `userd`, builds the environment and starts a shell or graphical session. Bob's shell expands `~` to `/users/bob`.

In a session for Bob, the launcher can mount the system group at `/proc/sys` with `W_READ` and Bob's group at `/proc/bob` with `W_WRITE`. Other visible groups can be read-only. These names are distribution policy. Group membership follows the parent across `spawn`, independent of the selected namespace. The boot checks construct a sample session, while the real login flow remains open.

A process viewer reads each visible PID's `status`, `memory` and `priority`. Removing `/proc/bob/42` forces termination when permitted. A cooperative shutdown, such as saving a document before quitting, belongs to the application's service protocol. Userspace daemons may still provide their own `ctl` files.

## 3. Users and privacy

### Home directories

Alice has direct `W_WRITE` access to `/users/alice` in her own session. For other sessions, `login` publishes views of that directory with the permitted access mode and masks for hidden paths. Those sessions receive no alternate path to the unfiltered source tree.

**Proposed `~/.privacy` format** · Paths are relative to the root of the protected directory. New profiles would be private by default.

```text
default hide
show Public
show Projects/shared
```

An owner who prefers broader visibility could hide individual paths.

```text
default show
hide .ssh
hide .privacy
hide Documents/private
```

Both examples illustrate the proposed syntax. Name expansion, precedence among overlapping rules and the fallback when the file is absent remain open.

### Changing rules during a session

1. Alice saves her rules. `userd` validates them and tells `login` which views need updating.
2. `login` publishes the update at the shared source through which other sessions gained access to Alice's directory.
3. The VFS applies the restrictions to subsequent requests. Clones and derived mounts depend on the same source even if the recipient renamed the path.

This lets `userd` handle policy changes while ordinary reads go through the VFS. Immediate enforcement requires a way to detect saves and publish rules atomically. Both mechanisms remain open.

**Revocation example** · Bob mounts a directory that Alice shared with him at `/saved`. When Alice hides the path, Bob loses access to the original through `/saved` as well. Bob keeps any independent copy he made before revocation. The [kernel specification](KERNEL.md) covers open file descriptors and memory mappings.

## 4. Applications and profiles

An application is a regular directory. A standard layout lets the launcher locate its executable and data. The kernel recognizes only `file` and `dir` nodes.

| Example path for Browser | Contents |
| --- | --- |
| `/apps/Browser/base/main` | Executable |
| `/apps/Browser/base/manifest` | Identifier, version, entry point and resource requests |
| `/apps/Browser/base/lib/` | Libraries for this version of the application |
| `/apps/Browser/base/assets/` and `/apps/Browser/base/icon` | Assets and icon |
| `/apps/Browser/data/alice/` | Alice's settings, history and other data |
| `/apps/Browser/data/bob/` | Bob's data |

Users of the same installed version share `base`. The `mpmd` daemon manages updates to that subtree. Profiles live separately from package contents. In a regular session, directory listings, file reads and application launches follow the same visibility rules.

### Sharing a profile

The owner can place rules in `/apps/Browser/data/alice/.privacy`. In this example, Alice lets Bob edit her profile and gives Charlie read-only access.

```text
default hide
bob w=1
charlie w=0
```

This proposed syntax applies to the whole profile. The directory stays hidden from everyone else. Even a recipient with `W_WRITE` must be unable to modify, remove or replace the owner's active rules. How to store and protect those rules remains open.

Read access to a profile can reveal history, sessions and other personal data. `W_RAM` protects the original from changes while allowing the recipient to read the data covered by the grant.

### Launching applications with mpm

`mpm` stands for **Mount Package Manager**. The `mpm run` command, shell and graphical environment share the `libmpm` library. A shell that calls the library directly becomes the application's parent. Launching an application requires no privileges from the installation daemon `mpmd`.

| Command run by Bob | What the application sees at `/self/data` |
| --- | --- |
| `mpm run Browser` | Bob's profile with direct write access |
| `mpm run -t Browser` | Bob's profile with a temporary `W_RAM` layer |
| `mpm run -e Browser` | An empty temporary profile |
| `mpm run -u alice Browser` | Alice's profile within the granted permissions |
| `mpm run -r -u alice Browser` | A read-only view of Alice's profile |
| `mpm run -t -u alice Browser` | Alice's profile under a local RAM layer if Bob has read access |

The `-u` flag selects **only the profile**. Bob retains the authority of his own session. A launch that requests a hidden profile fails. The `-t` flag applies to profile data. Networking and other connected services can still cause external side effects.

### How libmpm builds the environment

For a normal Browser launch in Bob's session, the library takes the following steps.

1. Locate the package and read its manifest from the visible `/apps/Browser/base` subtree.
2. Call `ns_create()` and create `/ns/<id>/self` with `mkdir`. Mount `/apps/Browser/base` at `/self/base` with `W_READ`.
3. Mount `/apps/Browser/data/bob` directly at `/self/data` with `W_WRITE`. The application sees no username in that path.
4. Mount permitted services and documents the user selected. This requires neither the full `/apps` tree nor other profile directories.
5. Call `spawn` on `/apps/Browser/base/main` in the caller's namespace, passing the prepared namespace and arguments.

The launcher prepares the environment for each application at launch time. Login does not need to mount every profile at `/self`. The kernel neither selects a user nor adds `/self` automatically.

## 5. Packages and updates

The proposed `.mpk` format archives the contents of `base` along with a manifest and package verification data. User profiles remain outside the archive. A standard installation requires no arbitrary installation script.

**Example manifest** · The architecture name is illustrative.

```text
name Browser
id org.example.browser
version 1.4.2
arch x86_64
entry main

request /srv/gui w=1
request /srv/net w=1
optional /srv/notify w=1
```

The manifest lists requests. Each resource must be accessible to the caller and allowed by the launch policy. A `request` entry alone grants no authority.

| Command | Expected result |
| --- | --- |
| `mpm install Browser` | Verify and install a prebuilt package |
| `mpm list`, `mpm info Browser` | List installed packages or show application details |
| `mpm update Browser`, `mpm update` | Update one application or all installed packages |
| `mpm rollback Browser` | Restore a saved version if the data is compatible |
| `mpm remove Browser` | Remove the application and preserve user profiles |
| `mpm install --from-source Browser` | Build and install from source in a future release. The short form is `-s` |

An update should replace `base` atomically for future launches. Running processes should retain a consistent view of the old version until they release their references. Replacing a version and revoking access have different effects. The replacement mechanism and data migration rules remain open.

**Building from source** is a long-term goal. The proposed workflow fetches sources and dependencies in advance, then runs the build in a separate namespace with read-only access to tools and dependencies. Temporary changes stay in RAM. The build writes its output to a dedicated directory. The resulting `.mpk` goes through normal verification and installation. Software written for another OS still needs a port or a compatible runtime.

## 6. Services under /srv

A service receives VFS requests through `serve`. Complex resources follow a shared naming convention.

| Node | Example | Purpose |
| --- | --- | --- |
| `ctl` | `/srv/audio/ctl` | Text commands such as `volume 70` |
| `data` | `/srv/audio/data` | Byte stream or buffer accessible through `mmap` |
| `status` | `/srv/audio/status` | Read-only description of the current state |

### Logs and notifications

The `/srv/log` and `/srv/notify` endpoints use a mailbox model. Clients receive `W_WRITE` access. The daemon buffers writes separately for each open-object ID and completes a line on a newline or `close`. Reads return EOF. Truncating the client-facing file leaves the archive intact.

### Networking

The `netd` daemon exposes the network stack through `/srv/net`. Opening `/srv/net/tcp/example.com:443` directly establishes a TCP connection and returns a byte stream. The port number alone does not enable TLS.

For explicit connection management, a client or server follows these steps.

1. Open `/srv/net/tcp/clone` to create a connection and receive a handle to its `ctl` file.
2. Read `ctl` to obtain the ID. Use `connect`, `announce` and `close` to change the connection state.
3. A server opens `/srv/net/tcp/{id}/listen` and waits for an incoming connection. The returned handle refers to the new connection's `ctl` file.
4. Exchange bytes through `data`. Use `status`, `local` and `remote` for diagnostics.

An application's namespace can expose a proxy in place of the system-wide `/srv/net`. Network isolation must also account for open channels and other services with network access. Even opening a virtual file for reading can trigger a service action.

### Additional privileges

`init` starts `sudod` with the authority needed for approved operations. The `sudo` client sends requests to `/srv/sudo`. The daemon checks each request against its private database and calls `spawn` with a prepared namespace. To edit one configuration file, it can grant direct write access to that file alone.

The proposed `sudo --dry` mode places writable filesystem subtrees under `W_RAM`. A reliable preview also requires separate restrictions on services with external side effects.

## 7. Project scope and open decisions

Linuxlator is envisioned as a standalone program outside the main repository. MountyOS can run without it. Native compilers and building MountyOS from within the system remain long-term goals.

The following questions need answers before implementation.

- Who publishes each shared view? How does `userd` detect changes to `.privacy`? How are rules protected when a recipient can write to the directory?
- How do processes receive device access, terminals and I/O channels? How is an empty temporary profile created and its RAM usage limited?
- Which formats should manifests and build recipes use? Where do trusted packages come from? How should rollback work after a profile format change?

## 8. Distribution checks

- Two users run the same Browser version. Both see `/self/data` and save settings to separate directories.
- Alice grants Bob read-only access. A temporary launch lets Bob make local changes while preserving Alice's original data.
- A hidden profile is absent from directory listings and inaccessible by name, including through `-u`.
- A network request in the manifest grants no network access when the launch policy denies it.
- Updating or removing a package preserves user data.
- A regular file can run through `spawn` without a manifest, `mpmd` or an automatic `/self` mount.
