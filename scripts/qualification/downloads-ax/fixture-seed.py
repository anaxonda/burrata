"""Build a disposable Downloads seed and rehearse its exact data contracts offline."""
import argparse
from contextlib import closing
from unittest.mock import patch
import hashlib
import os
import json
from pathlib import Path
import re
import sqlite3
import subprocess
import tempfile
import stat
import wave

SCHEMAS = {"f58bf0b": 16, "8c7cd58": 17}
SOURCES = tuple(SCHEMAS)
RECEIPT = "downloads-fixture.json"
DOWNLOADS = "00000000-0000-4000-8000-000000000001"
APP = "org.burrata.discovery"
MUSIC = Path("/fixture/downloads")
FILES = ("zulu-present.wav", "alpha-absent.wav")
TITLES = ("Zulu synthetic saved", "Alpha synthetic retry")


def source(revision, path):
    assert revision == "8c7cd58"
    repo = Path(os.environ["DOWNLOADS_PRODUCT"])
    product = "292e800c8672ed01dc7e41a422a6d6350efeb17c"
    assert subprocess.check_output(["git", "-C", str(repo), "rev-parse", "HEAD"], text=True).strip() == product
    return subprocess.check_output(["git", "-C", str(repo), "show", f"{product}:{path}"], text=True)

def schema(revision):
    storage = source(revision, "src-tauri/src/storage.rs")
    prefix = [source(revision, "src-tauri/src/schema.sql")]
    for version in (2, 3, 4):
        migration = re.search(
            rf'if version < {version} \{{\s*conn.execute_batch\("(.*?)"\)', storage, re.S
        )
        sql = migration[1]
        assert f"PRAGMA user_version={version}" in sql
        prefix.append(sql)
    return "\n".join(prefix)


def tracks(music):
    for index, (filename, title) in enumerate(zip(FILES, TITLES, strict=True), 1):
        host_path = music / filename
        with wave.open(str(host_path), "wb") as handle:
            handle.setparams((1, 2, 8000, 0, "NONE", "not compressed"))
            handle.writeframes(index.to_bytes(2, "little", signed=True) * 8000)
        file_hash = hashlib.sha256(host_path.read_bytes()).hexdigest()
        stored_path = str(MUSIC / filename)
        track_id, asset_id = f"local:{file_hash}", f"synthetic-download-asset-{index}"
        track = dict(id=track_id, provider="local", providerId=file_hash, sourceUrl=track_id,
                     title=title, artist="Synthetic Downloads", durationSeconds=1, remixers=[],
                     favorite=False, localPath=stored_path, localAvailability="available",
                     assetId=asset_id, provenance={})
        asset = dict(id=asset_id, recordingId=track_id, path=stored_path, hash=file_hash,
                     sourceCodec="wav", finalCodec="wav", sampleRate=8000, channels=1,
                     bitDepth=16, durationSeconds=1, sizeBytes=host_path.stat().st_size,
                     processing="complete", track=track)
        if index == 2:
            host_path.unlink()
        yield track, asset


def job(track, state, progress):
    return dict(id="synthetic-download-job-" + state, track=track, state=state, progress=progress,
                error=None, outputPath=track["localPath"] if state == "completed" else None,
                createdAt="2026-01-01T00:00:00Z", outputProfile="original",
                candidate=dict(id="synthetic-opaque-direct", provider="direct",
                               url="http://127.0.0.1:1/synthetic-fixture-never-fetch",
                               title=track["title"], formats=[], permission="unknown",
                               confidence="unknown", score=0, reasons=[], official=False))


def owned(path, kind):
    if not path.is_absolute() or path.resolve(strict=True) != path:
        raise ValueError("expected a canonical absolute private path")
    info = path.lstat()
    if info.st_uid != os.geteuid() or not kind(info.st_mode):
        raise ValueError("unexpected private path owner or type")
    if kind is stat.S_ISREG and info.st_nlink != 1:
        raise ValueError("private fixture files must have one link")
    return info


