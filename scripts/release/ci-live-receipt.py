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
    "resources", "tools", "media", "provider", "unexpected",
)
WESTON_STATUSES = ("exited", "socket_timeout", "running", "not_started")


def sanitize_diagnostic_line(line: str) -> str:
    line = re.sub(r"[\x00-\x1f\x7f]", " ", line)
    line = re.sub(r"/(?:home|Users|tmp|var/folders)/[^\s:,'\")]*", "<PATH>", line)
    line = re.sub(r"[A-Za-z]:\\Users\\[^\s:,'\")]*", "<PATH>", line)
    line = re.sub(r"(Bearer\s+)[A-Za-z0-9._~+/=-]+", r"\1<TOKEN>", line, flags=re.I)
    line = re.sub(
        r"((?:token|access[_-]?token|refresh[_-]?token|authorization|cookie|password|secret|signature|api[_-]?key)[\"']?\s*[:=]\s*[\"']?)[^\s\"',}]+",
        r"\1<TOKEN>",
        line,
        flags=re.I,
    )
    line = re.sub(r"\b[a-fA-F0-9]{24,}\b|\b[A-Za-z0-9_-]{32,}\b", "<TOKEN>", line)
    return line.strip()[:200]


def sanitize_headless_diagnostics(raw: object) -> dict | None:
    if not isinstance(raw, dict):
        return None
    status = raw.get("westonStatus")
    weston_exit = raw.get("westonExitCode")
    app_exit = raw.get("appExitCode")
    stderr_tail = [
        cleaned for item in (raw.get("stderrTail") or [])[-12:]
        if isinstance(item, str) and (cleaned := sanitize_diagnostic_line(item))
    ] if isinstance(raw.get("stderrTail"), list) else []
    summary = {
        "westonStatus": status if status in WESTON_STATUSES else "unknown",
        "westonExitCode": weston_exit if type(weston_exit) is int else None,
        "appExitCode": app_exit if type(app_exit) is int else None,
        "stderrTail": stderr_tail,
    }
    if isinstance(raw.get("westonStderrTail"), list):
        weston_tail = [
            cleaned for item in raw["westonStderrTail"][-12:]
            if isinstance(item, str) and (cleaned := sanitize_diagnostic_line(item))
        ]
        if weston_tail:
            summary["westonStderrTail"] = weston_tail
    return summary

def measurements(data: dict, names: tuple[str, ...]) -> dict:
    return {
        name: value
        for name in names
        if type(value := data.get(name)) in (int, float) and math.isfinite(value)
    }


def main() -> int:
    source, destination, commit, run_id, exit_status, history_directory = sys.argv[1:]
    private = Path(source)
    receipt_valid = True
    try:
        parsed = json.loads(private.read_text())
    except (OSError, ValueError):
        parsed = None
    if not isinstance(parsed, dict):
        data = {}
        receipt_valid = False
    else:
        data = parsed
    checksum = data.get("binarySha256") if isinstance(data.get("binarySha256"), str) else ""
    checks = data.get("checks") if isinstance(data.get("checks"), dict) else {}
    native = checks.get("nativeAudio") if isinstance(checks.get("nativeAudio"), dict) else {}
    queue = checks.get("queueUndo") if isinstance(checks.get("queueUndo"), dict) else {}
    queue_checks = ("localFixtures", "queueRevisionAdvancedOnce", "claimedIncomingRetained",
                    "tokenConsumed", "mixerPcmObserved")
    queue_passed = queue.get("observedBranch") == "C" and all(queue.get(key) is True for key in queue_checks)
    informational = checks.get("informational") if isinstance(checks.get("informational"), dict) else {}
    public_cases = ("gojiraExact", "bandcampAlbum", "strictFaultFallback", "queueUndoA")
    informational_statuses = ("observed", "unexpected result", "provider unavailable", "inconclusive")
    raw_timing = checks.get("startupTiming") if isinstance(checks.get("startupTiming"), dict) else {}
    timing = measurements(raw_timing, ("launchToInteractiveMs", "pageToInteractiveMs"))
    idle = measurements(checks.get("idle") if isinstance(checks.get("idle"), dict) else {},
                        ("idleSeconds", "cpuSeconds", "bytesRead", "diskBytesRead", "pssBytes", "processes"))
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
            # Reported only: no limit until there are a few runs to set one from.
            "idle": idle,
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
        if not receipt_valid:
            output["failedStage"] = "receipt verification"
        elif data.get("status") == "passed":
            output["failedStage"] = (
                "startup regression" if timing.get("launchToInteractiveMs", 0) > limit
                else "receipt verification"
            )
        else:
            output["failedStage"] = (
                stage if stage in SMOKE_STAGES
                else "startup regression" if timing.get("launchToInteractiveMs", 0) > limit
                else "receipt verification"
            )
        raw_error = data.get("error")
        if output["failedStage"] == "unexpected" and isinstance(raw_error, str) and re.fullmatch(r"[A-Za-z_][A-Za-z0-9_.]{0,63}", raw_error):
            output["errorClass"] = raw_error
        headless_summary = sanitize_headless_diagnostics(checks.get("headlessDiagnostics"))
        if headless_summary is not None:
            output["checks"]["headlessDiagnostics"] = headless_summary
    Path(destination).write_text(json.dumps(output, indent=2) + "\n")
    if not passed:
        summary = [f"failedStage={output['failedStage']}"]
        if "errorClass" in output:
            summary.append(f"errorClass={output['errorClass']}")
        diag = output["checks"].get("headlessDiagnostics")
        if isinstance(diag, dict):
            summary.append(f"westonStatus={diag.get('westonStatus')}")
            summary.append(f"westonExitCode={diag.get('westonExitCode')}")
            summary.append(f"appExitCode={diag.get('appExitCode')}")
        print(f"Installed startup or local PCM qualification failed ({', '.join(summary)}).", file=sys.stderr)
        if isinstance(diag, dict):
            for line in diag.get("stderrTail") or []:
                print(f"  app-stderr: {line}", file=sys.stderr)
            for line in diag.get("westonStderrTail") or []:
                print(f"  weston-stderr: {line}", file=sys.stderr)
    return int(not passed)


if __name__ == "__main__":
    raise SystemExit(main())
