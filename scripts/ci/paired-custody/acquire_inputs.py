"""Acquire only exact, previously published archives; keep credentials here."""
from hashlib import sha256
import json
import os
from pathlib import Path
import sys
import time

from custody import artifact, need, parity_bundle, terminal
from transport import Actions

ROOT = "https://api.github.com/repos/anaxonda/burrata/actions"
HERE = Path(__file__).resolve().parent


CUSTODY_JOB = "paired-custody-abi"
SKIPPED_JOBS = frozenset({
    "Checks (${{ matrix.os }})", "isolated-jammy-closure", "Select CI coverage",
    "startup-compositor-smoke", "paired-populated-startup", "Frontend tests (ubuntu-22.04)",
    "Browser extension checks", "paired-weston-prefix", "Direct resolver compatibility (ubuntu-22.04)",
    "Linux configured bundle targets", "Linux installed live qualification", "isolated-jammy-cache-preflight",
})


class JobInventoryError(ValueError):
    """Only fixed codes are allowed in the external verdict."""


def inspect_jobs(page, run_id, sha):
    jobs = page.get("jobs")
    if (not isinstance(jobs, list) or type(page.get("total_count")) is not int
            or page["total_count"] != len(jobs)):
        raise JobInventoryError("invalid-job-inventory")
    ids = set()
    names = set()
    selected = None
    for job in jobs:
        name, job_id = job.get("name"), job.get("id")
        if not isinstance(name, str) or (name != CUSTODY_JOB and name not in SKIPPED_JOBS):
            raise JobInventoryError("unexpected-job")
        if (name in names or type(job_id) is not int or job_id <= 0 or job_id in ids
                or type(job.get("run_id")) is not int or job["run_id"] != run_id
                or job.get("head_sha") != sha
                or type(job.get("run_attempt")) is not int or job["run_attempt"] != 1):
            raise JobInventoryError("invalid-job-identity")
        names.add(name)
        ids.add(job_id)
        if name == CUSTODY_JOB:
            if job.get("status") != "in_progress" or job.get("conclusion") is not None:
                raise JobInventoryError("inactive-custody-job")
            selected = job_id
        elif job.get("status") != "completed" or job.get("conclusion") != "skipped":
            raise JobInventoryError("non-skipped-sibling")
    if selected is None:
        raise JobInventoryError("missing-custody-job")
    return selected, names == SKIPPED_JOBS | {CUSTODY_JOB}


def bind_jobs(read_page, run_id, sha, deadline, clock=time.monotonic, sleep=time.sleep):
    bound_job = None
    while clock() < deadline:
        try:
            page = read_page()
        except TimeoutError as error:
            raise JobInventoryError("job-inventory-timeout") from error
        identity, complete = inspect_jobs(page, run_id, sha)
        if bound_job is not None and identity != bound_job:
            raise JobInventoryError("invalid-job-identity")
        bound_job = identity
        remaining = deadline - clock()
        if remaining < 0:
            break
        if complete:
            return identity
        sleep(min(1, remaining))
    raise JobInventoryError("job-inventory-timeout")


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


def main(dest, phase):
    end = time.monotonic() + 240
    token = os.environ.pop("GH_TOKEN")
    client = Actions(token, lambda: end - time.monotonic())
    pins = json.loads((HERE / "pins.json").read_bytes())
    prefix, apps = pins["prefix"], pins["apps"]
    run_id = int(os.environ["GITHUB_RUN_ID"])
    sha = os.environ["GITHUB_SHA"]
    now = client.json(f"{ROOT}/runs/{run_id}/attempts/1", limit=128 * 1024)
    need(all(now.get(key) == value for key, value in {
        "id": run_id, "head_sha": sha, "run_attempt": 1, "workflow_id": 383929453,
        "path": ".github/workflows/ci.yml", "head_branch": "codex-paired-stock-abi-held",
        "event": "workflow_dispatch", "status": "in_progress",
    }.items()), "wrong custody run")
    deadline = time.monotonic() + 20
    inventory_client = Actions(token, lambda: deadline - time.monotonic())
    job_id = bind_jobs(
        lambda: inventory_client.json(f"{ROOT}/runs/{run_id}/attempts/1/jobs?per_page=100", limit=256 * 1024),
        run_id, sha, deadline,
    )
    identity = dest / "job-id"
    if identity.exists():
        need(identity.read_text().strip() == str(job_id), "custody job identity changed")
    else:
        identity.write_text(str(job_id) + "\n")
    if phase == "identity":
        return
    get_run(client, prefix, {prefix["job"]})
    get_run(client, apps, {apps["prepareJob"], apps["sealJob"], apps["parityJob"],
                           apps["A"]["job"], apps["B"]["job"]})
    if phase == "apps":
        receipt = dest / "prefix-abi.sha256"
        need(not receipt.is_symlink() and receipt.is_file()
             and receipt.read_text().strip() == prefix["receiptSha256"], "prefix ABI admission missing")
        parity_bundle(dest / "parity.zip", apps)
        payloads = (("A", apps["A"]["artifact"]), ("B", apps["B"]["artifact"]))
        for _, pin in payloads:
            artifact(client.metadata(pin["artifact"]), pin, apps)
        for label, pin in payloads:
            copy_archive(client, pin, dest / f"{label}.zip")
        return
    need(phase == "prefix", "unexpected acquisition phase")
    parity = apps["parity"]
    artifact(client.metadata(parity["artifact"]), parity, apps)
    copy_archive(client, parity, dest / "parity.zip")
    parity_bundle(dest / "parity.zip", apps)
    artifact(client.metadata(prefix["artifact"]), prefix, prefix)
    copy_archive(client, prefix, dest / "prefix.zip")


if __name__ == "__main__":
    destination = Path(sys.argv[1])
    try:
        main(destination, sys.argv[2])
    except JobInventoryError as error:
        (destination / "job-inventory-failure").write_text(str(error) + "\n")
        raise
