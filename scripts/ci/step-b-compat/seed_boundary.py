"""Seed an already-open, caller-owned disposable A database in one transaction."""
import hashlib
import json

from preflight import QUEUE, SESSION, checkpoint_projection, duplicate_negative

ENGINE = "playbackEngine.v1"
MAX_CHECKPOINT = 64 * 1024


def seed(connection, raw, *, negative=False):
    if not 0 < len(raw) <= MAX_CHECKPOINT:
        raise ValueError("checkpoint exceeds the private payload bound")
    genuine = json.loads(raw)
    queue, session = checkpoint_projection(genuine)
    if "tracks" in session:
        raise ValueError("session must restore via separate queue")
    if negative:
        queue = duplicate_negative(genuine)["queue"]
    rows = [(QUEUE, queue), (SESSION, session), (ENGINE, "native")]
    encoded = [(key, json.dumps(value, separators=(",", ":"), allow_nan=False)) for key, value in rows]
    with connection:
        connection.executemany(
            "INSERT INTO settings(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", encoded
        )
        stored = dict(connection.execute("SELECT key,value FROM settings WHERE key IN (?,?,?)",
                                         (QUEUE, SESSION, ENGINE)))
        if stored != dict(encoded):
            raise ValueError("private seed did not round-trip")
    seed_bytes = json.dumps(encoded, separators=(",", ":")).encode()
    return {"checkpointSha256": hashlib.sha256(raw).hexdigest(),
            "seedSha256": hashlib.sha256(seed_bytes).hexdigest(),
            "case": "duplicate-occurrences" if negative else "restore-selected"}
