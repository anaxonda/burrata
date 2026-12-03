"""Validate exact, independently collected C writer and B reader runtime evidence."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import re

from contract import HERE, json_identity, require, verify_candidates, verify_hydration_tracks


def digest(data):
    return sha256(data).hexdigest()


def bounded(path, cap):
    with path.open("rb") as stream:
        data = stream.read(cap + 1)
    require(0 < len(data) <= cap, f"Missing or oversized evidence: {path.name}")
    return data


def verify(root):
    pins = json.loads((HERE / "runtime-pins.json").read_text())
    results = {}
    for side, pin in pins["sides"].items():
        receipt = json.loads(bounded(root / f"{side}-command.json", 16_384))
        log = bounded(root / f"{side}-runtime.log", 2 * 1024 * 1024)
        payload = bounded(root / f"{side}-runtime.json", 131_072)
        for key in ("commit", "tree", "argv", "overlayFileSha256", "modelsSha256", "patchSha256"):
            require(receipt.get(key) == pin[key], f"{side}: source, overlay or argv mismatch")
        require(receipt.get("fixtureSha256") == pins["fixtures"], f"{side}: input fixtures differ")
        require(type(receipt.get("exitCode")) is int and receipt["exitCode"] == 0
                and receipt.get("logSha256") == digest(log) and receipt.get("payloadSha256") == digest(payload),
                f"{side}: missing successful hash-bound execution")
        pattern = rf"(?m)^test {re.escape(pin['test'])} \.\.\. (.+)$"
        require(re.findall(pattern, log.decode()) == ["ok"]
                and len(re.findall(r"(?m)^test result: ok\. 1 passed; 0 failed;", log.decode())) == 1,
                f"{side}: exact Rust test did not pass once")
        if side == "b":
            require(receipt.get("cPayloadSha256") == results["c_sha"], "B did not consume the pinned C payload")
        results[side], results[side + "_sha"] = json.loads(payload), digest(payload)
    c, b = results["c"], results["b"]
    verify_candidates(c["candidates"], b["fromRaw"], b["fromC"])
    hydration = verify_hydration_tracks(c["hydrationTracks"], b["hydrationTracks"], b["hydrationFromC"])
    checkpoint = c["checkpoint"]
    queue, session = checkpoint["queue"], checkpoint["session"]
    tracks = queue["tracks"]
    require(queue["entryIds"] == ["fixture-first", "fixture-second"] and session["currentEntryId"] == "fixture-second"
            and session["index"] == 1 and session["queueRevision"] == queue["queueRevision"] == 7
            and session["position"] == 3.5 and "tracks" not in session, "Unexpected split checkpoint")
    baseline = json.loads((HERE / "step-b-chapter-checkpoint.json").read_text())
    original = baseline["settings"]["nativePlaybackQueue.v1"]["tracks"]
    selected = baseline["expectedAfterSelectedHydration"]["selectedTrack"]
    require(len(tracks) == 2 and tracks[0]["id"] == tracks[1]["id"] == original[0]["id"]
            and "playbackRange" not in tracks[0] and tracks[0]["durationSeconds"] == original[0]["durationSeconds"]
            and tracks[1]["playbackRange"] == selected["playbackRange"]
            and tracks[1]["durationSeconds"] == selected["durationSeconds"], "Occurrence range or duration mismatch")
    for i, track in enumerate(tracks):
        for field in ("dateAdded", "provenance"):
            require(json_identity(track[field], original[i][field]), f"Opaque {field} mismatch")
    require(b["checkpoint"] == {"entry": "fixture-second", "revision": 7, "position": 3.5,
                                 "status": "paused", "tracks": tracks}, "B restore mismatch")
    require(b["duplicateError"] == "Saved playback occurrence IDs must be unique and match the queue"
            and b["revisionError"] == "Saved playback queue and session revisions do not match",
            "B checkpoint negative was not observed")
    return {"writer": pins["sides"]["c"]["commit"], "reader": pins["sides"]["b"]["commit"],
            "cPayloadSha256": results["c_sha"], "bPayloadSha256": results["b_sha"],
            "verifiedRustReceipts": 2, "hydrationTracks": hydration}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("runtime_evidence", type=Path)
    args = parser.parse_args()
    try:
        print(json.dumps(verify(args.runtime_evidence), indent=2))
    except (ValueError, OSError, KeyError, TypeError) as error:
        parser.exit(1, f"Runtime evidence held: {error}\n")
