"""Held coordinator. All runner, transport and package operations are injected."""
from hashlib import file_digest
import json
from pathlib import Path
from shutil import rmtree
from tempfile import mkdtemp

import adapter
from staging import ARCHIVES, receive, select_deb, verify_metadata


RECEIPT_LIMIT = 16 * 1024
POLL_ADMISSION_DEADLINE_MS = 15_000
RUNNER_POINTS = ("spawnReturned", "discoveryLastAbsent", "discoveryFirstSeen",
                 "firstPollEntered", "readyPollEntered")
RUNNER_POLLS = ("firstPoll", "firstValidStatusPoll", "lastStatusWithoutReadyMark", "readyPoll")


def number(value, minimum=0, maximum=60_000):
    return value if type(value) in (int, float) and minimum <= value <= maximum else None


def before_or_same(earlier, later):
    return earlier == later or earlier[1] <= later[0]


def runner_bounds(runner, outcome, launch):
    if not isinstance(runner, dict):
        raise ValueError("invalid runner observations")
    bounds = {name: number(runner.get(name)) for name in RUNNER_POINTS}
    for name in RUNNER_POLLS:
        value = runner.get(name)
        pair = [number(part) for part in value] if isinstance(value, list) and len(value) == 2 else []
        bounds[name] = pair if len(pair) == 2 and None not in pair and pair[0] <= pair[1] else None
    if any(value is None and runner.get(name) is not None for name, value in bounds.items()):
        raise ValueError("invalid runner clock value")
    attempts = runner.get("pollAttempts")
    if type(attempts) is not int or not 0 <= attempts <= 60_000:
        raise ValueError("invalid poll count")
    bounds["pollAttempts"] = attempts

    spawn, absent, seen, first_entry, ready_entry = (bounds[name] for name in RUNNER_POINTS)
    first, status, missing, ready = (bounds[name] for name in RUNNER_POLLS)
    if spawn is None:
        raise ValueError("missing spawn return")
    if attempts == 0:
        if outcome == "observed" or any(bounds[name] is not None for name in (*RUNNER_POINTS[1:], *RUNNER_POLLS)):
            raise ValueError("zero polls contradict runner observations")
        return bounds

    if (first is None or first_entry is None
            or not spawn <= first_entry < POLL_ADMISSION_DEADLINE_MS or first_entry > first[0]):
        raise ValueError("first poll contradicts admission or spawn")
    if (any(point is not None and point < first_entry for point in (absent, seen))
            or (absent is not None and seen is not None and absent > seen)):
        raise ValueError("discovery observations are out of order")
    if status is not None and not before_or_same(first, status):
        raise ValueError("first status precedes first poll")
    if missing is not None and (status is None or not before_or_same(status, missing)):
        raise ValueError("status observations are out of order")

    if attempts == 1 and (any(pair is not None and pair != first for pair in (status, missing))
                          or any(point is not None and point > first[0] for point in (absent, seen))):
        raise ValueError("single poll contradicts runner observations")
    if outcome != "observed":
        if ready is not None or ready_entry is not None:
            raise ValueError("ready poll contradicts unsuccessful outcome")
        return bounds

    # Compare the deadline against the sample consumed by the harness itself.
    # Discovery observation or scheduling may put request start past that check.
    if (ready is None or status is None or ready_entry is None
            or not first_entry <= ready_entry < POLL_ADMISSION_DEADLINE_MS
            or ready_entry > ready[0] or ready[1] > launch + 0.5
            or not before_or_same(status, ready)
            or any(point is not None and point > ready[0] for point in (absent, seen))
            or (missing is not None and (attempts < 2 or missing[1] > ready_entry))
            or (attempts == 1 and (first != ready or first_entry != ready_entry))
            or (attempts > 1 and first[1] > ready_entry)):
        raise ValueError("ready poll contradicts official timing or runner order")
    return bounds


