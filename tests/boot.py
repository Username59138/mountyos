# SPDX-License-Identifier: GPL-3.0-only
"""Boot under TCG and check serial output, including optional COM1 input."""
import argparse
from pathlib import Path
import re
import subprocess
import tempfile
import time
import tomllib


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("iso", type=Path)
    parser.add_argument("--qemu", default="qemu-system-x86_64")
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--panic", action="store_true")
    modes.add_argument("--echo", action="store_true")
    modes.add_argument("--shell", action="store_true")
    modes.add_argument("--divide", action="store_true")
    modes.add_argument("--fault", action="store_true")
    parser.add_argument("--ram", default="256M", help="guest RAM size for QEMU")
    parser.add_argument("--smp", type=int, default=1, help="vCPU count for QEMU")
    parser.add_argument("--serial-only", action="store_true")
    parser.add_argument("--uefi", type=Path, help="OVMF code firmware file")
    args = parser.parse_args()
    version = tomllib.loads(Path("Cargo.toml").read_text())["workspace"]["package"]["version"]
    fatal = args.panic or args.divide or args.fault
    expected = "MOUNTY_PANIC_HALTED" if fatal else "MOUNTY_BOOT_OK"
    forbidden = "MOUNTY_BOOT_OK" if fatal else "MOUNTY_PANIC"
    if args.echo:
        expected = "End of input. CPU halted."
    if args.shell:
        expected = "SHELL_TEST_DONE"
    with tempfile.TemporaryDirectory() as tmp:
        log = Path(tmp) / "serial.log"
        cmd = [
            args.qemu, "-accel", "tcg", "-m", args.ram, "-smp", str(args.smp),
            "-boot", "d", "-cdrom", str(args.iso), "-display", "none",
            "-nic", "none", "-no-reboot", "-serial", "stdio", "-monitor", "none",
        ]
        if args.serial_only:
            cmd += ["-vga", "none"]
        if args.uefi:
            cmd += ["-drive", f"if=pflash,format=raw,unit=0,readonly=on,file={args.uefi}"]
        with log.open("wb") as out, subprocess.Popen(
            cmd, stdin=subprocess.PIPE, stdout=out
        ) as vm:
            try:
                sent = False
                deadline = time.monotonic() + 30
                while time.monotonic() < deadline:
                    data = log.read_text(errors="replace")
                    if expected in data or forbidden in data or vm.poll() is not None:
                        break
                    if args.echo and not sent and "Press Ctrl-D to halt." in data:
                        vm.stdin.write(b"tty\t0\r\nHello!\x7f?\r\x04")
                        vm.stdin.flush()
                        sent = True
                    if args.shell and not sent and "login: " in data:
                        for line in [b"orig\n", b"\n"]:
                            vm.stdin.write(line)
                            vm.stdin.flush()
                            time.sleep(0.05)
                        sent = "orig_login"
                    if (
                        args.shell
                        and sent == "orig_login"
                        and "orig:/orig> " in data
                    ):
                        lines = [
                            b'to_hello = "world"\n',
                            b'def hello(x) { return f"Hello, {x}!" }\n',
                            b'echo(hello(to_hello))\n',
                            b's = 0\n',
                            b'for i in [1, 2, 3] { s = s + i }\n',
                            b'while s < 10 { s = s + 1 }\n',
                            b'loop { s = s + 1; if s == 12 { break } }\n',
                            b'echo(f"sum={s}")\n',
                            b'out = /apps/echo("from_elf")\n',
                            b'direct = /apps/echo/base/main("from_bin")\n',
                            b'rc = /apps/echo("--exit", "7", output="exit-code")\n',
                            b'echo(f"elf={out} bin={direct} rc={rc}")\n',
                            b'write("/srv/log", "hello from sh\\n")\n',
                            b'log_r = read("/srv/log")\n',
                            b'echo(f"log_eof={len(log_r)}")\n',
                            b'cat("/cfg/log")\n',
                            b'mpm("info", "echo")\n',
                            b'mpm("run", "-e", "echo", "mpm_ok")\n',
                            b'write("/tmp/lines", "alpha\\nbeta\\nGAMMA\\n")\n',
                            b'w = /apps/wc(stdin="/tmp/lines")\n',
                            b'h = /apps/head("-n", "1", input=cat("/tmp/lines"))\n',
                            b'g = /apps/grep("-i", "-n", "gamma", input=cat("/tmp/lines"))\n',
                            b'echo(f"wc=[{w}] head=[{h}] grep=[{g}]")\n',
                            b'cat("/sys/version")\n',
                            b'cat("/sys/cpu")\n',
                            b'cat("/sys/time")\n',
                            b'sysinfo("--plain")\n',
                            b'mountyfetch("--no-color")\n',
                            b'/apps/sh("-c", "echo(f\\"SH_C_{args[0]}\\")", "OK")\n',
                            b'write("~/test.msh", "echo(f\\"SCRIPT_{args[0]}\\")\\n")\n',
                            b'/apps/sh("/orig/test.msh", "ARG1")\n',
                            b'write("~/src.msh", "src_val = 77\\n")\n',
                            b'source("~/src.msh")\n',
                            b'echo(f"src={src_val}")\n',
                            b'ec\t("TAB_OK")\n',
                            b'orig("status")\n',
                            b'users("add", "bob", "secret")\n',
                            b'users("list")\n',
                            b'clear()\n',
                            b'echo("ac")\x1b[D\x1b[D\x1b[Db\n',
                            b'exit(0)\n',
                        ]
                        for line in lines:
                            vm.stdin.write(line)
                            vm.stdin.flush()
                            time.sleep(0.05)
                        sent = "orig_cmds"
                    if (
                        args.shell
                        and sent == "orig_cmds"
                        and data.count("login: ") >= 2
                    ):
                        for line in [b"bob\r\n", b"a\x7fsecret\n"]:
                            vm.stdin.write(line)
                            vm.stdin.flush()
                            time.sleep(0.05)
                        sent = "bob_login"
                    if (
                        args.shell
                        and sent == "bob_login"
                        and "bob:/users/bob> " in data
                    ):
                        lines = [
                            b'cat("/users/bob/mount")\n',
                            b'write("/users/bob/mount", "hack")\n',
                            b'cat("/sys/version")\n',
                            b'write("/sys/time", "hack")\n',
                            b'orig("status")\n',
                            b'stat("/cfg")\n',
                            b'stat("/cfg/passwd")\n',
                            b'tuid("orig", "status")\n',
                            b'\n',
                            b'su("orig")\n',
                            b'\n',
                        ]
                        for line in lines:
                            vm.stdin.write(line)
                            vm.stdin.flush()
                            time.sleep(0.08)
                        sent = "bob_su"
                    if (
                        args.shell
                        and sent == "bob_su"
                        and data.count("orig:/orig> ") >= 2
                    ):
                        for line in [b'tuid("orig", "status")\n', b'echo("NESTED_SU_OK")\n', b'exit(0)\n']:
                            vm.stdin.write(line)
                            vm.stdin.flush()
                            time.sleep(0.08)
                        sent = "bob_su_exit"
                    if (
                        args.shell
                        and sent == "bob_su_exit"
                        and "NESTED_SU_OK" in data
                        and data.count("bob:/users/bob> ") >= 10
                    ):
                        vm.stdin.write(b'exit(0)\n')
                        vm.stdin.flush()
                        sent = "bob_cmds"
                    if (
                        args.shell
                        and sent == "bob_cmds"
                        and data.count("login: ") >= 3
                    ):
                        for line in [b"orig\n", b"\n"]:
                            vm.stdin.write(line)
                            vm.stdin.flush()
                            time.sleep(0.05)
                        sent = "relogin"
                    if (
                        args.shell
                        and sent == "relogin"
                        and data.count("orig:/orig> ") >= 3
                    ):
                        vm.stdin.write(b'echo("SHELL_TEST_DONE")\n')
                        vm.stdin.flush()
                        sent = "done"
                    time.sleep(0.05)
            finally:
                vm.terminate()
                try:
                    vm.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    vm.kill()
    print(data)
    video = "[skip] no supported framebuffer" if args.serial_only else "[ok] framebuffer "
    markers = [f"MountyOS {version} / x86_64", video, "[ok] tty0 ready", expected]
    markers.append("[ok] GDT / TSS / IDT - INT3 returned")
    if not args.divide:
        markers.extend([
            "[ok] Limine memory map:", "[ok] PMM:",
            "[ok] VMM: new PML4, map / translate / unmap verified",
        ])
    if args.divide or args.fault:
        markers.extend(["RIP=0x", "RSP=0x", "RFLAGS=0x", "RAX=0x", "R15=0x"])
        if args.divide:
            markers.append("CPU exception 0 (Divide error) error=0x0")
        else:
            markers.append("CPU exception 14 (Page fault) error=0x0")
            probe = re.search(r"fault probe=(0x[0-9a-f]{16})", data)
            if not probe or f"CR2={probe[1]}" not in data:
                raise SystemExit("Page fault address did not match the unmapped page")
    else:
        markers.extend([
            "[ok] Heap: dynamic growth, alignment and page reclamation verified",
            "[ok] PIC / PIT: IRQ0 at 100 Hz",
            "[ok] Scheduler: 2 threads preempted, stacks reclaimed",
            "[ok] APIC: LAPIC id=",
            (
                f"[ok] SMP: {args.smp} CPUs online, parallel execution and TLB IPI verified"
                if args.smp > 1
                else "[ok] SMP: 1 CPU online"
            ),
            "[ok] VFS: RAM files, directories and handles",
            "[ok] Namespaces: delegation, CoW and revocation verified",
            "[ok] /ns: child paths, cloning and revocation verified",
            "[ok] VFS test allocations released",
            "[ok] ELF64: separate address spaces and private stacks verified",
            "[ok] Ring 3: SYSCALL stat, exit, EFAULT and ENOSYS verified",
            "[ok] Ring 3: shared namespace mount and unmount verified",
            "[ok] Processes: spawn, preemption, /proc permissions and remove verified",
            "[ok] Memory: anonymous, shared, CoW and mapping revocation verified",
            "[ok] Services: open, stat, read, write, close and shared buffer verified",
            "[ok] Console: /cons stdin/stdout mounts verified",
            "[ok] Growth: 21 tasks, 48 FDs, 48 namespaces, 49 mappings and 21 services",
            "[ok] SMP Ring 3: parallel shared-memory atomics verified",
            "[ok] User faults: privilege, supervisor, RX, NX, guard and timeout verified",
        ])
        if not args.panic and not args.echo:
            markers.extend([
                "[ok] initramfs: unpacked ",
                "[ok] init: PID 1 running",
                "[ok] init: logd serving /srv/log",
                "[ok] init: tuidd serving /srv/tuid",
            ])
        if args.ram=="16M":
            markers.append("[ok] Large mmap: ENOMEM and recovery verified")
        elif args.ram in ("64M","256M","1G"):
            markers.append("[ok] Large mmap: more than 16 MiB verified")
    if args.panic:
        markers.extend(["MOUNTY_PANIC: panicked at kernel/src/main.rs:", "intentional boot test"])
    if args.echo:
        markers.extend(["MOUNTY_BOOT_OK", "tty\t0\nHello!\x08 \x08?\n"])
    if args.shell:
        markers.extend([
            "MOUNTY_BOOT_OK",
            "MountyOS sh",
            "Hello, world!",
            "sum=12",
            "elf=from_elf bin=from_bin rc=7",
            "log_eof=0",
            "[init] boot complete",
            "hello from sh",
            "id:     org.mountyos.echo",
            "mpm_ok",
            "wc=[3 3 17] head=[alpha] grep=[3:GAMMA]",
            f"MountyOS {version} (x86_64)",
            "apic xapic",
            " UTC\n",
            f"os:     MountyOS {version} (x86_64)",
            "~~^~~~~^~~~~~~~~~~^~~~~~~~~^~~",
            "Kernel: mounty-kernel (SMP, no_std)",
            "SH_C_OK",
            "SCRIPT_ARG1",
            "src=77",
            "TAB_OK",
            "account:  orig",
            "created user 'bob'",
            "bob\t/users/bob",
            "password: -\n",
            "password: *\x08 \x08*\x08#\x08*\x08#\x08*\x08#\x08-\n",
            "tuid password for orig: -\n",
            "password for orig: -\n",
            "bob:/users/bob> ",
            "mount /users/bob/mount /users/bob/mount read",
            "open: EACCES (-13)",
            "orig: cannot access /cfg/passwd: ENOENT (-2)",
            "stat: ENOENT (-2)",
            "NESTED_SU_OK",
            "\x1b[2J\x1b[H",
            "abc",
            "SHELL_TEST_DONE",
        ])
    if forbidden in data or not all(message in data for message in markers):
        raise SystemExit("Boot test failed: unexpected or incomplete serial output")


if __name__ == "__main__":
    main()
