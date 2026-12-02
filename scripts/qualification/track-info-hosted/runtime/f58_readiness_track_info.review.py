"""Private read-only Track Info fixture adapter and panel contract."""
from contextlib import closing
import errno
import hashlib
import json
from pathlib import Path
import sqlite3
import stat

MUSIC = Path("/fixture/track-info")
COLLECTION = "9b1ab49a-f108-4b65-ae21-39ba45287752"
UNKNOWN = "local:" + "0" * 64
TOOLS = {"get_track", "list_track_files", "playback_state"}
PANEL = (
    ("Actions for Synthetic Track Info A", "Track information"),
    ("Actions for Synthetic Track Info B", "Track information"),
    ("Close playing track information",),
)
GROUPS = (
    ("a", "Synthetic Track Info A", ("current.wav", "historical.wav", "denied/unverified.wav")),
    ("b", "Synthetic Track Info B", ("control.wav",)),
)


def presence(path):
    try:
        mode = path.stat().st_mode
    except OSError as error:
        assert error.errno in {errno.ENOENT, errno.EACCES}
        return "missing" if error.errno == errno.ENOENT else "unverified"
    assert stat.S_ISREG(mode)
    return "present"


def expected(profile):
    tracks = []
    manifest = json.loads(Path("/input/track-seed/mcp-expectations.json").read_text())
    assert manifest["sourceCommit"] == "292e800c8672ed01dc7e41a422a6d6350efeb17c"
    assert manifest["collectionId"] == COLLECTION and manifest["unknownTrackId"] == UNKNOWN
    assert len(manifest["tracks"]) == len(GROUPS)
    database = profile / "burrata.sqlite"
    with closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True)) as db:
        assert db.execute("PRAGMA integrity_check").fetchone() == ("ok",)
        for (group, title, names), pinned in zip(GROUPS, manifest["tracks"], strict=True):
            track_id = "local:" + hashlib.sha256((MUSIC / names[0]).read_bytes()).hexdigest()
            assert (track_id, title) == (pinned["trackId"], pinned["title"])
            rows = {}
            for number, (name, pinned_row) in enumerate(zip(names, pinned["rows"], strict=True), 1):
                asset_id = f"fixture-asset-{group}-{number}"
                record, path, digest = db.execute(
                    "SELECT recording_id,path,hash FROM local_assets WHERE id=?", (asset_id,)).fetchone()
                assert record == track_id and path == str(MUSIC / name)
                assert (asset_id, record, path, digest) == (pinned_row["id"], pinned_row["recordingId"],
                                                            pinned_row["path"], pinned_row["hash"])
                assert presence(MUSIC / name) == pinned_row["stat"]
                rows[asset_id] = (record, path, digest)
            tracks.append((track_id, title, rows))
        assert db.execute("SELECT count(*) FROM local_assets").fetchone() == (4,)
        assert db.execute("SELECT recording_id FROM collection_members WHERE collection_id=? ORDER BY position",
                          (COLLECTION,)).fetchall() == [(track_id,) for track_id, _, _ in tracks]
    return tracks


# These fields have no serde defaults in f58bf0b Settings. The importer
# intentionally builds a small seed; fill only its disposable application row.
STARTUP_DEFAULTS = {"previewDelayMs": 250, "theme": "dark", "ytDlpPath": "",
                    "ffmpegPath": "", "ffprobePath": "", "jsRuntimePath": ""}


def prepare_startup(profile):
    with closing(sqlite3.connect(profile / "burrata.sqlite")) as db, db:
        raw, = db.execute("SELECT value FROM settings WHERE key='application'").fetchone()
        settings = json.loads(raw)
        assert settings["musicDirectory"] == str(MUSIC) and settings["autoPreview"] is False
        assert settings["streamingFallbackEnabled"] is False
        assert settings["playlistMirroringEnabled"] is False
        assert settings["backgroundSourcePreparation"] is False
        settings = {**STARTUP_DEFAULTS, **settings}
        assert type(settings["previewDelayMs"]) is int and 0 <= settings["previewDelayMs"] <= 2**32 - 1
        assert all(type(settings[key]) is str for key in STARTUP_DEFAULTS if key != "previewDelayMs")
        db.execute("UPDATE settings SET value=? WHERE key='application'", (json.dumps(settings),))


def check_rows(rows, track_id, expected_rows):
    assert isinstance(rows, list) and len(rows) == len(expected_rows)
    matched = {}
    for row in rows:
        asset = row["id"]
        assert asset not in matched and row["track"]["id"] == track_id
        matched[asset] = (row["recordingId"], row["path"], row["hash"])
    assert matched == expected_rows


def playback(client, timeout=8):
    state = client.call("playback_state", {"offset": 0, "limit": 4}, timeout=timeout)
    assert state.get("status") in {"idle", "paused"}
    assert state.get("paused") is True or (state["status"] == "idle" and "paused" not in state)
    assert state.get("trackId") is None
    assert state["queue"] == [] and state["queueTotal"] == 0 and state["queueEntryIds"] == []
    return {key: state.get(key) for key in
            ("trackId", "generation", "seekSerial", "position", "status", "paused",
             "queue", "queueTotal", "queueRevision", "queueEntryIds", "entryId")}


def qualify(client, tracks):
    before = playback(client)
    for track_id, title, rows in tracks:
        track = client.call("get_track", {"trackId": track_id}, timeout=8)["track"]
        assert (track["id"], track["title"], track["provider"]) == (track_id, title, "local")
        check_rows(client.call("list_track_files", {"trackId": track_id}, timeout=8), track_id, rows)
    assert client.call("list_track_files", {"trackId": UNKNOWN}, timeout=8) == []
    assert before == playback(client)
    return {"fixtureRowsAuthenticated": True, "trackAFileCount": len(tracks[0][2]),
            "trackBFileCount": len(tracks[1][2]), "unknownTrackEmpty": True,
            "fixtureStatClassesConfirmed": True, "playbackAndQueueUnchanged": True,
            "panelEvidence": "pending-reviewed-private-input"}


def panel_sequence(actor):
    """Pin ordinary named actions and observations for a later private actor."""
    before = actor.playback_snapshot()
    panel_actions(actor)
    assert actor.playback_snapshot() == before


def panel_actions(actor):
    actor.navigate_collection(COLLECTION)
    actor.activate(PANEL[0][0])
    actor.activate(PANEL[0][1])
    actor.require_panel("Synthetic Track Info A", {
        "Files on this device": {"current.wav"},
        "Previously downloaded files": {"historical.wav"},
    }, "Could not check 1 file on this device.", absent={"control.wav", "unverified.wav"})
    actor.activate(PANEL[1][0])
    actor.activate(PANEL[1][1])
    actor.require_panel("Synthetic Track Info B", {"Files on this device": {"control.wav"}},
                        None, absent={"current.wav", "historical.wav", "unverified.wav"})
    actor.activate(PANEL[2][0])
    actor.require_panel_closed()
