"""Project one exact role-only outcome after the hosted controller collected it."""
import hashlib
import json
import re
import sys

from role_receipt import bounded_read, require_pass, valid_refusal


def project(raw, head, run):
    if len(raw) > 8192 or not re.fullmatch("[0-9a-f]{40}", head) or not re.fullmatch("[0-9]+", run):
        raise ValueError("role-only-boundary")
    role = json.loads(raw)
    passed = require_pass(role)
    if not passed and not valid_refusal(role):
        raise ValueError("role-only-receipt")
    return {"schema": "burrata.pulse-hosted-role-only.v1", "head": head, "run": run, "attempt": 1,
            "phase": role["phase"], "rolePassed": passed, "scopeCollected": True,
            "buildStarted": False, "buildPassed": False, "smokeStarted": False, "smokePassed": False,
            "roleSha256": hashlib.sha256(raw).hexdigest(), "role": role}


if __name__ == "__main__":
    receipt, head, run = sys.argv[1:]
    print(json.dumps(project(bounded_read(receipt), head, run), sort_keys=True))
