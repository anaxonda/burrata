"""Offline assertions for future C-writer and B-reader wire evidence."""
import json
from pathlib import Path

HERE = Path(__file__).resolve().parent
C = "c818cab43feae81d836d1c20dc4219781b5bb675"
B = "e26703b194c6b28a04cdb8edf01fc36f49db3300"
NEGATIVES = {
    "missing-required-formats",
    "camel-source-size-is-not-an-alias",
    "legacy-seconds-are-not-chapter-wire-keys",
}
MISSING = object()


def require(condition, message):
    if not condition:
        raise ValueError(message)


def pointer(value, key):
    for part in key.split("/")[1:]:
        part = part.replace("~1", "/").replace("~0", "~")
        if isinstance(value, dict) and part in value:
            value = value[part]
        elif isinstance(value, list) and part.isdigit() and int(part) < len(value):
            value = value[int(part)]
        else:
            return MISSING
    return value


def json_identity(a, b):
    return json.dumps(a, sort_keys=True, allow_nan=False) == json.dumps(b, sort_keys=True, allow_nan=False)


def verify_candidates(c_written, b_from_raw, b_from_c):
    """Each map is case name -> typed serialized JSON, or None for rejection."""
    cases = json.loads((HERE / "candidate-wire.json").read_text())
    names = {case["name"] for case in cases}
    expect_success = names - NEGATIVES
    require(set(c_written) == set(b_from_raw) == names and set(b_from_c) == expect_success,
            "Unexpected candidate case coverage")
    for case in cases:
        name, c, b = case["name"], c_written[case["name"]], b_from_raw[case["name"]]
        if name in NEGATIVES:
            require(c is None and b is None, f"{name}: expected both readers to reject")
            continue
        require(isinstance(c, dict) and isinstance(b, dict) and isinstance(b_from_c[name], dict),
                f"{name}: expected typed values")
        require(json_identity(c, b) and json_identity(c, b_from_c[name]), f"{name}: full semantic JSON mismatch")
        for key in case["absent"]:
            require(pointer(c, key) is MISSING, f"{name}: expected absent pointer {key}")
        for key, expected in case["equals"].items():
            actual = pointer(c, key)
            require(actual is not MISSING and json_identity(actual, expected), f"{name}: incorrect pointer {key}")


def verify_hydration_tracks(c_written, b_from_raw, b_from_c):
    fixture = json.loads((HERE / "step-b-chapter-hydration.json").read_text())
    cases = fixture["cases"]
    names = {row["name"] for row in cases}
    decoded = {row["name"] for row in cases if row["expectDecode"]}
    require(set(c_written) == set(b_from_raw) == names and set(b_from_c) == decoded,
            "Unexpected hydration Track case coverage")
    for row in cases:
        name = row["name"]
        c, baseline = c_written[name], b_from_raw[name]
        if name not in decoded:
            require(c is None and baseline is None, f"{name}: expected Track decode rejection")
            continue
        require(isinstance(c, dict) and set(c) == {"wire", "error", "callbackThresholds"}
                and json_identity(c, baseline), f"{name}: hydration results differ")
        expected = row["expected"]
        wire = c["wire"]
        require(isinstance(wire, dict) and json_identity(wire, b_from_c[name]),
                f"{name}: B did not preserve C Track wire")
        require(c["error"] == expected["error"] and c["callbackThresholds"] == expected["callbackThresholds"],
                f"{name}: hydration error or callback differs")
        require(type(wire.get("durationSeconds")) in (int, float)
                and wire["durationSeconds"] == expected["durationSeconds"],
                f"{name}: duration differs")
        expected_range = expected["playbackRange"]
        if expected_range is None:
            require("playbackRange" not in wire, f"{name}: optional range must be omitted")
        else:
            require(wire.get("playbackRange") == expected_range, f"{name}: range differs")
        require(all(key not in wire for key in expected.get("wireAbsentKeys", [])),
                f"{name}: optional wire fields must be omitted")
        values = {**fixture["allDecodedTrackDefaults"], **expected.get("wireValues", {})}
        for key in ("dateAdded", "provenance"):
            if row["track"].get(key) is not None:
                values[key] = row["track"][key]
        for key, value in values.items():
            require(key in wire and json_identity(wire[key], value), f"{name}: incorrect wire field {key}")
    return {"writtenAndReread": len(decoded), "decodeRejected": len(names - decoded)}


def checkpoint_negatives(queue, session):
    require(queue["entryIds"] == ["fixture-first", "fixture-second"] and session["currentEntryId"] == "fixture-second",
            "Expected genuine selected-occurrence checkpoint")
    revision = session["queueRevision"]
    require(type(revision) is int and revision == queue["queueRevision"] == 7, "Unexpected checkpoint revision")
    return {
        "duplicate-occurrences": {
            "queue": {**queue, "entryIds": ["fixture-second", "fixture-second"]}, "session": dict(session)},
        "mixed-revision": {
            "queue": dict(queue), "session": {**session, "queueRevision": revision - 1}},
    }
