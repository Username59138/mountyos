# MountyOS Shell (`/apps/sh`)

**Status** · Implemented early userspace shell (`0.0.1`).

**Related documents** · [Kernel architecture and ABI](KERNEL.md) · [MountyOS userspace](USERSPACE.md)

`/apps/sh` is an interactive, non-POSIX, expression-oriented shell for MountyOS. Because MountyOS has no POSIX layer, Unix identity bits, or `fork`/`pipe` model, `sh` uses function-call syntax (`name(arg1, arg2, key=val)`) and exposes VFS, namespace, and process operations directly.

Run `make run` to boot into `login:` (default account: `orig`, empty password). You can type in either the QEMU framebuffer window (PS/2 keyboard) or the host terminal (COM1 serial). Regular users can be created with `users("add", "bob")` and receive isolated namespaces built from `/users/<name>/mount` (mounted read-only inside the user session).

### Installed Applications (`/apps`)
- `sh`, `login`, `logd` (`/srv/log`), `tuidd` (`/srv/tuid`)
- `mpm` (`list`, `info <app>`, `run [-t|-e|-r] [-d <dir>] <app> [args...]`)
- `users` (`list`, `add <name> [pw]`, `del <name>`, `change-password <name> [pw]`)
- `orig` (`status`, `change-password [pw]`, `clear-password`)
- `tuid` (`[-u <user>] <cmd> [args...]`) and `su` (`[user]`)
- `echo`, `cat`, `sysinfo`, and pure `/io/stdin` filters `wc`, `head`, `grep` (pass `input=cat("file")`, `stdin="file"`, or pipe with `|>`)

---

## 1. Quick Start

```js
# Variables, f-strings, and functions
who = "MountyOS"
def greet(x) { return f"Hello, {x}!" }
echo(greet(who))

# Direct expression evaluation (REPL auto-prints non-none values)
2 + 2
ls("/")

# Running external programs, pipes, and capturing results
/apps/echo("direct call")
text = /apps/echo("captured")
rc = /apps/echo("--exit", "7", output="exit-code")
cat("/tmp/lines") |> grep("-i", "gamma") |> wc()

# Non-interactive script execution
/apps/sh("-c", "echo(\"one-liner\")")
/apps/sh("~/script.msh", "arg0")
```

---

## 2. Language Syntax

### Comments and Statements
- `#` starts a line comment.
- Statements are separated by newlines or `;`.
- Blocks use `{ ... }`. In the REPL, unclosed `{`, `(`, or `[` automatically continues input with the `.. ` prompt.

### Types and Literals
| Type | Examples | Truthiness |
| --- | --- | --- |
| `none` | `none` | `false` |
| `bool` | `true`, `false` | its value |
| `int` | `0`, `42`, `-7` (`i64`, checked arithmetic) | `!= 0` |
| `str` | `"hello\n"`, `f"x = {x}"` (`{{` / `}}` for literal braces) | non-empty |
| `list` | `[1, "two", [3]]` | non-empty |

Supported string escapes: `\n`, `\r`, `\t`, `\\`, `\"`, `\'`.

### Operators
- Arithmetic: `+` (int, str, list), `-`, `*`, `/`, `%`, unary `-`.
- Comparison: `==`, `!=`, `<`, `<=`, `>`, `>=` (ordering works on ints and strings).
- Logical: `and`, `or`, `not` (short-circuiting).
- Indexing: `seq[i]` on lists and strings; negative indices count from the end (`seq[-1]`).
- Pipe: `expr |> call(args...)` passes the left value into the right call. For external commands it sets `input=` (appending a trailing `\n` to non-empty text if missing so line-oriented filters like `wc`/`grep`/`head` see complete lines); for builtins and user `def` functions it passes the value as the first positional argument.

### Variables and Functions
```js
x = 10

def fact(n) {
    if n <= 1 { return 1 }
    return n * fact(n - 1)
}
fact(5)
```
- Assignments inside a function create or update locals; top-level assignments update globals.
- User functions support both positional and keyword arguments matching parameter names.
- Maximum parse depth and recursion depth are both capped at `32`.

### Control Flow
```js
if x > 0 {
    echo("positive")
} else if x == 0 {
    echo("zero")
} else {
    echo("negative")
}

for i in range(0, 5) {
    echo(f"i={i}")
}

n = 0
while n < 3 {
    n = n + 1
}

loop {
    break
}
```
- `for` iterates over lists and strings (yielding 1-character strings).
- `break` and `continue` work inside `for`, `while`, and `loop`.

---

## 3. Calling Programs (`libmpm`)

Calls look like `name(args..., key=val)` or `/path/to/app(args..., key=val)`.

### Resolution Order
1. **Explicit path** (`/apps/echo(...)`, `./tool(...)`, `/apps/echo/base/main(...)`): resolved relative to the current working directory and launched via `libmpm`.
2. **Bare name** (`echo(...)`):
   1. User-defined `def` function.
   2. Built-in command.
   3. Search directories in the global `path` list (default: `path = ["/apps"]`).

### Application Directories vs. Direct Binaries
`libmpm` handles both forms transparently:
- **App directory** (`/apps/echo(...)` or `tool(...)` found under `/apps`): opens `/apps/<name>/base/main` (or `entry` from optional `base/manifest`) and mounts `/apps/<name>/base` read-only at `/self/base` in the child namespace.
- **Direct binary** (`/apps/echo/base/main(...)`): runs the ELF directly without mounting `/self/base`.

