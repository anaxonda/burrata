"""Held exclusive dispatch route through the repository's existing CI workflow."""
from dataclasses import dataclass
from pathlib import Path
import os
import re

from readiness import coordinate
from github_ports import GitHubPorts, REPO

REPOSITORY_ID = 1418340341
WORKFLOW = ".github/workflows/ci.yml"
WORKFLOW_ID = 383929453
JOB = "populated-startup-readiness"


@dataclass(frozen=True)
class Route:
    ref: str
    workflow_commit: str


def validate(route, env):
    if (not re.fullmatch(r"[0-9a-f]{40}", route.workflow_commit)
            or not re.fullmatch(r"refs/heads/[A-Za-z0-9][A-Za-z0-9._/-]*", route.ref)):
        raise ValueError("invalid reviewed route")
    expected = {
        "GITHUB_ACTIONS": "true", "GITHUB_REPOSITORY": REPO,
        "GITHUB_REPOSITORY_ID": str(REPOSITORY_ID), "GITHUB_EVENT_NAME": "workflow_dispatch",
        "GITHUB_RUN_ATTEMPT": "1", "GITHUB_JOB": JOB, "GITHUB_REF": route.ref,
        "GITHUB_SHA": route.workflow_commit, "GITHUB_WORKFLOW_SHA": route.workflow_commit,
        "GITHUB_WORKFLOW_REF": f"{REPO}/{WORKFLOW}@{route.ref}",
        "STARTUP_DIAGNOSTIC": "true", "STARTUP_DIAGNOSTIC_SHA": route.workflow_commit, "RUNNER_ENVIRONMENT": "github-hosted",
        "RUNNER_OS": "Linux", "RUNNER_ARCH": "X64", "ImageOS": "ubuntu22",
    }
    run_id = env.get("GITHUB_RUN_ID", "")
    runner = env.get("RUNNER_NAME", "")
    if (any(env.get(key) != value for key, value in expected.items())
            or not re.fullmatch(r"[1-9][0-9]{0,15}", run_id)
            or not re.fullmatch(r"GitHub Actions [0-9]+", runner)):
        raise ValueError("job outside reviewed route")
    return int(run_id), runner


def bind_job(read_json, route, run_id, runner):
    prefix = f"https://api.github.com/repos/{REPO}/actions"
    run_url = f"{prefix}/runs/{run_id}"
    run = read_json(run_url)
    for field, expected in {
        "id": run_id, "run_attempt": 1, "workflow_id": WORKFLOW_ID, "path": WORKFLOW,
        "event": "workflow_dispatch", "head_branch": route.ref.removeprefix("refs/heads/"),
        "head_sha": route.workflow_commit, "status": "in_progress",
    }.items():
        if type(run.get(field)) is not type(expected) or run[field] != expected:
            raise ValueError("GitHub run identity mismatch")
    for field in ("repository", "head_repository"):
        identity = run.get(field) or {}
        if type(identity.get("id")) is not int or identity["id"] != REPOSITORY_ID:
            raise ValueError("GitHub run repository mismatch")

    page = read_json(f"{run_url}/attempts/1/jobs?per_page=100", limit=128 * 1024)
    jobs = page.get("jobs")
    if (not isinstance(jobs, list) or type(page.get("total_count")) is not int
            or page["total_count"] != len(jobs) or len(jobs) != 12):
        raise ValueError("incomplete GitHub job inventory")
    selected = [job for job in jobs if job.get("name") == JOB]
    if len(selected) != 1 or any(job.get("status") != "completed" or job.get("conclusion") != "skipped"
                                for job in jobs if job.get("name") != JOB):
        raise ValueError("diagnostic route is not exclusive")
    job = selected[0]
    attempt = job.get("run_attempt")
    if type(attempt) is not int or attempt != 1:
        raise ValueError("GitHub job attempt mismatch")
    job_id = job.get("id")
    if (type(job_id) is not int or not 0 < job_id < 10**16
            or type(job.get("run_id")) is not int or job["run_id"] != run_id
            or job.get("head_sha") != route.workflow_commit or job.get("status") != "in_progress"
            or job.get("runner_name") != runner or job.get("labels") != ["ubuntu-22.04"]):
        raise ValueError("GitHub job identity mismatch")
    return job_id


def run(route, harness, env=None, *, ports_factory=GitHubPorts):
    """Use reviewed ref/SHA pins and discover only GitHub-allocated IDs."""
    env = dict(os.environ if env is None else env)
    run_id, runner = validate(route, env)
    scratch = Path(env["RUNNER_TEMP"]).resolve(strict=True)
    if not scratch.is_dir() or scratch.stat().st_uid != os.geteuid():
        raise ValueError("unexpected runner scratch owner")
    marker = scratch / f"burrata-startup-{run_id}.attempted"
    with marker.open("x") as claim:
        claim.write("1\n")
    started = env.get("STARTUP_JOB_STARTED_EPOCH", "")
    if not re.fullmatch(r"[1-9][0-9]{0,12}", started):
        raise ValueError("missing workflow budget origin")
    ports = ports_factory(job_started_epoch=int(started), token=env["GH_TOKEN"], harness=Path(harness), image="ubuntu-22.04",
                          version=env["ImageVersion"],
                          manager_env={key: env[key] for key in
                                       ("HOME", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS")
                                       if key in env})
    job_id = bind_job(ports.actions.json, route, run_id, runner)
    producer = ports.actions.json(f"https://api.github.com/repos/{REPO}/actions/runs/47191042340", limit=128 * 1024)
    if any(producer.get(key) != value for key, value in {
        "id": 47191042340, "workflow_id": 383929454, "path": ".github/workflows/release.yml",
        "head_sha": "e26703b194c6b28a04cdb8edf01fc36f49db3300",
        "event": "workflow_dispatch", "run_attempt": 1, "status": "completed", "conclusion": "success",
    }.items()):
        raise ValueError("unexpected standalone DEB producer")
    return coordinate(ports, scratch, run_id=run_id, job_id=job_id)
