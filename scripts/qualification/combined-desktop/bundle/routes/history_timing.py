"""Collect app-clock marks for an exact owned cached History view action."""
from pathlib import Path
import runpy

# The route loader imports this under a private module name. Resolve only the
# manifest-pinned sibling already staged under the read-only routes mount.
nav = runpy.run_path(str(Path(__file__).with_name("navigation_timing.py")))
FIXTURE = {"sessionId": "synthetic-navigation-history-01", "playedAt": "2026-01-01T12:00:00Z",
           "title": "Synthetic navigation history track"}
DESTINATION = {"view": "history"}
SHELL = "Listening history"
LIST = "Playback history tracks"


class History(nav["Route"]):
    def cached_visit(self):
        self.reset()
        if self.section(SHELL) is not None:
            raise ValueError("Stale History shell before action")
        port, token = self.endpoint()
        result = nav["bridge"](port, token, DESTINATION)
        self.owner()
        if not self.actor.owner["wait"](self.loaded_history, seconds=2):
            raise TimeoutError("Owned seeded History row missing")
        self.owner()
        return result

    def loaded_history(self):
        section = self.section(SHELL)
        if section is None:
            return False
        role = self.actor.atspi.Role
        listing = self.find(section, LIST, (role.LIST,))
        if listing is None:
            return False
        self.actor.owned(listing)
        rows = {}
        for node in self.actor.owner["walk"](listing):
            if node.get_role() == role.LIST_ITEM and self.actor.owner["showing"](node):
                self.actor.owned(node)
                rows[self.actor.geometry_identity(node)] = node
        if len(rows) != 1:
            return False
        row, = rows.values()
        label = "Play " + FIXTURE["title"]
        matches = []
        for item in self.actor.owner["named"](row, {label}):
            if (item.get_name() == label and item.get_role() in (role.PUSH_BUTTON, role.TOGGLE_BUTTON)):
                self.actor.owned(item)
                matches.append(item)
        # A position button and a title button can share a label within one row.
        return bool(matches)


def project_history(result, previous=None):
    if (type(result) is not dict or set(result) != {"status", "targetKind", "destination", "navigationTimings"}
            or (result["status"], result["targetKind"], result["destination"]) != ("complete", "view", "history")):
        raise ValueError("Unexpected History completion")
    return nav["app_marks"](result, previous)


def measure(route):
    previous, _ = project_history(route.cached_visit())
    cached = []
    for _ in range(3):
        previous, sample = project_history(route.cached_visit(), previous)
        cached.append(sample)
    return {"verdict": "pass" if all(item["firstContentMs"] <= 100 for item in cached) else "fail",
            "cached": cached, "rowWitness": "owned-single-history-row"}


def observe(session, lane, fixture):
    if lane != "historyTiming" or nav["json"].loads(fixture, object_pairs_hook=nav["unique"]) != FIXTURE:
        raise ValueError("Unexpected History fixture")
    pin = session.admitted_provenance()
    if (pin["productSha"], pin["productTree"]) != (nav["SOURCE"], nav["TREE"]):
        raise ValueError("Unexpected packaged source")
    return measure(History(session))
