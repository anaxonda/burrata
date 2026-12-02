"""Bounded-buffer SHA-256 for the Jammy system Python inside the sandbox."""
import hashlib


def sha256_file(stream):
    digest = hashlib.sha256()
    while block := stream.read(1024 * 1024):
        digest.update(block)
    return digest.hexdigest()
