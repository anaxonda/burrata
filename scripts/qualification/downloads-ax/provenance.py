"""Validate the exact package handoff and project fixed AX evidence."""
import hashlib
import json
from pathlib import Path
import re
import runpy
import sys

BASE = Path(__file__).resolve().parent
PINS = runpy.run_path(str(BASE / "description-package-pins.py"))
OBSERVER = runpy.run_path(str(BASE / "downloads-status-description.py"))
BOOTSTRAP_PHASES = runpy.run_path(str(BASE / "bootstrap.py"))["BOOTSTRAP_PHASES"]
SOURCE, TREE = PINS["SOURCE"], PINS["TREE"]
NAME = "burrata-downloads-ax-appimage"
PACKAGE_RUN = 46920303988
PACKAGE_ARTIFACT = 15628904070
ARCHIVE_SIZE = 394577228
PACKAGE_HARNESS = "cf3444062b997889cd3ad3512132e47ab8f27cc5"
ARCHIVE_DIGEST = "sha256:9bb06525981ac4a3b9c42ba444c4f46232cd898ccd6e9780c004d885754b623e"


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def verify_artifact(artifact, artifact_id):
    assert artifact_id == artifact["id"] == PACKAGE_ARTIFACT
    assert artifact["workflow_run"] == {"id": PACKAGE_RUN, "head_sha": PACKAGE_HARNESS}
    assert artifact["name"] == NAME and artifact["expired"] is False
    assert artifact["digest"] == ARCHIVE_DIGEST
    assert artifact["size_in_bytes"] == ARCHIVE_SIZE


def verify_package(receipt, package, artifact, artifact_id):
    verify_artifact(artifact, artifact_id)
    assert set(receipt) == {"sourceCommit", "sourceTree", "run", "attempt",
                           "harnessCommit", "packageSha256"}
    assert (receipt["sourceCommit"], receipt["sourceTree"]) == (SOURCE, TREE)
    assert type(receipt["attempt"]) is int and receipt["attempt"] == 1
    assert receipt["run"] == PACKAGE_RUN and receipt["harnessCommit"] == PACKAGE_HARNESS
    assert package.is_file() and not package.is_symlink() and digest(package) == receipt["packageSha256"]


def member_pins(payload, receipt, artifact_id):
    root = payload.resolve(strict=True)
    files = {}
    for member in PINS["MEMBERS"]:
        path = (root / member).resolve(strict=True)
        assert path.is_relative_to(root) and path.is_file()
        files[member] = digest(path)
    result = {"schema": PINS["SCHEMA"], "sourceCommit": SOURCE, "sourceTree": TREE,
              "installerRun": receipt["run"], "installerArtifact": artifact_id,
              "packageSha256": receipt["packageSha256"], "payloadPath": str(root), "files": files}
    PINS["parse"](json.dumps(result).encode())
    return result


def project(raw, pins, package, status, observer_run, observer_harness):
    assert observer_run > 0 and observer_run != PACKAGE_RUN
    assert re.fullmatch(r"[a-f0-9]{40}", observer_harness) and observer_harness != PACKAGE_HARNESS
    assert package["run"] == pins["installerRun"] == PACKAGE_RUN
    assert package["harnessCommit"] == PACKAGE_HARNESS and pins["installerArtifact"] == PACKAGE_ARTIFACT
    assert type(raw["passed"]) is bool and raw["passed"] == (status == 0)
    output = {"sourceCommit": pins["sourceCommit"], "sourceTree": pins["sourceTree"],
              "packageSha256": pins["packageSha256"], "harnessCommit": observer_harness,
              "packageHarnessCommit": PACKAGE_HARNESS, "observationRun": observer_run,
              "packageArchiveDigest": ARCHIVE_DIGEST, "packageArchiveSize": ARCHIVE_SIZE,
              "installerRun": pins["installerRun"], "installerArtifact": pins["installerArtifact"],
              "binarySha256": pins["files"]["usr/bin/burrata"],
              "actorSha256": digest(BASE / "downloads-status-description.py"),
              "packageJob": "downloads-ax-package", "observationJob": "downloads-ax-observe", "cleanupVerified": True,
              "result": "failed", "releasePublicationAuthorized": False}
    if "downloadsDescription" in raw:
        description = raw["downloadsDescription"]
        actor = description["description"]
        assert set(actor) == {"passed", "outcome"} and actor["passed"] is raw["passed"]
        allowed = ({OBSERVER["SUCCESS"]} if raw["passed"] else
                   OBSERVER["FAILURES"] | {"bind", "open-activity", "view-all", "jobs-observer"})
        assert actor["outcome"] in allowed
        assert all(raw[key] is True for key in ("loopbackOnly", "allOwnedServicesReaped",
                                                "privateSocketsRemoved", "appAndMcpReaped",
                                                "exactListenerOwned"))
        assert all(raw[key] == pins[key] for key in
                   ("sourceCommit", "sourceTree", "installerRun", "installerArtifact", "packageSha256"))
        assert description["exactJobsMatchedAfterDescription"] is True
        assert description["queueUnchangedAfterDescription"] is True
        output.update(exactJobsMatched=True, queueUnchanged=True, outcome=actor["outcome"])
        if raw["passed"]:
            output["result"] = "success"
    else:
        assert not raw["passed"]
        phase = raw["failedPhase"]
        assert phase in {"audio", "weston", "session-bus", "private-atspi", "private-app-bootstrap"}
        output["outcome"] = phase
        if phase == "private-app-bootstrap":
            checkpoint = raw["bootstrapPhase"]
            assert checkpoint in BOOTSTRAP_PHASES
            output["bootstrapPhase"] = checkpoint
    return output


def read_json(path):
    with Path(path).open("rb") as stream:
        raw = stream.read(8193)
    assert len(raw) <= 8192
    return json.loads(raw, object_pairs_hook=PINS["unique"])


def main():
    command, *args = sys.argv[1:]
    if command == "verify":
        receipt, file, artifact, artifact_id = args
        verify_package(read_json(receipt), Path(file), read_json(artifact), int(artifact_id))
        return None
    if command == "members":
        payload, receipt, artifact_id = args
        return member_pins(Path(payload), read_json(receipt), int(artifact_id))
    if command == "project":
        raw, pins, package, status, run, harness = args
        return project(read_json(raw), read_json(pins), read_json(package), int(status), int(run), harness)
    raise ValueError("unsupported operation")


if __name__ == "__main__":
    try:
        result = main()
    except (AssertionError, OSError, KeyError, TypeError, ValueError):
        raise SystemExit("held package or AX receipt failed validation") from None
    if result is not None:
        print(json.dumps(result, separators=(",", ":"), sort_keys=True))
