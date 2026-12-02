#!/usr/bin/env python3
"""Check saved Step A test and audit output without running Cargo or using the network.

Pass --expected-sha with the full candidate SHA obtained independently of the
receipt directory. Collect logs at that checkout, one per command in COMMANDS.
Use CARGO_TERM_COLOR=never and stage the native WAV fixture for the app suite. For each NAME.log also save NAME.log.json with these fields:
"sha" (the checkout SHA), "log" (NAME.log), "argv" (the executed command as a
list of strings), "exitCode" (its exit status), and "sha256" (the lowercase
SHA-256 of the saved log bytes). Record provenance at execution time. This
verifier checks the receipts for consistency; they are not signatures.
"""
import argparse
import hashlib
import json
import re
from pathlib import Path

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


COMMANDS = {
    "core-tests.log": ["cargo", "test", "--locked", "-p", "burrata-core"],
    "app-tests.log": ["cargo", "test", "--locked", "-p", "burrata"],
    "matching-tests.log": [
        "cargo", "test", "--locked", "--manifest-path", "scripts/matching-audit/Cargo.toml",
    ],
    "heldout-tests.log": [
        "cargo", "test", "--locked", "--manifest-path", "scripts/heldout-matching/Cargo.toml",
    ],
    "matrix.log": [
        "cargo", "run", "--locked", "--manifest-path", "scripts/matching-audit/Cargo.toml",
        "--bin", "stage5-matrix", "--", "src-tauri/tests/fixtures/recording-match-stage5-matrix-v1.json",
    ],
    "heldout.log": [
        "cargo", "run", "--locked", "--manifest-path", "scripts/heldout-matching/Cargo.toml",
        "--", "docs/fixtures/recording-match-stage5-heldout-catalog-v4.json",
    ],
    "corpus.log": [
        "cargo", "run", "--locked", "--manifest-path", "scripts/heldout-matching/Cargo.toml",
        "--bin", "corpus", "--", "docs/fixtures/matching-corpus/corpus-v1.json",
    ],
    "playback-core-audit.log": [
        "cargo", "run", "--locked", "--manifest-path", "scripts/playback-core-audit/Cargo.toml",
    ],
}


AUDIT_PREFIXES = {
    "matrix.log": "evaluated=",
    "heldout.log": "fixture=",
    "corpus.log": "fixture=",
    "playback-core-audit.log": "PCM capture,",
}


def verified_lines(directory, name, expected_sha):
    receipt_path = directory / f"{name}.json"
    try:
        receipt = json.loads(receipt_path.read_text(encoding="utf-8"))
    except json.JSONDecodeError as error:
        raise ValueError(f"{receipt_path.name}: invalid JSON: {error}") from error
    if not isinstance(receipt, dict) or receipt.get("log") != name:
        raise ValueError(f"{receipt_path.name}: receipt must name its own log")
    if receipt.get("sha") != expected_sha:
        raise ValueError(f"{receipt_path.name}: candidate SHA does not match --expected-sha")
    if receipt.get("argv") != COMMANDS[name]:
        raise ValueError(f"{receipt_path.name}: unexpected command")
    exit_code = receipt.get("exitCode")
    if type(exit_code) is not int or exit_code != 0:
        raise ValueError(f"{receipt_path.name}: command did not record exit code 0")
    content = (directory / name).read_bytes()
    if receipt.get("sha256") != hashlib.sha256(content).hexdigest():
        raise ValueError(f"{receipt_path.name}: SHA-256 does not match {name}")
    return content.decode("utf-8").splitlines()


def check_suite(lines, name, fixtures):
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


def check_receipts(directory, expected_sha):
    if not re.fullmatch(r"[0-9a-f]{40}", expected_sha):
        raise ValueError("--expected-sha must be a full lowercase Git SHA")
    for name, fixtures in REQUIRED_FIXTURES.items():
        check_suite(verified_lines(directory, name, expected_sha), name, fixtures)
    for name, pattern in AUDIT_SUMMARIES.items():
        summaries = [
            line for line in verified_lines(directory, name, expected_sha)
            if line.startswith(AUDIT_PREFIXES[name])
        ]
        if len(summaries) != 1 or not re.fullmatch(pattern, summaries[0]):
            raise ValueError(f"{name}: expected one complete passing audit summary")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("receipt_dir", type=Path)
    parser.add_argument("--expected-sha", required=True, help="independent full candidate Git SHA")
    args = parser.parse_args()
    try:
        check_receipts(args.receipt_dir, args.expected_sha)
    except (OSError, UnicodeError, ValueError) as error:
        parser.exit(1, f"Crate qualification receipts rejected: {error}\n")
    print("Crate qualification receipts passed.")


if __name__ == "__main__":
    main()
