"""Held native export sequencing. No executable transport is installed here."""
from contextlib import closing
from dataclasses import dataclass
from hashlib import sha256
from io import BytesIO
import json
import os
from pathlib import Path
import re
import sqlite3
import stat
import time
from uuid import UUID
from zipfile import ZipFile

from check import LINK, pinned_archive, require

CASES = {
    16: ("1adb9c16-1f0f-4f3c-8ec7-000000000016",
         "f58bf0bb8b16873a454aa0bb55eff043695fa513",
         "045d958f39ca828215a57ce6c842aaf7d8415f337f0f0a7da5339382c9190506"),
    17: ("1adb9c17-1f0f-4f3c-8ec7-000000000017",
         "8c7cd58bc455f2de708c8b319f86ddc49a36563b",
         "14f8efbb084aa7bd4f93fcbc8165864815f34f5cb6bcc668fd903f3925c6515e"),
}
DESTINATION = Path("/export")
PENDING = ".burrata-pending-restore.json"


@dataclass(frozen=True)
class Scope:
    fixture_id: str
    commit: str
    elf: str
    nonce: str
    unit: str
    pid: int
    start_ticks: int


def source_state(path, version):
    require(path.is_absolute() and path.name == "burrata.sqlite"
            and path.resolve(strict=True) == path and not os.path.lexists(path.parent / PENDING),
            "source-boundary")
    folder, info = path.parent.stat(), path.lstat()
    require(folder.st_uid == os.getuid() and stat.S_IMODE(folder.st_mode) == 0o700
            and stat.S_ISREG(info.st_mode) and info.st_uid == os.getuid()
            and info.st_nlink == 1, "source-boundary")
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as conn:
        conn.execute("PRAGMA trusted_schema=OFF")
        conn.execute("BEGIN")
        stamp, = conn.execute("PRAGMA user_version").fetchone()
        collections = tuple(conn.execute("SELECT id,name FROM collections ORDER BY id"))
        links = tuple(conn.execute("SELECT * FROM artist_manual_links ORDER BY source_provider,source_id"))
        columns = tuple(conn.execute("PRAGMA table_info(artist_manual_links)"))
        schema = tuple(conn.execute("SELECT type,name,tbl_name,sql FROM sqlite_schema ORDER BY type,name"))
        settings = tuple(conn.execute("SELECT key,value FROM settings ORDER BY key"))
        require(stamp == version and ("schema-guard-fixture", "Synthetic fixture") in collections
                and links == (LINK + ((None,) if version == 17 else ()),), "source-anchors")
        evidence = [column[2:] for column in columns if column[1] == "automatic_evidence"]
        require(evidence == ([("TEXT", 0, None, 0)] if version == 17 else []), "source-evidence-column")
        return stamp, collections, links, columns, schema, settings


def canonical_uuid(value):
    try:
        return type(value) is str and str(UUID(value)) == value
    except ValueError:
        return False


def check_scope(scope, version):
    require((scope.fixture_id, scope.commit, scope.elf) == CASES[version]
            and re.fullmatch(r"[0-9a-f]{32}", scope.nonce)
            and scope.unit == f"burrata-private-export-{scope.nonce}.service"
            and type(scope.pid) is int and scope.pid > 1
            and type(scope.start_ticks) is int and scope.start_ticks > 0, "scope-identity")


def directory_identity(path):
    info = path.stat()
    require(path.is_absolute() and path.resolve(strict=True) == path and path.is_dir()
            and info.st_uid == os.getuid() and stat.S_IMODE(info.st_mode) == 0o700,
            "private-scratch-directory")
    return info.st_dev, info.st_ino


