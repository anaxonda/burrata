"""Owned AT-SPI projection for the held packaged Search description lane."""
import http.client
import json
import os
from pathlib import Path
import stat
import time

from description_input import reflow, sample

SOURCE = "bdc1de64e03d770214338cc7bcd04fb7a6e973c3"
FIXTURE = {
    "query": "Synthetic Description Fixture",
    "titles": ["Synthetic description ready", "Synthetic malformed description",
               "Synthetic mismatched description"],
}
EVENTS = (b"search", b"available", b"malformed", b"wrong-id")
TEXT = "<b>Literal fixture markup</b>\n" + "\n".join(["Synthetic description line"] * 12)
ERROR = "Could not load the description."
CHECKS = ("exactVideoRows", "noEagerExtractor", "literalDescription", "malformedStatus",
          "wrongIdStatus", "queueUnchanged", "keyboardDisclosure", "focusAfterKeyboard",
          "rowGeometry", "virtualLayout", "typedApplicationReplies", "noEagerCommand")
JOURNAL = Path("/run/private/description-extractor-events")


def playback(client):
    state = client.call("playback_state", {"offset": 0, "limit": 4}, timeout=8)
    assert state["status"] in {"idle", "paused"} and state.get("trackId") is None
    assert state["queue"] == [] and state["queueTotal"] == 0 and state["queueEntryIds"] == []
    return {key: state.get(key) for key in
            ("trackId", "generation", "seekSerial", "position", "status", "paused",
             "queue", "queueTotal", "queueRevision", "queueEntryIds", "entryId")}


def read_events(path=JOURNAL):
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as stream:
        info = os.fstat(stream.fileno())
        assert stat.S_ISREG(info.st_mode) and info.st_uid == os.getuid()
        assert stat.S_IMODE(info.st_mode) == 0o600 and info.st_nlink == 1
        data = stream.read(513)
    assert len(data) <= 512 and (not data or data.endswith(b"\n"))
    return tuple(data.splitlines())


