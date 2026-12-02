"""Publish one typed result after the reviewed wrapper proves outer teardown."""
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from exact_b_xwayland_boundary import validate_verdict
from verify_private_output import unique_fields


def finalize(report):
    for key in ("passed", "appReaped", "allOwnedServicesReaped", "privateSocketsRemoved", "loopbackOnly"):
        if report.get(key) is not True:
            raise ValueError("Inner runtime or teardown unverified")
    tracks = report["trackInfo"]
    if tracks.get("readOnlyMcpReaped") is not True:
        raise ValueError("Read helper teardown unverified")
    candidate = tracks["panelEvidence"]
    if "ownedTeardown" in candidate:
        raise ValueError("Inner report cannot attest outer teardown")
    result = {**candidate, "ownedTeardown": True}
    if not validate_verdict(result) or result["panelBTitleShowing"] is not True:
        raise ValueError("Exact B acceptance unverified")
    return result


if __name__ == "__main__":
    # Only the wrapper calls this after confirmed unit collection and stage removal.
    raw = sys.stdin.buffer.read(4097)
    if not 0 < len(raw) <= 4096:
        raise SystemExit("Private receipt size invalid")
    try:
        result = finalize(json.loads(raw, object_pairs_hook=unique_fields))
    except (TypeError, ValueError, KeyError, AttributeError):
        raise SystemExit("Private receipt rejected") from None
    print(json.dumps(result, separators=(",", ":")))
