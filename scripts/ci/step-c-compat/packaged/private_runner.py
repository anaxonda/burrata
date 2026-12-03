"""Held hosted C checkpoint to packaged B reader lane. Only typed evidence leaves scratch."""
import argparse
from contextlib import closing
from hashlib import sha256
import json
import math
import os
from pathlib import Path
import re
import shutil
import sqlite3
import sys
import tempfile
import time
from zipfile import ZipFile

if __package__:
    from .package_member import admit_package_member
    from .public_observations import encoded, require, verify
else:
    from package_member import admit_package_member
    from public_observations import encoded, require, verify

REPO = "anaxonda/burrata"
PREFIX = f"https://api.github.com/repos/{REPO}/actions"
C = "c818cab43feae81d836d1c20dc4219781b5bb675"
B = "e26703b194c6b28a04cdb8edf01fc36f49db3300"
B_QUALIFICATION = "7c0865bb84ec856632c3641a02fe6f15b8e5a9da"
B_BRANCH = "codex4-step-b-reader-qualification"
B_RUN = 46923819472
KEYS = ("nativePlaybackQueue.v1", "nativePlaybackSession.v1", "playbackEngine.v1")
CASES = ("positive", "duplicate", "mixed-revision")
BOOTSTRAP = "bootstrap"
HELPERS = {"adapter.py", "github_ports.py", "preflight.py", "reader.py", "reader_worker.py",
           "seed_boundary.py", "staging.py"}
PUBLIC_FAILURES = {
    "checkpoint-identity", "checkpoint-occurrence-and-range", "checkpoint-provenance", "positive-occurrence",
    "positive-visible-queue", "positive-visible-selected-track", "duplicate-explicit-rejection",
    "duplicate-idle-empty-fallback", "mixed-revision-explicit-rejection", "mixed-revision-idle-empty-fallback",
    "seed-digests-not-distinct",
}


def digest(data):
    return sha256(data).hexdigest()


def bounded(path, cap):
    with path.open("rb") as stream:
        data = stream.read(cap + 1)
    require(0 < len(data) <= cap, "bounded-evidence-size")
    return data


def identity(data, expected, code):
    require(all(type(data.get(key)) is type(value) and data[key] == value for key, value in expected.items()), code)


def is_sha(value, n=64):
    return isinstance(value, str) and re.fullmatch(rf"[a-f0-9]{{{n}}}", value) is not None


def validate_pins(pins, upstream):
    identity(pins, {"state": "accepted-B-matrix-pending-reviewed-C-dispatch", "readerProductCommit": B,
                    "writerProductCommit": C}, "acceptance-and-execution-held")
    candidate = pins["candidateQualification"]
    identity(candidate, {"sourceCommit": B_QUALIFICATION, "branch": B_BRANCH, "runId": B_RUN,
                         "workflowId": 383929453, "attempt": 1, "event": "workflow_dispatch"},
             "unexpected-B-candidate")
    for key, artifact, cap in (("acceptedPackage", f"burrata-linux-{B_QUALIFICATION}", 1024**3),
                               ("acceptedInstalledReceipt", f"burrata-linux-live-{B_QUALIFICATION}", 16_384)):
        part = pins.get(key)
        require(isinstance(part, dict) and part.get("name") == artifact
                and type(part.get("id")) is int and part["id"] > 0
                and type(part.get("bytes")) is int and 0 < part["bytes"] <= cap
                and is_sha(part.get("archiveSha256")), "accepted-artifact-pin-missing")
    require(pins["acceptedPackage"].get("debSha256") is None
            and pins.get("packageMemberAdmission") == "same-run-canonical-archive"
            and is_sha(pins.get("qualifiedElfSha256"))
            and pins.get("writerRuntimeManifestSha256") ==
            "277f1355858b3a227da6a22f062e9fb582d79d53b524593edb1a7cf48bd08a08",
            "accepted-digests-missing")
    require(pins.get("reviewedHostedExecution") is None
            and is_sha(upstream.get("executionSha"), 40)
            and type(upstream.get("runId")) is int and upstream["runId"] > 0,
            "reviewed-runtime-identity-missing")
    return {"commit": upstream["executionSha"], "runId": upstream["runId"],
            "branch": "codex4-step-c-format-qualification"}


