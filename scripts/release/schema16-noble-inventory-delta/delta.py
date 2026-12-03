"""Metadata-only comparison against the verified original Noble inventory."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import sys

HERE = Path(__file__).resolve().parent
BRANCH = "refs/heads/codex-schema16-noble-inventory-delta-held"
JOB = "schema16-noble-inventory-delta"
BASELINE = "e7ce54540df0bcc4a4da19428c56e68ce9631009a1bb3e6c80cc261ae11a3279"
BASE_IMAGE = "20261129.29.1"
BASE_RELEASE = "87458b3b1f1ca0e5c693ade771de7007c3783bdc692fa6b39eb6414bf2af2763"
MAX_ROWS = 128
MAX_RECEIPT = 96 * 1024


def identity(env):
    sha, run = env.get("GITHUB_SHA", ""), env.get("GITHUB_RUN_ID", "")
    version = env.get("ImageVersion", "")
    expected = {
        "GITHUB_ACTIONS": "true", "GITHUB_REPOSITORY": "anaxonda/burrata",
        "GITHUB_REPOSITORY_ID": "1418340341", "GITHUB_EVENT_NAME": "workflow_dispatch",
        "GITHUB_REF": BRANCH, "GITHUB_JOB": JOB, "GITHUB_RUN_ATTEMPT": "1",
        "GITHUB_WORKFLOW_REF": f"anaxonda/burrata/.github/workflows/smoke-installed.yml@{BRANCH}",
        "GITHUB_WORKFLOW_SHA": sha, "RUNNER_ENVIRONMENT": "github-hosted",
        "RUNNER_OS": "Linux", "RUNNER_ARCH": "X64", "ImageOS": "ubuntu24",
    }
    if (any(env.get(key) != value for key, value in expected.items())
            or not re.fullmatch(r"[0-9a-f]{40}", sha) or not re.fullmatch(r"[1-9][0-9]{0,15}", run)
            or not re.fullmatch(r"[0-9]{1,8}(?:\.[0-9]{1,8}){1,5}", version)):
        raise ValueError("inventory-delta-dispatch")
    return {"workflowId": 384444986, "sourceCommit": sha, "workflowCommit": sha,
            "runId": int(run), "attempt": 1, "imageOS": "ubuntu24", "imageVersion": version, "architecture": "amd64"}


def digest(raw):
    return hashlib.sha256(raw).hexdigest()


def project(before, after, canonical):
    old = {(r[0], r[2]): r for r in before}
    new = {(r[0], r[2]): r for r in after}
    counts = dict(added=0, removed=0, changed=0)
    changes = []
    for key in sorted(old.keys() | new.keys()):
        left, right = old.get(key), new.get(key)
        if left == right:
            continue
        kind = "added" if left is None else "removed" if right is None else "changed"
        counts[kind] += 1
        if len(changes) < MAX_ROWS:
            changes.append({"kind": kind, "before": left, "after": right})
    total = sum(counts.values())
    return {"observedInstalledStateSha256": digest(canonical(after)), "packageDeltaCounts": counts,
            "changedRows": changes, "deltaTruncated": total > len(changes),
            "matchesOriginalInstalledState": total == 0}


def collect(env, read_release, inventory, baseline):
    bound = identity(env)
    if digest(baseline) != BASELINE:
        raise ValueError("inventory-delta-baseline-digest")
    os_release = read_release()
    fields = dict(line.split("=", 1) for line in os_release.decode().splitlines()
                  if "=" in line and not line.startswith("#"))
    if fields.get("ID", "").strip('"') != "ubuntu" or fields.get("VERSION_ID", "").strip('"') != "24.04":
        raise ValueError("inventory-delta-distro")
    before = json.loads(baseline)
    after = inventory.installed_state(inventory.query)
    files = []
    for p in (inventory.ATSPI, f"{inventory.GIR}/DBus-1.0.typelib"):
        files.append(inventory.file_evidence(p, inventory.query))
    return {"schema": "burrata.noble-atspi-inventory-delta.v1", "scope": "read-only-inventory-delta",
            "identity": bound, "baselineRunId": 47208873052, "baselineInstalledStateSha256": BASELINE,
            "baselineImageVersion": BASE_IMAGE, "baselineOsReleaseSha256": BASE_RELEASE,
            "observedOsReleaseSha256": digest(os_release),
            "matchesOriginalImageVersion": bound["imageVersion"] == BASE_IMAGE,
            "matchesOriginalOsRelease": digest(os_release) == BASE_RELEASE,
            "typelibFiles": files, **project(before, after, inventory.canonical)}


if __name__ == "__main__":
    if len(sys.argv) != 2 or sys.version_info[:2] != (3, 12) or not sys.flags.isolated:
        raise SystemExit("inventory-delta-interpreter")
    spec = importlib.util.spec_from_file_location("reviewed_inventory", HERE.parent / "schema16-noble-inventory/inventory.py")
    inventory = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(inventory)
    receipt = inventory.canonical(collect(os.environ, Path("/etc/os-release").read_bytes, inventory,
                                          (HERE / "baseline.json").read_bytes()))
    if len(receipt) > MAX_RECEIPT:
        raise SystemExit("inventory-delta-receipt-bound")
    with open(sys.argv[1], "xb") as output:
        output.write(receipt)
