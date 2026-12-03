"""Offline check of the fixed C checkpoint's public B restore projection."""
import hashlib
import json

REJECT = "Saved playback state could not be restored"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def encoded(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False).encode()


def verify(checkpoint, positive, duplicate, mixed_revision):
    queue, session = checkpoint["queue"], checkpoint["session"]
    require("tracks" not in session and queue["entryIds"] == ["fixture-first", "fixture-second"]
            and session["currentEntryId"] == "fixture-second" and session["index"] == 1
            and session["position"] == 3.5 and queue["queueRevision"] == session["queueRevision"] == 7,
            "checkpoint-identity")
    tracks = queue["tracks"]
    require(len(tracks) == 2 and tracks[0]["id"] == tracks[1]["id"] == "chapter:fixture"
            and tracks[0]["durationSeconds"] == 99 and "playbackRange" not in tracks[0]
            and tracks[1]["durationSeconds"] == 10 and tracks[1]["playbackRange"]["startTime"] == 10
            and tracks[1]["playbackRange"]["endTime"] == 20,
            "checkpoint-occurrence-and-range")
    require(all(track["provenance"]["other"] == ["retained", 42] for track in tracks), "checkpoint-provenance")
    # The exact synthetic checkpoint has no nested file fields or private URLs.
    # B removes top-level localPath even when null. Compare every other field.
    visible = [{key: value for key, value in track.items() if key != "localPath"} for track in tracks]
    require(positive["status"] == "paused" and type(positive["currentIndex"]) is int
            and positive["currentIndex"] == 1 and positive["entryId"] == "fixture-second"
            and positive["position"] == 3.5 and type(positive["queueRevision"]) is int
            and positive["queueRevision"] == 7 and positive["queueEntryIds"] == queue["entryIds"]
            and type(positive["queueTotal"]) is int and positive["queueTotal"] == 2,
            "positive-occurrence")
    require(encoded(positive["queue"]) == encoded(visible), "positive-visible-queue")
    require(encoded(positive["track"]) == encoded(visible[1]), "positive-visible-selected-track")
    for case, reading in (("duplicate", duplicate), ("mixed-revision", mixed_revision)):
        require(reading["playerMessage"] == REJECT, case + "-explicit-rejection")
        require(reading["status"] == "idle" and type(reading["currentIndex"]) is int
                and reading["currentIndex"] == -1 and reading["entryId"] is None
                and type(reading["queueTotal"]) is int and reading["queueTotal"] == 0 and reading["queueEntryIds"] == [] and reading["queue"] == []
                and reading["track"] is None, case + "-idle-empty-fallback")
    duplicate_seed = {"queue": {**queue, "entryIds": ["fixture-second", "fixture-second"]}, "session": session}
    mixed_seed = {"queue": queue, "session": {**session, "queueRevision": 6}}
    digests = [hashlib.sha256(encoded(value)).hexdigest() for value in (checkpoint, duplicate_seed, mixed_seed)]
    require(len(set(digests)) == 3, "seed-digests-not-distinct")
    return {"positivePublicProjectionVerified": True, "duplicateRejected": True, "mixedRevisionRejected": True,
            "expectedSeedProjectionsSha256": dict(zip(("positive", "duplicate", "mixedRevision"), digests, strict=True))}
