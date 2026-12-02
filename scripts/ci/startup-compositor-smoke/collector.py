"""Project one already recorded private startup sample. No runtime I/O adapters."""
import argparse
import json
import math
from pathlib import Path
import re

# Arm A of the exact paired installed diagnostic, not the Step A product arm B.
PIN = {
    "commit": "8c7cd58bc455f2de708c8b319f86ddc49a36563b",
    "packageRunId": 46835009215,
    "artifactId": 15587262181,
    "archiveSha256": "956405dc1a3763fa6b08f388ef8e1b73b1c75a28df2ce1d9e92fa8a9169f82d3",
    "debSha256": "000d3d2afa2ae7b1d71eda47dc7cd35e063608d2cadd95b67c87d9a0614078a0",
    "elfSha256": "d43a3a170eac037140d90f84d741ddaac63207d8df73ec35d49d26f507cc72c8",
}
MAX_CAPTURE = 15_000
MAX_BRACKET = 12
EPOCH_TOLERANCE = 2
HEX = re.compile(r"[0-9a-f]{32}")


def require(ok, code):
    if not ok:
        raise ValueError(code)


def number(value, label, low=0, high=MAX_CAPTURE):
    require(type(value) in (float, int) and low <= value <= high and math.isfinite(value), label)
    return value


def bracket(values):
    require(isinstance(values, list) and len(values) == 2, "invalid-host-bracket")
    lo, hi = (number(v, "invalid-host-bracket") for v in values)
    require(0 <= hi - lo <= MAX_BRACKET, "overwide-host-bracket")
    return lo, hi


def offset_for(samples, value, tolerance, label):
    require(isinstance(samples, list) and len(samples) == 2, f"{label}-sample-count")
    intervals = []
    local = []
    for sample in samples:
        lo, hi = bracket(sample["hostBracketMs"])
        reading = value(sample)
        intervals.append((lo - reading - tolerance, hi - reading + tolerance))
        local.append(reading)
    require(samples[0]["hostBracketMs"][1] < samples[1]["hostBracketMs"][0]
            and local[0] < local[1], f"{label}-sample-order")
    lower = max(lo for lo, _ in intervals)
    upper = min(hi for _, hi in intervals)
    require(lower <= upper, f"{label}-clock-drift")
    return lower, upper


def project(offset, reading):
    return [reading + endpoint for endpoint in offset]


