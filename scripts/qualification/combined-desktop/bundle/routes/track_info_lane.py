"""Run the pinned Track Info read and exact panel contracts in the shared session."""
import json
from pathlib import Path

from observe import incomplete, load_driver

TRACK_INFO = "1acdd7228e9382a07395534e9bc9cabbf4fc9ceade6c0ccf2616ba9b153b609f"


def observe(session, lane, fixture):
    assert lane == "trackInfo"
    contract = load_driver(Path("/input/track-info-contract.py"), TRACK_INFO)
    manifest = json.loads(fixture)
    assert set(manifest) == {"collectionId", "tracks"}
    assert manifest["collectionId"] == contract.COLLECTION
    assert len(manifest["tracks"]) == len(contract.GROUPS)
    rows = []
    for source, (group, title, names) in zip(manifest["tracks"], contract.GROUPS, strict=True):
        assert set(source) == {"id", "title", "files"} and source["title"] == title
        track_id = source["id"]
        assert len(source["files"]) == len(names)
        files = {}
        for index, (file, name) in enumerate(zip(source["files"], names, strict=True), 1):
            path = contract.MUSIC / name
            evidence = ("present", "missing", "unverified") if group == "a" else ("present",)
            assert file["id"] == f"fixture-asset-{group}-{index}"
            assert (file["recordingId"], file["path"]) == (track_id, str(path))
            assert contract.presence(path) == evidence[index - 1]
            files[file["id"]] = (track_id, str(path), file["hash"])
        rows.append((track_id, title, files))
    client = session.read_client()
    before = contract.playback(client)
    contract.qualify(client, rows)
    actor = session.actor.open_track_info_panel(session.child.pid)
    contract.panel_actions(actor)
    if not session.owns_session():
        return incomplete("ownership")
    assert contract.playback(client) == before
    return {"verdict": "pass", "checks": dict.fromkeys((
        "exactOwner", "exactBFileAndTitle", "present", "ordinaryDismissal", "stopped", "unchangedQueue",
    ), True)}
