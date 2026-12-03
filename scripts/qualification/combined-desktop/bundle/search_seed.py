"""Stage the exact offline Search album in a disposable schema-4 profile."""
from contextlib import closing
from datetime import datetime, timedelta, timezone
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import stat
import sys

HERE = Path(__file__).resolve().parent
PROFILE = "state/data/org.burrata.discovery/burrata.sqlite"


def cache_entries(fixture):
    artist = fixture["catalogArtist"]["id"]
    release = fixture["catalogRelease"]["id"]
    credit = [{"name": "Synthetic Search artist", "artist": {"id": artist, "name": "Synthetic Search artist"}}]
    track = {"number": "1", "position": 1, "length": 120000, "title": "Synthetic Search album track",
             "recording": {"id": "e2f0e915-4a42-49f0-94da-d324bfbd4b03", "artist-credit": credit}}
    edition = {"id": release, "title": fixture["albumTitle"], "artist-credit": credit,
               "date": "2026-01-01", "media": [{"position": 1, "track-count": 1, "tracks": [track]}]}
    return (
        ("artists.discography.musicbrainz.v2", f"{artist}:0", {"release-groups": [], "release-group-count": 0}),
        ("artists.releases.musicbrainz.v2", f"{artist}:0", {"releases": [edition], "release-count": 1}),
        ("artists.release-tracks.musicbrainz", release, edition),
    )


def append(stage, config):
    spec = config.get("actors", {}).get("search")
    if spec is None:
        return
    if spec != json.loads((HERE / "search-actor-pin.json").read_text())["search"]:
        raise ValueError("Search actor pin mismatch")
    raw = (HERE / "routes/search.fixture.json").read_bytes()
    if hashlib.sha256(raw).hexdigest() != spec["fixtureSha256"]:
        raise ValueError("Search fixture digest mismatch")
    profile = stage / PROFILE
    info = profile.lstat()
    if (profile.resolve(strict=True) != profile or not stat.S_ISREG(info.st_mode)
            or info.st_uid != os.getuid() or info.st_nlink != 1 or stat.S_IMODE(info.st_mode) != 0o600):
        raise ValueError("Invalid Search fixture profile identity")
    expiry = (datetime.now(timezone.utc) + timedelta(days=1)).isoformat()
    with closing(sqlite3.connect(profile.as_uri() + "?mode=rw", uri=True)) as db, db:
        db.execute("BEGIN IMMEDIATE")
        if db.execute("PRAGMA user_version").fetchone() != (4,):
            raise ValueError("Expected schema 4 before Search cache staging")
        db.executemany("INSERT INTO provider_cache(namespace,key,payload,expires_at) VALUES(?,?,?,?)",
                       [(ns, key, json.dumps(payload), expiry) for ns,key,payload in cache_entries(json.loads(raw))])


if __name__ == "__main__":
    append(Path(sys.argv[1]), json.loads(Path(sys.argv[2]).read_text()))
