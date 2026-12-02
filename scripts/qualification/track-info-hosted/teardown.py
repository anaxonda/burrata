"""Read-only checks for exact entry and terminal manager evidence."""
import os
from pathlib import Path
import stat
import sys

COLLECTED = {"LoadState=not-found", "ActiveState=inactive", "MainPID=0"}


def entry(path, unit):
    expected = (unit + "\n").encode("ascii")
    try:
        with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as marker:
            info = os.fstat(marker.fileno())
            return (stat.S_ISREG(info.st_mode) and info.st_uid == os.getuid() and info.st_nlink == 1
                    and stat.S_IMODE(info.st_mode) == 0o600 and info.st_size == len(expected)
                    and marker.read(len(expected) + 1) == expected)
    except OSError:
        return False


def collected(text):
    rows = text.splitlines()
    return len(rows) == 3 and set(rows) == COLLECTED


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "entry":
        raise SystemExit(0 if entry(Path(sys.argv[2]), sys.argv[3]) else 1)
    if sys.argv[1:] == ["manager"]:
        raise SystemExit(0 if collected(sys.stdin.read(256)) else 1)
    raise SystemExit(2)
