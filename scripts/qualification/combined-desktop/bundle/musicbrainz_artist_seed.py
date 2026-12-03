"""Append exactly two cache records for the synthetic MusicBrainz discography."""
from contextlib import closing
from datetime import datetime, timedelta, timezone
from hashlib import sha256
import json
import os
from pathlib import Path
import sqlite3
import stat
import sys

HERE = Path(__file__).resolve().parent
PROFILE = "state/data/org.burrata.discovery/burrata.sqlite"


def entries(fixture):
    artist_id = fixture["artist"]["id"]
    credit = {"name": fixture["name"], "artist": {"id": artist_id, "name": fixture["name"]}}
    albums = [{**album, "primary-type": "Album", "artist-credit": [credit]}
              for album in fixture["albums"]]
    return (
        ("artists.profile.musicbrainz", artist_id,
         {**credit["artist"], "relations": [], "aliases": [], "tags": [], "genres": []}),
        ("artists.discography.musicbrainz.v2", f"{artist_id}:0",
         {"release-groups": albums, "release-group-count": len(albums)}),
    )


def append(stage, config):
    spec = config.get("actors", {}).get("musicbrainzDiscography")
    if spec is None:
        return
    expected = json.loads((HERE / "musicbrainz-discography-actor-pin.json").read_text())
    if spec != expected["musicbrainzDiscography"]:
        raise ValueError("MusicBrainz Discography actor pin")
    raw = (HERE / "routes/musicbrainz-discography.fixture.json").read_bytes()
    if sha256(raw).hexdigest() != spec["fixtureSha256"]:
        raise ValueError("MusicBrainz Discography fixture pin")
    profile = stage / PROFILE
    info = profile.lstat()
    if (profile.resolve(strict=True) != profile or not stat.S_ISREG(info.st_mode)
            or info.st_uid != os.getuid() or info.st_nlink != 1 or stat.S_IMODE(info.st_mode) != 0o600):
        raise ValueError("MusicBrainz profile identity")
    expiry = (datetime.now(timezone.utc) + timedelta(days=1)).isoformat()
    with closing(sqlite3.connect(profile.as_uri() + "?mode=rw", uri=True)) as db, db:
        db.execute("BEGIN IMMEDIATE")
        if db.execute("PRAGMA user_version").fetchone() != (4,):
            raise ValueError("Unexpected MusicBrainz prelaunch schema")
        db.executemany("INSERT INTO provider_cache(namespace,key,payload,expires_at) VALUES(?,?,?,?)",
                       [(ns, key, json.dumps(value), expiry) for ns, key, value in entries(json.loads(raw))])


if __name__ == "__main__":
    append(Path(sys.argv[1]), json.loads(Path(sys.argv[2]).read_text()))
