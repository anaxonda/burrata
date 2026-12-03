"""Handoff from the verified raw lane before its private scratch is collected."""
import json
import os
from pathlib import Path
import subprocess
import sys

from .private_runner import bind_writer, bounded, digest, HELPERS, require, validate_environment, validate_pins


def publish_new(path, receipt, scratch):
    staged = scratch / path.name
    with staged.open("x", encoding="utf-8") as stream:
        json.dump(receipt, stream, indent=2)
        stream.write("\n")
    os.link(staged, path)


def run(scratch, authorization, output, harness, env, invoke=subprocess.run):
    here = Path(__file__).resolve().parent
    pin_path = here / "package-pins.held.json"
    pins = json.loads(bounded(pin_path, 16_384))
    checkpoint = scratch / "c-runtime.json"
    receipt = json.loads(bounded(authorization, 16_384))
    outcome = {"schemaVersion": 1, "lane": "step-c-packaged-b",
               "executionCommit": receipt["executionSha"], "executionRunId": receipt["runId"],
               "executionAttempt": receipt["attempt"]}
    if pins["state"] == "held-awaiting-accepted-B-package":
        require(all(pins[k] is None for k in ("acceptedPackage", "acceptedInstalledReceipt",
                                             "qualifiedElfSha256", "reviewedHostedExecution")), "partial-held-pins")
        publish_new(output, dict(outcome, state="held-awaiting-accepted-B-package"), scratch)
        return True

    stage = "packaged-reader-admission"
    try:
        execution = validate_pins(pins, receipt)
        validate_environment(execution, env)
        bind_writer(bounded(checkpoint, 131_072), receipt, pins, execution)
        require(bool(env.get("GH_TOKEN")), "actions-read-credential-required")
        helpers = here / "helpers"
        expected = pins["readerHelperSha256"]
        require(set(expected) == HELPERS and all(digest(bounded(helpers / name, 65_536)) == expected[name]
                                                  for name in HELPERS), "reviewed-reader-helper-bytes")
        # Reuse the existing reader's bounded, non-removing APT setup.
        stage = "packaged-reader-prerequisites"

        system_env = {k: env[k] for k in ("PATH", "HOME", "RUNNER_TEMP")}
        system_env.update(LANG="C.UTF-8", LC_ALL="C.UTF-8", DEBIAN_FRONTEND="noninteractive")
        packages = ["weston", "dbus-x11", "libglib2.0-bin", "pulseaudio", "pulseaudio-utils", "libasound2-plugins"]
        commands = [(75, ["update"]), (105, ["--no-remove", "install", "-y", *packages])]
        with (scratch / "packaged-reader.log").open("xb") as log:
            for limit, argv in commands:
                invoke(["sudo", "-n", "/usr/bin/timeout", "--kill-after=5s", f"{limit}s", "apt-get", *argv],
                       env=system_env, stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT,
                       timeout=limit + 15, check=True)
            stage = "packaged-reader-invocation"
            candidate = scratch / "private-packaged-reader.json"
            result = invoke([sys.executable, "-B", str(here / "private_runner.py"), "--pins", str(pin_path),
                             "--writer-output", str(checkpoint), "--writer-receipt", str(authorization),
                             "--receipt", str(candidate), "--reader-helpers", str(helpers),
                             "--harness", str(harness)],
                            env=env, stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT, timeout=615)
        observed = json.loads(bounded(candidate, 16_384))
        require(all(type(observed.get(k)) is type(outcome[k]) and observed[k] == outcome[k]
                    for k in ("executionCommit", "executionRunId", "executionAttempt")), "reader-receipt-identity")
        state = observed.get("state")
        require((result.returncode == 0 and state == "passed"
                 and observed.get("scopeCleanupVerified") is True
                 and observed.get("packageCleanupVerified") is True
                 and observed.get("requiresRunnerDisposal") is False)
                or (result.returncode != 0 and state == "held-failed"), "reader-result-and-cleanup")
        publish_new(output, dict(observed, lane=outcome["lane"]), scratch)
        return state == "passed"
    except (ValueError, KeyError, OSError, TypeError, subprocess.SubprocessError):
        publish_new(output, dict(outcome, state="held-failed", failedStage=stage,
                                 scopeCleanupVerified=False, packageCleanupVerified=False,
                                 requiresRunnerDisposal=True), scratch)
        return False
