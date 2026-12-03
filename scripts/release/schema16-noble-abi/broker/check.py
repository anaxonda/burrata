"""Offline qualification of reviewed synthetic portable inputs and refusal receipts."""
from contextlib import closing
from hashlib import sha256
from io import BytesIO
import json
import os
from pathlib import Path
import re
import runpy
import sqlite3
import stat
import tempfile
import unittest
from uuid import UUID
from zipfile import ZipFile

CACHE = Path.home() / "projects/burrata/.cache"
COMPARE = CACHE / "codex3-schema-logical-compare-20261202.py"
COMPARE_PIN = "1beda55f32143a183198129e1a2e6aea65619426a5f0326d7e3120f9ea8e2aea"
TAG = "b0301fda7ff600b6122b1947b971911642f78b2f"
ELF = "58f7a1ab32b69ba197887d48f103e40d7287c165f358dbd83f39f86d9fc4d071"
ERROR = "Backup data validation failed: Unsupported library backup schema version"
LINK = ("musicbrainz", "fixture-source", "youtube-music", "fixture-target")
COMPONENTS = {
    "library": ("data/library.sqlite", "sqlite"),
    "history": ("data/playback-history.sqlite", "sqlite"),
    "settings": ("data/settings.json", "json"),
    "playback": ("data/playback.json", "json"),
}


def require(condition, category):
    if not condition:
        raise ValueError(category)


def digest(raw):
    return sha256(raw).hexdigest()


def pinned_archive(path, expected_digest, version, snapshot_id):
    """Called only on an explicitly reviewed, private synthetic archive."""
    require(version in (16, 17) and path.suffix == ".burrata-backup",
            "fixture-identity")
    require(path.resolve(strict=True) == path and path.is_file()
            and path.stat().st_nlink == 1 and path.stat().st_size <= 16 * 1024**2,
            "fixture-boundary")
    raw = path.read_bytes()
    require(digest(raw) == expected_digest, "archive-pin")
    with ZipFile(BytesIO(raw)) as archive:
        names = archive.namelist()
        expected_names = {"manifest.json", *(name for name, _ in COMPONENTS.values())}
        require(names[0:1] == ["manifest.json"] and len(names) == len(expected_names)
                and set(names) == expected_names, "archive-members")
        require(all(info.file_size <= 16 * 1024**2 for info in archive.infolist()),
                "fixture-component-size")
        manifest = json.loads(archive.read("manifest.json"))
        require(manifest["format"] == "org.burrata.backup" and manifest["schemaVersion"] == 2
                and manifest["snapshotId"] == snapshot_id and not manifest.get("auxiliaryAssets")
                and manifest["media"]["included"] is False, "archive-envelope")
        declarations = manifest["components"]
        require(len(declarations) == len(COMPONENTS)
                and {component["id"] for component in declarations} == set(COMPONENTS),
                "component-set")
        for component in declarations:
            name, encoding = COMPONENTS[component["id"]]
            require((component["path"], component["encoding"]) == (name, encoding),
                    "component-descriptor")
            contents = archive.read(name)
            require(len(contents) == component["bytes"]
                    and digest(contents) == component["sha256"], "component-integrity")
            if component["id"] == "library":
                check_library(contents, version)
    require(path.read_bytes() == raw, "archive-changed")


def verify_archive_pair(spec_path, expected_spec_digest):
    raw = spec_path.read_bytes()
    require(digest(raw) == expected_spec_digest, "reviewed-pair-pin")
    spec = json.loads(raw)
    require(spec.get("schema") == "burrata.synthetic-portable-preview-inputs.v1"
            and set(spec["archives"]) == {"16", "17"}, "case-grid")
    paths, pins, snapshots = set(), set(), set()
    for version, writer in (
        (16, "f58bf0bb8b16873a454aa0bb55eff043695fa513"),
        (17, "8c7cd58bc455f2de708c8b319f86ddc49a36563b"),
    ):
        entry = spec["archives"][str(version)]
        path = Path(entry["path"])
        pin = entry["sha256"]
        snapshot = entry["snapshotId"]
        require(entry["writerCommit"] == writer and path.is_absolute()
                and path not in paths and pin not in pins and snapshot not in snapshots
                and re.fullmatch(r"[0-9a-f]{64}", pin)
                and str(UUID(snapshot)) == snapshot, "producer-pair-identity")
        parent = path.parent.stat()
        info = path.lstat()
        require(parent.st_uid == os.getuid() and stat.S_IMODE(parent.st_mode) == 0o700
                and info.st_uid == os.getuid() and stat.S_ISREG(info.st_mode)
                and stat.S_IMODE(info.st_mode) == 0o400, "private-read-only-input")
        pinned_archive(path, pin, version, snapshot)
        paths.add(path)
        pins.add(pin)
        snapshots.add(snapshot)
    return {"schema16Pinned": True, "schema17Pinned": True}


