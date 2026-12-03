"""Project bounded inert role evidence from the exact post-install worker."""
import hashlib
import json
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parent
MARKERS = {"outcome": "synthetic-mount-markers-verified",
           "separateFromSupervisor": True, "audioStarted": False}
SOCKETS = {"outcome": "synthetic-socket-roles-verified", "appWriterOnly": True,
           "recorderReaderOnly": True, "observerDenied": True, "peersPinned": True,
           "roleDescriptorsClosed": True, "socketNodesRemoved": True, "audioStarted": False,
           "hostDeniedWhileListening": True, "ownedStageRemoved": True}


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def exact(value, expected):
    return (type(value) is dict and value.keys() == expected.keys()
            and all(type(value[k]) is type(item) and value[k] == item for k, item in expected.items()))


def project(raw, status):
    pins = {
        "payloadSha256": sha(ROOT / "role-preflight" / "PAYLOAD.SHA256"),
        "inventorySha256": sha(ROOT / "expected-build-inventory.tsv"),
        "archiveSha256": "706763714e5d19fc7ab2572a6418506e3a4a5d5960e99309707b58117e6b40cb",
    }
    result = {"schema": "burrata.pulse-role-preflight-worker.v1", "phase": "role-preflight-refused",
              "pins": pins, "audioStarted": False}
    if status != 0 or not 0 < len(raw) <= 8192:
        return result
    try:
        markers, sockets, binary = map(json.loads, raw.splitlines())
    except (ValueError, RecursionError):
        return result
    if (not exact(markers, MARKERS) or not exact(sockets, SOCKETS) or type(binary) is not dict
            or set(binary) != {"binarySha256", "packageDatabaseUnchanged"}
            or binary["packageDatabaseUnchanged"] is not True
            or type(binary["binarySha256"]) is not str
            or not re.fullmatch("[0-9a-f]{64}", binary["binarySha256"])):
        return result
    return {**result, "phase": "role-preflight-verified", "markers": markers, "sockets": sockets, **binary}


def bounded_read(path, limit=8192):
    with Path(path).open("rb") as stream:
        return stream.read(limit + 1)


def valid_refusal(record):
    return exact(record, project(b"", 1))


def require_pass(record):
    if type(record) is not dict or record.get("phase") != "role-preflight-verified":
        return False
    try:
        rebuilt = project(b"\n".join(json.dumps(value).encode() for value in (
            record["markers"], record["sockets"],
            {key: record[key] for key in ("binarySha256", "packageDatabaseUnchanged")},
        )), 0)
    except KeyError:
        return False
    return exact(record, rebuilt)


if __name__ == "__main__":
    first, second = sys.argv[1:]
    if first == "--require-pass":
        sys.exit(not require_pass(json.loads(bounded_read(second))))
    print(json.dumps(project(bounded_read(first), int(second)), sort_keys=True))
