"""Owned local-playlist route and stationary row geometry for the scroll control."""
import http.client
import json

from description_input import rect


def navigation_ack(client, token, collection):
    client.request("POST", "/automation/call",
                   json.dumps({"name": "navigate_ui", "arguments": {"collectionId": collection}}),
                   {"Authorization": "Bearer " + token, "Content-Type": "application/json"})
    with client.getresponse() as reply:
        assert reply.status == 200
        raw = reply.read(16385)
        assert len(raw) <= 16384
    envelope = json.loads(raw)
    assert envelope["isError"] is False
    result = envelope["structuredContent"]["result"]
    assert result["status"] == "complete" and result["targetKind"] == "local_playlist"
    return result


def match_route(result, collection, titles):
    assert result["collectionId"] == collection and result["trackCount"] == len(titles)
    revision = result["collectionRevision"]
    assert isinstance(revision, str) and 0 < len(revision) <= 128


class Geometry:
    def __init__(self, session):
        self.session = session
        self.actor = session.actor.open_document(session.child.pid)
        self.a = self.actor.atspi

    def owned(self, node):
        assert self.session.owns_session()
        self.actor.owned(node)

    def first_row(self, first):
        lists = [node for node in self.actor.owner["named"](self.actor.root, {"Recordings"})
                 if node.get_role() == self.a.Role.LIST]
        assert len(lists) <= 1
        if not lists:
            return None
        listing = lists[0]
        self.owned(listing)
        candidates = [node for node in self.actor.children(listing)
                      if node.get_role() == self.a.Role.LIST_ITEM
                      and self.actor.owner["named"](node, {first})]
        assert len(candidates) <= 1
        if not candidates:
            return None
        row = candidates[0]
        self.owned(row)
        bounding_box = rect(self, row)
        if bounding_box is not None:
            return (self.actor.geometry_identity(row), bounding_box)


def observe(session, lane, fixture):
    assert lane == "playlistControl"
    spec = json.loads(fixture)
    titles = spec["titles"]
    assert len(titles) == 19 and len(set(titles)) == 19
    port, token = session.owned_control_endpoint()
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=15)
    try:
        result = navigation_ack(connection, token, spec["collectionId"])
    finally:
        connection.close()
    assert session.owns_session()
    match_route(result, spec["collectionId"], titles)
    geometry = Geometry(session)
    start = geometry.actor.owner["wait"](lambda: geometry.first_row(titles[0]), seconds=4)
    current = geometry.first_row(titles[0])
    assert start is not None and current == start and session.owns_session()
    return {"verdict": "incomplete", "reason": "not-observed", "routeObservation": {
        "exactCollectionAndCount": True, "firstRowStationaryGeometry": True,
        "count": len(titles),
    }}
