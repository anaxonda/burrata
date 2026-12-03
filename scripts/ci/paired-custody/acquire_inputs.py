"""Acquire only exact, previously published archives; keep credentials here."""
from hashlib import sha256
import json
import os
from pathlib import Path
import sys
import time

from custody import artifact, need, terminal
from transport import Actions

ROOT = "https://api.github.com/repos/anaxonda/burrata/actions"
HERE = Path(__file__).resolve().parent


def get_run(client, pin, expected):
    url = f"{ROOT}/runs/{pin['run']}"
    run = client.json(f"{url}/attempts/1", limit=128 * 1024)
    page = client.json(f"{url}/attempts/1/jobs?per_page=100", limit=256 * 1024)
    need(page["total_count"] == len(page["jobs"]), "incomplete producer inventory")
    terminal(run, page["jobs"], pin, expected)


def copy_archive(client, pin, dest):
    expected = pin["archiveBytes"]
    need(0 < expected <= 300_000_000, "archive exceeds transfer bound")
    digest = sha256()
    with client.stream(pin["artifact"]) as source, dest.open("xb") as target:
        remaining = expected
        while remaining:
            chunk = source.read(min(remaining, 1024**2))
            need(bool(chunk), "truncated hosted archive")
            digest.update(chunk)
            remaining -= len(chunk)
            target.write(chunk)
        need(not source.read(1) and digest.hexdigest() == pin["archiveSha256"], "invalid hosted archive")


def main(dest):
    end = time.monotonic() + 240
    client = Actions(os.environ.pop("GH_TOKEN"), lambda: end - time.monotonic())
    pins = json.loads((HERE / "pins.json").read_bytes())
    prefix, apps = pins["prefix"], pins["apps"]
    run_id = int(os.environ["GITHUB_RUN_ID"])
    sha = os.environ["GITHUB_SHA"]
    now = client.json(f"{ROOT}/runs/{run_id}/attempts/1", limit=128 * 1024)
    need(all(now.get(key) == value for key, value in {
        "id": run_id, "head_sha": sha, "run_attempt": 1, "workflow_id": 383929453,
        "path": ".github/workflows/ci.yml", "head_branch": "codex-paired-custody-abi-held",
        "event": "workflow_dispatch", "status": "in_progress",
    }.items()), "wrong custody run")
    page = client.json(f"{ROOT}/runs/{run_id}/attempts/1/jobs?per_page=100", limit=256 * 1024)
    jobs = page["jobs"]
    active = [job for job in jobs if job["name"] == "paired-custody-abi"]
    need(page["total_count"] == len(jobs) == 13 and len(active) == 1
         and all(job["run_id"] == run_id and job["head_sha"] == sha and job["run_attempt"] == 1 for job in jobs)
         and active[0]["status"] == "in_progress"
         and all(job["conclusion"] == "skipped" for job in jobs if job not in active),
         "custody route is not exclusive")
    (dest / "job-id").write_text(str(active[0]["id"]))
    get_run(client, prefix, {prefix["job"]})
    get_run(client, apps, {apps["prepareJob"], apps["A"]["job"], apps["B"]["job"]})
    for label, pin, producer in (
        ("prefix", prefix, prefix), ("A", apps["A"]["artifact"], apps), ("B", apps["B"]["artifact"], apps),
    ):
        meta = client.metadata(pin["artifact"])
        artifact(meta, pin, producer)
        copy_archive(client, pin, dest / f"{label}.zip")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
