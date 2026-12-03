"""Fixed, non-sensitive populated first-launch seed for the exact stock schema."""
from contextlib import closing
from hashlib import sha256
import json
from pathlib import Path
import sqlite3
import wave

COUNT = 12_000
ARTIST = "Synthetic Startup Fixture"
STAMP = "2026-01-01T00:00:00Z"


def seed(app_data: Path, media: Path, schema: Path, count=COUNT):
    media.mkdir(mode=0o700)
    db_path = app_data / "burrata.sqlite"
    db_path.touch(mode=0o600, exist_ok=False)
    schema_bytes = schema.read_bytes()
    schema_blob = sha256(schema_bytes).hexdigest()
    identity = sha256(f"catalog-and-local-assets-v1:{count}:{schema_blob}".encode())
    first = None
    with closing(sqlite3.connect(db_path)) as db:
        db.executescript(schema_bytes.decode())
        db.execute("PRAGMA foreign_keys=ON")
        with db:
            for index in range(count):
                path = media / f"{index:05d}.wav"
                with wave.open(str(path), "wb") as audio:
                    audio.setparams((1, 2, 8000, 0, "NONE", "not compressed"))
                    audio.writeframes(index.to_bytes(2, "little") * 800)
                digest = sha256(path.read_bytes()).hexdigest()
                identity.update(bytes.fromhex(digest))
                track_id, title = f"local:{digest}", f"Synthetic startup track {index:05d}"
                asset_id, work_id = f"synthetic-asset-{index}", f"synthetic-work-{index}"
                track = dict(id=track_id, provider="local", providerId=digest, sourceUrl=track_id,
                             artist=ARTIST, title=title, durationSeconds=0.1, remixers=[], favorite=False,
                             localPath=str(path), localAvailability="available", assetId=asset_id, provenance={})
                asset = dict(id=asset_id, recordingId=track_id, path=str(path), hash=digest,
                             sourceCodec="wav", finalCodec="wav", sampleRate=8000, channels=1,
                             bitDepth=16, durationSeconds=0.1, sizeBytes=path.stat().st_size,
                             processing="complete", track=track)
                db.execute("INSERT INTO works VALUES(?,?,?)", (work_id, title, ARTIST))
                db.execute("INSERT INTO recordings(id,work_id) VALUES(?,?)", (track_id, work_id))
                db.execute("INSERT INTO catalog_listings VALUES(?,?,?,?,?,?,?)",
                           (track_id, "local", digest, track_id, track_id, json.dumps(track), STAMP))
                db.execute("INSERT INTO local_assets VALUES(?,?,?,?,?)",
                           (asset_id, track_id, str(path), digest, json.dumps(asset)))
                if first is None:
                    first = (track_id, title)
            settings = dict(musicDirectory=str(media), autoPreview=False, previewDelayMs=250, theme="dark",
                            ytDlpPath="yt-dlp", ffmpegPath="ffmpeg", ffprobePath="ffprobe", jsRuntimePath="node",
                            playlistMirroringEnabled=False, streamingFallbackEnabled=False,
                            streamingFallbackPolicyVersion=1, streamingFallbackSources=[],
                            bandcampFallbackEnabled=False, backgroundSourcePreparation=False)
            db.executemany("INSERT INTO settings VALUES(?,?)",
                           [("application", json.dumps(settings)), ("releaseSetupComplete.v1", "true")])
        if db.execute("PRAGMA integrity_check").fetchone() != ("ok",):
            raise ValueError("invalid synthetic profile")
    return first, identity.hexdigest()
