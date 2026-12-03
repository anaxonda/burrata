"""Create one inert history row only in the freshly seeded private fixture."""
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import stat
import sys

PROFILE = Path("state/data/org.burrata.discovery")
DATABASE = "playback-history.sqlite"
FIXTURE = {"sessionId": "synthetic-navigation-history-01", "playedAt": "2026-01-01T12:00:00Z",
           "title": "Synthetic navigation history track"}


def seed(stage, config, root):
    pin = config.get("actors", {}).get("historyTiming")
    if pin is None:
        return
    raw = (root / "routes/history.fixture.json").read_bytes()
    reviewed = json.loads((root / "history-actor-pin.json").read_bytes())["historyTiming"]
    if pin != reviewed or hashlib.sha256(raw).hexdigest() != pin["fixtureSha256"] or json.loads(raw) != FIXTURE:
        raise ValueError("History seed fixture identity")
    profile = stage / PROFILE
    for directory in (stage, *[stage / part for part in reversed(PROFILE.parents) if part != Path(".")], profile):
        info = directory.lstat()
        if (directory.resolve(strict=True) != directory or info.st_uid != os.getuid()
                or not stat.S_ISDIR(info.st_mode) or stat.S_IMODE(info.st_mode) != 0o700):
            raise ValueError("History private stage identity")
    key = hashlib.sha256(b"burrata:synthetic-navigation-history-01").hexdigest()
    identifier = "local:" + key
    track = {"id": identifier, "provider": "local", "providerId": key, "sourceUrl": identifier,
             "title": FIXTURE["title"], "artist": "Synthetic navigation history artist",
             "durationSeconds": 1, "remixers": [], "favorite": False, "provenance": {}}
    database = profile / DATABASE
    os.close(os.open(database, os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_WRONLY, 0o600))
    with closing(sqlite3.connect(database.as_uri() + "?mode=rw", uri=True)) as db, db:
        db.execute("BEGIN IMMEDIATE")
        db.execute("""CREATE TABLE playback_history (
                      session_id TEXT PRIMARY KEY NOT NULL, played_at TEXT NOT NULL,
                      provider TEXT NOT NULL, track_json TEXT NOT NULL, chapter_json TEXT)""")
        db.execute("INSERT INTO playback_history VALUES(?,?,?,?,NULL)",
                   (FIXTURE["sessionId"], FIXTURE["playedAt"], "local", json.dumps(track)))


if __name__ == "__main__":
    seed(Path(sys.argv[1]).resolve(strict=True), json.loads(Path(sys.argv[2]).read_bytes()),
         Path(__file__).resolve().parent)
