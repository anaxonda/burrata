"""Attribute loader diagnostics to the exact Cargo executable and status."""
import argparse
import json
from pathlib import Path, PureWindowsPath
import re
import subprocess
import sys

RUN = re.compile(r"^\s*Running unittests .+ \((.+\.exe)\)\s*$", re.I)
STATUS = re.compile(r"process didn't exit successfully:.*\b0x(c0000135|c0000139|c000007b)\b", re.I)
LAYOUT = re.compile(r"debug/(?:deps/|build/burrata/[a-f0-9]+/out/)burrata_lib-[a-f0-9]+\.exe", re.I)


def locate(log, workspace):
    if not log.is_file():
        return "native-log-unavailable", None
    executable = None
    root = (workspace / "src-tauri" / "target").resolve()
    with log.open(encoding="utf-8-sig", errors="replace") as lines:
        for line in lines:
            start = RUN.fullmatch(line.rstrip())
            if start:
                executable = start[1]
            if not STATUS.search(line):
                continue
            if executable is None or not PureWindowsPath(executable).name.lower().startswith("burrata_lib-"):
                return "native-executable-unavailable", None
            path = (workspace / executable.replace("\\", "/")).resolve()
            if not path.is_relative_to(root) or not LAYOUT.fullmatch(path.relative_to(root).as_posix()):
                return "native-executable-outside-approved-layout", None
            return ("loader-status-confirmed", path) if path.is_file() else ("native-executable-unavailable", None)
    return "no-native-loader-status", None


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("native_log", type=Path)
    parser.add_argument("report", type=Path)
    args = parser.parse_args()
    status, executable = locate(args.native_log, Path.cwd())
    print(json.dumps({"windowsLoaderDiagnostic": status}), flush=True)
    if executable is None:
        return
    subprocess.run([sys.executable, "-m", "pip", "install", "pefile==2024.8.26"], check=True, timeout=90)
    report = subprocess.run(
        [sys.executable, "scripts/release/diagnose-windows-loader.py", str(executable)],
        check=True, timeout=240, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
    ).stdout
    if len(report) > 4 * 1024 * 1024:
        raise ValueError("loader-report-too-large")
    json.loads(report)
    args.report.write_bytes(report)


if __name__ == "__main__":
    main()
