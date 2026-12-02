"""Hosted-only Step B compatibility gate with a separate allowlisted receipt."""
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
from tempfile import mkdtemp

from writer import capture, git, PRODUCT, PRODUCT_TREE, require, WriterStageError

BRANCH = "refs/heads/codex4-step-b-writer-qualification"
CONTEXT = {
    "GITHUB_ACTIONS": "true",
    "GITHUB_REPOSITORY": "anaxonda/burrata",
    "GITHUB_REF": BRANCH,
    "GITHUB_EVENT_NAME": "workflow_dispatch",
    "GITHUB_RUN_ATTEMPT": "1",
    "GITHUB_JOB": "test",
    "RUNNER_OS": "Linux",
    "RUNNER_ARCH": "X64",
    "ImageOS": "ubuntu22",
    "RUNNER_ENVIRONMENT": "github-hosted",
}
INPUTS = {
    "full_matrix": True, "tests_only": False, "linux_only": False, "test_filter": "",
    "test_all_targets": False, "vitest_files": "", "playback_redteam": False, "live_only": False,
}


def validate_context(env, event):
    require(all(env.get(key) == value for key, value in CONTEXT.items()), "unexpected hosted CI context")
    sha = env["GITHUB_SHA"]
    run = env["GITHUB_RUN_ID"]
    require(re.fullmatch(r"[0-9a-f]{40}", sha) and env["GITHUB_WORKFLOW_SHA"] == sha
            and re.fullmatch(r"[1-9][0-9]*", run), "invalid CI identity")
    inputs = event["inputs"]
    require("full_matrix" in inputs and not inputs.keys() - INPUTS.keys(), "unexpected hosted CI input")
    for key, expected in INPUTS.items():
        actual = inputs.get(key, expected)
        if type(expected) is bool and isinstance(actual, str):
            require(actual in {"true", "false"}, "invalid hosted CI boolean")
            actual = actual == "true"
        require(type(actual) is type(expected) and actual == expected, "unexpected hosted CI input")
    return sha, int(run)


def validate_checkout(repo, sha):
    identity = git(repo, "show", "-s", "--format=%H%n%P%n%s", "HEAD").decode().splitlines()
    require(identity[:2] == [sha, PRODUCT] and identity[2].endswith("[skip ci]"), "qualification ancestry differs")
    changed = git(repo, "diff", "--name-only", PRODUCT, sha).decode().splitlines()
    require(".github/workflows/ci.yml" in changed and
            all(path == ".github/workflows/ci.yml" or path.startswith("scripts/ci/step-b-compat/")
                for path in changed), "qualification child changes product paths")
    require(not git(repo, "diff", "--name-only", "HEAD"), "tracked hosted checkout is not clean")


def reader_job(token, run_id, sha):
    from github_ports import Actions
    import time

    deadline = time.monotonic() + 30
    url = f"https://api.github.com/repos/anaxonda/burrata/actions/runs/{run_id}/attempts/1/jobs?per_page=100"
    jobs = Actions(token, lambda: deadline - time.monotonic()).json(url, limit=262_144)
    return verify_reader_job(jobs, run_id, sha)


def verify_reader_job(jobs, run_id, sha):
    require(type(jobs["total_count"]) is int and jobs["total_count"] == len(jobs["jobs"]),
            "incomplete hosted job inventory")
    matches = [job for job in jobs["jobs"] if job["name"] == "Checks (ubuntu-22.04)"]
    require(len(matches) == 1, "unexpected hosted compatibility job")
    job = matches[0]
    require(job["status"] == "in_progress" and job["head_sha"] == sha
            and type(job["id"]) is int and job["id"] > 0
            and type(job["run_id"]) is int and job["run_id"] == run_id
            and type(job["run_attempt"]) is int and job["run_attempt"] == 1,
            "unexpected hosted compatibility job")
    names = {"Check playback matching before desktop builds", "Run native test suite with the decode fixture",
             "Verify exact Step A command receipts", "Retain exact Step A command receipts"}
    stock = [step for step in matches[0]["steps"] if step["name"] in names]
    require(len(stock) == len(names) and {step["name"] for step in stock
                                        if step["conclusion"] == "success"} == names,
            "stock eight receipts were not finalized first")
    return job["id"]


