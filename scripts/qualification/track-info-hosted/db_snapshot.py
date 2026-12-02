"""Bounded logical database fingerprint for the owned synthetic fixture."""
from contextlib import closing
from hashlib import sha256
import sqlite3


def fingerprint(path):
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True, timeout=1)) as db:
        db.execute("PRAGMA trusted_schema=OFF")
        db.execute("BEGIN")
        version = db.execute("PRAGMA user_version").fetchone()[0]
        if version != 17 or db.execute("PRAGMA page_count").fetchone()[0] > 4096:
            raise ValueError("cancel-db-shape")
        digest = sha256(f"schema {version}\n".encode("ascii"))
        size = 0
        for statement in db.iterdump():
            record = statement.encode("utf-8")
            size += len(record)
            if size > 16 * 1024**2:
                raise ValueError("cancel-db-bound")
            digest.update(len(record).to_bytes(8, "big"))
            digest.update(record)
        return digest.hexdigest()
