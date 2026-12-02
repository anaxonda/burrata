"""Bounded streaming SHA-256 on system Python 3.10."""
from hashlib import sha256

LIMIT = 2 * 1024**3
BLOCK = 1024**2


def sha256_stream(source, *, limit=LIMIT):
    if type(limit) is not int or not 0 <= limit <= LIMIT:
        raise ValueError("digest-limit")
    digest = sha256()
    remaining = limit
    while True:
        data = source.read(min(BLOCK, remaining + 1))
        if not data:
            return digest.hexdigest()
        remaining -= len(data)
        if remaining < 0:
            raise ValueError("digest-size")
        digest.update(data)
