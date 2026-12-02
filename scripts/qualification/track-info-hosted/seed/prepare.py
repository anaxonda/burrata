"""Seed a fresh, private Track Info fixture for the pinned f58bf0b desktop."""
from contextlib import closing
import errno
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import tempfile
import wave

SOURCE = "292e800c8672ed01dc7e41a422a6d6350efeb17c"
SCHEMA_SHA = "fc7e37e5e46a8ddec1ff7e397dfa2766a51c7a17d6c123e73e17da36e6c3e71a"
COLLECTION = "9b1ab49a-f108-4b65-ae21-39ba45287752"


def wav_asset(path, amplitude):
    with wave.open(str(path), "wb") as audio:
        audio.setparams((1, 2, 8000, 0, "NONE", "not compressed"))
        audio.writeframes(int(amplitude).to_bytes(2, "little", signed=True) * 8000)
    with wave.open(str(path), "rb") as audio:
        if audio.getparams()[:4] != (1, 2, 8000, 8000):
            raise RuntimeError("synthetic WAV dimensions changed")
    payload = path.read_bytes()
    return path, hashlib.sha256(payload).hexdigest(), len(payload)


def stat_presence(path):
    try:
        result = path.stat()
    except OSError as error:
        return ("missing" if error.errno == errno.ENOENT else "unverified", errno.errorcode[error.errno])
    return ("present" if path.is_file() else "missing", None)


def seed(parent=None, runtime_music=None):
    if os.geteuid() == 0:
        raise RuntimeError("permission-denied fixture must be prepared as the non-root desktop UID")
    recipes = Path(__file__).resolve().parent
    schema = (recipes / "f58bf0b-schema.sql").read_bytes()
    if hashlib.sha256(schema).hexdigest() != SCHEMA_SHA:
        raise RuntimeError("pinned exact schema hash mismatch")
    root = Path(tempfile.mkdtemp(prefix="private-track-info-", dir=parent or recipes))
    profile, music = root / "profile", root / "music"
    runtime_music = runtime_music or music
    profile.mkdir(mode=0o700)
    music.mkdir(mode=0o700)
    blocked = music / "denied"
    blocked.mkdir(mode=0o700)

    groups = (
        ("a", "Synthetic Track Info A", (
            wav_asset(music / "current.wav", 101),
            wav_asset(music / "historical.wav", 202),
            wav_asset(blocked / "unverified.wav", 303),
        )),
        ("b", "Synthetic Track Info B", (wav_asset(music / "control.wav", 404),)),
    )
    expected = {
        "current.wav": ("present", None), "historical.wav": ("missing", "ENOENT"),
        "unverified.wav": ("unverified", "EACCES"), "control.wav": ("present", None),
    }
    recordings = []
    database = profile / "burrata.sqlite"
    with closing(sqlite3.connect(database)) as db:
        db.execute("PRAGMA foreign_keys=ON")
        db.executescript(schema.decode("utf-8"))
        with db:
            db.execute("INSERT INTO collections VALUES(?,?)", (COLLECTION, "Synthetic Track Info"))
            db.execute("INSERT INTO settings VALUES(?,?)", ("application", json.dumps({
                "musicDirectory": str(runtime_music), "autoPreview": False,
                "playlistMirroringEnabled": False, "streamingFallbackEnabled": False,
                "backgroundSourcePreparation": False,
            })))
            db.execute("INSERT INTO settings VALUES(?,?)", ("releaseSetupComplete.v1", "true"))
            for index, (label, title, files) in enumerate(groups):
                current, digest, _ = files[0]
                track_id = f"local:{digest}"
                recording_id = track_id
                work_id = f"fixture-work-{label}"
                track = dict(id=track_id, provider="local", providerId=digest, sourceUrl=track_id,
                             title=title, artist="Synthetic qualification", durationSeconds=1,
                             remixers=[], favorite=False, localPath=str(runtime_music / current.relative_to(music)), localAvailability="available",
                             assetId=f"fixture-asset-{label}-1", provenance={"codec": "wav", "synthetic": True})
                db.execute("INSERT INTO works VALUES(?,?,?)", (work_id, title, track["artist"]))
                db.execute("INSERT INTO recordings(id,work_id) VALUES(?,?)", (recording_id, work_id))
                db.execute("INSERT INTO catalog_listings VALUES(?,?,?,?,?,?,?)",
                           (track_id, "local", digest, recording_id, track_id, json.dumps(track), "2026-12-02T00:00:00Z"))
                db.execute("INSERT INTO collection_members VALUES(?,?,?)", (COLLECTION, recording_id, index + 1))
                for asset_index, (path, file_hash, size) in enumerate(files, 1):
                    asset_id = f"fixture-asset-{label}-{asset_index}"
                    runtime_path = str(runtime_music / path.relative_to(music))
                    asset = dict(id=asset_id, recordingId=recording_id, path=runtime_path, hash=file_hash,
                                 sourceCodec="wav", finalCodec="wav", sampleRate=8000, channels=1, bitDepth=16,
                                 durationSeconds=1, sizeBytes=size, processing="existing-local-file", track=track)
                    db.execute("INSERT INTO local_assets VALUES(?,?,?,?,?)",
                               (asset_id, recording_id, runtime_path, file_hash, json.dumps(asset)))
                recordings.append(dict(trackId=track_id, recordingId=recording_id, title=title,
                                       basenames=sorted(path.name for path, _, _ in files)))

        (music / "historical.wav").unlink()
        blocked.chmod(0)
        try:
            if db.execute("PRAGMA integrity_check").fetchone() != ("ok",) or db.execute("PRAGMA foreign_key_check").fetchall():
                raise RuntimeError("fixture database integrity check failed")
            result = {}
            for item in recordings:
                # This is the exact Store lookup predicate, before installed hydration and stat.
                rows = db.execute("SELECT path,hash,payload FROM local_assets WHERE recording_id="
                                  "(SELECT recording_id FROM catalog_listings WHERE id=?) ORDER BY rowid DESC",
                                  (item["trackId"],)).fetchall()
                if sorted(Path(path).name for path, _, _ in rows) != item["basenames"]:
                    raise RuntimeError("exact listing lookup did not return the expected asset family")
                for path_string, file_hash, payload in rows:
                    path = music / Path(path_string).relative_to(runtime_music)
                    presence, stat_error = stat_presence(path)
                    if (presence, stat_error) != expected[path.name] or "presence" in json.loads(payload):
                        raise RuntimeError(f"unexpected fixture stat result for {path.name}")
                    if presence == "present" and hashlib.sha256(path.read_bytes()).hexdigest() != file_hash:
                        raise RuntimeError("fixture bytes changed")
                    result[path.name] = {"presence": presence, "errno": stat_error}
        except BaseException:
            blocked.chmod(0o700)
            raise

    receipt = dict(sourceCommit=SOURCE, schemaSha256=SCHEMA_SHA, fixtureRoot=str(root), profile=str(profile),
                   uid=os.geteuid(), collectionId=COLLECTION, recordings=recordings, statEvidence=result,
                   uiLabels={"present": "On this device", "missing": "Previously downloaded (no longer on disk)",
                             "unverified": "Could not check 1 file on this device."})
    (root / "receipt.json").write_text(json.dumps(receipt, indent=2) + "\n")
    return root


if __name__ == "__main__":
    print(seed() / "receipt.json")
