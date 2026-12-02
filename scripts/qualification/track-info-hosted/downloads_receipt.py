"""Validate the small typed receipt against exact hosted run and artifact metadata."""
import json
from pathlib import Path
import re
import sys

RUN = 46920303988
HARNESS = "cf3444062b997889cd3ad3512132e47ab8f27cc5"
PRODUCT = "292e800c8672ed01dc7e41a422a6d6350efeb17c"
TREE = "555999c339c8c1fbf312e2897bcf2f5c4e418cae"
ACTOR = "edd6d03e0834728a73ee1d05be38a3d02a3552cf62a04e214278c7c2067b196d"
EXPECTED = {
    "sourceCommit": PRODUCT, "sourceTree": TREE, "harnessCommit": HARNESS,
    "installerRun": RUN, "actorSha256": ACTOR, "packageJob": "downloads-ax-package",
    "observationJob": "downloads-ax-observe", "cleanupVerified": True, "exactJobsMatched": True,
    "queueUnchanged": True, "releasePublicationAuthorized": False, "result": "success",
    "outcome": "verified-description-and-value",
}


def unique(pairs):
    result = dict(pairs)
    if len(pairs) != len(result):
        raise ValueError("duplicate field")
    return result


def load(path, limit):
    with Path(path).open("rb") as stream:
        raw = stream.read(limit + 1)
    if len(raw) > limit:
        raise ValueError("oversized receipt")
    return json.loads(raw, object_pairs_hook=unique)


def verify(receipt, artifacts, jobs):
    if receipt.keys() != EXPECTED.keys() | {"installerArtifact", "binarySha256", "packageSha256"}:
        raise ValueError("unexpected receipt fields")
    for key, value in EXPECTED.items():
        if type(receipt[key]) is not type(value) or receipt[key] != value:
            raise ValueError("unexpected " + key)
    for name in ("binarySha256", "packageSha256"):
        if not isinstance(receipt[name], str) or not re.fullmatch(r"[0-9a-f]{64}", receipt[name]):
            raise ValueError("invalid digest " + name)
    package = [item for item in artifacts if item["name"] == "burrata-downloads-ax-appimage"]
    if len(package) != 1 or type(receipt["installerArtifact"]) is not int or receipt["installerArtifact"] <= 0:
        raise ValueError("ambiguous package artifact")
    if package[0]["id"] != receipt["installerArtifact"]:
        raise ValueError("wrong package artifact")
    live = [job for job in jobs if job["conclusion"] != "skipped"]
    if sorted(job["name"] for job in live) != ["downloads-ax-observe", "downloads-ax-package"]:
        raise ValueError("unexpected active jobs")
    if any(job["head_sha"] != HARNESS or job["conclusion"] != "success" for job in live):
        raise ValueError("wrong or failed job")


if __name__ == "__main__":
    try:
        verify(load(sys.argv[1], 8192), load(sys.argv[2], 65536), load(sys.argv[3], 65536))
    except (OSError, ValueError, KeyError, TypeError):
        raise SystemExit("typed hosted AX success receipt failed validation") from None
    print("Exact two-job typed hosted AX receipt verified.")
