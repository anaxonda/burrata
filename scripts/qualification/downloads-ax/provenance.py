"""Validate the exact package handoff and project fixed AX evidence."""
import hashlib
import json
from pathlib import Path
import re
import runpy
import subprocess
import sys

BASE = Path(__file__).resolve().parent
PINS = runpy.run_path(str(BASE / "description-package-pins.py"))
OBSERVER = runpy.run_path(str(BASE / "downloads-status-description.py"))
SOURCE, TREE = PINS["SOURCE"], PINS["TREE"]
NAME = "burrata-downloads-ax-appimage"


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def package_receipt(repo, package, run, attempt, harness):
    assert run > 0 and attempt == 1 and re.fullmatch(r"[a-f0-9]{40}", harness)
    def git(name):
        return subprocess.check_output(["git", "-C", repo, "rev-parse", name], text=True).strip()
    assert (git("HEAD"), git("HEAD^{tree}")) == (SOURCE, TREE)
    assert package.is_file() and not package.is_symlink()
    return {"sourceCommit": SOURCE, "sourceTree": TREE, "run": run,
            "attempt": 1, "harnessCommit": harness, "packageSha256": digest(package)}


def verify_package(receipt, package, artifact, run, artifact_id, harness):
    assert set(receipt) == {"sourceCommit", "sourceTree", "run", "attempt",
                           "harnessCommit", "packageSha256"}
    assert (receipt["sourceCommit"], receipt["sourceTree"]) == (SOURCE, TREE)
    assert type(receipt["attempt"]) is int and receipt["attempt"] == 1
    assert run > 0 and receipt["run"] == run and receipt["harnessCommit"] == harness
    assert artifact_id > 0 and artifact["id"] == artifact_id and artifact["workflow_run"]["id"] == run
    assert artifact["name"] == NAME and artifact["expired"] is False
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


def project(raw, pins, package, status):
    assert type(raw["passed"]) is bool and raw["passed"] == (status == 0)
    output = {"sourceCommit": pins["sourceCommit"], "sourceTree": pins["sourceTree"],
              "packageSha256": pins["packageSha256"], "harnessCommit": package["harnessCommit"],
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
    return output


def read_json(path):
    with Path(path).open("rb") as stream:
        raw = stream.read(8193)
    assert len(raw) <= 8192
    return json.loads(raw, object_pairs_hook=PINS["unique"])


def main():
    command, *args = sys.argv[1:]
    if command == "package":
        repo, file, run, attempt, harness = args
        return package_receipt(repo, Path(file), int(run), int(attempt), harness)
    if command == "verify":
        receipt, file, artifact, run, artifact_id, harness = args
        verify_package(read_json(receipt), Path(file), read_json(artifact), int(run), int(artifact_id), harness)
        return None
    if command == "members":
        payload, receipt, artifact_id = args
        return member_pins(Path(payload), read_json(receipt), int(artifact_id))
    if command == "project":
        raw, pins, package, status = args
        return project(read_json(raw), read_json(pins), read_json(package), int(status))
    raise ValueError("unsupported operation")


if __name__ == "__main__":
    try:
        result = main()
    except (AssertionError, OSError, KeyError, TypeError, ValueError, subprocess.CalledProcessError):
        raise SystemExit("held package or AX receipt failed validation") from None
    if result is not None:
        print(json.dumps(result, separators=(",", ":"), sort_keys=True))
