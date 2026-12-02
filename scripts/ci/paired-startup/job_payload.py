"""Held CI entry point. Workflow verifies the payload manifest before import."""
import json
import os
from pathlib import Path

from held_route import Route, run

APPROVED_REF = "refs/heads/codex-step-a-startup-diagnostic"


def main():
    route = Route(APPROVED_REF, os.environ["STARTUP_DIAGNOSTIC_SHA"])
    # scripts/ci/paired-startup/job_payload.py -> scripts/release.
    harness = Path(__file__).resolve().parents[2] / "release" / "smoke-installed.py"
    payload = run(route, harness)
    result = json.loads(payload)
    receipt = Path(os.environ["RUNNER_TEMP"]) / "paired-startup-receipt.json"
    with receipt.open("xb") as stream:
        stream.write(payload)
    return 0 if result["status"] == "measurements-collected" else 1


if __name__ == "__main__":
    raise SystemExit(main())
