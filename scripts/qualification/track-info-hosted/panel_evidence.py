"""Fixed panel observations bound to a single exact private unit."""
import json
import os
from pathlib import Path
import stat
import sys

FIELDS = ("panelBTitleShowing", "panelClosed")


def write(path, unit, title, closed):
    if type(title) is not bool or type(closed) is not bool or (closed and not title):
        raise ValueError("panel-evidence")
    with path.open("x", encoding="ascii") as out:
        os.fchmod(out.fileno(), 0o600)
        out.write(f"{unit} {int(title)} {int(closed)}\n")


def read(path, unit):
    if not unit.isascii():
        return dict.fromkeys(FIELDS, None)
    try:
        with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as source:
            info = os.fstat(source.fileno())
            if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid()
                    or info.st_nlink != 1 or stat.S_IMODE(info.st_mode) != 0o600
                    or info.st_size != len(unit) + 5):
                return dict.fromkeys(FIELDS, None)
            raw = source.read(128)
        for title, closed in ((False, False), (True, False), (True, True)):
            if raw == f"{unit} {int(title)} {int(closed)}\n".encode("ascii"):
                return dict(zip(FIELDS, (title, closed), strict=True))
    except OSError:
        pass
    return dict.fromkeys(FIELDS, None)


if __name__ == "__main__":
    print(json.dumps(read(Path(sys.argv[1]), sys.argv[2]), sort_keys=True))
