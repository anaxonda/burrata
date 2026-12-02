"""Offline gate for reusing the exact hosted AppImage bytes."""
import hashlib
import json
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import downloads_receipt as downloads

PACKAGE = "burrata-downloads-ax-appimage"
WORKFLOW = 383929453


def require(condition, code):
    if not condition:
        raise ValueError(code)


def pin(run, artifacts, jobs, receipt):
    expected = {"id": downloads.RUN, "run_attempt": 1, "workflow_id": WORKFLOW,
                "head_sha": downloads.HARNESS, "status": "completed", "conclusion": "success",
                "event": "workflow_dispatch"}
    require(all(type(run.get(k)) is type(v) and run[k] == v for k, v in expected.items()),
            "hosted-run-not-verified")
    candidates = [a for a in artifacts if a.get("name") == PACKAGE]
    require(len(candidates) == 1, "package-artifact-ambiguous")
    artifact, = candidates
    digest = artifact.get("digest")
    require(artifact.get("expired") is False and artifact.get("workflow_run", {}).get("id") == downloads.RUN
            and isinstance(digest, str) and re.fullmatch(r"sha256:[a-f0-9]{64}", digest)
            and type(artifact.get("size_in_bytes")) is int and artifact["size_in_bytes"] > 0,
            "package-artifact-provenance")
    downloads.verify(receipt, artifacts, jobs)
    return {
        "run": downloads.RUN, "attempt": 1, "harnessCommit": downloads.HARNESS,
        "sourceCommit": downloads.PRODUCT, "sourceTree": downloads.TREE,
        "artifactId": artifact["id"], "zipSha256": digest.removeprefix("sha256:"),
        "zipBytes": artifact["size_in_bytes"], "appImageSha256": receipt["packageSha256"],
        "elfSha256": receipt["binarySha256"],
    }


def verify_intake(path, expected, *, archive=False):
    require(path.is_file() and not path.is_symlink(), "package-path")
    if archive:
        require(path.stat().st_size == expected["zipBytes"], "archive-size")
    with path.open("rb") as stream:
        require(hashlib.file_digest(stream, "sha256").hexdigest() ==
                expected["zipSha256" if archive else "appImageSha256"], "package-digest")


if __name__ == "__main__":
    if len(sys.argv) != 5:
        raise SystemExit("usage: intake.py RUN ARTIFACTS JOBS RECEIPT")
    print(json.dumps(pin(*(downloads.load(path, 128 * 1024) for path in sys.argv[1:])),
                     sort_keys=True, indent=2))
