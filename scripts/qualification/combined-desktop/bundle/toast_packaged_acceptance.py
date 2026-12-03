"""Seed and validate only the missing-folder lane of the private desktop gate."""

import hashlib
import importlib.util
import json
import os
from pathlib import Path
import sqlite3
from contextlib import closing
import sys

SCHEMA = "burrata.desktop.missing-root-toast.v1"
ROOT = "/fixture/downloads/Unavailable-Synthetic-Library-" + "LongFolderLabel" * 9
SEED_DIGEST = "62d9abb0fd08846c7ddfcdeb21d60c1027b07d35739cf34185e36126ad8a9014"
SEEDER = Path("/home/loki/projects/burrata-codex2/.cache/downloads-fixture/rehearse.py")
ACTIONS = ["locate", "show_missing", "dismiss"]
OUTCOMES = ["chooser_cancelled_toast_retained", "library_missing_filter_alpha_only", "toast_removed"]
STARTUP = {
    "command": "check_library_files",
    "expected_root": True,
    "configured": True,
    "root_missing": True,
    "sampled_count": 0,
    "missing_count": 0,
    "triggered": True,
    "budget_exhausted": False,
}
LIMIT = 4096
VIEWPORTS = [(350, 640), (1100, 760)]


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def seed(stage, schema_revision):
    """Wrap Agent 2's seed before any app starts, using only the disposable stage."""
    require(hashlib.sha256(SEEDER.read_bytes()).hexdigest() == SEED_DIGEST, "seeder_digest")
    spec = importlib.util.spec_from_file_location("downloads_fixture", SEEDER)
    fixture = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(fixture)
    database = fixture.seed(stage, schema_revision)
    require(database == fixture.database_path(stage), "database_identity")
    fixture.owned(database, fixture.stat.S_ISREG)
    require(not (stage / "fixture" / ROOT.removeprefix("/fixture/")).exists(), "root_present")
    with closing(sqlite3.connect(database.as_uri() + "?mode=rw", uri=True, timeout=2)) as db, db:
        db.execute("BEGIN IMMEDIATE")
        current, = db.execute("SELECT value FROM settings WHERE key='application'").fetchone()
        settings = json.loads(current)
        require(settings["musicDirectory"] == str(fixture.MUSIC), "seed_settings")
        settings["musicDirectory"] = ROOT
        cursor = db.execute("UPDATE settings SET value=? WHERE key='application'", (json.dumps(settings),))
        require(cursor.rowcount == 1 and db.total_changes == 1, "seed_mutation")
    return database


def unsigned_integer(value):
    return type(value) is int and value >= 0


def valid_pins(pins):
    widths = {"source_sha": 40, "source_tree": 40, "package_sha256": 64, "executable_sha256": 64}
    return type(pins) is dict and pins.keys() == widths.keys() and all(
        type(pins[key]) is str and len(pins[key]) == width
        and all(char in "0123456789abcdef" for char in pins[key])
        for key, width in widths.items()
    )


def true_fields(record, fields):
    return type(record) is dict and all(record.get(field) is True for field in fields)


def verify(raw, *, reviewed_pins=None):
    """Validate a projected actor receipt. Null pins are accepted only as synthetic."""
    require(isinstance(raw, bytes) and 0 < len(raw) <= LIMIT, "receipt_size")

    def unique(pairs):
        obj = dict(pairs)
        require(len(obj) == len(pairs), "duplicate_key")
        return obj

    data = json.loads(raw, object_pairs_hook=unique)
    require(type(data) is dict and set(data) == {
        "schema", "mode", "pins", "startup", "layout", "keyboard", "actions", "teardown",
    } and data["schema"] == SCHEMA, "receipt_schema")
    if reviewed_pins is None:
        require(data["mode"] == "synthetic" and data["pins"] is None, "synthetic_only")
    else:
        require(valid_pins(reviewed_pins) and data["mode"] == "packaged"
                and data["pins"] == reviewed_pins, "reviewed_pins")

    require(data["startup"] == STARTUP and all(
        type(data["startup"][key]) is type(value) for key, value in STARTUP.items()
    ), "ordinary_startup_trigger")

    rows = data["layout"]
    require(type(rows) is list and len(rows) == len(VIEWPORTS), "layout_rows")
    flags = ("library_visible", "player_visible", "above_player", "message_full_width",
             "message_above_actions", "complete_message_visible", "no_horizontal_overflow")
    for row, (width, height) in zip(rows, VIEWPORTS, strict=True):
        require(true_fields(row, flags) and set(row) == {
            *flags, "viewport", "message_lines", "action_rows", "visible_actions",
        }, "layout_visibility")
        require(row["viewport"] == [width, height] and all(
            unsigned_integer(value) for value in row["viewport"]
        ), "viewport")
        require(unsigned_integer(row["message_lines"]) and 2 <= row["message_lines"] <= 20,
                "message_wrap")
        require(unsigned_integer(row["action_rows"])
                and (row["action_rows"] == 1 if width == 1100 else 1 <= row["action_rows"] <= 3)
                and row["visible_actions"] == ACTIONS, "action_visibility")

    keys = data["keyboard"]
    require(type(keys) is dict and set(keys) == {"viewport", "trusted_tab_order", "focus_rings_visible"}
            and keys["viewport"] == [350, 640] and keys["trusted_tab_order"] == ACTIONS
            and keys["focus_rings_visible"] is True, "trusted_keyboard")
    require(data["actions"] == OUTCOMES, "action_outcomes")
    teardown = data["teardown"]
    fields = ("queue_unchanged", "files_unchanged", "owned_unit_collected", "scratch_removed")
    require(true_fields(teardown, fields) and set(teardown) == set(fields), "teardown")
    return "synthetic_pass" if reviewed_pins is None else "packaged_pass"


if __name__ == "__main__":
    if sys.argv[1:] != ["verify-synthetic"]:
        raise SystemExit("usage: toast_packaged_acceptance.py verify-synthetic < receipt.json")
    print(verify(sys.stdin.buffer.read(LIMIT + 1)))