def stage_identity(stage):
    info = owned(stage, stat.S_ISDIR)
    if os.geteuid() == 0 or stat.S_IMODE(info.st_mode) != 0o700:
        raise ValueError("expected a non-root owned mode-0700 stage")
    return [info.st_dev, info.st_ino]


def database_path(stage):
    profile = stage / "state" / "data" / APP
    for directory in (stage / "state", stage / "state" / "data", profile):
        owned(directory, stat.S_ISDIR)
    return profile / "burrata.sqlite"


def seed(stage, revision):
    identity = stage_identity(stage)
    if any(stage.iterdir()):
        raise ValueError("expected an empty private stage")
    music = stage / "fixture" / "downloads"
    profile = stage / "state" / "data" / APP
    music.mkdir(mode=0o700, parents=True)
    for directory in (stage / "state", stage / "state" / "data", profile):
        directory.mkdir(mode=0o700)
    database = profile / "burrata.sqlite"
    database.touch(mode=0o600, exist_ok=False)
    with closing(sqlite3.connect(database)) as db:
        db.execute("PRAGMA foreign_keys=ON")
        db.executescript(schema(revision))
        with db:
            db.execute("INSERT INTO collections VALUES(?,?)", (DOWNLOADS, "Downloads"))
            db.execute("INSERT INTO playlist_ordered_collections VALUES(?)", (DOWNLOADS,))
            db.execute("INSERT INTO settings VALUES(?,?)", ("application", json.dumps(dict(
                musicDirectory=str(MUSIC), autoPreview=False, previewDelayMs=250, theme="dark",
                ytDlpPath="yt-dlp", ffmpegPath="ffmpeg", ffprobePath="ffprobe", jsRuntimePath="node",
                playlistMirroringEnabled=False,
                streamingFallbackEnabled=False, streamingFallbackPolicyVersion=1,
                streamingFallbackSources=[], bandcampFallbackEnabled=False, backgroundSourcePreparation=False))))
            db.execute("INSERT INTO settings VALUES(?,?)", ("releaseSetupComplete.v1", "true"))
            seeded = list(tracks(music))
            for position, (track, asset) in enumerate(seeded):
                track_id = track["id"]
                work_id = f"synthetic-download-work-{position}"
                db.execute("INSERT INTO works VALUES(?,?,?)", (work_id, track["title"], track["artist"]))
                db.execute("INSERT INTO recordings(id,work_id) VALUES(?,?)", (track_id, work_id))
                db.execute("INSERT INTO catalog_listings VALUES(?,?,?,?,?,?,?)",
                           (track_id, "local", track["providerId"], track_id, track_id,
                            json.dumps(track), "2026-01-01T00:00:00Z"))
                db.execute("INSERT INTO local_assets VALUES(?,?,?,?,?)",
                           (asset["id"], track_id, asset["path"], asset["hash"], json.dumps(asset)))
                db.execute("INSERT INTO collection_members VALUES(?,?,?)", (DOWNLOADS, track_id, position))
                db.execute("INSERT INTO playlist_ordered_entries VALUES(?,?,?)", (DOWNLOADS, position, track_id))

            completed = job(seeded[0][0], "completed", 100)
            db.execute("INSERT INTO download_jobs VALUES(?,?,?)",
                       (completed["id"], completed["state"], json.dumps(completed)))
    # Keep the receipt outside both runtime mounts.
    db_info = owned(database, stat.S_ISREG)
    with open(stage / RECEIPT, "x", opener=lambda path, flags: os.open(path, flags, 0o600)) as receipt:
        json.dump(dict(revision=revision, stage=identity, database=[db_info.st_dev, db_info.st_ino],
                       tracks=[track for track, _ in seeded]), receipt)
    return database


