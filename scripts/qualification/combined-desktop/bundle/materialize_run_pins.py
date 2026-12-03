"""Fill only the current run number into a separately pinned observer template."""
import hashlib
import json
import os
from pathlib import Path
import re
import sys

from jsonschema import Draft7Validator
from observe import SCHEMA
from verify_expanded_payload import expected_custody


def materialize(raw, expected, env):
    if len(raw) > 65_536 or hashlib.sha256(raw).hexdigest() != expected:
        raise ValueError("Observer template size or digest")
    data = json.loads(raw)
    pin = data["provenance"]
    if (set(data) != {"provenance", "members", "actors"}
            or not isinstance(data["actors"], dict) or len(data["actors"]) != 8):
        raise ValueError("Startup seed template does not match reviewed profile")
    custody = expected_custody(Path(__file__).with_name("custody-receipt.json"))
    keys = ("producerRun", "producerHead", "productSha", "productTree", "artifactId", "zipBytes",
            "zipSha256", "appImageSha256")
    if (any(pin.get(key) != custody[key] for key in keys)
            or data["members"] != custody["members"]
            or custody["scope"] != {"kind": "hosted-owned-squashfs", "collected": True, "scratchRemoved": True}):
        raise ValueError("Observer template differs from verified custody")
    manifest = Path(__file__).with_name("COMPONENTS.sha256").read_bytes()
    fixture = {"bundleManifest": hashlib.sha256(manifest).hexdigest(), "actors": data["actors"]}
    encoded = (json.dumps(fixture, sort_keys=True, separators=(",", ":")) + "\n").encode()
    if hashlib.sha256(encoded).hexdigest() != pin["fixtureSha256"]:
        raise ValueError("Startup seed and bundle digest mismatch")
    if env.get("GITHUB_ACTIONS") != "true" or env.get("GITHUB_EVENT_NAME") != "workflow_dispatch" \
            or env.get("GITHUB_RUN_ATTEMPT") != "1":
        raise ValueError("Observer invocation is not the first hosted attempt")
    workflow = "anaxonda/burrata/.github/workflows/ci.yml@refs/heads/codex2-ad043f60-startup-admission-fix-held"
    if env.get("GITHUB_WORKFLOW_REF") != workflow or env.get("GITHUB_WORKFLOW_SHA") != pin["observerHead"]:
        raise ValueError("Observer workflow revision or ref mismatch")
    run = env["GITHUB_RUN_ID"]
    if pin["observerRun"] is not None or pin["observerHead"] != env["GITHUB_SHA"] \
            or not re.fullmatch(r"[1-9][0-9]{0,18}", run):
        raise ValueError("Observer run or SHA mismatch")
    pin["observerRun"] = int(run)
    Draft7Validator(SCHEMA["properties"]["provenance"]).validate(pin)
    return data


if __name__ == "__main__":
    template, sha, output = sys.argv[1:]
    with Path(template).open("rb") as stream:
        data = materialize(stream.read(65_537), sha, os.environ)
    with Path(output).open("x") as target:
        json.dump(data, target, sort_keys=True)
        target.write("\n")
