"""Project a collected build result. Live synthetic smoke remains held."""
import hashlib
import json
from pathlib import Path
import re
import sys
from role_receipt import require_pass, valid_refusal

PINS = Path(__file__).resolve().parent
ELFS = {"server", "writer", "nullSink", "nativeUnix", "simpleUnix"}
HELPERS = {"mi_gente_private_monitor_reader.py", "mige_hosted_combined_observer.py",
           "s8_streaming_monitor.py", "mige_sink_lifecycle_verify.py", "mi_gente_typed_wire_capture.py"}


def digest(data):
    return hashlib.sha256(data).hexdigest()


def project(raw, role_raw, head, run):
    if len(raw) > 8192 or not re.fullmatch(r"[0-9a-f]{40}", head) or not re.fullmatch(r"[0-9]+", run):
        raise ValueError("build-receipt-boundary")
    if len(role_raw) > 8192:
        raise ValueError("role-receipt-size")
    role = json.loads(role_raw)
    common = {"schema": "burrata.pulse-hosted-build-smoke.v2", "head": head, "run": run,
              "attempt": 1, "buildScopeCollected": True, "smokeStarted": False,
              "smokePassed": False, "rolePreflight": role}
    if not require_pass(role):
        if not valid_refusal(role) or raw:
            raise ValueError("role-refusal-shape")
        return {**common, "phase": "role-preflight-refused", "buildPassed": False}
    product = json.loads(raw)
    checks = {
        "schema": "burrata.pulse-build-product.v1",
        "buildInputSha256": digest((PINS / "held-build-input.json").read_bytes()),
        "smokePassed": False,
        "rolePreflightSha256": digest(role_raw),
        "helperSha256": {name: digest((PINS / name).read_bytes()) for name in HELPERS},
    }
    if set(product) != {*checks, "prefixSha256", "elfSha256", "pythonSha256"}:
        raise ValueError("product-shape")
    if any(type(product[k]) is not type(v) or product[k] != v for k, v in checks.items()):
        raise ValueError("product-identity")
    if set(product["elfSha256"]) != ELFS or any(
        type(value) is not str or not re.fullmatch(r"[0-9a-f]{64}", value)
        for value in (product["prefixSha256"], product["pythonSha256"], *product["elfSha256"].values())
    ):
        raise ValueError("product-digests")
    return {**common, "phase": "smoke-admission-held", "buildPassed": True,
            "smokePlanSha256": digest((PINS / "smoke-plan.json").read_bytes()), "product": product}


def bounded_read(path):
    with Path(path).open("rb") as handle:
        return handle.read(8193)


if __name__ == "__main__":
    product_path, role_path, head, run = sys.argv[1:]
    product = bounded_read(product_path) if Path(product_path).is_file() else b""
    print(json.dumps(project(product, bounded_read(role_path), head, run), sort_keys=True))