def insert_job(stage):
    identity = stage_identity(stage)
    receipt_path = stage / RECEIPT
    if stat.S_IMODE(owned(receipt_path, stat.S_ISREG).st_mode) != 0o600:
        raise ValueError("fixture receipt must be private")
    receipt = json.loads(receipt_path.read_text())
    if receipt["stage"] != identity or receipt["revision"] not in SCHEMAS:
        raise ValueError("fixture receipt belongs to another stage")
    database = database_path(stage)
    info = owned(database, stat.S_ISREG)
    if receipt["database"] != [info.st_dev, info.st_ino]:
        raise ValueError("fixture database was replaced")
    for suffix in ("-wal", "-shm", "-journal"):
        sidecar = database.with_name(database.name + suffix)
        if os.path.lexists(sidecar):
            owned(sidecar, stat.S_ISREG)
    saved, retry = receipt["tracks"]
    if tuple((track["title"], track["localPath"]) for track in (saved, retry)) != tuple(
            (title, str(MUSIC / filename)) for title, filename in zip(TITLES, FILES, strict=True)):
        raise ValueError("unexpected fixture identities")

    with closing(sqlite3.connect(database.as_uri() + "?mode=rw", uri=True, timeout=2)) as db, db:
        db.execute("BEGIN IMMEDIATE")
        expected_version = SCHEMAS[receipt["revision"]]
        if db.execute("PRAGMA user_version").fetchone() != (expected_version,):
            raise ValueError("fixture schema does not match the required operation")
        rows = db.execute(
            "SELECT l.id,l.recording_id,l.metadata FROM playlist_ordered_entries e "
            "JOIN catalog_listings l ON l.id=e.listing_id WHERE e.collection_id=? ORDER BY e.position",
            (DOWNLOADS,),
        ).fetchall()
        if [(listing, recording, json.loads(raw)) for listing, recording, raw in rows] != [
                (track["id"], track["id"], track) for track in (saved, retry)]:
            raise ValueError("fixture collection does not match the seed")
        jobs = db.execute("SELECT id,state,payload FROM download_jobs").fetchall()
        completed = job(saved, "completed", 100)
        if [(job_id, state, json.loads(raw)) for job_id, state, raw in jobs] != [
                (completed["id"], "completed", completed)]:
            raise ValueError("fixture must have exactly the seeded completed job")
        before = db.execute("SELECT key,value FROM settings ORDER BY key").fetchall()
        pending = job(retry, "downloading", 37)
        db.execute("INSERT INTO download_jobs VALUES(?,?,?)",
                   (pending["id"], pending["state"], json.dumps(pending)))
        if db.total_changes != 1 or db.execute("SELECT key,value FROM settings ORDER BY key").fetchall() != before:
            raise ValueError("job insertion unexpectedly changed fixture state")


def require_rejection(operation):
    try:
        operation()
    except ValueError:
        return
    raise AssertionError("unsafe fixture operation was accepted")


def check_frontend(revision, tracks, jobs):
    modules = [source(revision, "src/lib/" + name + ".ts")
               for name in ("library-availability", "download-display", "track-sort")]
    script = """
import assert from 'node:assert/strict';
import fs from 'node:fs';
import { stripTypeScriptTypes } from 'node:module';
const { modules, tracks, jobs } = JSON.parse(fs.readFileSync(0, 'utf8'));
const [availability, display, sort] = await Promise.all(modules.map(source =>
    import('data:text/javascript;base64,' +
        Buffer.from(stripTypeScriptTypes(source)).toString('base64'))
));
assert.deepEqual(tracks.map(track => availability.trackAvailabilityLabel(track, false)),
    ['Downloaded', 'Not available']);
assert.deepEqual(jobs.map(job => display.downloadStateLabel(job.state)),
    ['Downloading', 'Saved to library']);
const jobRows = jobs.map(job => ({ ...job.track, id: job.id }));
assert.deepEqual(sort.sortTracks(jobRows, 'sourceOrder', 'asc').map(row => row.title),
    [tracks[1].title, tracks[0].title]);
assert.deepEqual(sort.sortTracks(jobRows, 'title', 'desc').map(row => row.title),
    [tracks[0].title, tracks[1].title]);
"""
    subprocess.run(["node", "--disable-warning=ExperimentalWarning", "--input-type=module", "-e", script],
                   input=json.dumps(dict(modules=modules, tracks=tracks, jobs=jobs)),
                   text=True, check=True)


