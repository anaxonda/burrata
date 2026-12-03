"""Inert proof of the held startup-gate evidence contract."""
from dataclasses import dataclass
from pathlib import Path
import subprocess

MESSAGES = {
    "Starting Burrata…": "hydration-pending",
    "Restoring saved playback…": "native-restore-pending",
    "Imported interface preferences could not be saved. They remain queued; check available app storage and retry.": "hydration-preferences-refused",
    "Could not finish restoring saved playback. Retry to continue.": "hydration-playback-refused",
    "Could not finish restoring saved playback. Your saved session is retained.": "native-restore-refused",
}
MAX_MESSAGE_CHARS = max(map(len, MESSAGES))
MAX_MATCHES = 1


@dataclass(frozen=True)
class Candidate:
    """A bounded sample from the fixed role and verified app scope."""
    owned: bool
    showing: bool
    role: str
    text: str


def project(candidates, *, scan_complete):
    """Emit only one fixed gate or unavailable. Absence does not prove readiness."""
    if scan_complete is not True or len(candidates) != MAX_MATCHES:
        return "unavailable"
    node, = candidates
    if (node.owned is not True or node.showing is not True
            or node.role not in ("status", "alert") or type(node.text) is not str
            or len(node.text) > MAX_MESSAGE_CHARS):
        return "unavailable"
    return MESSAGES.get(node.text, "unavailable")


def verify():
    repo = Path(__file__).resolve().parent / "repo"
    source = subprocess.check_output([
        "git", "-C", repo, "show",
        "292e800c8672ed01dc7e41a422a6d6350efeb17c:src/App.svelte",
    ], text=True)
    assert all(text in source for text in MESSAGES)
    for message, state in MESSAGES.items():
        node = Candidate(True, True, "status", message)
        assert project([node], scan_complete=True) == state
        assert project([node], scan_complete=False) == "unavailable"
        assert project([Candidate(False, True, "status", message)], scan_complete=True) == "unavailable"
        assert project([Candidate(True, False, "status", message)], scan_complete=True) == "unavailable"
        assert project([Candidate(True, True, "heading", message)], scan_complete=True) == "unavailable"
        assert project([node, node], scan_complete=True) == "unavailable"
    assert project([], scan_complete=True) == "unavailable"
    assert project([Candidate(True, True, "alert", "x" * (MAX_MESSAGE_CHARS + 1))], scan_complete=True) == "unavailable"
    print("Five pinned startup projections and 27 negative controls passed")


if __name__ == "__main__":
    verify()
