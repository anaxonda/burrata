"""Verify the exact outer stage inode and independently empty v2 unit cgroup."""
import os
from pathlib import Path
import re
import stat
import sys


def stage_identity(path):
    info = path.lstat()
    if (not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid()
            or stat.S_IMODE(info.st_mode) != 0o700 or path.resolve(strict=True) != path):
        raise ValueError("Foreign private stage")
    return f"{info.st_dev}:{info.st_ino}:{info.st_uid}"


def collected(root, unit):
    if not re.fullmatch(r"burrata-deb-(probe|extract|startup)-[0-9a-f-]{36}\.service", unit):
        return False
    if root.resolve(strict=True) != root or not (root.parent / "cgroup.controllers").is_file():
        return False
    directory = root / unit
    if directory.is_symlink():
        return False
    try:
        status = (directory / "cgroup.events").read_text().splitlines()
    except FileNotFoundError:
        return not os.path.lexists(directory)
    return status.count("populated 0") == 1 and not any(
        line.startswith("populated ") and line != "populated 0" for line in status)


if __name__ == "__main__":
    action, *args = sys.argv[1:]
    if action == "record" and len(args) == 1:
        print(stage_identity(Path(args[0])))
    elif action == "verify" and len(args) == 2:
        sys.exit(stage_identity(Path(args[0])) != args[1])
    elif action == "collected" and len(args) == 1:
        sys.exit(not collected(Path("/sys/fs/cgroup/system.slice"), args[0]))
    else:
        sys.exit(2)
