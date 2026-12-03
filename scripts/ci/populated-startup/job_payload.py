"""The registered workflow authorizes only the reviewed branch and exact SHA."""
from pathlib import Path
import os

from held_route import Route, run

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
REF = "refs/heads/codex-populated-startup-readiness-held"


if __name__ == "__main__":
    raise SystemExit(run(Route(REF, os.environ["STARTUP_DIAGNOSTIC_SHA"]),
                         ROOT / "scripts/release/smoke-installed.py"))