class Search:
    def __init__(self, session):
        self.session = session
        self.pid = session.child.pid
        self.exe = Path(f"/proc/{self.pid}/exe")
        self.identity = session.common.digest(self.exe)
        self.require_owner()
        self.actor = session.actor.open_document(self.pid)
        self.a = self.actor.atspi
        self.keyboard = getattr(session, "description_keyboard", None)
        self.input_checks = {}
        self.role = self.a.Role
        self.buttons = (self.role.PUSH_BUTTON, self.role.TOGGLE_BUTTON)

    def require_owner(self):
        if (self.session.child.pid != self.pid or self.session.owns_session() is not True
                or self.exe.resolve(strict=True) != self.session.common.BIN
                or self.identity != self.session.members[self.session.common.BIN]):
            raise ValueError("Description ownership")

    def owned(self, node):
        self.require_owner()
        self.actor.owned(node)
        return node

    def find(self, root, names, roles, *, required=True):
        def reading():
            self.owned(root)
            nodes = [node for node in self.actor.owner["named"](root, names)
                     if node.get_role() in roles and node.get_name() in names]
            assert len(nodes) <= 1
            return self.owned(nodes[0]) if nodes else None
        return self.actor.owner["wait"](reading, seconds=4) if required else reading()

    def action(self, node, *names):
        self.owned(node)
        action = node.get_action_iface()
        assert action is not None and action.get_n_actions() == 1
        assert (action.get_action_name(0) or "").lower() in names
        self.owned(node)
        assert action.do_action(0)

    def text(self, root, value):
        self.owned(root)
        length = len(value)
        for node in self.actor.owner["walk"](root):
            if not self.actor.owner["showing"](node):
                continue
            self.owned(node)
            text = node.get_text_iface()
            if text is not None and self.a.Text.get_character_count(text) == length:
                if self.a.Text.get_text(text, 0, length) == value:
                    return True
        return False

    def start(self):
        self.require_owner()
        port, token = self.session.owned_control_endpoint()
        connection = http.client.HTTPConnection("127.0.0.1", port, timeout=12)
        try:
            connection.request("POST", "/automation/call", json.dumps({
                "name": "search_ui",
                "arguments": {"query": FIXTURE["query"], "sourceId": "youtube", "kind": "videos"},
            }), {"Authorization": "Bearer " + token, "Content-Type": "application/json"})
            with connection.getresponse() as reply:
                assert reply.status == 200
                raw = reply.read(4097)
                assert len(raw) <= 4096
        finally:
            connection.close()
        self.require_owner()
        envelope = json.loads(raw)
        assert envelope["isError"] is False
        result = envelope["structuredContent"]["result"]
        assert (result["status"], result["sourceId"], result["kind"]) == ("complete", "youtube", "videos")
        assert result["resultCounts"] == {"youtube": 3}
        inspector = self.session.read_client()
        rows = inspector.call("inspect_search_ui", {"offset": 0, "limit": 4}, timeout=6)
        self.require_owner()
        assert (rows["status"], rows["query"], rows["mode"], rows["sourceId"], rows["kind"],
                rows["offset"], rows["total"], rows["hasMore"], rows["collecting"]) == (
                    "ready", FIXTURE["query"], "online", "youtube", "videos", 0, 3, False, False)
        assert tuple(sorted(row["title"] for row in rows["rows"])) == tuple(sorted(FIXTURE["titles"]))
        assert len({row["occurrenceToken"] for row in rows["rows"]}) == 3
        assert all(row["sourceId"] == "youtube" for row in rows["rows"])

    def row(self, title):
        root = self.actor.root
        panel = self.find(root, {"Discovery search"}, (self.role.LANDMARK, self.role.SECTION, self.role.PANEL))
        section = self.find(panel, {"YouTube results"}, (self.role.LANDMARK, self.role.SECTION, self.role.PANEL))
        name = "Video description for " + title
        summary = self.find(section, {name}, self.buttons)
        row = self.owned(summary.get_parent())
        for _ in range(8):
            if row.get_role() == self.role.ARTICLE:
                break
            row = self.owned(row.get_parent())
        assert row.get_role() == self.role.ARTICLE
        assert self.find(row, {name}, self.buttons, required=False) is not None
        return row, summary

    def focused_summary(self, title):
        _, summary = self.row(title)
        target = self.actor.geometry_identity(self.owned(summary))
        frame = summary
        for _ in range(24):
            self.owned(frame)
            if frame.get_role() == self.role.FRAME:
                break
            frame = frame.get_parent()
            if frame is None:
                return False
        else:
            return False
        if not frame.get_state_set().contains(self.a.StateType.ACTIVE):
            return False
        focused = []
        for item in self.actor.owner["walk"](self.actor.root):
            if item.get_role() in self.buttons and item.get_state_set().contains(self.a.StateType.FOCUSED):
                focused.append(self.actor.geometry_identity(self.owned(item)))
        return focused == [target]

    def prepare_keyboard(self, title):
        if self.keyboard is None or not self.keyboard.available:
            return False
        _, summary = self.row(title)
        component = self.owned(summary).get_component_iface()
        assert component is not None and self.a.Component.grab_focus(component)
        assert self.actor.owner["wait"](lambda: self.focused_summary(title), seconds=3)
        return True

    def disclose(self, title, expected):
        _, summary = self.row(title)
        positive = title == FIXTURE["titles"][0]
        before = sample(self, FIXTURE["titles"]) if positive else None
        keyboard = positive and self.prepare_keyboard(title)
        if keyboard:
            self.keyboard.enter(lambda: self.focused_summary(title))
        else:
            self.action(summary, "click", "press", "toggle")
        assert self.actor.owner["wait"](lambda: self.text(self.row(title)[0], expected), seconds=7)
        if expected == ERROR:
            assert not self.text(self.row(title)[0], "Other video decoy")
        expanded = sample(self, FIXTURE["titles"]) if before is not None else None
        if keyboard:
            assert self.focused_summary(title)
            self.keyboard.enter(lambda: self.focused_summary(title))
            self.input_checks["keyboardDisclosure"] = "pass"
        else:
            _, summary = self.row(title)
            self.action(summary, "click", "press", "toggle")
        if positive:
            assert self.actor.owner["wait"](
                lambda: not self.text(self.row(title)[0], expected), seconds=4)
            if keyboard:
                assert self.focused_summary(title)
                self.input_checks["focusAfterKeyboard"] = "pass"
            closed = sample(self, FIXTURE["titles"]) if expanded is not None else None
            self.input_checks["rowGeometry"] = reflow(before, expanded, closed, title)


def exercise(search, sample, events, *, settle=time.sleep):
    checks = dict.fromkeys(CHECKS, "unbound")
    before = sample()
    assert events() == ()
    search.start()
    for title in FIXTURE["titles"]:
        search.row(title)
    checks["exactVideoRows"] = "pass"
    for _ in range(4):
        assert events() == EVENTS[:1]
        settle(.125)
    assert events() == EVENTS[:1]
    checks["noEagerExtractor"] = "pass"
    for index, (title, expected, check) in enumerate(zip(
            FIXTURE["titles"], (TEXT, ERROR, ERROR),
            ("literalDescription", "malformedStatus", "wrongIdStatus"), strict=True), start=2):
        search.disclose(title, expected)
        assert events() == EVENTS[:index]
        assert sample() == before
        checks[check] = "pass"
    checks["queueUnchanged"] = "pass"
    checks.update(search.input_checks)
    return {"verdict": "incomplete", "reason": "not-observed", "checks": checks}


def observe(session, lane, fixture):
    assert lane == "youtubeDescription" and json.loads(fixture) == FIXTURE
    assert session.admitted_provenance()["productSha"] == SOURCE
    search = Search(session)

    def read_queue():
        search.require_owner()
        return playback(session.read_client())

    def journal():
        search.require_owner()
        return read_events()

    return exercise(search, read_queue, journal)
