"""Fixed joined-source package-pin contract for the held Downloads AX scope."""
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import sys

SOURCE = "292e800c8672ed01dc7e41a422a6d6350efeb17c"
TREE = "555999c339c8c1fbf312e2897bcf2f5c4e418cae"
WEBKIT = "usr/lib/x86_64-linux-gnu/webkit2gtk-4.1/WebKitWebProcess"
TOOLS = "usr/lib/Burrata/resources/tools/x86_64-unknown-linux-gnu"
MEMBERS = frozenset((
    "AppRun", "usr/bin/burrata", "apprun-hooks/linuxdeploy-plugin-gtk.sh",
    "apprun-hooks/linuxdeploy-plugin-gstreamer.sh", f"{TOOLS}/burrata-mcp", f"{TOOLS}/node",
    "usr/lib/Burrata/resources/mcp/server.cjs", WEBKIT,
))
SCHEMA = "burrata.downloads-description-package-pins.v1"


def sha(value):
    return type(value) is str and re.fullmatch(r"[0-9a-f]{64}", value) is not None


def unique(pairs):
    result = dict(pairs)
    if len(pairs) != len(result):
        raise ValueError("duplicate pin field")
    return result


def parse(raw):
    assert 0 < len(raw) <= 8192
    report = json.loads(raw, object_pairs_hook=unique)
    assert type(report) is dict and set(report) == {
        "schema", "sourceCommit", "sourceTree", "installerRun", "installerArtifact",
        "packageSha256", "payloadPath", "files",
    }
    assert (report["schema"], report["sourceCommit"], report["sourceTree"]) == (SCHEMA, SOURCE, TREE)
    assert all(type(report[key]) is int and report[key] > 0 for key in ("installerRun", "installerArtifact"))
    assert sha(report["packageSha256"])
    payload = report["payloadPath"]
    assert type(payload) is str and re.fullmatch(r"/var/tmp/[A-Za-z0-9._-]+/payload", payload)
    assert Path(payload).parent.name not in {".", ".."}
    assert type(report["files"]) is dict and set(report["files"]) == MEMBERS
    assert all(sha(digest) for digest in report["files"].values())
    return report


def approved(path, digest):
    assert sha(digest)
    with Path(path).open("rb") as stream:
        raw = stream.read(8193)
    assert hashlib.sha256(raw).hexdigest() == digest
    report = parse(raw)
    payload = Path(report["payloadPath"])
    assert payload.resolve(strict=True) == payload
    for directory in (payload.parent, payload):
        info = directory.stat()
        assert info.st_uid == os.getuid() and stat.S_IMODE(info.st_mode) == 0o700
    return report


if __name__ == "__main__":
    try:
        pins = approved(*sys.argv[1:])
    except (AssertionError, TypeError, ValueError, OSError):
        raise SystemExit("Held package pins unavailable or invalid") from None
    print(pins["payloadPath"])
    print(json.dumps(pins, separators=(",", ":"), sort_keys=True))
