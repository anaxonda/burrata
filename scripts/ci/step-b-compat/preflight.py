"""Typed checkpoint and reader observation checks for the exact chapter fixture."""

WRITER = "e26703b194c6b28a04cdb8edf01fc36f49db3300"
READER = "af5a4111e0367b849a20da563b0ec495a71e9ea8"
QUEUE = "nativePlaybackQueue.v1"
SESSION = "nativePlaybackSession.v1"
FAILURE = "Saved playback state could not be restored"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def checkpoint_projection(checkpoint):
    queue, session = checkpoint["queue"], checkpoint["session"]
    require(queue["entryIds"] == ["fixture-first", "fixture-second"], "Occurrence order")
    require(session["currentEntryId"] == "fixture-second" and session["index"] == 1, "Selected occurrence")
    require(queue["queueRevision"] == session["queueRevision"] == 7 and session["position"] == 3.5,
            "Paired revision or position")
    first, selected = queue["tracks"]
    require(first["id"] == selected["id"] == "chapter:fixture", "Repeated recording")
    require("playbackRange" not in first and first["durationSeconds"] == 99, "Unselected occurrence changed")
    chapter = selected["playbackRange"]
    require(chapter["parentTrackId"] == "local:fixture-parent" and chapter["chapterId"] == "chapter-2"
            and chapter["startTime"] == 10 and chapter["endTime"] == 20
            and selected["durationSeconds"] == 10, "Hydrated range or duration")
    for row in (first, selected):
        require(row["provenance"]["other"] == ["retained", 42], "Opaque provenance")
    return queue, session


def duplicate_negative(checkpoint):
    queue, session = checkpoint_projection(checkpoint)
    return {"queue": {**queue, "entryIds": [queue["entryIds"][1]] * 2}, "session": dict(session)}


def verify_observations(checkpoint, positive, negative):
    queue, session = checkpoint_projection(checkpoint)
    require(positive["status"] == "paused" and positive["currentIndex"] == 1
            and positive["entryId"] == session["currentEntryId"] and positive["position"] == 3.5
            and positive["queueRevision"] == 7 and positive["queueEntryIds"] == queue["entryIds"],
            "A positive restore mismatch")
    require(positive["queue"] == queue["tracks"] and positive["track"] == queue["tracks"][1],
            "A positive track/range/provenance mismatch")
    require(negative["playerMessage"] == FAILURE and negative["status"] == "idle"
            and negative["currentIndex"] == -1 and negative["entryId"] is None
            and negative["queueTotal"] == 0 and negative["queueEntryIds"] == [],
            "A did not reject the duplicate occurrence checkpoint")
