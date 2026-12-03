"""Produce the exact six hashes after the bounded extractor was collected."""
from contextlib import closing
from hashlib import sha256
import json
import os
import stat
from pathlib import Path
import sys

from build_observer_template import MEMBERS, encoded

def sha_regular(path, root):
    if path.resolve(strict=True) != path or not path.is_relative_to(root):
        raise ValueError("Noncanonical package member")
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with closing(os.fdopen(fd, "rb")) as source:
        info = os.fstat(source.fileno())
        if not stat.S_ISREG(info.st_mode) or not 0 < info.st_size <= 1_610_612_736:
            raise ValueError("Unbounded or nonregular package member")
        hasher = sha256()
        count = 0
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            count += len(chunk)
            if count > info.st_size:
                raise ValueError("Package changed during custody hash")
            hasher.update(chunk)
        if count != info.st_size or os.fstat(source.fileno()).st_mtime_ns != info.st_mtime_ns:
            raise ValueError("Package changed during custody hash")
        return hasher.hexdigest()



def finish(root, image, pending):
    if root.resolve(strict=True) != root or not root.is_dir():
        raise ValueError("Noncanonical private extraction root")
    if sha_regular(image, image.parent) != pending["appImageSha256"]:
        raise ValueError("Image changed across member extraction")
    result = {"schema": "burrata.desktop-custody.v1", **pending}
    result["members"] = {name: sha_regular(root / name, root) for name in sorted(MEMBERS)}
    result["scope"] = {"kind": "hosted-owned-squashfs", "collected": True, "scratchRemoved": True}
    return result


if __name__ == "__main__":
    root, image, metadata = map(Path, sys.argv[1:])
    sys.stdout.buffer.write(encoded(finish(root, image, json.loads(metadata.read_bytes()))))