def project(result):
    outcome = result.get("outcome")
    if outcome not in ("observed", "readiness-timeout", "process-exited"):
        raise ValueError("unknown sample outcome")
    launch = number(result.get("launchToInteractiveMs"))
    page = number(result.get("pageToInteractiveMs"))
    if outcome == "observed" and (launch is None or page is None):
        raise ValueError("invalid readiness timing")
    if outcome != "observed":
        launch = page = None
    bounds = runner_bounds(result.get("runnerMonotonicMsSinceLaunchCall"), outcome, launch)
    page_marks = result.get("webviewNavigationMs") or {}
    return {
        "outcome": outcome, "launchToInteractiveMs": launch, "pageToInteractiveMs": page,
        "withinHardCeiling": launch <= adapter.HARD_GATE_MS if launch is not None else None,
        "runnerMonotonicMsSinceLaunchCall": bounds,
        "webviewNavigationMs": {name: number(page_marks.get(name)) for name in adapter.PAGE_PHASES},
        "webviewEpochOffsetFromAutomationCreationMs": number(
            result.get("webviewEpochOffsetFromAutomationCreationMs"), -599_999, 599_999),
    }


def run_worker(harness_source: Path, label: str, executable: Path, runtime_scope) -> dict:
    """Called inside the runner's already-established private process scope."""
    harness = adapter.load_harness(harness_source)
    return adapter.sample(harness, adapter.ARMS[label], executable, runtime_scope,
                          native_phases=False)