def validate_environment(execution, env):
    identity(env, {"GITHUB_ACTIONS": "true", "GITHUB_REPOSITORY": REPO,
                   "GITHUB_EVENT_NAME": "workflow_dispatch", "GITHUB_RUN_ATTEMPT": "1",
                   "GITHUB_REF": "refs/heads/" + execution["branch"], "GITHUB_SHA": execution["commit"],
                   "GITHUB_WORKFLOW_SHA": execution["commit"], "GITHUB_JOB": "test",
                   "GITHUB_WORKFLOW_REF": REPO + "/.github/workflows/ci.yml@refs/heads/" + execution["branch"], "GITHUB_RUN_ID": str(execution["runId"]),
                   "RUNNER_OS": "Linux", "RUNNER_ARCH": "X64", "ImageOS": "ubuntu22",
                   "RUNNER_ENVIRONMENT": "github-hosted"}, "execution-route-mismatch")


def bind_writer(raw, upstream, pins, execution):
    identity(upstream, {"schemaVersion": 1, "lane": "step-c-b-runtime-compat", "productSha": C,
                        "repository": REPO, "ref": "refs/heads/" + execution["branch"],
                        "workflow": ".github/workflows/ci.yml", "job": "test",
                        "predecessorSourceSha": B, "executionSha": execution["commit"],
                        "runId": execution["runId"], "attempt": 1,
                        "runtimeManifestSha256": pins["writerRuntimeManifestSha256"]},
             "C-runtime-receipt-identity")
    identity(upstream["runtime"], {"writer": C, "reader": B, "verifiedRustReceipts": 2,
                                   "cPayloadSha256": digest(raw)}, "C-actual-runtime-payload-hash")
    checkpoint = json.loads(raw)["checkpoint"]
    checkpoint_sha = digest(encoded(checkpoint))
    for key, actual in (("writerRuntimePayloadSha256", digest(raw)),
                        ("writerCheckpointSha256", checkpoint_sha)):
        require(pins.get(key) in (None, actual), "C-approved-writer-digest")
    return checkpoint, checkpoint_sha


def verify_source_metadata(ports, pins):
    src = ports.actions.json(f"{PREFIX}/runs/{B_RUN}", limit=65_536)
    identity(src, {"id": B_RUN, "head_sha": B_QUALIFICATION, "head_branch": B_BRANCH, "workflow_id": 383929453,
                   "run_attempt": 1, "event": "workflow_dispatch", "status": "completed", "conclusion": "success"},
             "B-run-not-accepted")
    jobs = ports.actions.json(f"{PREFIX}/runs/{B_RUN}/attempts/1/jobs?per_page=100", limit=262_144)
    require(type(jobs["total_count"]) is int and jobs["total_count"] == len(jobs["jobs"]), "B-job-inventory")
    installed = [job for job in jobs["jobs"] if job["name"] == "Linux installed live qualification"]
    require(len(installed) == 1 and type(installed[0].get("id")) is int and installed[0]["id"] > 0,
            "B-installed-job-missing")
    identity(installed[0], {"id": pins["acceptedInstalledReceipt"]["jobId"], "run_id": B_RUN, "run_attempt": 1, "head_sha": B_QUALIFICATION,
                            "status": "completed", "conclusion": "success"}, "B-installed-job-not-accepted")
    for which in ("acceptedPackage", "acceptedInstalledReceipt"):
        pin = pins[which]
        meta = ports.metadata(pin["id"])
        identity(meta, {"id": pin["id"], "name": pin["name"], "size_in_bytes": pin["bytes"],
                        "digest": "sha256:" + pin["archiveSha256"], "expired": False}, "B-artifact-identity")
        identity(meta["workflow_run"], {"id": B_RUN, "head_sha": B_QUALIFICATION, "head_branch": B_BRANCH,
                                        "repository_id": 1418340341, "head_repository_id": 1418340341},
                 "B-artifact-source")
    return installed[0]["id"]


def verify_installed_archive(path, elf_sha):
    with ZipFile(path) as archive:
        entries = archive.infolist()
        require(len(entries) == 1 and entries[0].filename == "installed-smoke.json"
                and 0 < entries[0].file_size <= 16_384, "B-installed-receipt-inventory")
        receipt = json.loads(archive.read(entries[0]))
    identity(receipt, {"schemaVersion": 1, "platform": "linux", "sourceCommit": B_QUALIFICATION,
                       "sourceRunId": str(B_RUN), "status": "passed", "binarySha256": elf_sha},
             "B-installed-receipt-identity")
    checks = receipt["checks"]
    timing, pcm, undo = (checks[key] for key in ("startupTiming", "nativeAudio", "queueUndo"))
    samples, median = timing["nightlySamples"], timing["nightlyMedianMs"]
    require(type(samples) is int and 0 <= samples <= 5 and
            (type(median) in (int, float) and math.isfinite(median) and median > 0 if samples == 5
             else median is None), "B-installed-history")
    limit = min(5000, 2 * median) if samples == 5 else 5000
    page, captured = timing.get("pageToInteractiveMs"), pcm.get("capturedSeconds")
    require(type(page) in (int, float) and math.isfinite(page) and page >= 0
            and type(captured) in (int, float) and math.isfinite(captured) and captured > 0,
            "B-installed-startup-or-pcm")
    identity(pcm, {"channels": 2, "sampleRate": 44100, "sampled": True}, "B-installed-startup-or-pcm")
    require(type(timing["limitMs"]) in (int, float) and timing["limitMs"] == limit
            and type(timing["launchToInteractiveMs"]) in (int, float)
            and 0 <= timing["launchToInteractiveMs"] <= limit,
            "B-installed-startup-or-pcm")
    identity(undo, {"observedBranch": "C", "localFixtures": True, "queueRevisionAdvancedOnce": True,
                    "claimedIncomingRetained": True, "tokenConsumed": True, "mixerPcmObserved": True},
             "B-installed-undo")