def collect(data, *, expected_package=PIN):
    """Validate witness identity, clock consistency, and ordered visible-frame evidence."""
    require(type(data["schemaVersion"]) is int and data["schemaVersion"] == 1 and data["package"] == expected_package, "wrong-package")
    identity = data["identity"]
    require(set(identity) == {"launchNonce", "pid", "pidStartTicks", "webviewId", "surfaceId"}
            and all(isinstance(identity[k], str) and HEX.fullmatch(identity[k])
                    for k in ("launchNonce", "webviewId", "surfaceId"))
            and all(type(identity[k]) is int and identity[k] > 0 for k in ("pid", "pidStartTicks")),
            "invalid-launch-identity")
    native, page, frames = (data[k] for k in ("native", "webview", "frames"))
    require(all(part["identity"] == identity for part in (native, page, frames)), "stale-launch-identity")

    native_offset = offset_for(native["samples"], lambda s: number(s["nativeElapsedMs"], "native-reading"),
                               0, "native")
    require(native_offset[0] >= 0, "native-origin-before-launch")
    epoch_offset = offset_for(data["hostEpochSamples"],
                             lambda s: number(s["epochMs"], "host-epoch", 1e12, 1e13),
                             EPOCH_TOLERANCE, "host-epoch")
    origin = number(page["timeOriginEpochMs"], "webview-origin", 1e12, 1e13)
    require(all(s["timeOriginEpochMs"] == origin for s in page["samples"]), "stale-webview-origin")
    page_offset = offset_for(page["samples"], lambda s: number(s["nowMs"], "page-reading"), 0, "webview")
    epoch_origin = tuple(origin + endpoint for endpoint in epoch_offset)
    combined_origin = max(page_offset[0], epoch_origin[0]), min(page_offset[1], epoch_origin[1])
    require(combined_origin[0] <= combined_origin[1], "webview-epoch-disagrees")
    require(combined_origin[0] >= native_offset[1], "webview-origin-before-native")

    phase_names = {"storageOpen", "migrations", "windowCreated", "firstIpcServed", "deferredWorkStarted"}
    phases = native["phasesMs"]
    require(isinstance(phases, dict) and phases.keys() <= phase_names
            and {"storageOpen", "windowCreated", "firstIpcServed"} <= phases.keys(), "missing-native-phases")
    last_native = native["samples"][-1]["nativeElapsedMs"]
    for value in phases.values():
        number(value, "invalid-native-phase", high=last_native)
    require(phases["windowCreated"] <= phases["storageOpen"]
            <= phases.get("migrations", phases["storageOpen"]) <= phases["firstIpcServed"],
            "native-phase-order")

    ready = page["shellInteractiveMs"]
    number(ready, "invalid-ready", high=page["samples"][-1]["nowMs"])
    ready_bounds = project(combined_origin, ready)
    observed_ready = bracket(page["readyObservationBracketMs"])
    require(ready_bounds[1] <= observed_ready[1], "ready-after-observation")

    require(frames["source"] == "owned-compositor-presentation"
            and frames["completeFromSurfaceMap"] is True
            and frames["droppedFrames"] == 0 and type(frames["droppedFrames"]) is int,
            "unverified-frame-witness")
    previous = frames["lastWithoutUsefulContent"]
    first = frames["firstUsefulPresentation"]
    previous_bounds = bracket(previous["hostBracketMs"])
    first_bounds = bracket(first["hostBracketMs"])
    require(type(previous["sequence"]) is int and previous["sequence"] >= 0
            and type(first["sequence"]) is int and first["sequence"] == previous["sequence"] + 1,
            "noncontiguous-frame-witness")
    require(previous["usefulContent"] is False and first["usefulContent"] is True
            and first["presented"] is True, "not-a-useful-presented-frame")
    require(previous["kind"] == ("owned-surface-map" if previous["sequence"] == 0 else "presentation")
            and first["kind"] == "presentation", "invalid-frame-kind")
    require(previous_bounds[1] <= first_bounds[0], "frame-order")
    require(combined_origin[1] <= first_bounds[0], "frame-before-webview")
    for samples in (data["hostEpochSamples"], native["samples"], page["samples"]):
        require(samples[0]["hostBracketMs"][1] <= min(first_bounds[0], ready_bounds[0])
                and max(first_bounds[1], observed_ready[1]) <= samples[-1]["hostBracketMs"][0],
                "event-outside-calibration")
    return {
        "schemaVersion": 1, "purpose": "held-startup-clock-projection", "evidenceClass": "unattested-capture-projection",
        "sourceCommit": expected_package["commit"], "elfSha256": expected_package["elfSha256"],
        "packageRunId": expected_package["packageRunId"], "artifactId": expected_package["artifactId"],
        "clock": "harness-monotonic-ms-since-launch",
        "nativeOriginMs": project(native_offset, 0),
        "nativePhasesMs": {key: project(native_offset, value) for key, value in phases.items()},
        "webviewOriginMs": project(combined_origin, 0),
        "firstUsefulPresentationMs": list(first_bounds),
        "shellInteractiveMs": ready_bounds,
        "readyObservationMs": list(observed_ready),
        "warmTargets": {"firstUsefulPresentationAtMost500Ms": first_bounds[1] <= 500,
                        "readyObservedAtMost1000Ms": observed_ready[1] <= 1000},
    }


def unique(pairs):
    seen = {}
    for key, value in pairs:
        require(key not in seen, "duplicate-json-key")
        seen[key] = value
    return seen


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sample", type=Path)
    args = parser.parse_args()
    try:
        with args.sample.open("rb") as stream:
            raw = stream.read(65_537)
        require(0 < len(raw) <= 65_536, "sample-size")
        result = collect(json.loads(raw, object_pairs_hook=unique))
        print(json.dumps(result, indent=2, allow_nan=False))
    except (ValueError, TypeError, AttributeError, KeyError, OSError) as error:
        parser.exit(1, f"Held input rejected ({error if type(error) is ValueError else type(error).__name__}).\n")


if __name__ == "__main__":
    main()
