"""Held CI-only B checkpoint reader using the exact previously qualified A DEB."""
import argparse
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import tempfile
import time

from adapter import Arm, load_harness, verify_binary
from github_ports import GitHubPorts, REPO
from github_ports import Actions
from preflight import ObservationFailure, READER, WRITER, checkpoint_projection, verify_observations
from seed_boundary import MAX_CHECKPOINT, seed
from staging import Archive, receive, select_deb, verify_metadata

PIN = Archive(46886225180, 15614836243, READER, 923767682,
              "f51c8b5d99becb087aa27ceeac4e047648fa905d516439105b6135e6695a43c1")
ELF = "261dba918ebb0124b9fbf97c0cee302aeb02fb458742f96864dff1d771aeb01d"
BRANCH = "codex4-step-b-reader-qualification"


def route(env):
    expected = {"GITHUB_ACTIONS": "true", "GITHUB_REPOSITORY": REPO,
                "GITHUB_EVENT_NAME": "workflow_dispatch", "GITHUB_RUN_ATTEMPT": "1",
                "GITHUB_REF": f"refs/heads/{BRANCH}", "RUNNER_ENVIRONMENT": "github-hosted",
                "RUNNER_OS": "Linux", "RUNNER_ARCH": "X64", "ImageOS": "ubuntu22"}
    if any(env.get(key) != value for key, value in expected.items()):
        raise ValueError("unreviewed reader route")
    commit = env["GITHUB_SHA"]
    if len(commit) != 40 or any(c not in "0123456789abcdef" for c in commit):
        raise ValueError("invalid workflow SHA")
    if env.get("GITHUB_WORKFLOW_SHA") != commit:
        raise ValueError("workflow and execution SHA mismatch")
    run_id = env["GITHUB_RUN_ID"]
    if not run_id.isascii() or not run_id.isdigit() or not 0 < int(run_id) < 10**16:
        raise ValueError("invalid run ID")
    return commit, int(run_id)


def verify_dispatch_inputs(event):
    expected = {"full_matrix": "true", "tests_only": "false", "linux_only": "false",
                "test_filter": "", "test_all_targets": "false", "vitest_files": "",
                "playback_redteam": "false", "live_only": "false"}
    inputs = event.get("inputs")
    if not isinstance(inputs, dict) or set(inputs) - set(expected):
        raise ValueError("invalid full matrix input set")
    if inputs.get("full_matrix") != "true" or any(inputs.get(key, default) != default
                                                    for key, default in expected.items()):
        raise ValueError("reader requires the unfiltered full matrix")


def restore_case(ports, root, executable, case):
    scope = ports.sample_scope(root, 0, case)
    try:
        return scope.run(executable, native_phases=False)
    finally:
        try:
            if scope.close_and_verify_empty() is not True:
                raise RuntimeError("scope still populated")
        except Exception:
            raise ScopeNotEmpty("private reader scope could not be verified") from None


class ScopeNotEmpty(RuntimeError):
    pass


def seed_cases(bootstrap, cases, raw):
    source_path = bootstrap / "profile" / "burrata.sqlite"
    if source_path.is_symlink() or not source_path.is_file():
        raise ValueError("missing initialized private database")
    evidence = []
    with closing(sqlite3.connect(source_path.as_uri() + "?mode=ro", uri=True, timeout=2)) as source:
        for directory, negative in cases:
            profile = directory / "profile"
            profile.mkdir(mode=0o700)
            with closing(sqlite3.connect(profile / "burrata.sqlite", timeout=2)) as dest:
                source.backup(dest)
                evidence.append(seed(dest, raw, negative=negative))
    return evidence


