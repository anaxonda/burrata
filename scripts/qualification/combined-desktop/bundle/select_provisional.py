"""Choose a complete receipt or last validated lane after an independently collected timeout."""
import json
from pathlib import Path
import sys

from observe import ACTOR_ORDER, SCHEMA, Draft7Validator, incomplete

MAX_LINE = 65_536
MAX_RECORDS = len(ACTOR_ORDER) + 1
PROVISIONAL = Draft7Validator({key: value for key, value in SCHEMA.items() if key != "allOf"})


def select(stream, expected, status):
    if status not in {0, 124}:
        raise ValueError("No eligible completion status")
    candidate = None
    cursor = -1
    completed = False
    for number in range(MAX_RECORDS + 1):
        raw = stream.readline(MAX_LINE + 1)
        if not raw:
            break
        if number == MAX_RECORDS or len(raw) > MAX_LINE or completed:
            raise ValueError("Invalid receipt stream")
        if not raw.endswith(b"\n"):
            if status == 124:
                break
            raise ValueError("Truncated receipt stream")
        item = json.loads(raw)
        phase = item["phase"]
        payload = item["receipt"]
        PROVISIONAL.validate(payload)
        if payload["provenance"] != expected:
            raise ValueError("Mismatched provisional provenance")
        if phase == "checkpoint":
            if set(item) != {"phase", "lane", "receipt"}:
                raise ValueError("Checkpoint shape")
            current = ACTOR_ORDER.index(item["lane"])
            if current <= cursor or payload["readiness"]["verdict"] != "pass" or payload["cleanup"] != {
                "ownerVerified": True, "collected": False, "scratchRemoved": False
            }:
                raise ValueError("Checkpoint order or ownership")
            for lane in ACTOR_ORDER[current + 1:]:
                if payload["surfaces"][lane] != incomplete("prerequisite"):
                    raise ValueError("Future route in provisional checkpoint")
            cursor = current
        elif phase == "complete" and set(item) == {"phase", "receipt"}:
            completed = True
        else:
            raise ValueError("Receipt phase")
        candidate = payload
    if candidate is None or (status == 0) != completed:
        raise ValueError("Missing compatible terminal receipt")
    if not completed:
        # The caller invokes this only after its independent manager collection proof.
        candidate["cleanup"]["collected"] = True
        for lane in ACTOR_ORDER[cursor + 1:]:
            candidate["surfaces"][lane] = incomplete("timeout")
    return candidate


if __name__ == "__main__":
    input_file, config_file, status = sys.argv[1:]
    expected = json.loads(Path(config_file).read_bytes())["provenance"]
    with Path(input_file).open("rb") as stream:
        print(json.dumps(select(stream, expected, int(status))))
