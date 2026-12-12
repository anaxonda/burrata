#!/usr/bin/env python3
"""Fail unless the APK ships every approved native helper, arm64 only, 16 KB aligned.

Usage: scripts/android/check-apk-inventory.py path/to/app.apk
"""
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

REQUIRED = [
    "libburrata_android_lib.so",
    "libffmpeg.so",
    "libffprobe.so",
    "libpylauncher.so",
    "libburrata-recognize.so",
    "libpython3.14.so",
    "libssl_python.so",
    "libcrypto_python.so",
]
APPROVED_EXECUTABLES = {"libffmpeg.so", "libffprobe.so", "libpylauncher.so", "libfpcalc.so", "libburrata-recognize.so"}


def main(apk: str) -> int:
    problems = []
    with zipfile.ZipFile(apk) as zf, tempfile.TemporaryDirectory() as tmp:
        libs = {n: n for n in zf.namelist() if n.startswith("lib/") and n.endswith(".so")}
        abis = {n.split("/")[1] for n in libs}
        if abis != {"arm64-v8a"}:
            problems.append(f"unexpected ABIs: {sorted(abis)}")
        names = {n.rsplit("/", 1)[1] for n in libs}
        for need in REQUIRED:
            if need not in names:
                problems.append(f"missing {need}")
        for name in sorted(libs):
            target = Path(tmp) / name.replace("/", "_")
            target.write_bytes(zf.read(name))
            out = subprocess.run(["readelf", "-lW", str(target)], capture_output=True, text=True).stdout
            for line in out.splitlines():
                parts = line.split()
                if parts and parts[0] == "LOAD":
                    align = int(parts[-1], 16)
                    if align < 0x4000:
                        problems.append(f"{name}: LOAD alignment {hex(align)} < 0x4000")
                        break
    for p in problems:
        print("FAIL:", p)
    print("inventory ok" if not problems else f"{len(problems)} problem(s)")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))