def check_library(raw, version):
    # Keep the archive read-only and extract only the fixed library entry.
    with tempfile.TemporaryDirectory() as root:
        db = Path(root) / "library.sqlite"
        db.write_bytes(raw)
        require(digest(COMPARE.read_bytes()) == COMPARE_PIN, "comparator-pin")
        comparator = runpy.run_path(str(COMPARE))
        observed = comparator["snapshot"](db)
        require(observed["user_version"] == version
                and observed["sentinel"] == ("Synthetic fixture",), "archived-library-anchor")
        with closing(sqlite3.connect(db.as_uri() + "?mode=ro&immutable=1", uri=True)) as conn:
            conn.execute("PRAGMA trusted_schema=OFF")
            require(conn.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
                    and conn.execute("PRAGMA foreign_key_check").fetchone() is None,
                    "archived-library-integrity")
            evidence = [row[2:] for row in conn.execute("PRAGMA table_info(artist_manual_links)")
                        if row[1] == "automatic_evidence"]
            require(evidence == ([("TEXT", 0, None, 0)] if version == 17 else []),
                    "archived-evidence-column")
            wanted = LINK + ((None,) if version == 17 else ())
            require(conn.execute("SELECT * FROM artist_manual_links").fetchall() == [wanted],
                    "archived-manual-link")


def verify_refusals(receipts, archive_pins):
    """Verify typed observations from a separately reviewed owned transport."""
    require(len(receipts) == 2 and set(archive_pins) == {16, 17}
            and len(set(archive_pins.values())) == 2, "case-grid")
    nonces = set()
    for version, receipt in zip((16, 17), receipts, strict=True):
        nonce = receipt.get("nonce")
        require(isinstance(nonce, str) and re.fullmatch(r"[0-9a-f]{32}", nonce)
                and nonce not in nonces and receipt.get("sourceCommit") == TAG
                and receipt.get("liveElfSha256") == ELF
                and receipt.get("archiveSha256") == archive_pins[version]
                and receipt.get("librarySchema") == version
                and receipt.get("storeSchema") == 15 and receipt.get("storeOpened") is True
                and receipt.get("ownedEntry") is True and receipt.get("unitCollected") is True
                and receipt.get("privateSocketsRemoved") is True, "scope-provenance")
        nonces.add(nonce)
        require(receipt.get("command") == "inspect_backup" and receipt.get("error") == ERROR
                and "previewId" in receipt and receipt["previewId"] is None
                and receipt.get("pendingRestoreAbsent") is True
                and receipt.get("targetLogicalUnchanged") is True
                and receipt.get("archiveUnchanged") is True, "preview-refusal")


