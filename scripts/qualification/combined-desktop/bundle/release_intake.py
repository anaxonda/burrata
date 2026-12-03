"""Verify exact producer and ZIP, then retain the one approved AppImage."""
import hashlib
import json
from pathlib import Path
import sys

from jsonschema import Draft7Validator
from observe import SCHEMA

VERIFIER_SHA = "205b7f97b86dbac112a96b0cf4e9faa653476dafded8f57523e9dfc56b7c8dde"


def file_sha256(source, algorithm):
    digest = hashlib.new(algorithm)
    for chunk in iter(lambda: source.read(1024 * 1024), b""):
        digest.update(chunk)
    return digest


def verifier(path, pin):
    original = path.read_bytes()
    if hashlib.sha256(original).hexdigest() != VERIFIER_SHA:
        raise ValueError("Wrong archive verifier")
    text = original.decode()
    changes = {
        "hashlib.file_digest(source,": "file_sha256(source,",
        'metadata["workflow_run"]["head_sha"] == COMMIT': 'metadata["workflow_run"]["head_sha"] == EXECUTION',
        'require(digest.hexdigest() == expected, "AppImage publisher digest mismatch")':
            'require(digest.hexdigest() == expected == APPIMAGE, "AppImage publisher digest mismatch")',
    }
    for old, new in changes.items():
        if text.count(old) != 1:
            raise ValueError("Archive verifier context changed")
        text = text.replace(old, new)
    namespace = {"__name__": "held_release_verifier", "file_sha256": file_sha256}
    exec(compile(text, str(path), "exec"), namespace)
    namespace.update(COMMIT=pin["productSha"], EXECUTION=pin["producerHead"], APPIMAGE=pin["appImageSha256"])
    return namespace["verify"]


def verify(archive, run, artifact, output, config, original, reserve=4 * 1024**3):
    pin = config["provenance"]
    Draft7Validator(SCHEMA["properties"]["provenance"]).validate(pin)
    expected_run = {"id": pin["producerRun"], "workflow_id": pin["producerWorkflow"],
                    "head_sha": pin["producerHead"], "event": "workflow_dispatch",
                    "run_attempt": 1, "status": "completed", "conclusion": "success"}
    if any(run.get(key) != value for key, value in expected_run.items()):
        raise ValueError("Producer run identity")
    expected_artifact = {"id": pin["artifactId"], "name": f"burrata-linux-x64-{pin['productSha']}",
                         "expired": False, "size_in_bytes": pin["zipBytes"],
                         "digest": f"sha256:{pin['zipSha256']}"}
    if any(artifact.get(key) != value for key, value in expected_artifact.items()):
        raise ValueError("Producer artifact identity")
    execution = artifact["workflow_run"]
    if (execution.get("id"), execution.get("head_sha")) != (pin["producerRun"], pin["producerHead"]):
        raise ValueError("Producer artifact run linkage")
    return verifier(original, pin)(archive, artifact, output, reserve=reserve)


def read(path):
    with path.open("rb") as stream:
        raw = stream.read(65_537)
    if len(raw) > 65_536:
        raise ValueError("Metadata too large")
    return json.loads(raw)


if __name__ == "__main__":
    archive, run_api, artifact_api, stage, config, original = map(Path, sys.argv[1:])
    print(json.dumps(verify(archive, read(run_api), read(artifact_api), stage, read(config), original)))
