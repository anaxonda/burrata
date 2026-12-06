#!/usr/bin/env python3
"""Check saved Step A test and audit output without running Cargo or using the network.

Pass --expected-sha with the full candidate SHA obtained independently of the
receipt directory. Collect logs at that checkout, one per command in COMMANDS.
Capture both stdout and stderr with CARGO_TERM_COLOR=never, retaining the
standalone Cargo unit-test headers. Stage the native WAV fixture for the app
suite. For each NAME.log also save NAME.log.json with these fields:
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
    "store-tests.log": (
        "track_sort_text::tests::shared_text_fixtures_match_sql_unicode_lowercase_and_collation",
    ),
    "engine-tests.log": (
        "native_output::tests::decodes_generated_wav_without_audio_device",
    ),
    "app-tests.log": (),
}

STANDALONE_TARGETS = {
    "matching-tests.log": {
        "legacy_resolved_reproducer": "legacy-resolved-reproducer.rs",
        "stage5_matrix": "src/main.rs",
    },
    "heldout-tests.log": {
        "burrata_heldout_matching": "src/main.rs",
        "corpus": "src/bin/corpus.rs",
    },
}
PASSING_SUMMARY = re.compile(r"test result: ok\. ([0-9]+) passed; 0 failed;")
STANDALONE_SUMMARY = re.compile(
    PASSING_SUMMARY.pattern
    + r" [0-9]+ ignored; [0-9]+ measured; [0-9]+ filtered out; finished in [0-9.]+s"
)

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
    "store-tests.log": ["cargo", "test", "--locked", "-p", "burrata-store"],
    "engine-tests.log": ["cargo", "test", "--locked", "-p", "burrata-engine"],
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


def validate_expected_sha(expected_sha):
    if not re.fullmatch(r"[0-9a-f]{40}", expected_sha):
        raise ValueError("--expected-sha must be a full lowercase Git SHA")


def load_receipt(path):
    def unique_fields(pairs):
        result = {}
        for key, value in pairs:
            if key in result:
                raise ValueError(f"{path.name}: duplicate receipt field {key}")
            result[key] = value
        return result

    try:
        return json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique_fields)
    except json.JSONDecodeError as error:
        raise ValueError(f"{path.name}: invalid JSON: {error}") from error


def validate_receipt(receipt, receipt_name, log_name, expected_sha, content):
    if not isinstance(receipt, dict) or receipt.get("log") != log_name:
        raise ValueError(f"{receipt_name}: receipt must name its own log")
    if receipt.get("sha") != expected_sha:
        raise ValueError(f"{receipt_name}: candidate SHA does not match --expected-sha")
    if receipt.get("argv") != COMMANDS[log_name]:
        raise ValueError(f"{receipt_name}: unexpected command")
    exit_code = receipt.get("exitCode")
    if type(exit_code) is not int or exit_code != 0:
        raise ValueError(f"{receipt_name}: command did not record exit code 0")
    if receipt.get("sha256") != hashlib.sha256(content).hexdigest():
        raise ValueError(f"{receipt_name}: SHA-256 does not match {log_name}")


def verified_lines(directory, name, expected_sha):
    receipt_path = directory / f"{name}.json"
    receipt = load_receipt(receipt_path)
    content = (directory / name).read_bytes()
    validate_receipt(receipt, receipt_path.name, name, expected_sha, content)
    return content.decode("utf-8").splitlines()


def check_suite(lines, name, fixtures):
    summaries = [line for line in lines if line.startswith("test result:")]
    counts = [
        PASSING_SUMMARY.match(line)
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


def check_standalone_suite(lines, name, targets):
    current = None
    seen = set()
    for line in lines:
        line = line.lstrip()
        if line.startswith("Running unittests"):
            header = re.fullmatch(r"Running unittests (.+) \((.+)\)", line)
            if not header:
                raise ValueError(f"{name}: malformed Cargo unit-test header")
            source, executable = header.groups()
            binary = executable.replace("\\", "/").rsplit("/", 1)[-1]
            match = re.fullmatch(r"(.+)-[0-9a-f]{16}(?:\.exe)?", binary)
            target = match[1] if match else None
            if target not in targets or source.replace("\\", "/") != targets[target]:
                raise ValueError(f"{name}: unexpected unit-test target {binary}")
            if current is not None:
                raise ValueError(f"{name}: missing summary for {current}")
            if target in seen:
                raise ValueError(f"{name}: duplicate unit-test target {target}")
            current = target
        elif line.startswith("test result:"):
            if current is None:
                raise ValueError(f"{name}: Cargo summary without a unit-test target")
            summary = STANDALONE_SUMMARY.fullmatch(line)
            if not summary or int(summary[1]) == 0:
                raise ValueError(f"{name}: expected a nonzero passing result for {current}")
            seen.add(current)
            current = None
    missing = targets.keys() - seen
    if missing:
        raise ValueError(f"{name}: missing passing results for {', '.join(sorted(missing))}")


def check_log(name, lines):
    if name in STANDALONE_TARGETS:
        check_standalone_suite(lines, name, STANDALONE_TARGETS[name])
        return
    if name in REQUIRED_FIXTURES:
        check_suite(lines, name, REQUIRED_FIXTURES[name])
        return
    summaries = [line for line in lines if line.startswith(AUDIT_PREFIXES[name])]
    if len(summaries) != 1 or not re.fullmatch(AUDIT_SUMMARIES[name], summaries[0]):
        raise ValueError(f"{name}: expected one complete passing audit summary")


def check_receipts(directory, expected_sha):
    validate_expected_sha(expected_sha)
    for name in COMMANDS:
        check_log(name, verified_lines(directory, name, expected_sha))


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
