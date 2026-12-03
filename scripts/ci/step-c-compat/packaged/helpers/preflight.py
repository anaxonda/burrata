"""Typed checkpoint and reader observation checks for the exact chapter fixture."""
import json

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


class ObservationFailure(ValueError):
    def __init__(self, labels):
        super().__init__("A-visible restore assertions failed")
        self.labels = labels


def a_visible_fixture_track(track):
    # The fixed synthetic Track has no private URL or nested file field.
    # A recursively removes localPath even when the serialized value is null.
    # Compare every remaining field and do not normalize the actual reply.
    return {key: value for key, value in track.items() if key != "localPath"}


def same_wire(actual, expected):
    try:
        return json.dumps(actual, sort_keys=True, allow_nan=False) == json.dumps(
            expected, sort_keys=True, allow_nan=False,
        )
    except (ValueError, TypeError):
        return False


def verify_observations(checkpoint, positive, negative):
    queue, session = checkpoint_projection(checkpoint)
    expected_tracks = [a_visible_fixture_track(track) for track in queue["tracks"]]
    checks = {
        "positive-occurrence": (
            positive.get("status") == "paused" and type(positive.get("currentIndex")) is int
            and positive["currentIndex"] == 1 and positive.get("entryId") == session["currentEntryId"]
            and type(positive.get("position")) in (int, float) and positive["position"] == 3.5
            and type(positive.get("queueRevision")) is int and positive["queueRevision"] == 7
            and type(positive.get("queueTotal")) is int and positive["queueTotal"] == 2
            and positive.get("queueEntryIds") == queue["entryIds"]
        ),
        "positive-queue-visible-tracks": same_wire(positive.get("queue"), expected_tracks),
        "positive-selected-visible-track": same_wire(positive.get("track"), expected_tracks[1]),
        "duplicate-rejection": negative.get("playerMessage") == FAILURE,
        "duplicate-idle-empty-fallback": (
            negative.get("status") == "idle" and type(negative.get("currentIndex")) is int
            and negative["currentIndex"] == -1 and "entryId" in negative and negative["entryId"] is None
            and type(negative.get("queueTotal")) is int and negative["queueTotal"] == 0
            and negative.get("queueEntryIds") == [] and negative.get("queue") == []
            and "track" in negative and negative["track"] is None
        ),
    }
    labels = [label for label, passed in checks.items() if not passed]
    if labels:
        raise ObservationFailure(labels)
