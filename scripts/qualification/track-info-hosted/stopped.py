"""Nonce-bound logical comparison of the owned Track Info database."""
from contextlib import closing
import os
from pathlib import Path
import re
import sqlite3
import stat
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from db_snapshot import fingerprint

PROFILE = Path("state/data/org.burrata.discovery")
MAX_MEMBER = 16 * 1024**2


def read_member(path, limit):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as source:
        info = os.fstat(source.fileno())
        if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid()
                or info.st_nlink != 1 or info.st_size > limit):
            raise ValueError("stopped-file-identity")
        raw = source.read(limit + 1)
        if len(raw) != info.st_size:
            raise ValueError("stopped-file-size")
        return raw


def start(profile, marker, unit):
    if profile.resolve(strict=True) != profile or not (profile / "burrata.sqlite").is_file():
        raise ValueError("db-profile")
    digest = fingerprint(profile / "burrata.sqlite")
    fd = os.open(marker, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "w", encoding="ascii") as out:
        out.write(f"{unit} {digest}\n")


def stopped(stage, unit):
    try:
        marker = read_member(stage / "state/runtime/db-before", 200)
        expected = re.fullmatch(re.escape(unit.encode("ascii")) + rb" ([0-9a-f]{64})\n", marker)
        if expected is None:
            return "unavailable"
        profile = stage / PROFILE
        if profile.resolve(strict=True) != profile:
            return "unavailable"
        if os.path.lexists(profile / ".burrata-pending-restore.json"):
            return "drift"
        with tempfile.TemporaryDirectory(prefix="db-readback-", dir=stage) as scratch:
            copy = Path(scratch) / "burrata.sqlite"
            for suffix in ("", "-wal", "-journal"):
                target = profile / (copy.name + suffix)
                try:
                    raw = read_member(target, MAX_MEMBER)
                except FileNotFoundError:
                    if not suffix:
                        raise
                    continue
                copy.with_name(copy.name + suffix).write_bytes(raw)
            with closing(sqlite3.connect(copy.as_uri() + "?mode=ro", uri=True, timeout=1)) as db:
                db.execute("PRAGMA trusted_schema=OFF")
                if db.execute("PRAGMA quick_check").fetchone() != ("ok",):
                    return "unavailable"
            return "unchanged" if fingerprint(copy).encode("ascii") == expected[1] else "drift"
    except (OSError, sqlite3.Error, ValueError):
        return "unavailable"


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit(2)
    print(stopped(Path(sys.argv[1]), sys.argv[2]))
