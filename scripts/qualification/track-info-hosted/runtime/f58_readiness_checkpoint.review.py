"""Write only finite Track Info phase labels to private scratch."""
from pathlib import Path

PHASES = (
    "track-info-ax-bind",
    "track-info-x-window",
    "track-info-private-focus",
    "track-info-b-activated",
    "track-info-b-root",
    "track-info-b-panel",
    "track-info-b-projection",
    "track-info-b-stale",
    "track-info-b-file",
    "track-info-b-queue",
    "track-info-b-ready",
    "track-info-b-post-focus",
    "track-info-selection",
    "track-info-title",
    "track-info-pre-dispatch",
    "track-info-escape",
    "track-info-mcp-open",
    "track-info-fixture-read",
    "track-info-playback",
    "track-info-route-layout",
    "track-info-route-listener",
    "track-info-route-ack",
    "track-info-rows",
    "track-info-a-menu",
    "track-info-a-info",
    "track-info-a-panel",
    "track-info-b-menu",
    "track-info-b-info",
    "track-info-db-baseline",
    "track-info-focus-check",
    "track-info-window-admission",
    "track-info-pre-close-queue",
    "track-info-post-close-queue",
    "track-info-dismissal",
)


def record_track_phase(label):
    if label not in PHASES:
        raise ValueError("Unknown Track Info phase")
    pending = Path("/state/failure-phase.pending")
    pending.write_text(label + "\n", encoding="ascii")
    pending.replace("/state/failure-phase")
