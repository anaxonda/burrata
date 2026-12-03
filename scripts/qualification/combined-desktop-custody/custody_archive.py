"""Verify exact producer ZIP bytes and the embedded publisher AppImage evidence."""
from contextlib import contextmanager
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import stat
import struct
import sys
import zipfile

RUN = 47191042340
WORKFLOW = 383929454
PRODUCER = "e26703b194c6b28a04cdb8edf01fc36f49db3300"
PRODUCT = "bdc1de64e03d770214338cc7bcd04fb7a6e973c3"
TREE = "90c4ed87ddccd1b16361ceb567dc9249a3759860"
HEX = re.compile(r"[0-9a-f]{64}")
MAX_IMAGE = 1_610_612_736
MAX_SMOKE_ZIP = 16 * 1024 * 1024
MAX_SMALL = 1024 * 1024


def check_run(run):
    expected = dict(id=RUN, workflow_id=WORKFLOW, head_sha=PRODUCER, head_branch="main",
                    event="workflow_dispatch", run_attempt=1, status="completed", conclusion="success")
    if any(run.get(key) != value for key, value in expected.items()):
        raise ValueError("Exact terminal producer required")


def check_metadata(meta, prefix, maximum):
    run = meta["workflow_run"]
    value = meta.get("digest","")
    size = meta.get("size_in_bytes")
    if ((run["id"], run["head_sha"], run["head_branch"]) != (RUN, PRODUCER, "main")
            or meta["name"] != f"{prefix}-{PRODUCT}" or meta["expired"] is not False
            or type(size) is not int or not 1 <= size <= maximum
            or not value.startswith("sha256:") or not HEX.fullmatch(value[7:])):
        raise ValueError("Unreviewed artifact identity")
    return size, value[7:]


def hash_stream(source, size, dest=None):
    hashed = sha256()
    remaining = size
    while remaining:
        chunk = source.read(min(1024 * 1024, remaining))
        if not chunk:
            raise ValueError("Short member stream")
        remaining -= len(chunk)
        hashed.update(chunk)
        if dest is not None:
            dest.write(chunk)
    if source.read(1):
        raise ValueError("Oversized member stream")
    return hashed.hexdigest()


def bound_central_directory(source, size):
    end = struct.Struct("<4s4H2IH")
    tail_length = min(size, 65_557)
    source.seek(size - tail_length)
    tail = source.read(tail_length)
    position = tail.rfind(b"PK\x05\x06")
    if position < 0 or position + end.size > len(tail):
        raise ValueError("Missing ZIP directory terminator")
    _, disk, directory_disk, disk_entries, total, length, start, comment = end.unpack_from(tail, position)
    if (disk != 0 or directory_disk != 0 or disk_entries != total or not 1 <= total <= 256
            or length > MAX_SMALL or start + length != size - tail_length + position
            or position + end.size + comment != len(tail)):
        raise ValueError("Unbounded, ambiguous or split ZIP directory")


@contextmanager
def zip_file(path, size, digest):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as source:
        info = os.fstat(source.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_size != size or hash_stream(source, size) != digest:
            raise ValueError("GitHub archive bytes or digest differ")
        bound_central_directory(source, size)
        source.seek(0)
        with zipfile.ZipFile(source) as archive:
            yield archive


def member(bundle, name, maximum):
    matches = [item for item in bundle.infolist() if item.filename == name]
    if len(matches) != 1:
        raise ValueError("Missing or duplicate retained member")
    item = matches[0]
    if (stat.S_IFMT(item.external_attr >> 16) not in (0, stat.S_IFREG) or item.is_dir()
            or item.flag_bits & 1 or item.compress_type not in (zipfile.ZIP_STORED, zipfile.ZIP_DEFLATED)
            or not 1 <= item.file_size <= maximum):
        raise ValueError("Unexpected member kind, compression or size")
    return item


def small(bundle, name):
    item = member(bundle, name, MAX_SMALL)
    with bundle.open(item) as source:
        result = source.read(MAX_SMALL + 1)
    if len(result) != item.file_size:
        raise ValueError("Invalid metadata size")
    return result


def prepare(archive, smoke_zip, run, meta, smoke_meta, appimage):
    check_run(run)
    archive_size, archive_sha = check_metadata(meta, "burrata-linux-x64", 4 * 1024**3)
    smoke_size, smoke_sha = check_metadata(smoke_meta, "smoke-evidence-linux-x64", MAX_SMOKE_ZIP)
    if meta["id"] == smoke_meta["id"]:
        raise ValueError("Aliased package and smoke artifacts")
    with zip_file(archive, archive_size, archive_sha) as bundle, zip_file(smoke_zip, smoke_size, smoke_sha) as smoke:
        if not 1 <= len(bundle.infolist()) <= 256 or not 1 <= len(smoke.infolist()) <= 64:
            raise ValueError("Unbounded ZIP entry table")
        image, = (name for name in bundle.namelist() if name.lower().endswith(".appimage"))
        if not re.fullmatch(r"installers/[A-Za-z0-9_.+-]+\.AppImage", image):
            raise ValueError("Unexpected AppImage member")
        entry = member(bundle, image, MAX_IMAGE)
        checksums = small(bundle, "SHA256SUMS.txt").decode().splitlines()
        recorded, = (match[1] for row in checksums
                     if (match := re.fullmatch(r"([0-9a-f]{64}) [ *]" + re.escape(image), row)))
        inventory = json.loads(small(bundle, "artifact-inventory.json"))
        if (inventory["commit"], inventory["label"], inventory["target"]) != (
                PRODUCT, "linux-x64", "x86_64-unknown-linux-gnu"):
            raise ValueError("Incorrect installer inventory provenance")
        candidate, = (row for row in inventory["artifacts"] if row["file"].lower().endswith(".appimage"))
        if (candidate["file"], candidate["sha256"], candidate["bytes"]) != (
                Path(image).name, recorded, entry.file_size):
            raise ValueError("AppImage inventory mismatch")
        embedded = small(bundle, "appimage-smoke-evidence.json")
        separate_name, = (name for name in smoke.namelist()
                          if name in {"appimage-smoke-evidence.json", ".cache/appimage-smoke-evidence.json"})
        if embedded != small(smoke, separate_name) or json.loads(embedded)["status"] != "passed":
            raise ValueError("Unmatched same-producer AppImage smoke")
        with bundle.open(entry) as source, appimage.open("xb") as staged:
            if hash_stream(source, entry.file_size, staged) != recorded:
                raise ValueError("AppImage publisher checksum mismatch")
    return dict(producerRun=RUN, producerHead=PRODUCER, productSha=PRODUCT, productTree=TREE,
                artifactId=meta["id"], zipBytes=archive_size, zipSha256=archive_sha,
                appImageSha256=recorded, appImageBytes=entry.file_size, appImageMember=image,
                smokeArtifactId=smoke_meta["id"], smokeZipSha256=smoke_sha,
                smokeReceiptSha256=sha256(embedded).hexdigest())


if __name__ == "__main__":
    archive, smoke_zip, run, meta, smoke_meta, output = map(Path, sys.argv[1:])
    print(json.dumps(prepare(archive, smoke_zip, *(json.loads(p.read_bytes()) for p in (run, meta, smoke_meta)),
                             output), sort_keys=True))
