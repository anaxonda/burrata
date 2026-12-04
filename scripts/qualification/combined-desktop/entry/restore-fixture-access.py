"""Restore only the exact mode-000 Track Info fixture directory after host collection."""
from contextlib import contextmanager
import os
from pathlib import Path
import re
import stat
import sys

PARTS = ("fixture", "track-info", "denied")
FLAGS = os.O_PATH | os.O_DIRECTORY | os.O_NOFOLLOW


@contextmanager
def open_fixture(seed):
    if not seed.is_absolute() or seed.resolve(strict=True) != seed:
        raise ValueError("Noncanonical fixture seed root")
    descriptors = [os.open(seed, FLAGS)]
    try:
        for part in PARTS:
            parent = os.fstat(descriptors[-1])
            if parent.st_uid != os.getuid() or stat.S_IMODE(parent.st_mode) != 0o700:
                raise ValueError("Foreign fixture ancestor")
            descriptors.append(os.open(part, FLAGS, dir_fd=descriptors[-1]))
        info = os.fstat(descriptors[-1])
        if info.st_uid != os.getuid() or info.st_dev != os.fstat(descriptors[0]).st_dev:
            raise ValueError("Foreign fixture inode")
        yield descriptors[-1], info
    finally:
        for descriptor in reversed(descriptors):
            os.close(descriptor)


def key(info):
    return f"{info.st_dev}:{info.st_ino}:{info.st_uid}"


def record(seed):
    with open_fixture(seed) as (_, info):
        if stat.S_IMODE(info.st_mode) != 0:
            raise ValueError("Unexpected denied fixture mode")
        return key(info)


def restore(seed, expected):
    if not re.fullmatch(r"[0-9]{1,20}:[1-9][0-9]{0,19}:[1-9][0-9]{0,9}", expected):
        raise ValueError("Malformed owned fixture inode pin")
    with open_fixture(seed) as (descriptor, info):
        if key(info) != expected or stat.S_IMODE(info.st_mode) not in {0, 0o700}:
            raise ValueError("Denied fixture inode or mode changed")
        if stat.S_IMODE(info.st_mode) == 0:
            # fchmod on O_PATH is unavailable on the target Python/kernel ABI.
            # The procfd magic link resolves the opened inode, not the original name.
            os.chmod(f"/proc/self/fd/{descriptor}", 0o700)
        with open_fixture(seed) as (_, current):
            if key(current) != expected or stat.S_IMODE(current.st_mode) != 0o700:
                raise ValueError("Fixture name changed during access restoration")


if __name__ == "__main__":
    action, seed, *rest = sys.argv[1:]
    if action == "record" and not rest:
        print(record(Path(seed)))
    elif action == "restore" and len(rest) == 1:
        restore(Path(seed), rest[0])
    else:
        raise SystemExit(2)
