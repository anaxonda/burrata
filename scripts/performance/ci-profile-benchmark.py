#!/usr/bin/env python3
"""Measure Cargo profile variants on disposable CI runners."""
from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys

VARIANTS = ("baseline", "mold", "deps-opt1", "line-tables", "mold+deps-opt1")
PHASES = ("cold_compile", "cold_test", "warm_compile", "warm_test")
MANIFEST = Path("src-tauri/Cargo.toml")
FIXTURE_TOOL = Path("scripts/release/test-native-playback-contract.py")
CARGO = ["cargo", "test", "--locked", "--manifest-path", str(MANIFEST), "--color", "never"]


def timed(command: list[str], receipt: Path, output: Path) -> dict:
    with output.open("w", encoding="utf-8") as log:
        result = subprocess.run(
            ["/usr/bin/time", "-v", "-o", str(receipt), *command],
            stdout=log,
            check=False,
        )
    if result.returncode:
        sys.stderr.write(output.read_text(encoding="utf-8", errors="replace")[-16000:])
        result.check_returncode()
    fields = dict(
        line.strip().rsplit(": ", 1)
        for line in receipt.read_text().splitlines()
        if ": " in line
    )
    elapsed = fields["Elapsed (wall clock) time (h:mm:ss or m:ss)"]
    minutes, seconds = elapsed.rsplit(":", 1)
    elapsed_seconds = sum(int(value) * 60**index for index, value in enumerate(reversed(minutes.split(":")), 1))
    return {
        "seconds": round(elapsed_seconds + float(seconds), 2),
        "peak_rss_kib": int(fields["Maximum resident set size (kbytes)"]),
    }


def prove_mold(artifacts: Path) -> None:
    binaries = set()
    with artifacts.open(encoding="utf-8") as source:
        for line in source:
            item = json.loads(line)
            if (item["reason"] == "compiler-artifact" and item["target"]["name"] == "burrata_lib"
                    and item["profile"]["test"] and item["executable"]):
                binaries.add(item["executable"])
    if len(binaries) != 1:
        raise SystemExit(f"Expected one Burrata library test executable, got {binaries!r}")
    stamp = subprocess.check_output(["readelf", "-p", ".comment", binaries.pop()], text=True)
    print(stamp)
    if not re.search(r"\bLinker: mold\b", stamp, re.IGNORECASE):
        raise SystemExit("The library test executable has no mold linker stamp.")


def measure() -> None:
    variant = os.environ["BENCH_VARIANT"]
    if variant not in VARIANTS:
        raise SystemExit(f"Unknown benchmark variant {variant!r}")
    if "deps-opt1" in variant:
        with MANIFEST.open("a", encoding="utf-8") as manifest:
            manifest.write('\n[profile.dev.package."*"]\nopt-level = 1\n')
    if variant == "line-tables":
        os.environ["CARGO_PROFILE_TEST_DEBUG"] = "line-tables-only"

    temporary = Path(os.environ["RUNNER_TEMP"])
    fixture = temporary / "ci-bench-sine.wav"
    subprocess.run([sys.executable, FIXTURE_TOOL, "--write-fixture", fixture], check=True)
    os.environ["BURRATA_NATIVE_PLAYBACK_FIXTURE"] = str(fixture)
    summary = {
        "variant": variant,
        "sha": os.environ["GITHUB_SHA"],
        "rustc": subprocess.check_output(["rustc", "--version"], text=True).strip(),
        "runner_image": os.environ.get("ImageVersion", "unknown"),
        "phases": {},
    }
    counts = []
    for phase in PHASES:
        print(f"Measuring {variant}: {phase}", flush=True)
        command = CARGO.copy()
        if phase.endswith("_compile"):
            command += ["--no-run", "--message-format=json-render-diagnostics"]
        if phase == "warm_compile":
            Path("src-tauri/src/catalog_duration_proof.rs").touch()
        output = temporary / f"ci-bench-{phase}.log"
        summary["phases"][phase] = timed(command, temporary / f"ci-bench-{phase}.time", output)
        if phase == "cold_compile" and "mold" in variant:
            prove_mold(output)
        if phase.endswith("_test"):
            subprocess.run([sys.executable, FIXTURE_TOOL, "--assert-suite-output", output], check=True)
            text = output.read_text(encoding="utf-8", errors="replace")
            counts.append(re.findall(r"^test result: ok\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured; (\d+) filtered out;", text, re.MULTILINE))
    if not counts[0] or counts[0] != counts[1]:
        raise SystemExit("Cold and warm runs reported different test counts.")
    summary["test_counts"] = counts[0]
    (temporary / "ci-bench-summary.json").write_text(json.dumps(summary, indent=2) + "\n")


def summarize(directory: Path) -> None:
    results = {
        item["variant"]: item
        for path in directory.rglob("ci-bench-summary.json")
        for item in [json.loads(path.read_text())]
    }
    print("| Variant | Cold compile | Cold suite | Warm compile | Warm suite |")
    print("| --- | ---: | ---: | ---: | ---: |")
    for variant in VARIANTS:
        result = results.get(variant)
        if result is None:
            print(f"| {variant} | Missing | — | — | — |")
            continue
        measurements = [
            f"{result['phases'][phase]['seconds']:.2f} s / {result['phases'][phase]['peak_rss_kib'] / 1024:.0f} MiB"
            for phase in PHASES
        ]
        print(f"| {variant} | {' | '.join(measurements)} |")
    print("\nCells show elapsed wall time and peak RSS.")
    if results.keys() != set(VARIANTS):
        raise SystemExit("One or more benchmark variants did not produce results.")
    baseline = results["baseline"]
    print(f"\nSource SHA: `{baseline['sha']}`  ")
    print(f"Toolchain: `{baseline['rustc']}`  ")
    print(f"Runner image: `{baseline['runner_image']}`")
    if any(
        result[key] != baseline[key]
        for result in results.values()
        for key in ("sha", "rustc", "runner_image", "test_counts")
    ):
        raise SystemExit("Variants differ in source SHA, toolchain, runner image, or test counts.")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("measure")
    report = commands.add_parser("summarize")
    report.add_argument("directory", type=Path)
    args = parser.parse_args()
    if args.command == "measure":
        measure()
    else:
        summarize(args.directory)


if __name__ == "__main__":
    main()