def dispatch(transport, scope, version, output_identity):
    """Transport must authenticate peer, namespaces and cgroup at each operation.

    Observations carry the authenticated Scope object. start_create returns
    after starting the async Tauri invocation, before the native Save dialog.
    """
    check_scope(scope, version)
    serial = 0

    def fresh(observation, category):
        nonlocal serial
        sequence = observation.get("serial")
        require(observation.get("scope") == scope and type(sequence) is int
                and sequence > serial, category)
        serial = sequence

    route = transport.navigate_backup_settings()
    fresh(route, "route-scope")
    require(all(route.get(key) == value for key, value in {
        "status": "complete", "destination": "settings", "settingsCategory": "library",
        "settingsTarget": "backup-settings",
    }.items()), "route-target")
    readiness = transport.observe_create_readiness()
    fresh(readiness, "create-readiness-scope")
    require(readiness.get("buttonLabel") == "Back up now"
            and readiness.get("buttonCount") == 1
            and readiness.get("buttonEnabled") is True
            and readiness.get("includeMedia") is False
            and "activeBackupJob" in readiness and readiness["activeBackupJob"] is None, "create-readiness")
    transport.start_create({"options": {"includeMedia": False}})
    dialog = transport.observe_save_dialog()
    fresh(dialog, "save-scope")
    handle = dialog.get("dialog")
    require(dialog.get("kind") == "native-save" and dialog.get("ownerPid") == scope.pid
            and dialog.get("ownerStartTicks") == scope.start_ticks
            and dialog.get("dialogCount") == 1 and type(handle) is str and bool(handle),
            "save-dialog")
    destination = str(DESTINATION / f"schema{version}.burrata-backup")
    # The transport must reauthenticate the very same dialog and validate the
    # chosen path before pressing the owned Save action.
    prepared = transport.prepare_owned_save(handle, destination)
    fresh(prepared, "save-preparation-scope")

    def bound_save(observation):
        return (observation.get("dialog") == handle
                and observation.get("ownerPid") == scope.pid
                and observation.get("ownerStartTicks") == scope.start_ticks
                and observation.get("destination") == destination
                and observation.get("outputDirectoryIdentity") == output_identity)

    require(bound_save(prepared) and prepared.get("destinationAbsent") is True,
            "save-preparation")
    ack = transport.accept_owned_save(handle, destination, output_identity)
    fresh(ack, "save-ack-scope")
    require(bound_save(ack)
            and ack.get("action") == "save" and ack.get("dialogClosed") is True
            and ack.get("overwritePrompt") is False, "save-ack")

    reply = transport.create_reply()
    fresh(reply, "job-reply-scope")
    job = reply.get("jobId")
    require(canonical_uuid(job), "job-identity")
    deadline = time.monotonic() + 120
    for _ in range(240):
        require(time.monotonic() < deadline, "job-timeout")
        status = transport.get_backup_job(job)
        fresh(status, "job-status-scope")
        require(status.get("jobId") == job and status.get("automatic") is False, "job-identity")
        if status.get("state") == "complete":
            require(status.get("phase") == "Backup created and verified"
                    and type(status.get("completed")) is int and status["completed"] == 1
                    and type(status.get("total")) is int and status["total"] == 1, "job-terminal")
            return job
        require(status.get("state") in {"queued", "running"}, "job-terminal")
        time.sleep(0.5)
    raise ValueError("job-timeout")


def run_case(version, scope, source, output, transport_factory):
    """One preapproved private scope. Transport activation is separately reviewed."""
    check_scope(scope, version)
    require(source.parent.parent == output.parent, "scratch-boundary")
    scratch_identity = directory_identity(output.parent)
    output_identity = directory_identity(output)
    require(not any(output.iterdir()), "output-boundary")
    baseline = source_state(source, version)
    transport = transport_factory(scope, source.parent, output)
    try:
        job = dispatch(transport, scope, version, output_identity)
    finally:
        receipt = transport.collect()
        require(receipt.get("scope") == scope and receipt.get("ownedEntry") is True
                and receipt.get("unitCollected") is True
                and receipt.get("privateSocketsRemoved") is True, "scope-collection")
    require(directory_identity(output.parent) == scratch_identity
            and directory_identity(output) == output_identity, "scratch-replaced")
    require(source_state(source, version) == baseline, "stopped-source-changed")
    return accept_archive(version, scope, job, output)


def accept_archive(version, scope, job, output):
    archive = output / f"schema{version}.burrata-backup"
    require(list(output.iterdir()) == [archive] and archive.resolve(strict=True) == archive,
            "output-members")
    info = archive.lstat()
    require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and info.st_uid == os.getuid()
            and info.st_size <= 16 * 1024**2, "output-identity")
    raw = archive.read_bytes()
    digest = sha256(raw).hexdigest()
    with ZipFile(BytesIO(raw)) as envelope:
        manifest = envelope.getinfo("manifest.json")
        require(manifest.file_size <= 4 * 1024**2, "manifest-size")
        snapshot = json.loads(envelope.read(manifest))["snapshotId"]
    require(canonical_uuid(snapshot), "snapshot-identity")
    pinned_archive(archive, digest, version, snapshot)
    archive.chmod(0o400)
    return {
        "fixtureId": scope.fixture_id, "writerCommit": scope.commit, "liveElfSha256": scope.elf,
        "archiveSha256": digest, "snapshotId": snapshot, "librarySchema": version,
        **({"jobId": job} if job is not None else {}),
        "stoppedSourceUnchanged": True, "unit": scope.unit,
        "unitCollected": True, "privateSocketsRemoved": True,
    }
