# SPDX-License-Identifier: GPL-3.0-only
"""Boot an ISO under TCG and require the expected serial transcript."""
import argparse
from pathlib import Path
import subprocess
import tempfile
import time
import tomllib


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("iso", type=Path)
    parser.add_argument("--qemu", default="qemu-system-x86_64")
    parser.add_argument("--panic", action="store_true")
    parser.add_argument("--uefi", type=Path, help="OVMF code firmware file")
    args = parser.parse_args()
    version = tomllib.loads(Path("Cargo.toml").read_text())["workspace"]["package"]["version"]
    expected = "intentional boot test" if args.panic else "MOUNTY_BOOT_OK"
    forbidden = "MOUNTY_BOOT_OK" if args.panic else "MOUNTY_PANIC"
    with tempfile.TemporaryDirectory() as tmp:
        log = Path(tmp) / "serial.log"
        log.touch()
        cmd = [
            args.qemu, "-accel", "tcg", "-m", "256M", "-boot", "d",
            "-cdrom", str(args.iso), "-display", "none", "-nic", "none",
            "-no-reboot", "-serial", f"file:{log}",
        ]
        if args.uefi:
            cmd += ["-drive", f"if=pflash,format=raw,unit=0,readonly=on,file={args.uefi}"]
        with subprocess.Popen(cmd) as vm:
            try:
                deadline = time.monotonic() + 30
                while time.monotonic() < deadline:
                    data = log.read_text(errors="replace")
                    if expected in data or forbidden in data or vm.poll() is not None:
                        break
                    time.sleep(0.1)
            finally:
                vm.terminate()
                try:
                    vm.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    vm.kill()
    print(data)
    markers = [f"MountyOS {version} / x86_64", "[ok] framebuffer ", expected]
    if args.panic:
        markers.append("MOUNTY_PANIC")
    if forbidden in data or not all(message in data for message in markers):
        raise SystemExit("Boot test failed: unexpected or incomplete serial output")


if __name__ == "__main__":
    main()
