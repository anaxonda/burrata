"""Project a collected build result. Live synthetic smoke remains held."""
import hashlib
import json
from pathlib import Path
import re
import sys

PINS = Path(__file__).resolve().parent
ELFS = {"server", "writer", "nullSink", "nativeUnix", "simpleUnix"}
HELPERS = {"mi_gente_private_monitor_reader.py", "mige_hosted_combined_observer.py",
           "s8_streaming_monitor.py", "mige_sink_lifecycle_verify.py", "mi_gente_typed_wire_capture.py"}


def digest(data):
    return hashlib.sha256(data).hexdigest()


def project(raw, head, run):
    if len(raw) > 8192 or not re.fullmatch(r"[0-9a-f]{40}", head) or not re.fullmatch(r"[0-9]+", run):
        raise ValueError("build-receipt-boundary")
    product = json.loads(raw)
    checks = {
        "schema": "burrata.pulse-build-product.v1",
        "buildInputSha256": digest((PINS / "held-build-input.json").read_bytes()),
        "smokePassed": False,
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
    return {"schema": "burrata.pulse-hosted-build-smoke.v1", "phase": "smoke-admission-held",
            "head": head, "run": run, "attempt": 1, "buildScopeCollected": True,
            "smokeStarted": False, "smokePassed": False,
            "smokePlanSha256": digest((PINS / "smoke-plan.json").read_bytes()), "product": product}


if __name__ == "__main__":
    path, head, run = sys.argv[1:]
    with Path(path).open("rb") as handle:
        print(json.dumps(project(handle.read(8193), head, run), sort_keys=True))
