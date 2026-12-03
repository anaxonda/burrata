"""Verify the bounded collected extraction against the reviewed full-tree and member checks."""
from collections import deque
from hashlib import sha256
import json
import os
from pathlib import Path, PurePosixPath
import stat
import sys

CUSTODY_SHA = "415af23c8bfedb557d237729de4de5eae8da817c8fe07a41e922439d4a2b9fca"
MAX_PATHS = 32_768



def sha_regular(path, root):
    if path.resolve(strict=True) != path or not path.is_relative_to(root):
        raise ValueError("Noncanonical package member")
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as source:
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

def normalized(name):
    if not name or name in {".", ".."} or "/" in name or any(ord(ch) < 32 or ord(ch) == 127 for ch in name):
        raise ValueError("Unsupported or nonnormalized package path")
    name.encode("utf-8", "strict")


def contained_link(root, link, device):
    """Resolve path components in filesystem order without inspecting outside root."""
    base = list(link.parent.relative_to(root).parts)
    pending = deque()
    current = link
    traversals = 0
    while current is not None or pending:
        if current is not None:
            traversals += 1
            if traversals > 32:
                raise ValueError("Package symlink traversal bound")
            target = os.readlink(current)
            if PurePosixPath(target).is_absolute() or not target or any(ord(c) < 32 or ord(c) == 127 for c in target):
                raise ValueError("Unsupported package symlink")
            target.encode("utf-8", "strict")
            pending.extendleft(reversed(target.split("/")))
            current = None
            continue
        part = pending.popleft()
        if part in ("", "."):
            continue
        if part == "..":
            if not base:
                raise ValueError("Package symlink escapes extraction root")
            base.pop()
            continue
        component = root.joinpath(*base, part)
        info = component.lstat()
        if info.st_dev != device:
            raise ValueError("Package symlink enters a foreign mount")
        if stat.S_ISLNK(info.st_mode):
            current = component
        else:
            if pending and not stat.S_ISDIR(info.st_mode):
                raise ValueError("Package link traverses a nondirectory")
            base.append(part)


def inventory(root):
    if root.resolve(strict=True) != root or not root.is_dir():
        raise ValueError("Noncanonical extraction tree")
    device = root.stat().st_dev
    directories = 0
    regular = 0
    symlinks = 0
    paths = 0
    logical = 0
    allocated = 0
    seen = set()
    pending = [root]
    while pending:
        path = pending.pop()
        info = path.lstat()
        if info.st_dev != device:
            raise ValueError("Nested mount in extracted package")
        paths += 1
        if paths > MAX_PATHS:
            raise ValueError("Extraction path count exceeds admission")
        first = info.st_ino not in seen
        if first:
            seen.add(info.st_ino)
            allocated += info.st_blocks * 512
        if stat.S_ISDIR(info.st_mode):
            directories += 1
            with os.scandir(path) as entries:
                for item in entries:
                    normalized(item.name)
                    pending.append(Path(item.path))
                    if len(pending) + paths > MAX_PATHS:
                        raise ValueError("Extraction path count exceeds admission")
        elif stat.S_ISREG(info.st_mode):
            regular += 1
            if first:
                logical += info.st_size
        elif stat.S_ISLNK(info.st_mode):
            symlinks += 1
            contained_link(root, path, device)
        else:
            raise ValueError("Unsupported package inode type")
    return dict(paths=paths, uniqueInodes=len(seen), aliasPaths=paths-len(seen), directories=directories,
                regularPaths=regular, symlinks=symlinks, logicalRegularBytes=logical,
                allocatedUniqueBytes=allocated)


def expected_custody(path):
    data = path.read_bytes()
    if sha256(data).hexdigest() != CUSTODY_SHA:
        raise ValueError("Reviewed custody digest mismatch")
    return json.loads(data)


def verify_image(image, custody):
    if image.stat().st_size != custody["appImageBytes"] or sha_regular(image, image.parent) != custody["appImageSha256"]:
        raise ValueError("Exact AppImage changed across preparation")


if __name__ == "__main__":
    image, custody_path = map(Path, sys.argv[1:3])
    custody = expected_custody(custody_path)
    verify_image(image, custody)
    if len(sys.argv) == 4:
        root = Path(sys.argv[3])
        inventory(root)
        actual = {name: sha_regular(root / name, root) for name in custody["members"]}
        if actual != custody["members"]:
            raise ValueError("Expanded package differs from exact custody member bytes")
    elif len(sys.argv) != 3:
        raise SystemExit("Expected image, custody receipt and optional extracted root")
