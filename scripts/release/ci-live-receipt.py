#!/usr/bin/env python3
"""Publish only non-identifying installed-media evidence from the CI smoke."""
from __future__ import annotations

import json
import math
from pathlib import Path
import re
import statistics
import sys

SMOKE_STAGES = (
    "install", "launch", "startup", "command", "Native audio setup", "Native audio",
    "native-host", "mcp", "queue Undo", "automation", "live fixture setup", "timeout",
)

def measurements(data: dict, names: tuple[str, ...]) -> dict:
    return {
        name: value
        for name in names
        if type(value := data.get(name)) in (int, float) and math.isfinite(value)
    }


def main() -> int:
    source, destination, commit, run_id, exit_status, history_directory = sys.argv[1:]
    private = Path(source)
    try:
        data = json.loads(private.read_text())
    except (OSError, ValueError):
        data = {}
    checksum = data.get("binarySha256", "")
    checks = data.get("checks", {})
    native = checks.get("nativeAudio", {})
    queue = checks.get("queueUndo", {})
    queue_checks = ("localFixtures", "queueRevisionAdvancedOnce", "claimedIncomingRetained",
                    "tokenConsumed", "mixerPcmObserved")
    queue_passed = queue.get("observedBranch") == "C" and all(queue.get(key) is True for key in queue_checks)
    informational = checks.get("informational", {})
    public_cases = ("gojiraExact", "bandcampAlbum", "strictFaultFallback", "queueUndoA")
    informational_statuses = ("observed", "unexpected result", "provider unavailable", "inconclusive")
    timing = measurements(checks.get("startupTiming", {}), ("launchToInteractiveMs", "pageToInteractiveMs"))
    history = []
    for path in sorted(Path(history_directory).glob("*/installed-smoke.json"),
                       key=lambda path: int(path.parent.name), reverse=True):
        try:
            past = json.loads(path.read_text())
            sample = past["checks"]["startupTiming"]["launchToInteractiveMs"]
            if (past["sourceRunId"] == path.parent.name and type(sample) in (int, float)
                    and math.isfinite(sample) and sample > 0):
                history.append(sample)
        except (OSError, ValueError, KeyError, TypeError):
            continue
        if len(history) == 5:
            break
    median = statistics.median(history) if len(history) == 5 else None
    limit = min(5000, 2 * median) if median is not None else 5000
    passed = (
        exit_status == "0"
        and data.get("status") == "passed"
        and data.get("sourceCommit") == commit
        and data.get("sourceRunId") == run_id
        and re.fullmatch(r"[a-f0-9]{64}", checksum) is not None
        and 0 <= timing.get("launchToInteractiveMs", math.inf) <= limit
        and native.get("engine") == "native"
        and native.get("status") == "sampled"
        and queue_passed
    )
    output = {
        "schemaVersion": 1,
        "platform": "linux",
        "sourceCommit": commit,
        "sourceRunId": run_id,
        "binarySha256": checksum if re.fullmatch(r"[a-f0-9]{64}", checksum) else None,
        "status": "passed" if passed else "failed",
        "checks": {
            "startupTiming": {**timing, "limitMs": limit, "nightlySamples": len(history), "nightlyMedianMs": median},
            "nativeAudio": {
                "sampled": native.get("status") == "sampled",
                **measurements(native, ("channels", "capturedSeconds", "sampleRate")),
            },
            "queueUndo": {"observedBranch": "C" if queue_passed else None,
                          **{key: queue.get(key) is True for key in queue_checks}},
            "informational": {
                name: status if (status := informational.get(name)) in informational_statuses else "not run"
                for name in public_cases
            },
        },
    }
    if not passed:
        stage = data.get("failedStage")
        output["failedStage"] = (
            stage if stage in SMOKE_STAGES
            else "startup regression" if timing.get("launchToInteractiveMs", 0) > limit
            else "receipt verification"
        )
    Path(destination).write_text(json.dumps(output, indent=2) + "\n")
    if not passed:
        print("Installed startup or local PCM qualification failed. See the sanitized receipt.", file=sys.stderr)
    return int(not passed)


if __name__ == "__main__":
    raise SystemExit(main())
