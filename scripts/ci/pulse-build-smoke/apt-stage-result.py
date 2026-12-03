"""Project a bounded worker diagnostic only after exact container collection."""
import json
import os
import stat
import re
import sys

STAGES = {"base", "cache", "install-offline", "final-inventory", "inventory-verified"}
APT_CLASSES = {"unavailable", "dpkg-state", "dependency-resolution", "archive-acquisition",
               "dpkg-package-error", "multiple-apt-classes", "unclassified-apt-error"}


def project(raw, status, head, run):
    if not re.fullmatch("[0-9a-f]{40}", head) or not re.fullmatch("[0-9]+", run):
        raise ValueError("diagnostic-identity")
    receipt = {
        "schema": "burrata.pulse-apt-stage-diagnostic.v1", "head": head, "run": run, "attempt": 1,
        "scopeCollected": True, "buildStarted": False, "roleStarted": False, "smokeStarted": False,
        "installPassed": False, "worker": None,
    }
    if status == "unverified" or not raw or len(raw) > 2048:
        return {**receipt, "phase": "worker-evidence-unverified"}
    try:
        worker = json.loads(raw)
    except (ValueError, RecursionError):
        return {**receipt, "phase": "worker-evidence-unverified"}
    if (type(worker) is not dict or set(worker) != {"schema", "exitCode", "stage", "aptClass",
                                                   "finalInventoryVerified", "roleStarted"}
            or worker["schema"] != "burrata.pulse-apt-stage-worker.v1"
            or type(worker["exitCode"]) is not int or not 0 <= worker["exitCode"] <= 255
            or str(worker["exitCode"]) != status or type(worker["stage"]) is not str
            or worker["stage"] not in STAGES or type(worker["aptClass"]) is not str
            or type(worker["finalInventoryVerified"]) is not bool or worker["roleStarted"] is not False):
        return {**receipt, "phase": "worker-evidence-unverified"}
    stage = worker["stage"]
    code = worker["exitCode"]
    passed = stage == "inventory-verified" and code == 0
    if (worker["finalInventoryVerified"] != passed or (code == 0) != passed
            or (worker["aptClass"] not in APT_CLASSES if stage == "install-offline"
                else worker["aptClass"] != "not-applicable")):
        return {**receipt, "phase": "worker-evidence-unverified"}
    return {**receipt, "phase": stage, "installPassed": passed, "worker": worker}


def read_worker_receipt(name):
    try:
        fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC)
        with os.fdopen(fd, "rb") as handle:
            if stat.S_ISREG(os.fstat(handle.fileno()).st_mode):
                return handle.read(2049)
    except OSError:
        pass
    return b""


if __name__ == "__main__":
    name, status, head, run = sys.argv[1:]
    print(json.dumps(project(read_worker_receipt(name), status, head, run), sort_keys=True))