class Offline(unittest.TestCase):
    def make_archive(self, root, version, *, corrupt=False, snapshot="synthetic-control"):
        db = root / "seed.sqlite"
        with closing(sqlite3.connect(db)) as conn:
            conn.executescript("""
                CREATE TABLE collections(id TEXT PRIMARY KEY, name TEXT);
                INSERT INTO collections VALUES ('schema-guard-fixture', 'Synthetic fixture');
                CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT);
                CREATE TABLE artist_manual_links(source_provider TEXT, source_id TEXT,
                    target_provider TEXT, target_id TEXT);
            """)
            conn.execute("INSERT INTO artist_manual_links VALUES (?,?,?,?)", LINK)
            if version == 17:
                conn.execute("ALTER TABLE artist_manual_links ADD COLUMN automatic_evidence TEXT")
            conn.execute(f"PRAGMA user_version={version}")
            conn.commit()
        data = {
            "library": db.read_bytes(), "history": b"model",
            "settings": b"{}", "playback": b"{}",
        }
        manifest = {
            "format": "org.burrata.backup", "schemaVersion": 2, "snapshotId": snapshot,
            "media": {"included": False},
            "components": [
                {"id": key, "path": path, "encoding": encoding, "bytes": len(data[key]),
                 "sha256": digest(data[key])}
                for key, (path, encoding) in COMPONENTS.items()
            ],
        }
        archive = root / "model.burrata-backup"
        if corrupt:
            data["library"] = b"!" + data["library"][1:]
        with ZipFile(archive, "w") as out:
            out.writestr("manifest.json", json.dumps(manifest))
            for key, (path, _) in COMPONENTS.items():
                out.writestr(path, data[key])
        return archive

    def test_distinct_embedded_stamps_and_exact_bytes(self):
        for version in (16, 17):
            with self.subTest(version=version), tempfile.TemporaryDirectory() as scratch:
                archive = self.make_archive(Path(scratch), version)
                pin = digest(archive.read_bytes())
                pinned_archive(archive, pin, version, "synthetic-control")
                with self.assertRaisesRegex(ValueError, "archived-library-anchor"):
                    pinned_archive(archive, pin, 33 - version, "synthetic-control")
                with self.assertRaisesRegex(ValueError, "archive-pin"):
                    pinned_archive(archive, "0" * 64, version, "synthetic-control")

    def test_reviewed_pair_binds_both_writers_and_private_archives(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            spec = {"schema": "burrata.synthetic-portable-preview-inputs.v1", "archives": {}}
            for version, writer in (
                (16, "f58bf0bb8b16873a454aa0bb55eff043695fa513"),
                (17, "8c7cd58bc455f2de708c8b319f86ddc49a36563b"),
            ):
                folder = root / str(version)
                folder.mkdir(mode=0o700)
                snapshot = str(UUID(int=version))
                archive = self.make_archive(folder, version, snapshot=snapshot)
                archive.chmod(0o400)
                spec["archives"][str(version)] = dict(
                    path=str(archive), sha256=digest(archive.read_bytes()),
                    snapshotId=snapshot, writerCommit=writer,
                )
            path = root / "pair.json"
            path.write_text(json.dumps(spec))
            self.assertEqual(verify_archive_pair(path, digest(path.read_bytes())),
                             {"schema16Pinned": True, "schema17Pinned": True})
            with self.assertRaisesRegex(ValueError, "reviewed-pair-pin"):
                verify_archive_pair(path, "0" * 64)
            spec["archives"]["17"]["writerCommit"] = spec["archives"]["16"]["writerCommit"]
            path.write_text(json.dumps(spec))
            with self.assertRaisesRegex(ValueError, "producer-pair-identity"):
                verify_archive_pair(path, digest(path.read_bytes()))

    def test_archived_library_comparator_rejects_valid_sqlite_mutations(self):
        for sql, category in (
            ("UPDATE collections SET name='changed'", "archived-library-anchor"),
            ("PRAGMA user_version=16", "archived-library-anchor"),
            ("UPDATE artist_manual_links SET target_id='changed'", "archived-manual-link"),
            ("UPDATE artist_manual_links SET automatic_evidence='{}'", "archived-manual-link"),
            ("ALTER TABLE artist_manual_links DROP COLUMN automatic_evidence",
             "archived-evidence-column"),
        ):
            with self.subTest(sql=sql), tempfile.TemporaryDirectory() as scratch:
                root = Path(scratch)
                self.make_archive(root, 17)
                db = root / "seed.sqlite"
                with closing(sqlite3.connect(db)) as conn:
                    conn.executescript(sql)
                with self.assertRaisesRegex(ValueError, category):
                    check_library(db.read_bytes(), 17)

    def test_valid_zip_crc_does_not_hide_component_corruption(self):
        with tempfile.TemporaryDirectory() as scratch:
            archive = self.make_archive(Path(scratch), 17, corrupt=True)
            with self.assertRaisesRegex(ValueError, "component-integrity"):
                pinned_archive(archive, digest(archive.read_bytes()), 17, "synthetic-control")

    def test_exact_preview_refusal_and_collection(self):
        pins = {16: "a" * 64, 17: "b" * 64}
        rows = [
            dict(nonce=f"{version:032x}", sourceCommit=TAG, liveElfSha256=ELF,
                 archiveSha256=pins[version], librarySchema=version, storeSchema=15,
                 storeOpened=True, ownedEntry=True, unitCollected=True,
                 privateSocketsRemoved=True, command="inspect_backup", error=ERROR,
                 previewId=None, pendingRestoreAbsent=True, targetLogicalUnchanged=True,
                 archiveUnchanged=True)
            for version in (16, 17)
        ]
        verify_refusals(rows, pins)
        for field, value in (
            ("error", "Database was created by a newer Burrata version"),
            ("error", "backup archive is invalid: checksum mismatch for library"),
            ("previewId", "unexpected"), ("targetLogicalUnchanged", False),
            ("archiveSha256", pins[17]), ("unitCollected", False), ("nonce", rows[1]["nonce"]),
        ):
            with self.subTest(field=field, value=value), self.assertRaises(ValueError):
                verify_refusals([{**rows[0], field: value}, rows[1]], pins)


if __name__ == "__main__":
    import sys

    arguments = sys.argv[1:]
    if arguments == ["--check-only"]:
        unittest.main(argv=[sys.argv[0]], verbosity=2)
    elif len(arguments) == 3 and arguments[0] == "--check-pinned-inputs":
        print(json.dumps(verify_archive_pair(Path(arguments[1]), arguments[2]), sort_keys=True))
    else:
        sys.exit("Use --check-only or --check-pinned-inputs REVIEWED_JSON REVIEWED_SHA256.")
