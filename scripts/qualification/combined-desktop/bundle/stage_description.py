"""Apply only the held description overlay to the exact private seed."""
from contextlib import closing
import json
import os
from pathlib import Path
import socket
import sqlite3
import stat
import sys

PROFILE = "state/data/org.burrata.discovery/burrata.sqlite"
OVERLAY = {"ytDlpPath": "/input/routes/description-extractor.py", "jsRuntimePath": ""}


def seed(stage):
    database = stage / PROFILE
    info = database.lstat()
    if (database.resolve(strict=True) != database or not stat.S_ISREG(info.st_mode)
            or info.st_uid != os.getuid() or info.st_nlink != 1
            or stat.S_IMODE(info.st_mode) != 0o600):
        raise ValueError("Private seed identity")
    with closing(sqlite3.connect(database.as_uri() + "?mode=rw", uri=True)) as db, db:
        db.execute("BEGIN IMMEDIATE")
        old, = db.execute("SELECT value FROM settings WHERE key='application'").fetchone()
        value = json.loads(old)
        if value["ytDlpPath"] != "yt-dlp" or value["jsRuntimePath"] != "node":
            raise ValueError("Unexpected tool defaults")
        if db.execute("UPDATE settings SET value=? WHERE key='application' AND value=?",
                      (json.dumps(value | OVERLAY), old)).rowcount != 1:
            raise ValueError("Settings row identity")
    journal = stage / "state/runtime/description-extractor-events"
    if journal.parent.resolve(strict=True) != journal.parent:
        raise ValueError("Journal directory identity")
    os.close(os.open(journal, os.O_CREAT | os.O_EXCL | os.O_WRONLY | os.O_NOFOLLOW, 0o600))


def verify_isolation():
    if {name for _, name in socket.if_nameindex()} != {"lo"}:
        raise ValueError("Non-loopback network")
    for target, source in (("/etc/hosts", "/input/routes/hosts.synthetic"),
                           ("/etc/nsswitch.conf", "/input/routes/nsswitch.synthetic")):
        if (not os.path.samefile(target, source)
                or not os.statvfs(target).f_flag & os.ST_RDONLY):
            raise ValueError("Unbound or writable resolver file")
    resolved = socket.getaddrinfo("www.youtube.com", 443, socket.AF_UNSPEC, socket.SOCK_STREAM)
    if {item[4][0] for item in resolved} != {"192.0.2.23"}:
        raise ValueError("Resolver identity")


if __name__ == "__main__":
    if sys.argv[1:] == ["verify-isolation"]:
        verify_isolation()
    elif len(sys.argv) == 3 and sys.argv[1] == "seed":
        seed(Path(sys.argv[2]))
    else:
        raise SystemExit(2)
