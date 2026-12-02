"""Verify a caller-supplied archive without extraction or network access."""
import hashlib
from pathlib import Path
import json
import re
import sys
from zipfile import ZipFile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from portable_hash import sha256_stream
from intake import downloads, require, verify_intake


def verify_archive(path, envelope):
    require(envelope["run"] == downloads.RUN and envelope["attempt"] == 1,
            "archive-run")
    verify_intake(path, envelope, archive=True)
    with ZipFile(path) as archive:
        members = archive.infolist()
        require(len(members) == 2 and {item.filename for item in members} ==
                {"burrata.AppImage", "package.json"}, "archive-members")
        receipt_info = archive.getinfo("package.json")
        require(0 < receipt_info.file_size <= 8192, "build-receipt-size")
        raw = archive.read(receipt_info)
        receipt = json.loads(raw, object_pairs_hook=downloads.unique)
        fields = {"sourceCommit": downloads.PRODUCT, "sourceTree": downloads.TREE,
                  "run": downloads.RUN, "attempt": 1, "harnessCommit": downloads.HARNESS}
        require(isinstance(receipt, dict) and receipt.keys() == fields.keys() | {"packageSha256"}
                and all(type(receipt[k]) is type(v) and receipt[k] == v for k, v in fields.items()),
                "build-receipt-provenance")
        digest = receipt["packageSha256"]
        require(isinstance(digest, str) and re.fullmatch(r"[a-f0-9]{64}", digest), "build-member-digest")
        member = archive.getinfo("burrata.AppImage")
        require(0 < member.file_size <= 2 * 1024**3, "appimage-size")
        with archive.open(member) as stream:
            require(sha256_stream(stream) == digest, "appimage-digest")
        return {**fields, "artifactId": envelope["artifactId"], "zipSha256": envelope["zipSha256"],
                "appImageSha256": digest, "buildReceiptSha256": hashlib.sha256(raw).hexdigest()}


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("usage: package_custody.py LOCAL_ARCHIVE")
    envelope = downloads.load(Path(__file__).with_name("artifact-envelope.json"), 8192)
    print(json.dumps(verify_archive(Path(sys.argv[1]), envelope), indent=2, sort_keys=True))
