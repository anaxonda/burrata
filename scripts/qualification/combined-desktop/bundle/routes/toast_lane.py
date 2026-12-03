"""Observe the exact missing-folder banner and its non-chooser actions."""
import hashlib
import json
from pathlib import Path

from observe import load_driver

playback = load_driver(Path(__file__).with_name("description_lane.py"),
    "efa717f71abebd1d73c45d165b6c871eec08e17945f10d167c826cb4be619afe").playback

ROOT = "/fixture/downloads/Unavailable-Synthetic-Library-" + "LongFolderLabel" * 9
MESSAGE = f"Many downloaded files are missing from {ROOT}."
ACTIONS = ("Locate moved folder…", "Show missing", "Dismiss missing files banner")


def unique(actor, root, label, roles):
    matches = [node for node in actor.owner["named"](root, {label}) if node.get_role() in roles]
    assert len(matches) <= 1
    if matches:
        actor.owned(matches[0])
        return matches[0]


def banner(actor):
    statuses = [node for node in actor.owner["walk"](actor.root)
                if node.get_role_name() == "status" and actor.owner["showing"](node)]
    matches = [node for node in statuses if node.get_name() == MESSAGE
               or actor.owner["named"](node, {MESSAGE})]
    assert len(matches) <= 1
    if matches:
        actor.owned(matches[0])
        return matches[0]


def snapshot(client, rows):
    result = []
    for row in rows:
        track_id = row["id"]
        track = client.call("get_track", {"trackId": track_id}, timeout=8)["track"]
        assert (track["id"], track["title"]) == (track_id, row["title"])
        files = client.call("list_track_files", {"trackId": track_id}, timeout=8)
        assert len(files) == 1
        item = files[0]
        assert (item["id"], item["recordingId"], item["path"], item["hash"], item["track"]["id"]) == (
            row["asset"], track_id, row["path"], row["hash"], track_id)
        path = Path(row["path"])
        digest = hashlib.sha256(path.read_bytes()).hexdigest() if path.is_file() else None
        assert digest == (row["hash"] if row["present"] else None)
        result.append((track, item, digest))
    return result


def observe(session, lane, fixture):
    assert lane == "toast"
    rows = json.loads(fixture)
    assert [row["present"] for row in rows] == [True, False]
    actor = session.actor.open_document(session.child.pid)
    role = actor.atspi.Role
    client = session.read_client()

    def find_banner():
        assert session.owns_session()
        return banner(actor)

    def action(label, click=False):
        scope = find_banner()
        assert scope is not None
        node = unique(actor, scope, label, {role.PUSH_BUTTON})
        assert node is not None and node.get_state_set().contains(actor.state.ENABLED)
        if click:
            interface = node.get_action_iface()
            assert interface is not None and interface.get_n_actions() == 1
            assert session.owns_session() and interface.do_action(0)

    assert actor.owner["wait"](find_banner, seconds=5)
    before = snapshot(client, rows)
    queue = playback(client)
    for label in ACTIONS:
        action(label)
    action(ACTIONS[1], click=True)

    def missing_only():
        assert session.owns_session()
        names = [{row["title"]} for row in rows]
        tracks = [actor.owner["named"](actor.root, title) for title in names]
        if tracks[0] or len(tracks[1]) != 1:
            return False
        actor.owned(tracks[1][0])
        return True

    assert actor.owner["wait"](missing_only, seconds=5)
    action(ACTIONS[2], click=True)
    assert actor.owner["wait"](lambda: find_banner() is None, seconds=5)
    assert session.owns_session()
    assert snapshot(client, rows) == before and playback(client) == queue
    return {"verdict": "incomplete", "reason": "not-observed", "checks": {
        "exactBannerActions": "pass", "missingFilter": "pass", "dismiss": "pass",
        "unchangedFiles": "pass", "unchangedQueue": "pass",
        "normalAndNarrow": "unbound", "paintedFocus": "unbound", "trustedTab": "unbound",
        "cancelLocate": "unbound",
    }}
