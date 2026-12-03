"""Run ordered route actors against one admitted desktop session."""
import argparse
import hashlib
import importlib.util
import json
import sys
from pathlib import Path

from jsonschema import Draft7Validator

ACTOR_ORDER = (
    "toast", "search", "youtubeDescription", "album", "downloads", "trackInfo", "artistIdentity",
    "musicbrainzOverview", "musicbrainzDiscography", "spotifyOverview",
    "spotifyDiscography", "playlistControl", "navigationTiming", "historyTiming",
)
SCHEMA_PATH = Path(__file__).with_name("receipt.schema.json")
SCHEMA = json.loads(SCHEMA_PATH.read_text())
VALIDATOR = Draft7Validator(SCHEMA)
STAGES = SCHEMA["properties"]["readiness"]["properties"]["stages"]["required"]


def incomplete(reason):
    return {"verdict": "incomplete", "reason": reason}


def run(driver, pin, *, pending_outer_cleanup=False, checkpoint=None):
    # Compare observed admission to the independently reviewed producer/consumer pins.
    lifecycle = {"verdict": "incomplete", "firstMissing": "lifecycle",
                 "stages": dict.fromkeys(STAGES, "incomplete")}
    results = {name: incomplete("prerequisite") for name in ACTOR_ORDER}
    cleanup = dict.fromkeys(("ownerVerified", "collected", "scratchRemoved"), False)
    try:
        driver.start()
        if driver.admitted_provenance() != pin or driver.owns_session() is not True:
            raise ValueError("Admission failed")
        lifecycle = driver.readiness()
        if not Draft7Validator(SCHEMA["properties"]["readiness"]).is_valid(lifecycle):
            lifecycle = {"verdict": "incomplete", "firstMissing": "protocol",
                         "stages": dict.fromkeys(STAGES, "incomplete")}
        if lifecycle["verdict"] == "pass" and (
            lifecycle["firstMissing"] is not None or set(lifecycle["stages"].values()) != {"pass"}
        ):
            lifecycle["verdict"] = "incomplete"
            lifecycle["firstMissing"] = "protocol"
        if lifecycle["verdict"] == "pass":
            for name in ACTOR_ORDER:
                if driver.owns_session() is not True:
                    results[name] = incomplete("ownership")
                    continue
                try:
                    result = driver.observe(name)
                except TimeoutError:
                    result = incomplete("timeout")
                except AssertionError:
                    result = {"verdict": "fail", "reason": "assertion"}
                except Exception:
                    result = incomplete("protocol")
                if driver.owns_session() is not True:
                    result = incomplete("ownership")
                rule = SCHEMA["properties"]["surfaces"]["properties"][name]
                results[name] = result if Draft7Validator(rule).is_valid(result) else incomplete("protocol")
                if checkpoint is not None and driver.owns_session() is True:
                    checkpoint(name, lifecycle, checked_comparisons(results))
    except Exception:
        # Allow cleanup after partial startup. No actor is eligible before admission.
        pass
    finally:
        try:
            report = driver.close()
            if Draft7Validator(SCHEMA["properties"]["cleanup"]).is_valid(report):
                cleanup.update(report)
        except Exception:
            pass
        if not all(cleanup.values()) and not (pending_outer_cleanup and cleanup["ownerVerified"] and cleanup["collected"]):
            for name, result in results.items():
                if result["verdict"] == "pass":
                    results[name] = incomplete("cleanup")
    return lifecycle, checked_comparisons(results), cleanup


def checked_comparisons(results):
    results = results.copy()
    control = results["playlistControl"]
    for name in ACTOR_ORDER:
        if not name.startswith(("musicbrainz", "spotify")) or results[name]["verdict"] != "pass":
            continue
        reading = results[name]["measurement"]
        other = control.get("measurement")
        if not other or any(reading[k] != other[k] for k in ("viewportWidth", "viewportHeight")) \
            or abs(reading["listLength"] - other["listLength"]) * 5 > other["listLength"]:
            results[name] = incomplete("prerequisite")
    return results


def receipt(driver, pin):
    Draft7Validator(SCHEMA["properties"]["provenance"]).validate(pin)
    lifecycle, results, cleanup = run(driver, pin)
    result = {"schema": "burrata.desktop-observer.v1", "provenance": pin,
              "readiness": lifecycle, "surfaces": results, "cleanup": cleanup}
    VALIDATOR.validate(result)
    return result


def load_driver(path, expected_digest):
    if hashlib.sha256(path.read_bytes()).hexdigest() != expected_digest:
        raise ValueError("Driver digest differs from reviewed pin")
    spec = importlib.util.spec_from_file_location("burrata_observer_driver", path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--driver", type=Path, required=True)
    parser.add_argument("--driver-sha256", required=True)
    parser.add_argument("--pins", type=Path, required=True)
    args = parser.parse_args()
    pin = json.loads(args.pins.read_text())
    Draft7Validator(SCHEMA["properties"]["provenance"]).validate(pin)
    driver = load_driver(args.driver, args.driver_sha256).create_driver(pin)
    print(json.dumps(receipt(driver, pin), sort_keys=True))


if __name__ == "__main__":
    main()
