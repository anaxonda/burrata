"""Bind an exact cache-seeded MusicBrainz Discography route."""
import http.client
import json

from pathlib import Path
from observe import load_driver

Geometry = load_driver(Path(__file__).with_name("playlist_control.py"),
    "496d44e7817b5f844ae590b9f62a5577c4d3ded4d55fbcf3ad0db95f91884e31").Geometry
from description_input import rect


def scope(geometry, title, role):
    actor = geometry.actor
    matches = [node for node in actor.owner["named"](actor.root, {title})
               if role is None or node.get_role() == role]
    assert len(matches) <= 1
    if matches:
        geometry.owned(matches[0])
        return matches[0]


def match_route(result, target):
    assert result["status"] == "complete" and result["targetKind"] == "catalog_artist"
    assert result["catalogArtist"] == target


def observe(session, lane, fixture):
    assert lane == "musicbrainzDiscography"
    spec = json.loads(fixture)
    target = spec["artist"]
    port, token = session.owned_control_endpoint()
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=15)
    try:
        conn.request("POST", "/automation/call", json.dumps({
            "name": "navigate_ui", "arguments": {"catalogArtist": target, "catalogArtistSection": "releases"},
        }), {"Authorization": "Bearer " + token, "Content-Type": "application/json"})
        with conn.getresponse() as response:
            assert response.status == 200
            raw = response.read(16385)
        assert len(raw) <= 16384
        envelope = json.loads(raw)
        assert envelope["isError"] is False
        match_route(envelope["structuredContent"]["result"], target)
    finally:
        conn.close()
    geometry = Geometry(session)
    actor = geometry.actor

    def sample():
        assert session.owns_session()
        heading = scope(geometry, spec["name"], geometry.a.Role.HEADING)
        count = scope(geometry, "19 albums loaded", None)
        album = scope(geometry, spec["albums"][0]["title"], None)
        if heading is not None and count is not None and album is not None:
            bounds = rect(geometry, album)
            if bounds is not None:
                return actor.geometry_identity(album), bounds

    first = actor.owner["wait"](sample, seconds=5)
    assert first is not None and sample() == first and session.owns_session()
    return {"verdict": "incomplete", "reason": "not-observed", "routeObservation": {
        "exactArtistAndAlbumCount": True, "firstAlbumStationaryGeometry": True, "count": 19,
    }}
