"""Bounded read-only readiness after one owned B menu activation."""
from time import monotonic, sleep

from track_b_post_action_projection import project

PHASES = ("track-info-b-activated", "track-info-b-root", "track-info-b-panel",
          "track-info-b-projection", "track-info-b-stale", "track-info-b-file",
          "track-info-b-queue", "track-info-b-ready", "track-info-b-post-focus")
MAX_SAMPLES = 4
SECONDS = 3.0


def readiness(*, verify_root, find_panels, verify_node, atspi, stale,
              playback, before, record, now=monotonic, pause=sleep):
    deadline = now() + SECONDS
    flags = dict.fromkeys(("rootVerified", "panelUnique", "panelOwned", "bCurrentFile",
                           "staleAClear", "queueUnchanged"), False)

    def sample():
        record("track-info-b-root")
        if now() >= deadline:
            return False
        verify_root()
        if now() >= deadline:
            return False
        flags["rootVerified"] = True
        record("track-info-b-panel")
        panels = find_panels(deadline)
        if now() >= deadline:
            return False
        if len(panels) > 1:
            raise ValueError("ambiguous owned B panel")
        if not panels:
            return False
        flags["panelUnique"] = True
        record("track-info-b-projection")

        def verify(node):
            if now() >= deadline:
                raise TimeoutError("B observation deadline")
            verify_node(node)

        panel, = panels
        verify(panel)
        flags["panelOwned"] = True
        proof = project(panel, verify, atspi)
        flags["bCurrentFile"] = proof["newControlInCurrentSection"] is True
        flags["staleAClear"] = all(proof[key] is False for key in stale)
        if not flags["staleAClear"]:
            record("track-info-b-stale")
            return False
        if not flags["bCurrentFile"]:
            record("track-info-b-file")
            return False
        record("track-info-b-queue")
        remaining = deadline - now()
        if remaining <= 0 or playback(timeout=remaining) != before or now() >= deadline:
            raise ValueError("B queue or deadline unverified")
        flags["queueUnchanged"] = True
        record("track-info-b-ready")
        return True

    for index in range(MAX_SAMPLES):
        if index and now() >= deadline:
            break
        flags = dict.fromkeys(flags, False)
        if sample():
            return flags
        if index + 1 < MAX_SAMPLES:
            pause(min(.1, max(0, deadline - now())))
    return flags
