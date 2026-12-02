#!/usr/bin/env python3
"""Check saved Step A test and audit output without running Cargo or using the network.

Pass a directory of plain, color-free logs from one candidate SHA. Save stdout
from the core and app package suites separately as core-tests.log and
app-tests.log. Save the standalone matching/heldout Cargo test output as
matching-tests.log and heldout-tests.log. Save the standalone matrix, heldout,
corpus, and playback-core audit runs as matrix.log, heldout.log, corpus.log,
and playback-core-audit.log. Retain all output for each command, including the
Cargo test summaries. This checks log contents; record SHA and successful
command exit status when collecting the logs.
"""
import argparse
from pathlib import Path
import re

REQUIRED_FIXTURES = {
    "core-tests.log": (
        "playback_failure::tests::frontend_and_native_policy_share_contract",
        "track_sort_text::tests::shared_text_fixtures_match_unicode_lowercase_and_collation",
    ),
    "app-tests.log": (
        "native_output::tests::decodes_generated_wav_without_audio_device",
        "track_sort_text::tests::shared_text_fixtures_match_sql_unicode_lowercase_and_collation",
    ),
    "matching-tests.log": (),
    "heldout-tests.log": (),
}

AUDIT_SUMMARIES = {
    "matrix.log": r"evaluated=120 differences=0; fixture labels describe evidence basis, not empirical accuracy",
    "heldout.log": (
        r"fixture=.+ heldoutEvaluated=30 heldoutDifferences=0; "
        r"policyProbeEvaluated=18 policyProbeDifferences=0; no population accuracy estimate"
    ),
    "corpus.log": (
        r"fixture=.+ cases=[1-9][0-9]* cellsChecked=426 cellDifferences=0 "
        r"knownFailureCells=[0-9]+ casesWithDifferences=0"
    ),
    "playback-core-audit.log": (
        r"PCM capture, buffer recycling, output progress and failure-chain projection passed"
    ),
}


AUDIT_PREFIXES = {
    "matrix.log": "evaluated=",
    "heldout.log": "fixture=",
    "corpus.log": "fixture=",
    "playback-core-audit.log": "PCM capture,",
}


def read_lines(directory, name):
    return (directory / name).read_text(encoding="utf-8").splitlines()


def check_suite(directory, name, fixtures):
    lines = read_lines(directory, name)
    summaries = [line for line in lines if line.startswith("test result:")]
    counts = [
        re.match(r"test result: ok\. ([0-9]+) passed; 0 failed;", line)
        for line in summaries
    ]
    if not counts or any(count is None for count in counts):
        raise ValueError(f"{name}: missing or unsuccessful Cargo test summary")
    if sum(int(count[1]) for count in counts) < max(1, len(fixtures)):
        raise ValueError(f"{name}: too few passing tests")
    for fixture in fixtures:
        prefix = f"test {fixture} ... "
        if [line for line in lines if line.startswith(prefix)] != [prefix + "ok"]:
            raise ValueError(f"{name}: expected exactly one passing result for {fixture}")


def check_receipts(directory):
    for name, fixtures in REQUIRED_FIXTURES.items():
        check_suite(directory, name, fixtures)
    for name, pattern in AUDIT_SUMMARIES.items():
        summaries = [
            line for line in read_lines(directory, name)
            if line.startswith(AUDIT_PREFIXES[name])
        ]
        if len(summaries) != 1 or not re.fullmatch(pattern, summaries[0]):
            raise ValueError(f"{name}: expected one complete passing audit summary")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("receipt_dir", type=Path)
    args = parser.parse_args()
    try:
        check_receipts(args.receipt_dir)
    except (OSError, UnicodeError, ValueError) as error:
        parser.exit(1, f"Crate qualification receipts rejected: {error}\n")
    print("Crate qualification receipts passed.")


if __name__ == "__main__":
    main()
