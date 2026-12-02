"""Finite Downloads selector actions for the bound private renderer."""
import json
import re
from pathlib import Path
import sys
import time

STEPS = {"bind", "saved-route", "activity-route", "refresh", "sort", "saved-rows", "job-rows"}
STEP = "bind"
DETAIL = "lookup"
STATUS_BITS = 0
JOB_ACTOR = None
GEOMETRY_STEP = "region-lookup"
SORT_ACTOR = None
SORT_NAME = None
SORT_VALUE = None
SORT_SCOPE = None
SORT_COMBO = None
CONTROLS = {"Sort tracks": "tracks", "Sort download jobs": "jobs",
            "Download sort direction": "job-direction"}
VALUES = {"Original order": "original", "Title": "title", "Ascending": "ascending", "Descending": "descending"}
NAMES = {"Sort tracks": {"Original order", "Title"},
         "Sort download jobs": {"Original order", "Title"},
         "Download sort direction": {"Ascending", "Descending"}}
BUTTONS = {"Open download activity", "View all downloads", "Refresh queue"}


def load(name):
    path = Path("/input") / name
    scope = {"__name__": "private_downloads_render"}
    exec(compile(path.read_bytes(), str(path), "exec"), scope)
    return scope


class DownloadActor:
    def __init__(self, pid, owner):
        self.owner = owner
        self.pid = pid
        self.role = owner["Atspi"].Role
        self.state = owner["Atspi"].StateType
        self.atspi = owner["Atspi"]
        owner["bind"](pid, Path("/pkg/usr/bin/burrata"))
        self.start = owner["process_identity"](pid)[1]
        self.atspi.set_timeout(800, 800)
        assert self.atspi.init() == 0
        gio = owner["Gio"]
        self.connection = gio.DBusConnection.new_for_address_sync(
            owner["BUS"], gio.DBusConnectionFlags.AUTHENTICATION_CLIENT |
            gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION, None, None)
        self.root = owner["wait"](lambda: owner["application"](pid), seconds=6)
        self.owned(self.root)

    def owned(self, node):
        self.owner["verify_peer"](self.owner["node_peer"](self.connection, node), self.pid, self.start)

    def current(self, root, names, roles):
        matches = [node for node in self.owner["named"](root, names) if node.get_role() in roles]
        assert len(matches) <= 1
        return matches[0] if matches else None

    def press(self, names, root=None):
        global DETAIL
        DETAIL = "lookup"
        item = self.owner["wait"](lambda: self.current(root or self.root, names, self.owner["BUTTON_ROLES"]), seconds=5)
        DETAIL = "identity"
        item.clear_cache_single()
        assert item.get_name() in names and item.get_role() in self.owner["BUTTON_ROLES"]
        state = item.get_state_set()
        assert state.contains(self.state.SHOWING) and state.contains(self.state.ENABLED)
        DETAIL = "action"
        action = item.get_action_iface()
        assert action is not None and 0 < action.get_n_actions() <= 8
        matches = [index for index in range(action.get_n_actions())
                   if (action.get_action_name(index) or "").lower() in {"press", "click", "activate"}]
        assert len(matches) == 1
        DETAIL = "peer"
        self.owner["bind"](self.pid, Path("/pkg/usr/bin/burrata"))
        if root is not None:
            current_scope = self.sort_scope(True)
            assert self.node_identity(current_scope) == self.node_identity(root)
            assert any(self.node_identity(node) == self.node_identity(item)
                       for node in self.owner["walk"](current_scope))
        self.owned(item)
        DETAIL = "dispatch"
        assert action.do_action(matches[0])

    def open_saved_downloads(self):
        global STEP
        STEP = "saved-route"
        self.owner["wait"](lambda: self.current(self.root, {"Recordings"}, {self.role.LIST}), seconds=6)

    def activate(self, name):
        global STEP
        STEP = "refresh" if name == "Refresh queue" else "activity-route"
        assert name in BUTTONS
        self.press({name}, self.sort_scope(True) if name == "Refresh queue" else None)

    @staticmethod
    def children(node):
        size = node.get_child_count()
        assert 0 <= size <= 32
        return [child for index in range(size) if (child := node.get_child_at_index(index)) is not None]

    def region(self, jobs):
        return self.current(self.root, {"Download job rows"} if jobs else {"Recordings"},
                            {self.role.PANEL, self.role.SECTION, self.role.GROUPING} if jobs else {self.role.LIST})

    @staticmethod
    def main_marker(node):
        attrs = node.get_attributes()
        return bool(attrs and (attrs.get("tag") == "main" or attrs.get("xml-roles") == "main"))

    @staticmethod
    def node_identity(node):
        return node.app.bus_name, node.path

    @staticmethod
    def xml_main(node):
        attrs = node.get_attributes()
        return bool(attrs and attrs.get("xml-roles") == "main")

    def sort_scope(self, jobs):
        global DETAIL
        if STEP == "sort":
            DETAIL = "region-lookup"
        region = self.owner["wait"](lambda: self.region(jobs), seconds=5)
        if STEP == "sort":
            DETAIL = "main-lookup"
        self.owned(region)
        anchor = self.node_identity(self.root)
        node = region.get_parent()
        matches = []
        for _ in range(20):
            if node is None:
                break
            if self.node_identity(node) == anchor:
                assert len(matches) == 1, "Expected a unique main ancestor"
                self.owned(matches[0])
                return matches[0]
            if self.xml_main(node) and self.owner["showing"](node):
                matches.append(node)
            node = node.get_parent()
        raise AssertionError("Owned main scope unavailable")

    def sort_counts(self, counts, name, value, scope, combo):
        def bump(index, condition):
            if condition:
                counts[index] = min(31, counts[index] + 1)

        def selector(node, offset):
            if node.get_name() != name:
                return
            bump(offset, True)
            canonical = node.get_role() == self.role.COMBO_BOX
            bump(offset + 1, canonical)
            bump(offset + 2, canonical and self.owner["showing"](node))

        jobs = name != "Sort tracks"
        region_name = "Download job rows" if jobs else "Recordings"
        region_roles = {self.role.PANEL, self.role.SECTION, self.role.GROUPING} if jobs else {self.role.LIST}
        for node in self.owner["walk"](self.root):
            if self.main_marker(node):
                bump(0, True)
                bump(1, node.get_role() == self.role.LANDMARK)
            if node.get_name() == region_name:
                bump(2, True)
                canonical = node.get_role() in region_roles
                bump(3, canonical)
                bump(4, canonical and self.owner["showing"](node))
            selector(node, 5)
        if scope is not None:
            for node in self.owner["walk"](scope):
                selector(node, 8)
        if combo is not None:
            for menu in self.children(combo):
                if menu.get_role() == self.role.MENU:
                    bump(11, True)
                    for option in self.children(menu):
                        if option.get_name() == value:
                            bump(12, True)
                            bump(13, option.get_role() == self.role.MENU_ITEM)

    def job_rows(self, region):
        stack = [(node, 1) for node in reversed(self.children(region))]
        rows = []
        for _ in range(128):
            if not stack:
                return rows
            node, depth = stack.pop()
            assert depth <= 8
            if (node.get_attributes() or {}).get("tag") == "article":
                if self.owner["showing"](node):
                    self.owned(node)
                    rows.append(node)
            else:
                stack.extend((child, depth + 1) for child in reversed(self.children(node)))
        assert not stack
        return rows

    def choose(self, name, value):
        global STEP, DETAIL, SORT_ACTOR, SORT_NAME, SORT_VALUE, SORT_SCOPE, SORT_COMBO
        STEP = "sort"
        SORT_ACTOR, SORT_NAME, SORT_VALUE, SORT_SCOPE, SORT_COMBO = self, name, value, None, None
        DETAIL = "selector-lookup"
        assert value in NAMES[name]
        scope = self.sort_scope(name != "Sort tracks")
        SORT_SCOPE = scope
        DETAIL = "selector-lookup"
        combo = self.owner["wait"](
            lambda: self.current(scope, {name}, {self.role.COMBO_BOX}), seconds=5)
        SORT_COMBO = combo
        DETAIL = "selector-state"
        combo.clear_cache_single()
        assert combo.get_name() == name and combo.get_role() == self.role.COMBO_BOX
        assert combo.get_state_set().contains(self.state.SHOWING)
        assert combo.get_state_set().contains(self.state.ENABLED)
        DETAIL = "selector-action"
        combo_action = combo.get_action_iface()
        assert combo_action is not None and self.atspi.Action.get_n_actions(combo_action) == 1
        assert self.atspi.Action.get_action_name(combo_action, 0) == "select"
        DETAIL = "option-lookup"
        menus = [node for node in self.children(combo) if node.get_role() == self.role.MENU]
        assert len(menus) == 1
        group = menus[0]
        options = [node for node in self.children(group)
                   if node.get_name() == value and node.get_role() == self.role.MENU_ITEM]
        assert len(options) == 1
        option = options[0]
        assert option.get_state_set().contains(self.state.ENABLED)
        self.owner["bind"](self.pid, Path("/pkg/usr/bin/burrata"))
        DETAIL = "peer"
        current_scope = self.sort_scope(name != "Sort tracks")
        DETAIL = "peer"
        assert self.node_identity(current_scope) == self.node_identity(scope)
        assert any(self.node_identity(node) == self.node_identity(combo)
                   for node in self.owner["walk"](current_scope))
        for node in (combo, group, option):
            self.owned(node)
        if option.get_state_set().contains(self.state.SELECTED):
            return
        DETAIL = "option-action"
        action = option.get_action_iface()
        assert action is not None and self.atspi.Action.get_n_actions(action) == 1
        assert self.atspi.Action.get_action_name(action, 0) == ""
        self.owned(option)
        DETAIL = "dispatch"
        assert self.atspi.Action.do_action(action, 0)
        DETAIL = "selected-state"
        self.owner["wait"](lambda: option.get_state_set().contains(self.state.SELECTED), seconds=3)

    def has_text(self, row, expected):
        for node in self.owner["walk"](row):
            if not self.owner["showing"](node):
                continue
            if node.get_name() == expected:
                self.owned(node)
                return True
            iface = node.get_text_iface()
            if iface is not None and self.atspi.Text.get_character_count(iface) == len(expected):
                self.owned(node)
                if self.atspi.Text.get_text(iface, 0, len(expected)) == expected:
                    return True
        return False

    @staticmethod
    def matches_status(value, expected):
        normalized = " ".join(value.split())
        if expected == "Downloading · 37%":
            return re.fullmatch(r"Downloading *· *37 *%", normalized) is not None
        return normalized == expected

    def bounded_text(self, node, limit):
        global STATUS_BITS
        iface = node.get_text_iface()
        if iface is None:
            return ""
        STATUS_BITS |= 4
        self.owned(node)
        count = self.atspi.Text.get_character_count(iface)
        if not 0 < count <= limit:
            return ""
        STATUS_BITS |= 8
        value = self.atspi.Text.get_text(iface, 0, count)
        assert type(value) is str and len(value) <= limit
        return value

    def status_text(self, root, expected):
        stack = [(root, 0)]
        parts = []
        tried = 0
        total = 0
        while stack:
            node, depth = stack.pop()
            tried += 1
            assert tried <= 32 and depth <= 6
            if not self.owner["showing"](node):
                continue
            value = self.bounded_text(node, 64)
            if value.strip():
                total += len(value)
                assert total <= 64
                parts.append(value)
            else:
                stack.extend((child, depth + 1) for child in reversed(self.children(node)))
        return self.matches_status(" ".join(parts), expected)

    def job_text(self, row, title, status):
        global STATUS_BITS
        # App.svelte puts title and status in the first article div. Some
        # WebKit builds fold the inline small element into that div's Text.
        children = self.children(row)
        if not children:
            return False
        metadata = children[0]
        if (metadata.get_attributes() or {}).get("tag") != "div":
            # When WebKit flattens the metadata div too, the source-ordered
            # inline runs are direct article children. The action div is a
            # later sibling. Never search its subtree for a status.
            runs = []
            for node in children:
                if (node.get_attributes() or {}).get("tag") == "div":
                    break
                runs.append(self.metadata_text(node, status))
            return self.metadata_matches(runs, title, status)
        if not self.owner["showing"](metadata):
            return False
        self.owned(metadata)
        small = [node for index, node in enumerate(self.owner["walk"](metadata))
                 if self.is_small(node, index)]
        if small:
            STATUS_BITS |= 1
        statuses = [node for node in small if self.owner["showing"](node)
                    and not any(child.get_role() == self.role.PROGRESS_BAR for child in self.children(node))]
        if statuses:
            STATUS_BITS |= 2
            # There can be another small label in other jobs. The fixture
            # requires one visible status in the first metadata block.
            return len(statuses) == 1 and self.has_text(metadata, title) and self.status_text(statuses[0], status)

        runs = []
        for index, node in enumerate(self.owner["walk"](metadata)):
            assert index < 48
            runs.append(self.metadata_text(node, status))
        return self.metadata_matches(runs, title, status)

    @staticmethod
    def is_small(node, index):
        assert index < 48
        return (node.get_attributes() or {}).get("tag") == "small"

    def metadata_text(self, node, status):
        role = node.get_role()
        allowed = {self.role.SECTION}
        if status == "Downloading · 37%":
            allowed.add(self.role.LABEL)
        if role not in allowed or not self.owner["showing"](node):
            return ""
        value = " ".join(self.bounded_text(node, 128).strip().removesuffix("\ufffc").split())
        # LABEL is only a fallback for the active status in this owned metadata.
        if role == self.role.LABEL and not self.matches_status(value, status):
            return ""
        return value

    def metadata_matches(self, runs, title, status):
        runs = [run for run in runs if run]
        known_labels = ("Synthetic Downloads", "Direct download")
        prefixes = (title, title + " " + " ".join(known_labels), title + "".join(known_labels))
        if any(value.startswith(prefix) and self.matches_status(value[len(prefix):], status)
               for value in runs for prefix in prefixes):
            return True
        return bool(runs) and title in runs[:-1] and self.matches_status(runs[-1], status)

    def geometry_identity(self, node):
        identity = self.node_identity(node)
        assert all(type(part) is str and part for part in identity)
        return identity

    def geometry_document(self, region):
        # Accept one document on the fully owned Jobs parent chain.
        roles = {self.role.DOCUMENT_WEB, self.role.DOCUMENT_FRAME}
        text_role = getattr(self.role, "DOCUMENT_TEXT", None)
        if text_role is not None:
            roles.add(text_role)

        self.owned(self.root)
        root_id = self.geometry_identity(self.root)
        seen = {self.geometry_identity(region)}
        assert root_id not in seen
        document = None
        node = region
        for _ in range(20):
            node = node.get_parent()
            assert node is not None
            identity = self.geometry_identity(node)
            assert identity not in seen
            seen.add(identity)
            self.owned(node)
            if identity == root_id:
                assert document is not None, "Jobs document missing"
                return document
            if node.get_role() in roles:
                assert document is None, "Ambiguous Jobs document"
                document = node
        raise AssertionError("Jobs ancestry exceeds parent limit")

    def crop_geometry(self):
        global GEOMETRY_STEP
        GEOMETRY_STEP = "region-lookup"
        region = self.region(True)
        assert region is not None
        GEOMETRY_STEP = "region-peer"
        self.owned(region)
        GEOMETRY_STEP = "row-enumeration"
        rows = self.job_rows(region)
        assert len(rows) == 2
        GEOMETRY_STEP = "row-title"
        owned_rows = {}
        for row in rows:
            matches = [letter for letter, title in (("a", "Alpha synthetic retry"), ("z", "Zulu synthetic saved"))
                       if self.has_text(row, title)]
            assert len(matches) == 1 and matches[0] not in owned_rows
            owned_rows[matches[0]] = row
        assert set(owned_rows) == {"a", "z"}
        GEOMETRY_STEP = "document-ancestor"
        document = self.geometry_document(region)
        GEOMETRY_STEP = "document-peer"
        self.owned(document)
        nodes = (document, owned_rows["a"], owned_rows["z"])
        identities = tuple(self.geometry_identity(node) for node in nodes)
        assert len(set(identities)) == 3
        for row in nodes[1:]:
            self.owned(row)
        GEOMETRY_STEP = "component-interface"
        components = [node.get_component_iface() for node in nodes]
        assert all(component is not None for component in components)

        def space(coord):
            try:
                rectangles = []
                for component in components:
                    ex = self.atspi.Component.get_extents(component, coord)
                    rectangles.append([ex.x, ex.y, ex.width, ex.height])
                return rectangles
            except Exception:
                return None

        GEOMETRY_STEP = "coordinate-read"
        spaces = [space(self.atspi.CoordType.WINDOW), None]
        assert spaces[0] is not None
        if Path("/input/fixture-dimension-skew").is_file():
            assert Path("/input/mode").read_text().strip() == "fixture"
            for item in spaces:
                if item is not None:
                    item[0][2] += 1
        return identities, spaces

    def stable_geometry(self):
        global GEOMETRY_STEP
        first_identity, first = self.crop_geometry()
        time.sleep(.1)
        try:
            final_identity, final = self.crop_geometry()
        except Exception:
            GEOMETRY_STEP = "resample-unavailable"
            raise
        GEOMETRY_STEP = "geometry-stale"
        assert first_identity == final_identity and first == final
        return final

    def job_counts(self, counts):
        region = self.region(True)
        if region is None:
            return
        self.owned(region)
        counts[0] = 1
        active = ("Alpha synthetic retry", "Downloading · 37%")
        completed = ("Zulu synthetic saved", "Saved to library")
        for index, node in enumerate(self.owner["walk"](region)):
            assert index < 128
            role = node.get_role()
            attrs = node.get_attributes() or {}
            article = role == self.role.ARTICLE
            tag = attrs.get("tag") == "article"
            xml_role = attrs.get("xml-roles") == "article"
            showing = self.owner["showing"](node)
            facts = (article, tag, xml_role, article and showing, False, False,
                     role in {self.role.PANEL, self.role.SECTION, self.role.GROUPING})
            for offset, value in enumerate(facts, 1):
                if value:
                    counts[offset] = min(31, counts[offset] + 1)
            if not (article or tag or xml_role):
                continue
            try:
                self.owned(node)
            except Exception:
                continue
            if article:
                counts[5] = min(31, counts[5] + 1)
                if showing:
                    counts[6] = min(31, counts[6] + 1)
            for offset, job in enumerate((active, completed), 8):
                if self.job_text(node, *job):
                    counts[offset] = min(31, counts[offset] + 1)
        bar = self.current(region, {active[0] + " download progress"}, {self.role.PROGRESS_BAR})
        if bar is not None:
            self.owned(bar)
            counts[10] = int(self.atspi.Value.get_current_value(bar.get_value_iface()) == 37)
        for offset, expected in enumerate((active[0], completed[0], active[1], completed[1]), 11):
            counts[offset] = int(self.has_text(region, expected))

    def require_rows(self, view, expected):
        global STEP, DETAIL, JOB_ACTOR
        assert view in {"Recordings", "Download job rows"}
        jobs = view == "Download job rows"
        STEP = "job-rows" if jobs else "saved-rows"
        JOB_ACTOR = self if jobs else None

        def observe():
            global DETAIL
            DETAIL = "region"
            region = self.region(jobs)
            if region is None:
                return False
            self.owned(region)
            rows = (self.job_rows(region) if jobs else [node for node in self.children(region)
                    if node.get_role() == self.role.LIST_ITEM and self.owner["showing"](node)])
            DETAIL = "row-count"
            if len(rows) != len(expected):
                return False
            for row, (title, status) in zip(rows, expected, strict=True):
                DETAIL = "row-peer" if jobs else "row-title"
                self.owned(row)
                if jobs:
                    global STATUS_BITS
                    STATUS_BITS = 0
                    DETAIL = "row-status"
                    if not self.job_text(row, title, status):
                        return False
                else:
                    DETAIL = "row-title"
                    if not self.has_text(row, "Play " + title):
                        return False
                    DETAIL = "row-status"
                    if not self.has_text(row, status):
                        return False
                if jobs and status == "Downloading · 37%":
                    DETAIL = "row-progress"
                    bar = self.current(row, {f"{title} download progress"}, {self.role.PROGRESS_BAR})
                    if bar is None:
                        return False
                    self.owned(bar)
                    if self.atspi.Value.get_current_value(bar.get_value_iface()) != 37:
                        return False
            return True

        self.owner["wait"](observe, seconds=5)


