"""Compare isolated frontend startup and navigation receipts without running Burrata."""

import argparse
from collections import Counter, defaultdict
import json
import math
from pathlib import Path
import re
from statistics import median


ROLES = ("baseline", "candidate")
STARTUP_MARKS = (
    "shell.interactive", "shell.mounted", "shell.renderOpportunity", "shell.layoutApplied",
    "hydration.ms", "hydration.preferences.ms", "hydration.preferencesRead.ms",
    "hydration.preferencesRead.begin", "hydration.preferencesRead.end",
    "hydration.playbackRead.ms", "hydration.playbackRead.begin", "hydration.playbackRead.end",
    "hydration.playbackApply.ms", "playback.migrate.ms", "playback.nativeInit.ms",
    "ipc.slow.get_backup_frontend_preferences", "ipc.slow.get_backup_playback_restore",
    "webview.originAfterAutomationMs",
)
NAVIGATION_MARKS = ("routeStartMs", "firstContentMs", "settledMs")
ARTIFACT_FIELDS = {
    "sourceSha": 40, "debArtifactDigest": 64, "smokeArtifactDigest": 64,
    "debSha256": 64, "executableSha256": 64,
}
ARTIFACT_IDS = ("runId", "debArtifactId", "smokeArtifactId")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def field(obj, key, kind):
    require(isinstance(obj, dict) and type(obj.get(key)) is kind, f"{key} must be {kind.__name__}")
    return obj[key]


def name(obj, key):
    value = field(obj, key, str)
    require(bool(value.strip()), f"{key} must be non-empty")
    return value


def digest(obj, key, size=64):
    value = field(obj, key, str)
    require(re.fullmatch(f"[0-9a-f]{{{size}}}", value) is not None, f"invalid {key}")
    return value


def identity(obj):
    return {key: digest(obj, key) for key in ("fixtureSha256", "environmentSha256")}


def artifact_identity(obj):
    result = {key: digest(obj, key, size) for key, size in ARTIFACT_FIELDS.items()}
    for key in ARTIFACT_IDS:
        result[key] = field(obj, key, int)
        require(result[key] > 0, f"{key} must be positive")
    require(result["debArtifactId"] != result["smokeArtifactId"], "artifact IDs must be distinct")
    return result


def check_version(obj):
    require(field(obj, "version", int) == 1, "unsupported receipt version")


def read_plan(plan):
    check_version(plan)
    matched_identity = identity(plan)
    expected_artifacts = field(plan, "artifacts", dict)
    artifacts = {role: artifact_identity(field(expected_artifacts, role, dict)) for role in ROLES}
    for key in ("sourceSha", "runId"):
        require(artifacts["baseline"][key] != artifacts["candidate"][key], f"identical {key} across arms")
    require(len({artifacts[role][key] for role in ROLES for key in ARTIFACT_IDS[1:]}) == 4,
            "DEB and smoke artifact IDs must be unique across both arms")

    order = {}
    for index, pair in enumerate(field(plan, "pairs", list)):
        pair_id = name(pair, "id")
        first = name(pair, "first")
        require(pair_id not in order, f"duplicate pair {pair_id}")
        require(first in ROLES, f"invalid launch order for {pair_id}")
        if index:
            require(first != previous_first, "pair launch order must alternate")
        order[pair_id] = first
        previous_first = first
    require(len(order) >= 3, "at least three launch pairs required")

    route_plan = {}
    temperatures = defaultdict(set)
    destinations = {}
    for step in field(plan, "routePlan", list):
        step_id, route, destination, temperature = (
            name(step, key) for key in ("id", "route", "destination", "temperature")
        )
        require(step_id not in route_plan, f"duplicate route step {step_id}")
        require(temperature == ("warm" if temperatures[route] else "cold"), f"invalid route order for {step_id}")
        require(destinations.setdefault(route, destination) == destination, f"destination changed for {route}")
        temperatures[route].add(temperature)
        route_plan[step_id] = (route, destination, temperature)
    require(route_plan and all("warm" in values for values in temperatures.values()),
            "every route needs one cold and at least one warm step")
    return matched_identity, artifacts, order, route_plan


def numeric(value, minimum=0):
    return (
        type(value) in (int, float) and minimum <= value <= 9_007_199_254_740_991
        and math.isfinite(value)
    )


def startup_values(run):
    timings = field(run, "startupTimings", dict)
    values = {}
    if (elapsed := run.get("launchToInteractiveMs")) is not None:
        require(numeric(elapsed), "invalid launchToInteractiveMs")
        values["launchToInteractiveMs"] = elapsed
    for key in STARTUP_MARKS:
        if (value := timings.get(key)) is not None:
            minimum = -600_000 if key == "webview.originAfterAutomationMs" else 0
            require(numeric(value, minimum), f"invalid startup mark {key}")
            values[key] = value
    for read in ("hydration.preferencesRead", "hydration.playbackRead"):
        begin, end, duration = (values.get(f"{read}.{mark}") for mark in ("begin", "end", "ms"))
        if begin is not None or end is not None:
            require(begin is not None and end is not None and duration is not None
                    and begin <= end and abs((end - begin) - duration) <= 1,
                    f"inconsistent startup bounds for {read}")
    return values


