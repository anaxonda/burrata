"""Bounded same-descriptor ZIP helpers from the reviewed custody parser."""
from contextlib import contextmanager
from hashlib import sha256
import os
import stat
import struct
import zipfile

MAX_SMALL = 1024 * 1024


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
