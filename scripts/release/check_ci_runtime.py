#!/usr/bin/env python3
"""Time an existing CI test step and annotate regressions without gating it."""

import argparse
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
import time


BASELINE = Path(__file__).resolve().parents[2] / ".github" / "ci-runtime-baseline.json"


def report(timing, seconds, baseline, summary_path):
    median = statistics.median(baseline["samplesSeconds"][timing])
    limit = median * (1 + baseline["allowedGrowth"])
    regressed = seconds > limit
    result = f"{timing} took {seconds:.3f}s (baseline {median:.3f}s, budget {limit:.3f}s)"
    print(f"::warning title=CI runtime budget::{result}" if regressed else result)
    if summary_path:
        with open(summary_path, "a", encoding="utf-8") as summary:
            status = "above budget" if regressed else "within budget"
            summary.write(f"- {result} — {status}\n")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("timing", choices=("contracts", "frontend"))
    parser.add_argument("test_command", nargs=argparse.REMAINDER)
    args = parser.parse_args(argv)
    test_command = args.test_command
    if test_command[:1] == ["--"]:
        test_command = test_command[1:]
    if not test_command:
        parser.error("provide the test command after --")
    started = time.perf_counter()
    completed = subprocess.run(test_command, check=False)
    elapsed = time.perf_counter() - started
    try:
        baseline = json.loads(BASELINE.read_text(encoding="utf-8"))
        report(args.timing, elapsed, baseline, os.environ.get("GITHUB_STEP_SUMMARY"))
    except (OSError, ValueError, KeyError, TypeError) as error:
        print(f"::warning title=CI runtime budget::Timing report failed: {error}")
    return completed.returncode if completed.returncode >= 0 else 128 - completed.returncode


if __name__ == "__main__":
    sys.exit(main())
