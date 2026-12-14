#!/usr/bin/env python3
"""Verify the arm64 APK's native inventory and ELF alignment (ZIP alignment uses zipalign)."""
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
import zipfile

APPROVED_EXECUTABLES = {
    "libffmpeg.so", "libffprobe.so", "libfpcalc.so", "libpylauncher.so", "libburrata-recognize.so",
}
REQUIRED = APPROVED_EXECUTABLES | {
    "libburrata_android_lib.so", "libpython3.14.so", "libssl_python.so", "libcrypto_python.so",
}


def check_elf(target, filename):
    with target.open("rb") as stream:
        header = stream.read(64)
    if not header.startswith(b"\x7fELF"):
        return "not an ELF file"
    if len(header) != 64:
        return "truncated ELF64 header"
    if header[4:6] != b"\x02\x01":
        return "expected little-endian ELF64"
    if header[18:20] != b"\xb7\x00":
        return "ELF machine is not AArch64"
    result = subprocess.run(["readelf", "-lW", str(target)], capture_output=True, text=True,
                            env={**os.environ, "LC_ALL": "C"})
    if result.returncode:
        return f"readelf exited {result.returncode}: {result.stderr.strip()}"
    if result.stderr:
        return f"readelf diagnostic: {result.stderr.strip()}"
    loads = 0
    for line in result.stdout.splitlines():
        parts = line.split()
        if not parts:
            continue
        if parts[0] == "LOAD":
            if len(parts) < 7:
                return "malformed LOAD program header"
            align = int(parts[-1], 16)
            if align < 0x4000:
                return f"LOAD alignment {align:#x} < 0x4000"
            if align & (align - 1):
                return f"LOAD alignment {align:#x} is not a power of two"
            loads += 1
        elif parts[0] == "INTERP" and filename not in APPROVED_EXECUTABLES:
            return "unapproved executable helper"
    return None if loads else "no LOAD program header"


def check_apk(apk):
    problems = []
    seen = set()
    present = set()
    try:
        with zipfile.ZipFile(apk) as archive, tempfile.TemporaryDirectory() as tmp:
            target = Path(tmp) / "native.so"
            for member in archive.infolist():
                name = member.filename
                if name in seen:
                    problems.append(f"duplicate ZIP entry: {name}")
                    continue
                seen.add(name)
                parts = name.removesuffix("/").split("/")
                if any(part in ("", ".", "..") for part in parts) or "\\" in name:
                    problems.append(f"malformed ZIP entry path: {name!r}")
                    continue
                if parts[0] != "lib":
                    continue
                if member.is_dir() and parts == ["lib"]:
                    continue
                if len(parts) < 2 or parts[1] != "arm64-v8a":
                    problems.append(f"unexpected ABIs: {name}")
                    continue
                if member.is_dir() and len(parts) == 2:
                    continue
                file_type = stat.S_IFMT(member.external_attr >> 16)
                if (len(parts) != 3 or member.is_dir() or len(parts[2]) <= 3
                        or not parts[2].endswith(".so") or file_type not in (0, stat.S_IFREG)):
                    problems.append(f"malformed native library path: {name}")
                    continue
                present.add(parts[2])
                with archive.open(member) as source, target.open("wb") as dest:
                    shutil.copyfileobj(source, dest)
                problem = check_elf(target, parts[2])
                if problem:
                    problems.append(f"{name}: {problem}")
    except (OSError, ValueError, zipfile.BadZipFile) as error:
        return [f"cannot inspect APK: {error}"]
    return problems + [f"missing {name}" for name in sorted(REQUIRED - present)]


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(f"Usage: {sys.argv[0]} path/to/app.apk")
    failures = check_apk(sys.argv[1])
    for failure in failures:
        print(f"FAIL: {failure}")
    print(f"{len(failures)} problem(s)" if failures else "inventory ok")
    sys.exit(bool(failures))
