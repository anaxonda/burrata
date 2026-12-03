"""Exercise the two real sidebar Search controls against a pinned synthetic album."""
import http.client
import json

from observe import incomplete


def navigate_release(session, target):
    port, token = session.owned_control_endpoint()
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=18)
    try:
        connection.request("POST", "/automation/call",
                           json.dumps({"name": "navigate_ui", "arguments": target}),
                           {"Authorization": "Bearer " + token, "Content-Type": "application/json"})
        with connection.getresponse() as reply:
            assert reply.status == 200
            raw = reply.read(16385)
            assert len(raw) <= 16384
        envelope = json.loads(raw)
        assert envelope["isError"] is False
        result = envelope["structuredContent"]["result"]
        assert result["status"] == "complete" and result["targetKind"] == "catalog_release"
        assert all(result[key] == target[key] for key in target)
    finally:
        connection.close()


def observe(session, lane, fixture):
    assert lane == "search"
    config = json.loads(fixture)
    assert set(config) == {"catalogArtist", "catalogRelease", "albumTitle", "query"}
    target = {key: config[key] for key in ("catalogArtist", "catalogRelease")}
    album, query = (config[key] for key in ("albumTitle", "query"))
    assert all(isinstance(value, str) and 0 < len(value) <= 96 for value in (album, query))
    actor = session.actor.open_document(session.child.pid)
    atspi = actor.atspi

    def node(name, role, *, required=True):
        def match():
            if not session.owns_session():
                raise ValueError("Lost Search owner")
            candidates = [item for item in actor.owner["named"](actor.root, {name})
                          if item.get_role() == role]
            assert len(candidates) <= 1
            if candidates:
                actor.owned(candidates[0])
                return candidates[0]
        return actor.owner["wait"](match, seconds=3) if required else match()

    def click(name):
        button = node(name, atspi.Role.PUSH_BUTTON, required=False)
        if button is None:
            button = node(name, atspi.Role.TOGGLE_BUTTON)
        action = button.get_action_iface()
        assert action is not None and action.get_n_actions() == 1 and action.do_action(0)

    def field():
        return node("Search music", atspi.Role.COMBO_BOX)

    def value(item):
        text = item.get_text_iface()
        assert text is not None and 0 <= atspi.Text.get_character_count(text) <= 96
        return atspi.Text.get_text(text, 0, -1)

    click("Search")
    for desired in ("Expand sidebar", "Collapse sidebar"):
        alternate = "Collapse sidebar" if desired == "Expand sidebar" else "Expand sidebar"
        if not any(node(desired, role, required=False) for role in (atspi.Role.PUSH_BUTTON, atspi.Role.TOGGLE_BUTTON)):
            click(alternate)
        assert any(node(desired, role, required=False) for role in (atspi.Role.PUSH_BUTTON, atspi.Role.TOGGLE_BUTTON))
        navigate_release(session, target)
        node(album, atspi.Role.HEADING)
        assert not node("Search music", atspi.Role.COMBO_BOX, required=False)
        click("Search")
        editable = field().get_editable_text_iface()
        assert editable is not None and atspi.EditableText.set_text_contents(editable, query)
        assert value(field()) == query
        click("Search")
        assert value(field()) == query
        click("Go back")
        node(album, atspi.Role.HEADING)
        assert not node("Search music", atspi.Role.COMBO_BOX, required=False)
        click("Search")
    if not session.owns_session():
        return incomplete("ownership")
    return {"verdict": "pass", "checks": dict.fromkeys(
        ("collapsed", "expanded", "repeatKeepsQuery", "backRestoresAlbum"), True)}
