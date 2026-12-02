#!/usr/bin/env python3
"""Project previously captured command evidence into an offline checker bundle.

Use one NAME.log and one NAME.log.command.json per checker command. Capture
the full checkout SHA (sha), argv, log basename (log), exitCode and sha256
while running the command. Extra capture fields are discarded. Supply the
candidate SHA independently with --expected-sha and use a new output path.
Publication requires Linux renameat2 with RENAME_NOREPLACE.
The collector cannot reconstruct absent command evidence from CI display logs.
"""
import argparse
import ctypes
import json
import os
import shutil
import tempfile
from pathlib import Path

from check_crate_qualification import (
    COMMANDS,
    check_log,
    load_receipt,
    validate_expected_sha,
    validate_receipt,
)


CHECKER_FIELDS = ("sha", "log", "argv", "exitCode", "sha256")


def publish_bundle(stage, output):
    # os.rename can replace an empty destination directory on Linux.
    libc = ctypes.CDLL(None, use_errno=True)
    try:
        rename = libc.renameat2
    except AttributeError as error:
        raise ValueError("atomic publication requires Linux renameat2") from error
    rename.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_int, ctypes.c_char_p, ctypes.c_uint]
    rename.restype = ctypes.c_int
    at_fdcwd = -100
    rename_noreplace = 1
    if rename(at_fdcwd, os.fsencode(stage), at_fdcwd, os.fsencode(output), rename_noreplace) != 0:
        errno = ctypes.get_errno()
        raise OSError(errno, os.strerror(errno), output)


def collect_receipts(source, output, expected_sha):
    validate_expected_sha(expected_sha)
    capture_names = {f"{name}.command.json" for name in COMMANDS}
    unexpected = {path.name for path in source.glob("*.command.json")} - capture_names
    if unexpected:
        raise ValueError(f"unexpected command captures: {', '.join(sorted(unexpected))}")

    verified = {}
    for name in COMMANDS:
        capture = source / f"{name}.command.json"
        receipt = load_receipt(capture)
        content = (source / name).read_bytes()
        validate_receipt(receipt, capture.name, name, expected_sha, content)
        check_log(name, content.decode("utf-8").splitlines())
        verified[name] = content, {field: receipt[field] for field in CHECKER_FIELDS}

    stage = Path(tempfile.mkdtemp(prefix=".crate-receipts-", dir=output.parent))
    try:
        stage.chmod(0o700)
        for name, (content, receipt) in verified.items():
            (stage / name).write_bytes(content)
            (stage / f"{name}.json").write_text(json.dumps(receipt) + "\n", encoding="utf-8")
        publish_bundle(stage, output)
    except BaseException:
        shutil.rmtree(stage)
        raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture_dir", type=Path)
    parser.add_argument("output_dir", type=Path)
    parser.add_argument("--expected-sha", required=True, help="independent full candidate Git SHA")
    args = parser.parse_args()
    try:
        collect_receipts(args.capture_dir, args.output_dir, args.expected_sha)
    except (OSError, UnicodeError, ValueError) as error:
        parser.exit(1, f"Crate qualification collection rejected: {error}\n")
    print("Crate qualification receipt bundle collected.")


if __name__ == "__main__":
    main()