def main():
    owner = load("panel-owner.py")
    if Path("/input/mode").read_text().strip() == "fixture":
        owner["WEBKIT"] = Path("/usr/lib/webkit2gtk-4.1/WebKitWebProcess")
        owner["WEBKIT_PIN"] = "365ffb0322335e55761ce968fe4a15b9caaa10752d9878ff3848028744205ab7"
    actor = DownloadActor(int(sys.argv[1]), owner)
    load("downloads.py")["check_ui"](actor)
    print('{"savedOrderAndAvailability":true,"jobOrderAndStatus":true}')


def failure_report():
    report = {"phase": STEP if STEP in STEPS else "bind", "code": "observation-or-action-failed",
              "detail": DETAIL}
    if STEP == "sort" and SORT_NAME in CONTROLS and SORT_VALUE in VALUES:
        counts = [0] * 14
        complete = False
        try:
            SORT_ACTOR.sort_counts(counts, SORT_NAME, SORT_VALUE, SORT_SCOPE, SORT_COMBO)
            complete = True
        except Exception:
            pass
        report.update(control=CONTROLS[SORT_NAME], value=VALUES[SORT_VALUE], counts=counts, complete=complete)
    if STEP == "job-rows" and JOB_ACTOR is not None:
        bits = STATUS_BITS
        counts = [0] * 15
        complete = False
        try:
            JOB_ACTOR.job_counts(counts)
            complete = True
        except Exception:
            pass
        report.update(counts=counts, complete=complete, statusBits=bits)
        if DETAIL == "row-status":
            try:
                report["geometry"] = JOB_ACTOR.stable_geometry()
            except Exception:
                report["geometryError"] = GEOMETRY_STEP
                if GEOMETRY_STEP == "document-ancestor":
                    try:
                        path = Path("/input/downloads-jobs-ancestor-probe.py")
                        diagnostic = {}
                        exec(compile(path.read_bytes(), str(path), "exec"), diagnostic)
                        report["documentAncestor"] = diagnostic["probe"](JOB_ACTOR)
                    except Exception:
                        report["documentAncestor"] = {
                            "ancestorEnd": "read-error", "ownedDocumentText": False,
                        }
    return report


if __name__ == "__main__":
    try:
        main()
    except Exception:
        print(json.dumps(failure_report(), separators=(",", ":")))
        raise SystemExit(1)
