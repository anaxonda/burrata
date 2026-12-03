"""Bounded app-mark projection for one exact seeded release, cached and delayed."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager, closing
import http.client
import json
import math
import os
from pathlib import Path
import re
import sqlite3
import stat
import time
from threading import Event

SOURCE = "bdc1de64e03d770214338cc7bcd04fb7a6e973c3"
TREE = "90c4ed87ddccd1b16361ceb567dc9249a3759860"
FIXTURE = {
    "catalogArtist": {"provider": "musicbrainz", "id": "e2f0e915-4a42-49f0-94da-d324bfbd4b01"},
    "catalogRelease": {"provider": "musicbrainz", "id": "e2f0e915-4a42-49f0-94da-d324bfbd4b02"},
    "albumTitle": "Exact synthetic Search album",
    "query": "repeat click preserved query",
}
TARGET = {key: FIXTURE[key] for key in ("catalogArtist", "catalogRelease")}
TITLE = FIXTURE["albumTitle"]
TRACK = "Synthetic Search album track"
LOADING = "Loading release tracks…"
DB = Path("/state/data/org.burrata.discovery/burrata.sqlite")
MARKS = ("routeStartMs", "firstContentMs", "settledMs")
DELAY_SECONDS = .30


def unique(fields):
    data = dict(fields)
    if len(data) != len(fields):
        raise ValueError("Duplicate bridge fields")
    return data


def bridge(port, token, target):
    if target not in (TARGET, {"view": "settings"}, {"view": "history"}):
        raise ValueError("Unexpected navigation target")
    with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=16)) as conn:
        conn.request("POST", "/automation/call",
                     json.dumps({"name": "navigate_ui", "arguments": target}),
                     {"Authorization": "Bearer " + token, "Content-Type": "application/json"})
        with conn.getresponse() as reply:
            if reply.status != 200:
                raise ValueError("Invalid bridge status")
            raw = reply.read(4097)
    if len(raw) > 4096:
        raise ValueError("Oversize bridge response")
    envelope = json.loads(raw, object_pairs_hook=unique)
    if envelope.get("isError") is not False:
        raise ValueError("Bridge refused route")
    return envelope["structuredContent"]["result"]


def project(result, previous=None):
    expected = {"status": "complete", "targetKind": "catalog_release",
                "destination": TARGET["catalogRelease"]["id"], **TARGET}
    if not all(result.get(key) == value for key, value in expected.items()):
        raise ValueError("Completion does not match the exact release")
    revision = result.get("releaseRevision", "")
    if (not isinstance(revision, str) or not re.fullmatch(r"1:[0-9a-f]{8}", revision)
            or type(result.get("trackCount")) is not int or result["trackCount"] != 1):
        raise ValueError("Missing exact loaded release revision")
    end, sample = app_marks(result, previous)
    return revision, end, sample


def app_marks(result, previous=None):
    timing = result.get("navigationTimings")
    if type(timing) is not dict or set(timing) != set(MARKS):
        raise ValueError("Missing app marks")
    start, first, settled = (timing[key] for key in MARKS)
    if not all(type(item) in (int, float) and 0 <= item <= 9_007_199_254_740_991
               and math.isfinite(item) for item in (start, first, settled)):
        raise ValueError("Invalid app clock")
    if not start <= first <= settled or (previous is not None and start < previous):
        raise ValueError("App clock moved backward")
    if settled - start > 15_000:
        raise ValueError("Marks outside route deadline")
    return settled, {"firstContentMs": first - start, "settledMs": settled - start}


@contextmanager
def writer_hold(path=DB):
    info = path.lstat()
    if (path.resolve(strict=True) != path or not stat.S_ISREG(info.st_mode)
            or info.st_uid != os.getuid() or info.st_nlink != 1):
        raise ValueError("Private database identity")
    with closing(sqlite3.connect(path.as_uri() + "?mode=rw", uri=True, timeout=0)) as db:
        current = path.stat()
        if (current.st_dev, current.st_ino) != (info.st_dev, info.st_ino):
            raise ValueError("Private database replaced")
        if db.execute("PRAGMA journal_mode").fetchone() != ("wal",):
            raise ValueError("WAL fixture unavailable")
        for namespace, key in (
            ("artists.discography.musicbrainz.v2", f'{TARGET["catalogArtist"]["id"]}:0'),
            ("artists.releases.musicbrainz.v2", f'{TARGET["catalogArtist"]["id"]}:0'),
            ("artists.release-tracks.musicbrainz", TARGET["catalogRelease"]["id"]),
        ):
            if db.execute("SELECT EXISTS(SELECT 1 FROM provider_cache WHERE namespace=? AND key=? "
                          "AND julianday(expires_at)>julianday('now'))", (namespace, key)).fetchone() != (1,):
                raise ValueError("Pinned route cache missing or expired")
        db.execute("BEGIN IMMEDIATE")
        try:
            yield
        finally:
            db.rollback()


@contextmanager
def bounded_writer(path=DB):
    ready, release = Event(), Event()

    def hold():
        with writer_hold(path):
            ready.set()
            return release.wait(2.5)

    with ThreadPoolExecutor(max_workers=1) as executor:
        worker = executor.submit(hold)
        try:
            if not ready.wait(.35):
                if worker.done():
                    worker.result()
                raise TimeoutError("Private writer could not arm")
            yield lambda: not worker.done()
        finally:
            release.set()
            if not worker.result(timeout=3):
                raise TimeoutError("Private writer hold expired")


class Route:
    def __init__(self, session):
        self.session = session
        self.pid = session.child.pid
        self.actor = session.actor.open_document(self.pid)
        self.document = None

    def owner(self):
        if self.session.child.pid != self.pid or self.session.owns_session() is not True:
            raise ValueError("Lost private app owner")
        self.actor.owned(self.actor.root)

    def endpoint(self):
        self.owner()
        return self.session.owned_control_endpoint()

    def find(self, root, name, roles):
        self.owner()
        self.actor.owned(root)
        nodes = [node for node in self.actor.owner["named"](root, {name})
                 if node.get_role() in roles and node.get_name() == name]
        if len(nodes) > 1:
            raise ValueError("Ambiguous owned route")
        if nodes:
            self.actor.owned(nodes[0])
            return nodes[0]
        return None

    def section(self, name):
        role = self.actor.atspi.Role
        element = self.find(self.actor.root, name, (role.LANDMARK, role.SECTION, role.PANEL))
        if element is None:
            return None
        document = self.actor.geometry_document(element)
        self.actor.owned(document)
        panel = self.actor.owner
        peer = panel["node_peer"](self.actor.connection, document)
        identity = (self.actor.geometry_identity(document), peer, panel["process_identity"](peer)[1])
        if self.document is not None and identity != self.document:
            raise ValueError("Route crossed renderer document")
        self.document = identity
        return element

    def loading(self):
        release = self.section(TITLE + " release")
        if release is None:
            return False
        atspi = self.actor.atspi
        for node in self.actor.owner["walk"](release):
            if (node.get_role() != atspi.Role.STATUS_BAR
                    or not self.actor.owner["showing"](node)):
                continue
            self.actor.owned(node)
            text = node.get_text_iface()
            if (text is not None and atspi.Text.get_character_count(text) == len(LOADING)
                    and atspi.Text.get_text(text, 0, len(LOADING)) == LOADING):
                return True
        return False

    def settled(self):
        release = self.section(TITLE + " release")
        if release is None:
            return False
        role = self.actor.atspi.Role
        if self.find(release, TITLE, (role.HEADING,)) is None or self.loading():
            return False
        rows = set()
        for item in self.actor.owner["named"](release, {"Play " + TRACK}):
            if item.get_name() != "Play " + TRACK or item.get_role() not in (role.PUSH_BUTTON, role.TOGGLE_BUTTON):
                continue
            for _ in range(8):
                self.actor.owned(item)
                if item.get_role() == role.LIST_ITEM:
                    rows.add(self.actor.geometry_identity(item))
                    break
                item = item.get_parent()
                if item is None:
                    break
        return len(rows) == 1

    def reset(self):
        port, token = self.endpoint()
        result = bridge(port, token, {"view": "settings"})
        if not (result.get("status") == "complete" and result.get("destination") == "settings"
                and result.get("targetKind") == "view"):
            raise ValueError("Settings reset refused")
        if not self.actor.owner["wait"](lambda: self.section("Settings"), seconds=2):
            raise TimeoutError("Owned reset shell")
        if self.section(TITLE + " release") is not None:
            raise ValueError("Old release visible during reset")

    def visit(self, delayed):
        self.reset()
        port, token = self.endpoint()
        if delayed:
            with ThreadPoolExecutor(max_workers=1) as executor:
                with bounded_writer() as held:
                    deadline = time.monotonic() + 2.5
                    reply = executor.submit(bridge, port, token, TARGET)
                    while not self.loading():
                        if reply.done() or time.monotonic() >= deadline:
                            raise TimeoutError("Delayed loading witness missing")
                        time.sleep(.025)
                    if time.monotonic() + DELAY_SECONDS >= deadline:
                        raise TimeoutError("Writer-hold witness exceeded bound")
                    if reply.done() or not held():
                        raise ValueError("Completed or lost the synthetic hold")
                    time.sleep(DELAY_SECONDS)
                    if reply.done() or not self.loading() or not held() or time.monotonic() >= deadline:
                        raise ValueError("Delayed shell did not remain pending")
                result = reply.result(timeout=16)
        else:
            result = bridge(port, token, TARGET)
        self.owner()
        if not self.actor.owner["wait"](self.settled, seconds=2):
            raise TimeoutError("Owned final row missing")
        self.owner()
        return result


def measure(route):
    samples = []
    expected, previous, _ = project(route.visit(False))
    for delayed in (False, False, False, True):
        revision, previous, timing = project(route.visit(delayed), previous)
        if revision != expected:
            raise ValueError("Loaded revision changed across matched arms")
        samples.append(timing)
    delayed = samples.pop()
    if delayed["settledMs"] - delayed["firstContentMs"] < 200:
        raise ValueError("App marks did not show the witnessed delay")
    return {"verdict": "pass" if all(sample["firstContentMs"] <= 100 for sample in samples)
            and delayed["firstContentMs"] <= 150 else "fail",
            "cached": samples, "syntheticDelay": delayed, "delayWitness": "owned-loading-held"}


def observe(session, lane, fixture):
    if lane != "navigationTiming" or json.loads(fixture, object_pairs_hook=unique) != FIXTURE:
        raise ValueError("Unexpected route fixture")
    pin = session.admitted_provenance()
    if (pin["productSha"], pin["productTree"]) != (SOURCE, TREE):
        raise ValueError("Unexpected packaged source")
    return measure(Route(session))