def coordinate(ports, scratch_parent: Path, *, run_id: int, job_id: int) -> bytes:
    """Return a bounded receipt from a single disposable job.

    Ports must enforce operation deadlines, exclusive disposable package ownership,
    and credential-free worker execution. A package lease and a sample scope are
    created before starting their side effects. Constructors are side-effect-free.
    Both must have idempotent teardown. Scope.run invokes run_worker in isolation.
    """
    if any(type(value) is not int or not 0 < value < 10**16 for value in (run_id, job_id)):
        raise ValueError("invalid job identity")
    receipt = {"schemaVersion": 1, "purpose": "startup-diagnostic",
               "runId": run_id, "jobId": job_id, "harnessBlob": adapter.HARNESS_BLOB,
               "productionCeilingMs": adapter.HARD_GATE_MS, "inputs": {}, "samples": [],
               "status": "inconclusive", "failedStage": None, "pairedLaunchDeltaMs": None, "deltaDirection": "C-minus-B",
               "packageAttempts": []}
    stage = "preflight"
    root = Path(mkdtemp(prefix="held-startup-", dir=scratch_parent))
    containment_verified = True
    package_verified = True
    try:
        try:
            image, version = ports.preflight(root)
            if image != "ubuntu-22.04" or not isinstance(version, str) or not (
                    1 <= len(version) <= 40 and all(char in "0123456789." for char in version)):
                raise ValueError("unexpected runner image")
            receipt["runner"] = {"image": image, "version": version}
            for label, pin in ARCHIVES.items():
                stage = "artifact-metadata"
                verify_metadata(pin, ports.metadata(pin.artifact))
                stage = "artifact-stream"
                archive = root / "archive.zip"
                with ports.stream(pin.artifact) as stream:
                    receive(stream, archive, pin.size, pin.digest)
                stage = "installer-manifest"
                digest = select_deb(archive, root / f"{label}.deb")
                archive.unlink()
                receipt["inputs"][label] = {
                    "runId": pin.run, "artifactId": pin.artifact, "commit": pin.commit,
                    "archiveBytes": pin.size, "archiveSha256": pin.digest,
                    "debSha256": digest, "expectedElfSha256": adapter.ARMS[label].binary_sha256,
                }
            stage = "dependency-prerequisites"
            declarations = {label: ports.prerequisite_digest(root / f"{label}.deb") for label in ARCHIVES}
            receipt["dependencyPrerequisites"] = {
                "declarationsSha256": declarations, "matched": declarations["B"] == declarations["C"]}
            if not receipt["dependencyPrerequisites"]["matched"]:
                raise ValueError("DEB prerequisites differ across arms")
            dependency_baseline = None
            runtime_baseline = None
            for ordinal, label in enumerate(adapter.ORDER, start=1):
                stage = "sample-budget"
                ports.check_budget()
                deb = root / f"{label}.deb"
                stage = "installer-identity"
                with deb.open("rb") as stream:
                    if file_digest(stream, "sha256").hexdigest() != receipt["inputs"][label]["debSha256"]:
                        raise ValueError("installer identity changed")
                stage = "package-preflight"
                lease = ports.package_lease(deb)
                package_verified = False
                attempt = {"ordinal": ordinal, "arm": label}
                receipt["packageAttempts"].append(attempt)
                try:
                    stage = "package-install"
                    executable = lease.install_and_verify_tuple()
                    stage = "elf-identity"
                    adapter.verify_binary(adapter.ARMS[label], executable)
                    stage = "installed-dependency-comparability"
                    dependency_digest = ports.installed_dependency_digest()
                    attempt["installedDependenciesSha256"] = dependency_digest
                    if dependency_baseline is None:
                        dependency_baseline = dependency_digest
                    if dependency_digest != dependency_baseline:
                        raise ValueError("installed dependencies drifted")
                    stage = "installed-runtime-versions"
                    runtime_versions = ports.installed_runtime_versions()
                    if runtime_baseline is None:
                        runtime_baseline = runtime_versions
                        receipt["installedRuntimeVersions"] = runtime_versions
                    if runtime_versions != runtime_baseline:
                        raise ValueError("installed runtime versions drifted")
                    stage = "scope-creation"
                    sample_root = root / f"sample-{ordinal}"
                    sample_root.mkdir(mode=0o700)
                    scope = ports.sample_scope(sample_root, ordinal, label)
                    containment_verified = False
                    try:
                        stage = "sample-worker"
                        raw = scope.run(executable, native_phases=False)
                        stage = "sample-projection"
                        sample = project(raw)
                    finally:
                        try:
                            if scope.close_and_verify_empty() is not True:
                                raise RuntimeError("scope cleanup unverified")
                            containment_verified = True
                        except Exception:
                            stage = "scope-cleanup"
                            raise
                finally:
                    try:
                        if containment_verified:
                            if lease.remove_and_verify_absent() is not True:
                                raise RuntimeError("package cleanup unverified")
                            package_verified = True
                    except Exception:
                        stage = "package-cleanup"
                        raise
                    finally:
                        attempt.update({key: lease.evidence[key] for key in (
                            "eligibility", "simulationExitCode", "installOutcome", "installExitCode")})
                stage = "sample-scratch-cleanup"
                rmtree(sample_root)
                receipt["samples"].append({"ordinal": ordinal, "arm": label, **sample,
                                           "scopeCleanup": "verified", "packageCleanup": "verified"})
            values = [sample["launchToInteractiveMs"] for sample in receipt["samples"]]
            if all(value is not None for value in values):
                receipt["pairedLaunchDeltaMs"] = [values[1] - values[0], values[2] - values[3]]
                receipt["status"] = "measurements-collected"
        except Exception:
            receipt["failedStage"] = stage
    finally:
        # An unverified process scope may still be using its profile or package.
        # Leave both to disposable runner teardown in that case.
        if containment_verified and package_verified:
            try:
                rmtree(root)
            except OSError:
                receipt.update(status="inconclusive", failedStage="scratch-cleanup",
                               pairedLaunchDeltaMs=None, requiresRunnerDisposal=True)
        else:
            receipt["requiresRunnerDisposal"] = True
            receipt["scopeCleanup"] = "verified" if containment_verified else "unverified"
            receipt["packageCleanup"] = "verified" if package_verified else "unverified"
    encoded = json.dumps(receipt, separators=(",", ":"), allow_nan=False).encode() + b"\n"
    if len(encoded) > RECEIPT_LIMIT:
        raise ValueError("receipt size ceiling exceeded")
    return encoded