def rehearse(revision):
    with tempfile.TemporaryDirectory(prefix="burrata-downloads-offline-") as scratch:
        stage = Path(scratch)
        database = seed(stage, revision)
        decoy = stage / "alias"
        decoy.symlink_to(stage, target_is_directory=True)
        original = database.read_bytes()
        require_rejection(lambda: insert_job(decoy))
        with patch("os.geteuid", return_value=os.geteuid() + 1):
            require_rejection(lambda: insert_job(stage))
        require_rejection(lambda: insert_job(stage))  # v4 cannot pass the runtime schema fence.
        profile = database.parent
        hidden = profile.with_name("fixture-profile-moved")
        profile.rename(hidden)
        profile.symlink_to(hidden, target_is_directory=True)
        try:
            require_rejection(lambda: insert_job(stage))
        finally:
            profile.unlink()
            hidden.rename(profile)
        assert database.read_bytes() == original
        queue = ('nativePlaybackQueue.v1', '{"tracks":[],"entryIds":[],"currentIndex":0,"repeat":"off"}')
        session = ('nativePlaybackSession.v1', '{"index":-1,"position":0,"paused":true}')
        with closing(sqlite3.connect(database)) as db, db:
            db.executemany("INSERT INTO settings VALUES(?,?)", [queue, session])
            # Simulate only the wrapper's migrated-schema readiness condition
            # on this throwaway DB. No app or later migration runs here.
            db.execute(f"PRAGMA user_version={SCHEMAS[revision]}")
        insert_job(stage)
        require_rejection(lambda: insert_job(stage))
        with closing(sqlite3.connect(database)) as db:
            assert db.execute("PRAGMA integrity_check").fetchone() == ("ok",)
            assert not db.execute("PRAGMA foreign_key_check").fetchall()
            rows = db.execute(
                "SELECT l.metadata,e.position,a.path FROM playlist_ordered_entries e "
                "JOIN catalog_listings l ON l.id=e.listing_id JOIN local_assets a ON a.recording_id=l.recording_id "
                "WHERE e.collection_id=? ORDER BY e.position", (DOWNLOADS,)
            ).fetchall()
            assert [(json.loads(raw)["title"], index,
                     (stage / "fixture" / "downloads" / Path(path).relative_to(MUSIC)).is_file())
                    for raw, index, path in rows] == [(TITLES[0], 0, True), (TITLES[1], 1, False)]
            assert db.execute("SELECT key,value FROM settings WHERE key LIKE 'nativePlayback%' ORDER BY key").fetchall() == [
                queue, session]
            jobs = [json.loads(raw) for raw, in
                    db.execute("SELECT payload FROM download_jobs ORDER BY rowid DESC")]
            assert [(row["track"]["title"], row["state"], row["progress"]) for row in jobs] == [
                (TITLES[1], "downloading", 37), (TITLES[0], "completed", 100)]
            hydrated = [dict(json.loads(raw), localAvailability=availability)
                        for (raw, _, _), availability in zip(rows, ("available", "missing"), strict=True)]
            check_frontend(revision, hydrated, jobs)
    assert not stage.exists()
    print(f"{revision}: ordered collection, present/missing bytes, job row order, 37% payload, path/owner/duplicate rejection, queue and cleanup passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    actions = parser.add_subparsers(dest="action", required=True)
    seed_command = actions.add_parser("seed", help="prepare an empty private wrapper stage")
    seed_command.add_argument("stage", type=Path)
    seed_command.add_argument("--revision", choices=SOURCES, required=True)
    insert_command = actions.add_parser("insert-job", help="insert once after private startup")
    insert_command.add_argument("stage", type=Path)
    actions.add_parser("rehearse", help="check disposable fixtures offline for both revisions")
    args = parser.parse_args()
    if args.action == "seed":
        seed(args.stage, args.revision)
    elif args.action == "insert-job":
        insert_job(args.stage)
    else:
        for rev in SOURCES:
            rehearse(rev)
