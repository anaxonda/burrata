"""Authorize pass credit only after verified outer cleanup."""
import json
from pathlib import Path
import sys
from observe import VALIDATOR, incomplete

payload = Path(sys.argv[1])
with payload.open("rb") as stream:
    raw = stream.read(65_537)
if len(raw) > 65_536:
    raise ValueError("Private receipt exceeds bound")
receipt = json.loads(raw)
expected = json.loads(Path(sys.argv[2]).read_bytes())["provenance"]
if receipt["provenance"] != expected:
    raise ValueError("Mismatched private receipt provenance")
outer_collected = sys.argv[3] == "collected"
receipt["cleanup"]["scratchRemoved"] = outer_collected
receipt["cleanup"]["collected"] &= outer_collected
if not all(receipt["cleanup"].values()):
    receipt["surfaces"] = {
        key: incomplete("cleanup") if result["verdict"] == "pass" else result
        for key, result in receipt["surfaces"].items()
    }
VALIDATOR.validate(receipt)
print(json.dumps(receipt, sort_keys=True))
if any(result["verdict"] != "pass" for result in receipt["surfaces"].values()):
    raise SystemExit(3)