### External Call Keyword Options
| Keyword | Values | Default | Description |
| --- | --- | --- | --- |
| `output` | `"stream"`, `"text"`, `"exit-code"`, `"both"` | `"stream"` as statement; `"text"` inside an expression | Controls what the call returns and whether stdout streams to the console |
| `ns` | non-negative int | cloned current NS | Target namespace ID (from `ns_create()` / `ns_clone()`) to run the process in |
| `stdin` | path string | inherited `/io/stdin` | File mounted read-only at `/io/stdin` for the child |
| `input` | any value (`str`) | none | Text written to a temporary file and mounted at `/io/stdin` (mutually exclusive with `stdin`) |
| `stdout` | path string | inherited `/io/stdout` | File created/mounted writable at `/io/stdout` for the child |

Return values by `output` mode:
- `"stream"` -> writes child output directly to console, returns `none`.
- `"text"` -> captures child stdout and returns it as `str` (trailing `\r\n` / `\n` trimmed).
- `"exit-code"` -> streams child output (unless redirected), returns exit status as `int`.
- `"both"` -> captures stdout and returns `[exit_code, text]`.

Example:
```js
/apps/echo("Hi")                              # streams "Hi\n", returns none
s = /apps/echo("A", "B")                      # default in expr: output="text" -> "AB"
rc = /apps/echo("--exit", "7", output="exit-code")   # returns 7
pair = /apps/echo("ok", output="both")        # returns [0, "ok"]
```

---

## 4. Built-in Commands

### Output and Conversions
| Builtin | Description |
| --- | --- |
| `echo(args..., output=...)` / `print(...)` | Concatenates arguments without extra spaces and prints a newline; supports `output="stream"\|"text"\|"exit-code"\|"both"`. |
| `len(x)` | Length of a `list` or character count of a `str`. |
| `str(x)` | Converts any value to its display string. |
| `int(x)` | Parses a string or converts `int`/`bool` to `int`. |
| `range(end)` / `range(start, end)` | Returns a list of integers `[start, ..., end - 1]` (capped at 10,000 items). |
| `clear()` | Clears the framebuffer/serial screen and moves cursor home (`\x1b[2J\x1b[H`). |
| `help()` | Prints a compact quick reference. |
| `exit([code])` | Exits the shell with status `code` (default `0`). PID 1 respawns `/apps/sh`. |

### Filesystem
All path arguments resolve relative to the current working directory (`pwd()`). Leading `~` or `~/...` expands to the shell's home directory (`--cwd` at startup, defaulting to `/`).

| Builtin | Description |
| --- | --- |
| `pwd()` | Returns the current working directory as `str`. |
| `cd([path])` | Changes directory (defaults to home). |
| `ls([path])` | Returns a sorted `list` of entry names in `path` (defaults to `cwd`). |
| `cat(path)` / `read(path)` | Reads a file as UTF-8 text. `cat` prints and returns `none` when used as a standalone statement; inside an expression both return `str`. |
| `write(path, data)` | Creates or replaces `path` with `str(data)`. |
| `stat(path)` | Returns `"{file\|dir} size=<n> mode={read\|write\|ram}"`. |
| `mkdir(path)` | Creates a directory. |
| `rm(path)` | Removes a file or directory. |
| `source(path)` | Reads and executes a script file in the current shell scope. |

### Namespaces and Mounts
Mount modes accept `"read"` / `"r"` / `0`, `"write"` / `"w"` / `1`, or `"ram"` / `"cow"` / `2`.
`ns=0` (default) refers to the shell's own namespace (`NS_SELF`).

| Builtin | Description |
| --- | --- |
| `ns_create()` | Allocates a new empty RAM namespace and returns its local ID (`int`). |
| `ns_clone()` | Clones the current namespace mount table and returns its local ID (`int`). |
| `mount(src, dst, [mode], mode=..., ns=...)` | Mounts `src` onto `dst` in namespace `ns` (default mode `"read"`). |
| `unmount(dst, ns=...)` | Unmounts or masks `dst` in namespace `ns`. |
| `restrict(dst, ns=...)` | Restricts `dst` in namespace `ns` to read-only. |
| `close(ns_id)` | Closes a child namespace handle ID. |

Example — run a program in an isolated child namespace:
```js
id = ns_create()
mkdir(f"/ns/{id}/io")
mount("/io/stdin", "/io/stdin", "read", ns=id)
mount("/io/stdout", "/io/stdout", "write", ns=id)
/apps/echo("isolated", ns=id)
close(id)
```

### Processes
| Builtin | Description |
| --- | --- |
| `ps()` | Lists processes from `/proc/sys` (`pid`, `parent`, `prio`, `mem`). Prints as a statement, returns `str` in an expression. |
| `kill(pid)` | Terminates process `pid` by removing `/proc/sys/<pid>`. |
| `prio(pid, level)` | Sets process `pid` scheduling quantum (`1..8`) via `/proc/sys/<pid>/priority`. |

---

## 5. Interactive Line Editor

| Key | Action |
| --- | --- |
| `Tab` | Auto-complete builtins, functions, variables, `/apps/*`, and quoted/bare paths (including `~/`) |
| `Left` / `Right` or `Ctrl+B` / `Ctrl+F` | Move cursor left / right |
| `Home` / `End` or `Ctrl+A` / `Ctrl+E` | Jump to start / end of line |
| `Backspace` / `Delete` | Delete character before / at cursor |
| `Up` / `Down` | Browse command history (up to 32 entries; multiline blocks are flattened onto one line) |
| `Ctrl+L` | Clear screen and redraw current prompt and line |
| `Ctrl+C` | Cancel current line / multiline input buffer |
| `Ctrl+D` | Exit shell on an empty line |
