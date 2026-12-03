"""Validate the held request and form host-owned DEB custody evidence."""
import json
from pathlib import Path
import re
import sys

from deb_intake import ARTIFACT, DIGEST, PRODUCER, PRODUCT, RUN, SIZE, TREE, WORKFLOW
from deb_members import CONTROL, FILE_LIMIT, MEMBERS

MAIN = "7308f3e4fc7e2e48c74d9b9871b6be62a4d67317"
REF = "codex2-ad043f60-deb-custody-held"
REPO = "anaxonda/burrata"


def request(data, head):
    expected = {"custodyHead": head, "acceptedMain": MAIN, "producerRun": RUN, "producerHead": PRODUCER,
                "productSha": PRODUCT, "productTree": TREE, "archive": {"id": ARTIFACT, "size": SIZE, "sha256": DIGEST}}
    if data != expected:
        raise ValueError("DEB custody request pins")


def projection(raw, package):
    keys = {"member", "bytes", "sha256"}
    if (set(package) != keys or type(package["bytes"]) is not int or not 0 < package["bytes"] <= FILE_LIMIT
            or re.fullmatch(r"(?i)burrata_0\.1\.66_amd64\.deb", package["member"]) is None
            or re.fullmatch(r"[0-9a-f]{64}", package["sha256"]) is None):
        raise ValueError("Bounded DEB member identity")
    if set(raw) != {"control", "members"} or raw["control"] != CONTROL or set(raw["members"]) != MEMBERS:
        raise ValueError("Incomplete DEB custody metadata")
    for value in raw["members"].values():
        if (set(value) != {"size", "sha256"} or type(value["size"]) is not int
                or not 0 < value["size"] <= FILE_LIMIT or re.fullmatch(r"[0-9a-f]{64}", value["sha256"]) is None):
            raise ValueError("Bounded DEB member digest evidence")
    return {
        "schema": "burrata.deb-custody.v1", "producerRun": RUN, "producerWorkflow": WORKFLOW,
        "producerHead": PRODUCER, "productSha": PRODUCT, "productTree": TREE,
        "archive": {"id": ARTIFACT, "size": SIZE, "sha256": DIGEST},
        "deb": package, **raw,
    }


def read(path, limit):
    with Path(path).open("rb") as source:
        raw = source.read(limit + 1)
    if not 0 < len(raw) <= limit:
        raise ValueError("Custody evidence size")
    return json.loads(raw)


if __name__ == "__main__":
    mode, *args = sys.argv[1:]
    if mode == "request":
        request(read(args[0], 4096), args[1])
    elif mode == "projection":
        print(json.dumps(projection(read(args[0], 8192), read(args[1], 1024)), sort_keys=True))
    else:
        raise SystemExit(2)