def navigation_sample(attempt, destination):
    completion = attempt.get("completion")
    if completion is None:
        return "missingCompletion", {}
    if not isinstance(completion, dict) or completion.get("status") != "complete":
        return "incomplete", {}
    if completion.get("destination") != destination:
        return "wrongDestination", {}
    timings = completion.get("navigationTimings")
    if timings is None:
        return "missingTimings", {}
    if (not isinstance(timings, dict) or set(timings) != set(NAVIGATION_MARKS)
            or not all(numeric(value) for value in timings.values())):
        return "invalidTimings", {}
    start, first, settled = (timings[key] for key in NAVIGATION_MARKS)
    if not start <= first <= settled:
        return "invalidTimings", {}
    return "valid", {"firstContentMs": first - start, "settledMs": settled - start}


def read_arm(receipt, role, expected_identity, expected_artifact, order, route_plan, profiles):
    check_version(receipt)
    require(name(receipt, "role") == role, f"wrong role for {role} receipt")
    require(identity(receipt) == expected_identity, f"{role} fixture or environment identity mismatch")
    require(artifact_identity(field(receipt, "artifact", dict)) == expected_artifact, f"{role} artifact mismatch")
    startup = {}
    routes = defaultdict(dict)
    outcomes = defaultdict(Counter)
    for run in field(receipt, "runs", list):
        pair_id = name(run, "pairId")
        require(pair_id in order and pair_id not in startup, f"unexpected or duplicate {role} pair {pair_id}")
        expected_position = 1 if order[pair_id] == role else 2
        require(field(run, "launchPosition", int) == expected_position, f"incorrect launch position for {pair_id}")
        profile = name(run, "profileId")
        require(profile not in profiles, f"reused profile {profile}")
        profiles.add(profile)
        startup[pair_id] = startup_values(run)

        attempts = field(run, "navigation", list)
        require([name(attempt, "stepId") for attempt in attempts] == list(route_plan),
                f"route sequence mismatch for {role} pair {pair_id}")
        warmed_routes = set()
        for attempt, (step_id, (route, destination, temperature)) in zip(attempts, route_plan.items()):
            outcome, timings = navigation_sample(attempt, destination)
            if outcome in {"valid", "missingTimings", "invalidTimings"}:
                if outcome == "valid" and temperature == "warm" and route not in warmed_routes:
                    outcome, timings = "unwarmed", {}
                warmed_routes.add(route)
            group = (route, temperature)
            routes[group][pair_id, step_id] = timings
            outcomes[group][outcome] += 1
    require(startup.keys() == order.keys(), f"missing {role} launch pairs")
    return startup, routes, outcomes


def statistics(values, planned):
    summary = {"samples": len(values), "missing": planned - len(values)}
    if values:
        summary.update(medianMs=median(values), minMs=min(values), maxMs=max(values))
    return summary


def compare_metrics(baseline, candidate, names):
    require(baseline.keys() == candidate.keys(), "different paired sample keys")
    result = {}
    for name in names:
        base = {key: values[name] for key, values in baseline.items() if name in values}
        final = {key: values[name] for key, values in candidate.items() if name in values}
        planned = len(baseline)
        result[name] = {
            "baseline": statistics(list(base.values()), planned),
            "candidate": statistics(list(final.values()), planned),
            "pairedDelta": statistics([final[key] - base[key] for key in base if key in final], planned),
        }
    return result


def compare(plan, baseline, candidate):
    matched_identity, artifacts, order, route_plan = read_plan(plan)
    profiles = set()
    base_startup, base_routes, base_outcomes = read_arm(
        baseline, "baseline", matched_identity, artifacts["baseline"], order, route_plan, profiles,
    )
    final_startup, final_routes, final_outcomes = read_arm(
        candidate, "candidate", matched_identity, artifacts["candidate"], order, route_plan, profiles,
    )
    navigation = {}
    for group, base_samples in base_routes.items():
        route, temperature = group
        navigation.setdefault(route, {})[temperature] = {
            "baselineOutcomes": dict(base_outcomes[group]),
            "candidateOutcomes": dict(final_outcomes[group]),
            "metrics": compare_metrics(base_samples, final_routes[group], ("firstContentMs", "settledMs")),
        }
    return {
        "version": 1,
        **matched_identity,
        "artifacts": artifacts,
        "launchPairs": len(order),
        "startup": compare_metrics(base_startup, final_startup, ("launchToInteractiveMs", *STARTUP_MARKS)),
        "navigation": navigation,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("plan", *ROLES):
        parser.add_argument(key, type=Path)
    args = parser.parse_args()
    try:
        plan, baseline, candidate = (json.loads(getattr(args, key).read_text()) for key in ("plan", *ROLES))
        report = compare(plan, baseline, candidate)
    except (OSError, ValueError) as error:
        parser.error(str(error))
    print(json.dumps(report, indent=2, allow_nan=False))


if __name__ == "__main__":
    main()
