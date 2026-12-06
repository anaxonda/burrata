#!/usr/bin/env python3
"""Capture exact Step A qualification commands from the Linux matrix checkout."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shlex
import subprocess

from check_crate_qualification import COMMANDS, check_receipts, validate_expected_sha
from check_playback_matching import commands as matching_commands
from collect_crate_qualification import collect_receipts

NATIVE = ("core-tests.log", "store-tests.log", "engine-tests.log", "app-tests.log")
AUDITS = tuple(name for name in COMMANDS if name not in NATIVE)


def require_checkout(expected_sha):
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    dirty = subprocess.check_output(["git", "diff", "--name-only", "HEAD"])
    if head != expected_sha or dirty:
        raise ValueError("qualification needs the exact candidate and a clean tracked tree")
    return head


def command_environment(argv):
    target = Path("src-tauri/target")
    if "--manifest-path" in argv:
        target = Path(argv[argv.index("--manifest-path") + 1]).parent / "target"
    return dict(os.environ, CARGO_TARGET_DIR=str(target.resolve()), CARGO_TERM_COLOR="never")


def capture(name, directory, expected_sha):
    head = require_checkout(expected_sha)
    argv = COMMANDS[name]
    log = directory / name
    print("+ " + shlex.join(argv), flush=True)
    with log.open("xb") as stream:
        result = subprocess.run(argv, env=command_environment(argv), stdout=stream,
                                stderr=subprocess.STDOUT, check=False)
    with log.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    require_checkout(expected_sha)
    with (directory / f"{name}.command.json").open("x", encoding="utf-8") as stream:
        json.dump(dict(sha=head, argv=argv, log=name, exitCode=result.returncode, sha256=digest), stream)
        stream.write("\n")
    print(f"{name}: exit {result.returncode}", flush=True)
    return result.returncode


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phase", choices=("audits", "native", "verify"))
    parser.add_argument("evidence_root", type=Path)
    parser.add_argument("--expected-sha", required=True)
    args = parser.parse_args()
    validate_expected_sha(args.expected_sha)
    require_checkout(args.expected_sha)

    directory = args.evidence_root / "captures"
    if args.phase == "verify":
        bundle = args.evidence_root / "bundle"
        collect_receipts(directory, bundle, args.expected_sha)
        check_receipts(bundle, args.expected_sha)
        print("Exact Step A receipt bundle passed.")
        return 0

    if args.phase == "audits":
        prefix = matching_commands()
        covered = [COMMANDS[name] for name in AUDITS if name != "playback-core-audit.log"]
        if prefix[-len(covered):] != covered:
            raise ValueError("matching wrapper and qualification contract diverged")
        directory.mkdir(mode=0o700, parents=True)
        for argv in prefix[:-len(covered)]:
            print("+ " + shlex.join(argv), flush=True)
            subprocess.run(argv, check=True)
    else:
        fixture = os.environ.get("BURRATA_NATIVE_PLAYBACK_FIXTURE")
        if not fixture or not Path(fixture).is_file():
            raise ValueError("missing native WAV test fixture")

    names = AUDITS if args.phase == "audits" else NATIVE
    statuses = [capture(name, directory, args.expected_sha) for name in names]
    return 1 if any(statuses) else 0


if __name__ == "__main__":
    raise SystemExit(main())
