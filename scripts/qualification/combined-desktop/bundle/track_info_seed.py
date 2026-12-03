"""Append only the reviewed synthetic Track Info rows to the combined fixture."""
from contextlib import closing
import json
import os
from pathlib import Path
import sqlite3
import stat
import tempfile

from observe import load_driver

SEED_SHA256 = "f1185266459e5256c5492e91abbcc7b49305143fcdbabb52cfd84dff55aa0e71"
TABLES = {
    "works": "id,title,artist",
    "recordings": "id,work_id,version,favorite,disposition,manual_metadata",
    "catalog_listings": "id,provider,provider_id,recording_id,source_url,metadata,updated_at",
    "collections": "id,name",
    "collection_members": "collection_id,recording_id,position",
    "local_assets": "id,recording_id,path,hash,payload",
}


def append(stage, recipe, expected_fixture=None):
    seed = load_driver(recipe, SEED_SHA256)
    if stage.resolve(strict=True) != stage or not stage.is_dir() or stage.stat().st_uid != os.getuid():
        raise ValueError("Invalid combined synthetic stage")
    destination = stage / "fixture/track-info"
    profile = stage / "state/data/org.burrata.discovery/burrata.sqlite"
    if destination.exists() or profile.is_symlink() or not profile.is_file():
        raise ValueError("Combined fixture is not fresh")
    with tempfile.TemporaryDirectory(prefix="track-info-seed-", dir=stage) as tmp:
        root = seed.seed(Path(tmp), Path("/fixture/track-info"))
        music = root / "music"
        try:
            with closing(sqlite3.connect(profile)) as db:
                db.execute("PRAGMA foreign_keys=ON")
                db.execute("ATTACH DATABASE ? AS seeded", (str(root / "profile/burrata.sqlite"),))
                db.execute("BEGIN IMMEDIATE")
                try:
                    if db.execute("PRAGMA main.user_version").fetchone() != (4,):
                        raise ValueError("Unexpected prelaunch combined schema")
                    for table, columns in TABLES.items():
                        db.execute(f"INSERT INTO main.{table}({columns}) SELECT {columns} FROM seeded.{table}")
                    if db.execute("PRAGMA main.foreign_key_check").fetchone():
                        raise ValueError("Combined fixture referential integrity")
                    rows = []
                    collection = seed.COLLECTION
                    for track_id, title in db.execute(
                        "SELECT l.id,json_extract(l.metadata,'$.title') FROM collection_members c "
                        "JOIN catalog_listings l ON l.recording_id=c.recording_id "
                        "WHERE c.collection_id=? ORDER BY c.position", (collection,)
                    ):
                        files = [dict(zip(("id", "recordingId", "path", "hash"), row)) for row in db.execute(
                            "SELECT id,recording_id,path,hash FROM local_assets WHERE recording_id=? ORDER BY id",
                            (track_id,),
                        )]
                        rows.append({"id": track_id, "title": title, "files": files})
                    raw = (json.dumps({"collectionId": collection, "tracks": rows}, sort_keys=True) + "\n").encode()
                    if expected_fixture is not None and raw != expected_fixture:
                        raise ValueError("Combined Track Info fixture provenance")
                    music.rename(destination)
                    db.commit()
                except Exception:
                    db.rollback()
                    raise
        finally:
            if music.exists():
                (music / "denied").chmod(0o700)
    return raw


def cleanup_access(stage):
    denied = stage / "fixture/track-info/denied"
    if not denied.exists():
        return
    info = denied.lstat()
    if (denied.resolve(strict=True) != denied or not stat.S_ISDIR(info.st_mode)
            or info.st_uid != os.getuid()):
        raise ValueError("Foreign Track Info synthetic path")
    denied.chmod(0o700)


if __name__ == "__main__":
    import sys
    action, stage, *options = sys.argv[1:]
    stage = Path(stage)
    if action == "cleanup" and not options:
        cleanup_access(stage)
    elif action == "append" and len(options) == 1:
        spec = json.loads(Path(options[0]).read_text()).get("actors", {}).get("trackInfo")
        if spec is not None:
            here = Path(__file__).resolve().parent
            from hashlib import sha256
            for field, filename, digest_key in (("module", "track_info_lane.py", "sha256"),
                                                ("fixture", "track-info-combined.fixture.json", "fixtureSha256")):
                if spec[field] != filename or sha256((here / "routes" / filename).read_bytes()).hexdigest() != spec[digest_key]:
                    raise ValueError("Unreviewed combined Track Info fixture")
            fixture = (here / "routes/track-info-combined.fixture.json").read_bytes()
            append(stage, here / "track-info-recipe/prepare.py", fixture)
    else:
        raise ValueError("Track Info seed operation")
