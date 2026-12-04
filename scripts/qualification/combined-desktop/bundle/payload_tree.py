"""Bounded manifest for a canonical read-only extracted DEB payload."""
from hashlib import sha256
import json
import os
from pathlib import Path
import stat


LIMIT = 8 * 1024**2
BYTES = 2 * 1024**3
COUNT = 16_384


def encoded(value):
    return (json.dumps(value, sort_keys=True, separators=(",", ":")) + "\n").encode()


def identity(root):
    info = root.lstat()
    if not stat.S_ISDIR(info.st_mode) or root.resolve(strict=True) != root or info.st_uid != os.getuid():
        raise ValueError("Foreign extracted payload root")
    return [info.st_dev, info.st_ino]


def inspect(root):
    root_id = identity(root)
    entries, total = {}, 0
    def refuse(error):
        raise error

    for directory, dirs, files in os.walk(root, followlinks=False, onerror=refuse):
        for name in dirs + files:
            path = Path(directory) / name
            relative = path.relative_to(root).as_posix()
            if len(entries) >= COUNT or len(relative.encode()) > 4096:
                raise ValueError("Extracted payload tree bound")
            info = path.lstat()
            mode = stat.S_IMODE(info.st_mode)
            if info.st_uid != os.getuid() or mode not in {0o600, 0o700}:
                raise ValueError("Unexpected extracted payload mode or UID")
            if name in dirs:
                if not stat.S_ISDIR(info.st_mode):
                    raise ValueError("Unexpected extracted directory")
                entries[relative] = {"mode": mode}
                continue
            if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or total + info.st_size > BYTES:
                raise ValueError("Unexpected extracted file identity or bounds")
            total += info.st_size
            fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC)
            with os.fdopen(fd, "rb") as source:
                state = os.fstat(fd)
                if not os.path.samestat(info, state) or state.st_size != info.st_size or state.st_mode != info.st_mode:
                    raise ValueError("Extracted file replaced")
                digest = sha256()
                left = state.st_size
                while left:
                    part = source.read(min(65_536, left))
                    if not part:
                        raise ValueError("Truncated extracted file")
                    digest.update(part)
                    left -= len(part)
                end = os.fstat(fd)
                if (source.read(1) or end.st_mtime_ns != state.st_mtime_ns
                        or end.st_ctime_ns != state.st_ctime_ns or not os.path.samestat(end, path.lstat())):
                    raise ValueError("Extracted file changed while hashing")
            entries[relative] = {"mode": mode, "bytes": info.st_size, "sha256": digest.hexdigest()}
    if identity(root) != root_id:
        raise ValueError("Extracted root replaced")
    manifest = encoded({"root": root_id, "entries": entries})
    if len(manifest) > LIMIT:
        raise ValueError("Extracted tree manifest exceeds bound")
    return manifest


def verify(root, manifest_file, pin):
    with manifest_file.open("rb") as source:
        expected = source.read(LIMIT + 1)
    if not expected or len(expected) > LIMIT or sha256(expected).hexdigest() != pin:
        raise ValueError("Extracted payload manifest pin")
    if inspect(root) != expected:
        raise ValueError("Extracted payload path set, bytes, mode or root changed")
