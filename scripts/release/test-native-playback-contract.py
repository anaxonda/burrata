#!/usr/bin/env python3
"""Run the native decoder test against a deterministic local WAV fixture.

The Rust test consumes decoded samples without creating an audio output stream,
so native CI can exercise the same Rodio/Symphonia path without audio hardware.
"""
from __future__ import annotations

import argparse
import math
import os
import pathlib
import struct
import subprocess
import tempfile
import wave

ROOT = pathlib.Path(__file__).resolve().parents[2]
DEFAULT_TEST = "native_output::tests::decodes_generated_wav_without_audio_device"


def assert_suite_passed(path: pathlib.Path) -> None:
    prefix = f"test {DEFAULT_TEST} ... "
    with path.open(encoding="utf-8", errors="replace") as output:
        reports = [line.rstrip("\r\n") for line in output if line.startswith(prefix)]
    if reports != [f"{prefix}ok"]:
        raise SystemExit(f"Expected exactly one passing report for {DEFAULT_TEST}, got {reports!r}")
    print("Native playback fixture decoded successfully without opening an audio device.")


def make_fixture(path: pathlib.Path) -> None:
    sample_rate = 48_000
    frames = bytearray()
    for index in range(sample_rate):
        sample = int(12_000 * math.sin(2 * math.pi * 440 * index / sample_rate))
        frames.extend(struct.pack("<h", sample))
    with wave.open(str(path), "wb") as output:
        output.setnchannels(1)
        output.setsampwidth(2)
        output.setframerate(sample_rate)
        output.writeframes(frames)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--cargo-test", default=DEFAULT_TEST, help="focused Rust test filter")
    modes.add_argument("--write-fixture", type=pathlib.Path, help="generate the WAV for the full suite")
    modes.add_argument("--assert-suite-output", type=pathlib.Path, help="check saved full-suite output")
    args = parser.parse_args()

    if args.write_fixture is not None:
        make_fixture(args.write_fixture)
        return 0
    if args.assert_suite_output is not None:
        assert_suite_passed(args.assert_suite_output)
        return 0

    with tempfile.TemporaryDirectory(prefix="burrata-native-playback-") as temporary:
        fixture = pathlib.Path(temporary) / "sine-440hz.wav"
        make_fixture(fixture)
        environment = os.environ.copy()
        environment["BURRATA_NATIVE_PLAYBACK_FIXTURE"] = str(fixture)
        command = [
            "cargo", "test", "--locked", "--manifest-path",
            str(ROOT / "crates/burrata-engine/Cargo.toml"), "--lib", args.cargo_test,
            "--", "--nocapture",
        ]
        result = subprocess.run(command, cwd=ROOT, env=environment, text=True, capture_output=True)
        output = result.stdout + result.stderr
        if environment.get("CARGO_LOG"):
            print(output, end="")
        if result.returncode:
            if not environment.get("CARGO_LOG"):
                print(output, end="")
            return result.returncode
        if "decodes_generated_wav_without_audio_device" not in output or " ... ok" not in output:
            raise SystemExit("Cargo completed without reporting the generated-WAV decode test as passing:\n" + output)
    print("Native playback fixture decoded successfully without opening an audio device.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