def seed_cases(bootstrap, roots, checkpoint):
    q, s = checkpoint["queue"], checkpoint["session"]
    positive = (q, s)
    variants = (positive, ({**q, "entryIds": ["fixture-second", "fixture-second"]}, s),
                (q, {**s, "queueRevision": 6}))
    database = bootstrap / "profile/burrata.sqlite"
    require(database.is_file() and not database.is_symlink(), "private-bootstrap-database-missing")
    evidence = {}
    with closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True, timeout=2)) as source:
        for case, (queue, session) in zip(CASES, variants, strict=True):
            profile = roots[case] / "profile"
            profile.mkdir(mode=0o700)
            binding = {key: encoded(value).decode() for key, value in zip(KEYS, (queue, session, "native"), strict=True)}
            with closing(sqlite3.connect(profile / "burrata.sqlite", timeout=2)) as dest:
                source.backup(dest)
                with dest:
                    dest.executemany("INSERT INTO settings(key,value) VALUES(?,?) "
                                     "ON CONFLICT(key) DO UPDATE SET value=excluded.value", binding.items())
                    loaded = dict(dest.execute("SELECT key,value FROM settings WHERE key IN (?,?,?)", KEYS))
                    require(loaded == binding, "private-seed-readback")
            evidence[case] = digest(encoded(loaded))
    require(len(set(evidence.values())) == 3, "private-seed-digests-not-distinct")
    return evidence


