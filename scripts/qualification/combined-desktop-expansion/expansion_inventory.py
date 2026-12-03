"""Measure a collected AppImage expansion without executing the image."""
from collections import deque
import json
import os
from pathlib import Path, PurePosixPath
import stat
import sys

from finish_custody import sha_regular
from build_observer_template import MEMBERS

APPIMAGE = "08d617642582c16833eb7ee4a2ced19ea09ff7b9d9dd74ba2e5a237f72ccf44f"
MAX_PATHS = 32_768


def volume_stats(path):
    info = os.statvfs(path)
    return dict(blockBytes=info.f_frsize, totalBlocks=info.f_blocks, freeBlocks=info.f_bavail,
                totalInodes=info.f_files, freeInodes=info.f_favail)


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


def consumption(before, after):
    stable = ["blockBytes","totalBlocks","totalInodes"]
    if any(before[key] != after[key] for key in stable):
        raise ValueError("Expansion filesystem identity changed")
    blocks = before["freeBlocks"] - after["freeBlocks"]
    inodes = before["freeInodes"] - after["freeInodes"]
    if blocks < 0 or inodes < 0:
        raise ValueError("Inconsistent expansion allocation counters")
    return dict(usedBytes=blocks * after["blockBytes"], usedInodes=inodes)


def project(root, image, pending, before, after, status, expected_members, original):
    if sha_regular(image, image.parent) != APPIMAGE or pending["appImageSha256"] != APPIMAGE:
        raise ValueError("Exact AppImage changed across inventory scope")
    used = consumption(before, after)
    reference = dict(freeBytes=original["freeBlocks"] * original["blockBytes"],
                     freeInodes=original["freeInodes"], blockBytes=original["blockBytes"])
    result = dict(schema="burrata.desktop-expansion-inventory.v1", source=pending,
                  collected=True, scratchRemoved=True, extractionExit=status, extractor="unsquashfs", originalEmptyVolume=reference,
                  filesystem={**used, "blockBytes": after["blockBytes"],
                              "freeBytes": after["freeBlocks"] * after["blockBytes"],
                              "freeInodes": after["freeInodes"]})
    if status != 0 or not after["freeBlocks"] or not after["freeInodes"]:
        result["verdict"] = "bounded-refusal"
        return result
    if set(expected_members) != MEMBERS:
        raise ValueError("Exact prior custody member set required")
    actual = {name: sha_regular(root / name, root) for name in sorted(MEMBERS)}
    if actual != expected_members:
        raise ValueError("Inventory extraction diverges from six-member custody")
    reading = inventory(root)
    result.update(verdict="measured", inventory=reading,
                  unsquashfsDemandExceedsOriginal={"allocatedBytes": used["usedBytes"] > reference["freeBytes"],
                                                       "inodes": used["usedInodes"] > reference["freeInodes"]})
    return result


if __name__ == "__main__":
    if sys.argv[1] == "stat" and len(sys.argv) == 3:
        print(json.dumps(volume_stats(Path(sys.argv[2])), sort_keys=True))
    elif sys.argv[1] == "project" and len(sys.argv) == 10:
        root, image, pending, before, after, members, original = map(Path, sys.argv[2:9])
        inputs = [json.loads(path.read_bytes()) for path in (pending, before, after, members, original)]
        print(json.dumps(project(root, image, *inputs[:3], int(sys.argv[9]), inputs[3], inputs[4]), sort_keys=True))
    else:
        raise SystemExit("Expected exact stat or project mode")