def execute(ports, root, raw):
    evidence = {"schemaVersion": 1, "status": "held-failed", "writerProductCommit": WRITER,
                "readerSource": READER, "readerRunId": PIN.run, "readerArtifactId": PIN.artifact,
                "readerZipSha256": PIN.digest, "writerCheckpointSha256": hashlib.sha256(raw).hexdigest(),
                "scopeCleanupVerified": True, "packageCleanupVerified": True}
    lease = None
    stage = "checkpoint"
    try:
        checkpoint = json.loads(raw)
        checkpoint_projection(checkpoint)
        stage = "runner-preflight"
        ports.preflight(root)
        stage = "artifact-metadata"
        metadata = ports.metadata(PIN.artifact)
        verify_metadata(PIN, metadata)
        identity = metadata["workflow_run"]
        if (identity["head_branch"] != "codex4-step-a-qualification"
                or any(type(identity.get(key)) is not int or identity[key] != 1418340341
                       for key in ("repository_id", "head_repository_id"))):
            raise ValueError("A artifact branch mismatch")
        stage = "artifact-archive"
        archive = root / "reader.zip"
        with ports.stream(PIN.artifact) as stream:
            receive(stream, archive, PIN.size, PIN.digest)
        stage = "deb-manifest"
        deb = root / "reader.deb"
        evidence["readerDebSha256"] = select_deb(archive, deb)
        archive.unlink()
        stage = "install"
        lease = ports.package_lease(deb)
        executable = lease.install_and_verify_tuple()
        verify_binary(Arm(PIN.digest, ELF), executable)
        evidence["readerElfSha256"] = ELF
        stage = "bootstrap"
        directories = {case: root / case for case in ("bootstrap", "positive", "negative")}
        for directory in directories.values():
            directory.mkdir(mode=0o700)
        if restore_case(ports, directories["bootstrap"], executable, "bootstrap") != {"ready": True}:
            raise ValueError("bootstrap not ready")
        stage = "seed"
        evidence["seeds"] = seed_cases(directories["bootstrap"],
                                      [(directories["positive"], False), (directories["negative"], True)], raw)
        stage = "positive"
        positive = restore_case(ports, directories["positive"], executable, "positive")
        stage = "negative"
        negative = restore_case(ports, directories["negative"], executable, "negative")
        stage = "restore-assertions"
        verify_observations(checkpoint, positive, negative)
        evidence.update(status="passed", restoredSelectedOccurrence=True, duplicateRejected=True)
    except ObservationFailure as error:
        evidence.update(failedStage=stage, assertionFailures=error.labels)
    except ScopeNotEmpty:
        evidence.update(failedStage=stage, scopeCleanupVerified=False, packageCleanupVerified=False)
    except Exception:
        evidence["failedStage"] = stage
    finally:
        if lease is not None and evidence["scopeCleanupVerified"]:
            try:
                if lease.remove_and_verify_absent() is not True:
                    raise RuntimeError("unverified package teardown")
            except Exception:
                evidence.update(status="held-failed", packageCleanupVerified=False)
                evidence.setdefault("failedStage", "package-cleanup")
    evidence["requiresRunnerDisposal"] = not (evidence["scopeCleanupVerified"] and evidence["packageCleanupVerified"])
    return evidence


class ReaderActions(Actions):
    def endpoint(self, artifact):
        if type(artifact) is not int or artifact != PIN.artifact:
            raise ValueError("artifact outside exact A input")
        return f"https://api.github.com/repos/{REPO}/actions/artifacts/{artifact}"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for field in ("checkpoint", "receipt", "harness"):
        parser.add_argument("--" + field, type=Path, required=True)
    args = parser.parse_args()
    env = os.environ
    commit, run_id = route(env)
    with Path(env["GITHUB_EVENT_PATH"]).open("rb") as event:
        content = event.read(131073)
    if len(content) > 131072:
        raise ValueError("event envelope too large")
    verify_dispatch_inputs(json.loads(content))
    scratch = Path(env["RUNNER_TEMP"]).resolve(strict=True)
    for path in (args.checkpoint, args.receipt):
        if not path.is_absolute() or path.resolve() != path or not path.is_relative_to(scratch):
            raise ValueError("unowned evidence path")
    if scratch.stat().st_uid != os.getuid():
        raise ValueError("runner scratch is not owned")
    if args.receipt.exists():
        raise FileExistsError("receipt already exists")
    with args.checkpoint.open("rb") as stream:
        raw = stream.read(MAX_CHECKPOINT + 1)
    if not 0 < len(raw) <= MAX_CHECKPOINT:
        raise ValueError("checkpoint size outside limits")
    load_harness(args.harness)
    ports = GitHubPorts(token=env["GH_TOKEN"], harness=args.harness, image="ubuntu-22.04",
                       version=env["ImageVersion"], manager_env=env,
                       job_started_epoch=int(time.time()))
    ports.actions = ReaderActions(env["GH_TOKEN"], ports.check_budget)
    source = ports.actions.json(f"https://api.github.com/repos/{REPO}/actions/runs/{PIN.run}")
    if any(type(source.get(key)) is not type(value) or source[key] != value for key, value in {
        "id": PIN.run, "head_sha": PIN.commit, "head_branch": "codex4-step-a-qualification",
        "workflow_id": 383929453, "run_attempt": 1, "status": "completed", "conclusion": "success",
    }.items()):
        raise ValueError("A source CI identity mismatch")
    root = Path(tempfile.mkdtemp(prefix="held-b-reader-", dir=scratch))
    evidence = execute(ports, root, raw)
    evidence.update(executionCommit=commit, runId=run_id, runAttempt=1)
    if not evidence["requiresRunnerDisposal"]:
        try:
            shutil.rmtree(root)
        except OSError:
            evidence.update(status="held-failed", failedStage="scratch-cleanup", requiresRunnerDisposal=True)
    data = json.dumps(evidence, separators=(",", ":"), allow_nan=False).encode() + b"\n"
    if len(data) > 16384:
        raise ValueError("typed receipt too large")
    with args.receipt.open("xb") as stream:
        stream.write(data)
    return 0 if evidence["status"] == "passed" else 1


if __name__ == "__main__":
    raise SystemExit(main())
