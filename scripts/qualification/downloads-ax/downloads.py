"""Read-only Downloads verification and the separate UI order contract."""
import os
from pathlib import Path
import time

MUSIC = Path("/fixture/downloads")
ZULU = "Zulu synthetic saved"
ALPHA = "Alpha synthetic retry"
TOOLS = {"playback_state", "download_jobs"}


def playback(client):
    state = client.call("playback_state", {"offset": 0, "limit": 4}, timeout=8)
    assert state["status"] in {"idle", "paused"} and state.get("paused", True) is True
    assert state.get("trackId") is None and state["queueTotal"] == 0
    assert state["queue"] == state["queueEntryIds"] == []
    return {key: state.get(key) for key in
            ("trackId", "paused", "status", "position", "generation", "seekSerial",
             "queue", "queueTotal", "queueEntryIds", "queueRevision", "entryId")}


def jobs(client):
    page = client.call("download_jobs", {"offset": 0, "limit": 4}, timeout=8)
    assert page["total"] == len(page["items"]) and page["hasMore"] is False
    expected_ids = {ALPHA: "synthetic-download-job-downloading", ZULU: "synthetic-download-job-completed"}
    for row in page["items"]:
        assert row["id"] == expected_ids[row["track"]["title"]]
    return [(row["track"]["title"], row["state"], row["progress"]) for row in page["items"]]


def request_insert():
    runtime = Path("/state/runtime")
    path = runtime / "downloads-insert-ready"
    temp = path.with_suffix(".pending")
    with os.fdopen(os.open(temp, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600), "wb") as stream:
        stream.write(b"exact-listener-and-idle-queue\n")
    temp.replace(path)
    reply = runtime / "downloads-insert-result"
    until = time.monotonic() + 8
    while time.monotonic() < until and not reply.is_file():
        time.sleep(.05)
    assert reply.read_bytes() == b"inserted\n"


def qualify(client, ui=None):
    before = playback(client)
    assert jobs(client) == [(ZULU, "completed", 100)]
    request_insert()
    assert jobs(client) == [(ALPHA, "downloading", 37), (ZULU, "completed", 100)]
    assert playback(client) == before
    evidence = {"singleGuardedInsert": True, "completedAnd37PercentJobsMatched": True,
                "queueUnchangedAfterInsert": True, "uiEvidence": "pending-private-actor-review"}
    if ui is not None:
        check_ui(ui)
        assert playback(client) == before
        evidence["uiEvidence"] = "harmless-ui-contract"
        evidence["queueUnchangedAfterUiContract"] = True
    return evidence


def check_ui(actor):
    actor.open_saved_downloads()
    actor.choose("Sort tracks", "Original order")
    actor.require_rows("Recordings", [(ZULU, "Downloaded"), (ALPHA, "Not available")])
    actor.choose("Sort tracks", "Title")
    actor.require_rows("Recordings", [(ALPHA, "Not available"), (ZULU, "Downloaded")])
    actor.choose("Sort tracks", "Original order")
    actor.require_rows("Recordings", [(ZULU, "Downloaded"), (ALPHA, "Not available")])
    actor.activate("Open download activity")
    actor.activate("View all downloads")
    actor.activate("Refresh queue")
    actor.choose("Sort download jobs", "Original order")
    actor.choose("Download sort direction", "Ascending")
    actor.require_rows("Download job rows", [(ALPHA, "Downloading · 37%"), (ZULU, "Saved to library")])
    actor.choose("Sort download jobs", "Title")
    actor.choose("Download sort direction", "Descending")
    actor.require_rows("Download job rows", [(ZULU, "Saved to library"), (ALPHA, "Downloading · 37%")])
