"""Append the disjoint 19-row local playlist control before private startup."""
from contextlib import closing
from hashlib import sha256
import json
import os
from pathlib import Path
import sqlite3
import stat
import sys

HERE = Path(__file__).resolve().parent
PROFILE = "state/data/org.burrata.discovery/burrata.sqlite"


def append(stage, config):
    spec = config.get("actors", {}).get("playlistControl")
    if spec is None:
        return
    expected = json.loads((HERE / "playlist-control-actor-pin.json").read_text())["playlistControl"]
    if spec != expected:
        raise ValueError("Playlist control actor pin")
    data = (HERE / "routes/playlist-control.fixture.json").read_bytes()
    if sha256(data).hexdigest() != spec["fixtureSha256"]:
        raise ValueError("Playlist control fixture pin")
    fixture = json.loads(data)
    collection = fixture["collectionId"]
    titles = fixture["titles"]
    if len(titles) != 19 or len(set(titles)) != 19:
        raise ValueError("Playlist control row count")
    db_path = stage / PROFILE
    info = db_path.lstat()
    if (db_path.resolve(strict=True) != db_path or not stat.S_ISREG(info.st_mode)
            or info.st_nlink != 1 or info.st_uid != os.getuid() or stat.S_IMODE(info.st_mode) != 0o600):
        raise ValueError("Playlist control profile identity")
    with closing(sqlite3.connect(db_path.as_uri() + "?mode=rw", uri=True)) as db, db:
        db.execute("PRAGMA foreign_keys=ON")
        db.execute("BEGIN IMMEDIATE")
        if db.execute("PRAGMA user_version").fetchone() != (4,):
            raise ValueError("Playlist control prelaunch schema")
        db.execute("INSERT INTO collections VALUES(?,?)", (collection, "Synthetic scroll control"))
        db.execute("INSERT INTO playlist_ordered_collections VALUES(?)", (collection,))
        for position, title in enumerate(titles):
            row = f"synthetic-scroll-control-{position + 1:02d}"
            artist = "Synthetic Classical Artist"
            data = dict(id=row, provider="local", providerId=row, title=title, artist=artist,
                        sourceUrl="", durationSeconds=270 + position, favorite=False, provenance={})
            db.execute("INSERT INTO works VALUES(?,?,?)", (row, title, artist))
            db.execute("INSERT INTO recordings(id,work_id) VALUES(?,?)", (row, row))
            db.execute("INSERT INTO catalog_listings VALUES(?,?,?,?,?,?,?)",
                       (row, "local", row, row, "", json.dumps(data), "2026-01-01T00:00:00Z"))
            db.execute("INSERT INTO collection_members VALUES(?,?,?)", (collection, row, position))
            db.execute("INSERT INTO playlist_ordered_entries VALUES(?,?,?)", (collection, position, row))
        if db.execute("PRAGMA foreign_key_check").fetchone() is not None:
            raise ValueError("Playlist control check failed")


if __name__ == "__main__":
    append(Path(sys.argv[1]), json.loads(Path(sys.argv[2]).read_text()))
