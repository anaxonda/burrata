#!/usr/bin/python3 -I
"""Journal fixed fixture classes before emitting the reviewed extractor response."""
import os
import stat
import sys
from pathlib import Path
from runpy import run_path

FIXTURE = Path("/input/routes/fixture-youtube-extractor.py")
JOURNAL = "/run/private/description-extractor-events"


def emit(args, fixture, journal, stream):
    response = fixture["output"](args)
    labels = dict(zip((fixture["GOOD"], fixture["MALFORMED"], fixture["WRONG"]),
                      (b"available", b"malformed", b"wrong-id"), strict=True))
    label = b"rejected"
    if response is not None:
        label = b"search" if args[-1] == fixture["RESULTS"] else labels[args[-1].split("=")[-1]]
    fd = os.open(journal, os.O_WRONLY | os.O_APPEND | os.O_NOFOLLOW | os.O_NONBLOCK)
    try:
        info = os.fstat(fd)
        if not (stat.S_ISREG(info.st_mode) and info.st_uid == os.getuid()
                and stat.S_IMODE(info.st_mode) == 0o600 and info.st_nlink == 1
                and info.st_size < 512):
            raise ValueError("Journal identity")
        data = label + b"\n"
        if os.write(fd, data) != len(data):
            raise OSError("Journal write")
    finally:
        os.close(fd)
    if response is None:
        return 2
    print(response, file=stream)
    return 0


if __name__ == "__main__":
    raise SystemExit(emit(sys.argv[1:], run_path(str(FIXTURE)), JOURNAL, sys.stdout))