def apt_command(limit, *arguments):
    return ["sudo", "-n", "/usr/bin/timeout", "--kill-after=5s", f"{limit}s", "apt-get", *arguments]


def execute_reader(repo, root, token, env):
    from github_ports import RUNTIME_PACKAGES

    receipt = root / "typed-reader-receipt.json"
    commands = [
        (90, apt_command(75, "update")),
        (120, apt_command(105, "--no-remove", "install", "-y", *RUNTIME_PACKAGES)),
    ]
    with (root / "runtime-setup.log").open("xb") as output:
        for timeout, command in commands:
            subprocess.run(command, env=env, stdout=output, stderr=subprocess.STDOUT,
                           stdin=subprocess.DEVNULL, check=True, timeout=timeout)
    command = [sys.executable, "-B", str(Path(__file__).with_name("reader.py")),
               "--checkpoint", str(root / "checkpoint.json"), "--receipt", str(receipt),
               "--harness", str(repo / "scripts/release/smoke-installed.py")]
    with (root / "reader.log").open("xb") as output:
        result = subprocess.run(command, env=dict(env, GH_TOKEN=token), stdout=output,
                                stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL, timeout=615)
    with receipt.open("rb") as stream:
        payload = stream.read(16_385)
    require(0 < len(payload) <= 16_384, "typed reader receipt exceeds boundary")
    return json.loads(payload), result.returncode


def main():
    stage = "identity"
    evidence = None
    try:
        os.umask(0o077)
        env = dict(os.environ)
        sha, run_id = validate_context(env, json.loads(Path(env["GITHUB_EVENT_PATH"]).read_bytes()))
        repo = Path(env["GITHUB_WORKSPACE"]).resolve()
        temp = Path(env["RUNNER_TEMP"]).resolve(strict=True)
        validate_checkout(repo, sha)
        evidence = {
            "schemaVersion": 1, "status": "held-failed", "sourceCommit": PRODUCT, "sourceTree": PRODUCT_TREE,
            "qualificationCommit": sha, "workflowId": 383929453, "runId": run_id, "attempt": 1,
        }
        token = env.pop("GH_TOKEN")
        os.environ.pop("GH_TOKEN", None)
        root = Path(mkdtemp(prefix="step-b-compat-", dir=temp))
        stage = "writer"
        diagnostic = {"phase": "stock-identity"}
        evidence["writerDiagnostic"] = diagnostic
        evidence["jobId"] = reader_job(token, run_id, sha)
        diagnostic["phase"] = "admission"
        stock_log = temp / "step-a-receipts/bundle/app-tests.log"
        _, evidence["writer"] = capture(repo, root, env, stock_log, diagnostic)
        del evidence["writerDiagnostic"]
        stage = "reader"
        reader, reader_exit = execute_reader(repo, root, token, env)
        require((reader["writerProductCommit"], reader["executionCommit"], reader["runId"], reader["runAttempt"])
                == (PRODUCT, sha, run_id, 1)
                and type(reader["runId"]) is int and type(reader["runAttempt"]) is int
                and reader["writerCheckpointSha256"] == evidence["writer"]["checkpointSha256"],
                "reader receipt identity differs from writer")
        evidence["reader"] = reader
        if reader["requiresRunnerDisposal"]:
            # Leave unverified processes and their private files to disposable runner teardown.
            raise ValueError("reader cleanup unverified")
        stage = "finalize"
        shutil.rmtree(root)
        validate_checkout(repo, sha)
        require(reader_exit == 0 and reader["status"] == "passed", "installed reader rehearsal failed")
        evidence["status"] = "passed"
    except Exception as error:
        # Raw profile, cargo, provider, URL and filesystem data stays in private scratch.
        print(f"Step B compatibility failed in {stage} ({type(error).__name__}).")
        if evidence is None:
            return 1
        evidence["failedStage"] = stage
        if stage == "writer":
            evidence["writerDiagnostic"]["code"] = (
                error.code if isinstance(error, WriterStageError) else type(error).__name__
            )
    payload = json.dumps(evidence, indent=2, allow_nan=False).encode() + b"\n"
    require(len(payload) <= 16_384, "compatibility receipt exceeds bound")
    with (temp / "step-b-compat-receipt.json").open("xb") as output:
        output.write(payload)
    return 0 if evidence["status"] == "passed" else 1


if __name__ == "__main__":
    raise SystemExit(main())
