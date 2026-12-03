"""Fetch only the exact approved Arm A source archive, into hosted scratch."""
from hashlib import sha256
import os
from pathlib import Path
import sys
import time

from transport import Actions

ROOT = "https://api.github.com/repos/anaxonda/burrata/actions"
RUN = 47216305118
JOB = 144646758902
ARTIFACT = 15781079962
SIZE = 265479131
DIGEST = "0903431de7044422e66bf5170366fd5a2e4b2c8e1c4068503cd89aeafc7ba423"
HEAD = "38d7d8329263afcb144766985cd96e266b4de6ba"
SOURCE = "61476387a2f0d38ecc0bf2d7d21d1db6cb81eea1"
TREE = "f377e72675599633cf9d42743efc11dbac71e1f4"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def bind(client):
    run = client.json(f"{ROOT}/runs/{RUN}/attempts/1", limit=128 * 1024)
    require(all(run.get(k) == v for k, v in {
        "id": RUN, "workflow_id": 383929454, "run_attempt": 1, "head_sha": HEAD,
        "event": "workflow_dispatch", "status": "completed", "conclusion": "success",
    }.items()), "wrong shared-media producer run")
    page = client.json(f"{ROOT}/runs/{RUN}/attempts/1/jobs?per_page=100", limit=128 * 1024)
    jobs = page["jobs"]
    require(page["total_count"] == len(jobs) == 6, "incomplete producer job inventory")
    require({j["id"] for j in jobs if j["conclusion"] == "success"} == {144646624733, JOB, 144646758891}
            and all(j["run_id"] == RUN and j["head_sha"] == HEAD and j["run_attempt"] == 1
                    and j["conclusion"] in {"success", "skipped"} for j in jobs), "wrong producer jobs")
    artifact = client.metadata(ARTIFACT)
    parent = artifact["workflow_run"]
    require(artifact["id"] == ARTIFACT and artifact["name"] == f"matched-startup-deb-A-{SOURCE}"
            and artifact["expired"] is False and artifact["size_in_bytes"] == SIZE
            and artifact["digest"] == f"sha256:{DIGEST}" and parent["id"] == RUN
            and parent["head_sha"] == HEAD and parent["repository_id"] == 1418340341
            and parent["head_repository_id"] == 1418340341, "wrong shared-media archive")


def acquire(dest):
    deadline = time.monotonic() + 180
    client = Actions(os.environ.pop("GH_TOKEN"), lambda: deadline - time.monotonic())
    bind(client)
    digest = sha256()
    remaining = SIZE
    with client.stream(ARTIFACT) as source, dest.open("xb") as output:
        while remaining:
            block = source.read(min(remaining, 1024**2))
            require(bool(block), "truncated shared-media source ZIP")
            remaining -= len(block)
            digest.update(block)
            output.write(block)
        require(not source.read(1) and digest.hexdigest() == DIGEST, "shared-media source ZIP integrity failure")


if __name__ == "__main__":
    acquire(Path(sys.argv[1]))