def exercise(ports, root, checkpoint, checkpoint_sha, pins, receive, select_deb, restore_case, scope_error, verify_binary):
    require("tracks" not in checkpoint["session"], "split-checkpoint-required")
    package, installed = pins["acceptedPackage"], pins["acceptedInstalledReceipt"]
    receipt = {"schemaVersion": 1, "state": "held-failed", "readerProductCommit": B,
               "readerQualificationCommit": B_QUALIFICATION, "readerRunId": B_RUN, "writerProductCommit": C,
               "writerCheckpointSha256": checkpoint_sha,
               "scopeCleanupVerified": True, "packageCleanupVerified": True}
    lease = None
    stage = "runner-preflight"
    try:
        ports.preflight(root)
        stage = "source-metadata"
        receipt["readerInstalledJobId"] = verify_source_metadata(ports, pins)
        for pin, filename in ((installed, "installed.zip"), (package, "reader.zip")):
            stage = "artifact-stream"
            with ports.stream(pin["id"]) as stream:
                receive(stream, root / filename, pin["bytes"], pin["archiveSha256"])
            if pin is installed:
                stage = "installed-receipt"
                verify_installed_archive(root / filename, pins["qualifiedElfSha256"])
                (root / filename).unlink()
        stage = "deb-manifest"
        deb = root / "reader.deb"
        member = admit_package_member(root / "reader.zip")
        receipt["packageMemberAdmission"] = member
        require(select_deb(root / "reader.zip", deb) == member["debSha256"], "B-DEB-manifest-digest")
        (root / "reader.zip").unlink()
        stage = "install"
        lease = ports.package_lease(deb)
        executable = lease.install_and_verify_tuple()
        verify_binary(pins["qualifiedElfSha256"], executable)
        receipt.update(readerArtifactId=package["id"], readerArchiveSha256=package["archiveSha256"],
                       readerDebSha256=member["debSha256"], readerElfSha256=pins["qualifiedElfSha256"],
                       readerInstalledReceiptArtifactId=installed["id"])
        roots = {case: root / case for case in (BOOTSTRAP, *CASES)}
        for directory in roots.values():
            directory.mkdir(mode=0o700)
        stage = BOOTSTRAP
        require(restore_case(ports, roots[BOOTSTRAP], executable, BOOTSTRAP) == {"ready": True},
                "private-bootstrap-not-ready")
        stage = "seed"
        receipt["transactionalSeedSha256"] = seed_cases(roots[BOOTSTRAP], roots, checkpoint)
        observations = {}
        for case in CASES:
            stage = case
            label = "positive" if case == "positive" else "negative"
            observations[case] = restore_case(ports, roots[case], executable, label)
        stage = "public-assertions"
        try:
            public = verify(checkpoint, *(observations[case] for case in CASES))
        except ValueError as error:
            receipt["failedAssertion"] = str(error) if str(error) in PUBLIC_FAILURES else "projection-invalid"
            raise
        receipt.update(public, state="passed")
    except scope_error:
        receipt.update(failedStage=stage, scopeCleanupVerified=False, packageCleanupVerified=False)
    except Exception:
        receipt["failedStage"] = stage
    finally:
        if lease is not None and receipt["scopeCleanupVerified"]:
            try:
                require(lease.remove_and_verify_absent() is True, "owned-package-cleanup-unverified")
            except Exception:
                receipt.update(state="held-failed", packageCleanupVerified=False)
                receipt.setdefault("failedStage", "package-cleanup")
    receipt["requiresRunnerDisposal"] = not (receipt["scopeCleanupVerified"] and receipt["packageCleanupVerified"])
    return receipt


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("pins", "writer-output", "writer-receipt", "receipt", "reader-helpers", "harness"):
        parser.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    try:
        pins = json.loads(bounded(args.pins, 16_384))
        env = dict(os.environ)
        os.umask(0o077)
        scratch = Path(env["RUNNER_TEMP"]).resolve(strict=True)
        require(scratch.stat().st_uid == os.getuid(), "runner-scratch-owner")
        for path in (args.writer_output, args.writer_receipt, args.receipt):
            require(path.is_absolute() and path.resolve() == path and path.is_relative_to(scratch), "unowned-evidence-path")
        require(not os.path.lexists(args.receipt), "receipt-already-exists")
        writer = bounded(args.writer_output, 131_072)
        upstream_bytes = bounded(args.writer_receipt, 16_384)
        upstream = json.loads(upstream_bytes)
        execution = validate_pins(pins, upstream)
        validate_environment(execution, env)
        checkpoint, checkpoint_sha = bind_writer(writer, upstream, pins, execution)
        helpers = args.reader_helpers.resolve(strict=True)
        helper_pins = pins["readerHelperSha256"]
        require(set(helper_pins) == HELPERS and all(digest(bounded(helpers / name, 65_536)) == helper_pins[name]
                                                    for name in HELPERS), "reviewed-reader-helper-bytes")
        sys.path.insert(0, str(helpers))
        from adapter import Arm, load_harness, verify_binary
        from github_ports import Actions, GitHubPorts
        from reader import ScopeNotEmpty, restore_case
        from staging import receive, select_deb

        load_harness(args.harness)
        allowed = {pins[k]["id"] for k in ("acceptedPackage", "acceptedInstalledReceipt")}

        class ExactActions(Actions):
            def endpoint(self, artifact):
                require(type(artifact) is int and artifact in allowed, "unreviewed-B-artifact")
                return f"{PREFIX}/artifacts/{artifact}"

        ports = GitHubPorts(token=env["GH_TOKEN"], harness=args.harness, image="ubuntu-22.04",
                           version=env["ImageVersion"], manager_env=env, job_started_epoch=int(time.time()))
        ports.actions = ExactActions(env["GH_TOKEN"], ports.check_budget)
        root = Path(tempfile.mkdtemp(prefix="c-to-b-private-", dir=scratch))
        result = exercise(ports, root, checkpoint, checkpoint_sha, pins, receive, select_deb, restore_case, ScopeNotEmpty,
                          lambda expected, path: verify_binary(Arm("", expected), path))
        result.update(executionCommit=execution["commit"], executionRunId=execution["runId"], executionAttempt=1,
                      writerRuntimePayloadSha256=digest(writer), upstreamRuntimeReceiptSha256=digest(upstream_bytes))
        if not result["requiresRunnerDisposal"]:
            try:
                shutil.rmtree(root)
            except OSError:
                result.update(state="held-failed", failedStage="scratch-cleanup", requiresRunnerDisposal=True)
        payload = encoded(result) + b"\n"
        require(len(payload) <= 16_384, "public-receipt-bound")
        with args.receipt.open("xb") as output:
            output.write(payload)
        return 0 if result["state"] == "passed" else 1
    except Exception as error:
        print(f"Held packaged B intake refused ({type(error).__name__}).")
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
