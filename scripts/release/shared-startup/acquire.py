"""Fetch only the exact approved Arm A source archive, into hosted scratch."""
from hashlib import sha256
import os
from pathlib import Path
import sys
import time

from transport import Actions

ROOT = "https://api.github.com/repos/anaxonda/burrata/actions"
RUN = 47227713597
JOB = 144686856184
ARTIFACT = 15786800914
SIZE = 265479145
DIGEST = "4f356a1af4fd55e598937c463d36611c95f35721051b035c6efb727c43b95bda"
HEAD = "b8d88bad462c46fda0aaeb810b638a4b18ca5c46"
SOURCE = "61476387a2f0d38ecc0bf2d7d21d1db6cb81eea1"
TREE = "f377e72675599633cf9d42743efc11dbac71e1f4"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def bind(client):
    run = client.json(f"{ROOT}/runs/{RUN}/attempts/1", limit=128 * 1024)
    require(all(run.get(k) == v for k, v in {
        "id": RUN, "workflow_id": 383929454, "run_attempt": 1, "head_sha": HEAD,
        "event": "workflow_dispatch", "status": "completed", "conclusion": "failure",
        "head_branch": "codex-matched-startup-release-held",
    }.items()), "wrong shared-media producer run")
    page = client.json(f"{ROOT}/runs/{RUN}/attempts/1/jobs?per_page=100", limit=128 * 1024)
    jobs = page["jobs"]
    expected = {
        144686325351: "success", 144686439478: "success", 144686443140: "skipped",
        JOB: "success", 144686856205: "success", 144697737892: "failure",
        144697740608: "skipped", 144697740907: "skipped",
    }
    require(page["total_count"] == len(jobs) == len(expected)
            and {job["id"]: job["conclusion"] for job in jobs} == expected
            and all(job["run_id"] == RUN and job["head_sha"] == HEAD and job["run_attempt"] == 1
                    and job["status"] == "completed" for job in jobs), "wrong producer jobs")
    by_id = {job["id"]: job for job in jobs}
    require(by_id[JOB]["name"].startswith(
                "build (x86_64-unknown-linux-gnu, ubuntu-22.04, deb, startup-A, A, " + SOURCE[:30])
            and by_id[144697737892]["name"] == "matched-startup-parity", "wrong Arm A or parity job")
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
