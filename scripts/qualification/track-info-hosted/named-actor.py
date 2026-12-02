"""Run only named Track Info actions on the bound private accessibility tree."""
from atspi_cache import refresh
from collections import deque
from portable_hash import sha256_stream
import json
import os
from pathlib import Path
import re
import socket
import sys
import time

import gi
gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, Gio, GLib

BUS = "unix:path=/run/private/track-atspi"
SESSION = "unix:path=/run/private/session-bus"
PANEL = "Playing track information"
COLLECTION = "9b1ab49a-f108-4b65-ae21-39ba45287752"
ROW_A = "Actions for Synthetic Track Info A"
ROW_B = "Actions for Synthetic Track Info B"
INFO = "Track information"
CLOSE = "Close playing track information"
COLLECTION_NAMES = ("Synthetic Track Info", "Synthetic Track Info 2 tracks")
DISPATCH = {
    "Expand sidebar": ("expand-sidebar", ("Expand sidebar",)),
    "Playlists": ("expand-playlists", ("Playlists",)),
    "Synthetic Track Info": ("select-collection", COLLECTION_NAMES),
    ROW_A: ("open-row-a-menu", (ROW_A,)),
    ROW_B: ("open-row-b-menu", (ROW_B,)),
    CLOSE: ("close-panel", (CLOSE,)),
}
WEBKIT = Path("/pkg/usr/lib/x86_64-linux-gnu/webkit2gtk-4.1/WebKitWebProcess")
WEBKIT_PIN = json.loads(Path("/input/package-pins.json").read_bytes())["files"][
    "usr/lib/x86_64-linux-gnu/webkit2gtk-4.1/WebKitWebProcess"]
BUTTON_ROLES = {Atspi.Role.PUSH_BUTTON, Atspi.Role.TOGGLE_BUTTON}


STEP = "bind-renderer"
POST_B = None
OBS_PHASE = None
WARNING_BITS = 0
STATUS_ROLE = 1
TEXT_INTERFACE = 2
BOUNDED_TEXT = 4
RAW_MATCH = 8
NORMALIZED_MATCH = 16
STATUS_SHOWING = 32
TEXT_SHOWING = 64
SCROLL_ATTEMPTED = 128
SCROLL_ACCEPTED = 256
SCROLL_BITS = 0


def exception_type(error):
    for kind, label in ((GLib.Error, "glib-error"), (TypeError, "type-error"),
                        (AttributeError, "attribute-error"), (OSError, "os-error"),
                        (ValueError, "value-error"), (AssertionError, "assertion-error"),
                        (RuntimeError, "runtime-error")):
        if isinstance(error, kind):
            return label
    return "other-error"


class PanelFailure(Exception):
    def __init__(self, code):
        self.code = code


def demand(condition, code):
    if not condition:
        raise PanelFailure(code)


def bind(pid, expected):
    assert os.environ["DISPLAY"] == ":93" and os.environ["GDK_BACKEND"] == "x11"
    assert {name for _, name in socket.if_nameindex()} == {"lo"}
    assert not Path("/run/user").exists() and not Path("/dev/input").exists()
    proc = Path(f"/proc/{pid}")
    assert (proc / "exe").resolve(strict=True) == expected
    assert same_namespaces(proc)
    app = dict(entry.split(b"=", 1) for entry in (proc / "environ").read_bytes().split(b"\0") if b"=" in entry)
    for key, value in {"GDK_BACKEND": "x11", "AT_SPI_BUS_ADDRESS": BUS,
                       "DBUS_SESSION_BUS_ADDRESS": SESSION, "DISPLAY": ":93", "XAUTHORITY": "/tmp/x-input-probe/auth",
                       "XDG_RUNTIME_DIR": "/state/pulse-runtime",
                       "BURRATA_APP_DATA": "/state/data/org.burrata.discovery"}.items():
        assert app.get(key.encode()) == value.encode() and os.environ.get(key) == value
    assert b"WAYLAND_DISPLAY" not in app and "WAYLAND_DISPLAY" not in os.environ
    assert Path("/tmp/.X11-unix/X93").is_socket()
    assert Path("/run/private/track-atspi").is_socket()


def same_namespaces(proc):
    return all(os.readlink(proc / "ns" / kind) == os.readlink(Path("/proc/self/ns") / kind)
               for kind in ("mnt", "pid", "net"))


def process_identity(pid):
    proc = Path(f"/proc/{pid}")
    fields = (proc / "stat").read_text().rsplit(") ", 1)[1].split()
    return int(fields[1]), int(fields[19])


def node_peer(connection, node):
    # The accessible's application owns the D-Bus destination of its actions.
    # Query the private daemon freshly instead of reusing libatspi's cached PID.
    name = node.app.bus_name
    demand(type(name) is str and re.fullmatch(r":[0-9]+(?:\.[0-9]+)+", name), "owner-mismatch")
    reply = connection.call_sync(
        "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
        "GetConnectionUnixProcessID", GLib.Variant("(s)", (name,)), GLib.VariantType.new("(u)"),
        Gio.DBusCallFlags.NO_AUTO_START, 1200, None)
    peer, = reply.unpack()
    demand(type(peer) is int and peer > 0, "owner-mismatch")
    return peer


def verify_peer(peer, app_pid, app_start):
    demand(process_identity(app_pid)[1] == app_start, "owner-mismatch")
    if peer == app_pid:
        return
    proc = Path(f"/proc/{peer}")
    parent, start = process_identity(peer)
    demand(same_namespaces(proc) and (proc / "exe").resolve(strict=True) == WEBKIT, "owner-mismatch")
    with (proc / "exe").open("rb") as executable:
        demand(sha256_stream(executable) == WEBKIT_PIN, "owner-mismatch")
    chain = {peer: (parent, start)}
    for _ in range(16):
        if parent == app_pid:
            demand(process_identity(app_pid)[1] == app_start and
                   all(process_identity(member) == identity for member, identity in chain.items()),
                   "owner-mismatch")
            return
        demand(parent > 1 and parent not in chain, "owner-mismatch")
        demand(same_namespaces(Path(f"/proc/{parent}")), "owner-mismatch")
        chain[parent] = process_identity(parent)
        parent = chain[parent][0]
    raise PanelFailure("owner-mismatch")


def walk(root):
    queue = deque([(root, 0)])
    for _ in range(2048):
        if not queue:
            return
        node, depth = queue.popleft()
        yield node
        count = node.get_child_count()
        demand(0 <= count <= 512 and (depth < 32 or not count), "tree-limit")
        for index in range(count):
            child = node.get_child_at_index(index)
            if child is not None:
                queue.append((child, depth + 1))
    demand(not queue, "tree-limit")


def showing(node):
    return node.get_state_set().contains(Atspi.StateType.SHOWING)


def named(root, names):
    return [node for node in walk(root) if (node.get_name() or "").strip() in names and showing(node)]


def application(pid):
    desktop = Atspi.get_desktop(0)
    assert desktop.get_child_count() <= 64
    matches = [root for index in range(desktop.get_child_count())
               if (root := desktop.get_child_at_index(index)) is not None and root.get_process_id() == pid]
    demand(len(matches) <= 1, "renderer-unavailable")
    return matches[0] if matches else None


def root_identity(connection, root, pid, app_start):
    refresh(root)
    bus, path = root.app.bus_name, root.path
    peer = node_peer(connection, root)
    # Treat the fresh private-bus owner as authoritative and require the
    # accessibility advertisement to agree with it.
    demand(root.get_process_id() == peer, "owner-mismatch")
    start = process_identity(peer)[1]
    verify_peer(peer, pid, app_start)
    demand(node_peer(connection, root) == peer and process_identity(peer)[1] == start
           and (root.app.bus_name, root.path) == (bus, path),
           "owner-mismatch")
    return bus, path, peer, start


def owned_application(connection, pid, app_start):
    desktop = Atspi.get_desktop(0)
    size = desktop.get_child_count()
    demand(0 <= size <= 64, "renderer-unavailable")
    matches = []
    for index in range(size):
        root = desktop.get_child_at_index(index)
        if root is None:
            continue
        try:
            identity = root_identity(connection, root, pid, app_start)
        except (PanelFailure, AssertionError, OSError, ValueError, AttributeError, GLib.Error):
            continue
        matches.append((root, identity))
    demand(len(matches) <= 1, "renderer-unavailable")
    return matches[0] if matches else None


def wait(observe, seconds=8, code="accessibility-error"):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        value = observe()
        if value:
            return value
        time.sleep(.08)
    raise PanelFailure(code() if callable(code) else code)


WARNING = "Could not check 1 file on this device."


def warning_status(panel, verify, targets=None):
    """Return presence and visibility of the exact sentence, without exporting Text."""
    global OBS_PHASE, WARNING_BITS
    WARNING_BITS = 0
    OBS_PHASE = "panel-peer"
    verify(panel)
    OBS_PHASE = "status-tree"
    statuses = [node for node in walk(panel) if node.get_role() == Atspi.Role.STATUS_BAR]
    demand(len(statuses) <= 12, "tree-limit")
    present = visible = False
    for status in statuses:
        WARNING_BITS |= STATUS_ROLE
        OBS_PHASE = "status-peer"
        verify(status)
        OBS_PHASE = "status-tree"
        for index, node in enumerate(walk(status)):
            demand(index < 64, "tree-limit")
            OBS_PHASE = "text-interface"
            text = node.get_text_iface()
            if text is not None:
                WARNING_BITS |= TEXT_INTERFACE
                OBS_PHASE = "text-peer"
                verify(node)
                OBS_PHASE = "text-count"
                count = Atspi.Text.get_character_count(text)
                if len(WARNING) <= count <= 64:
                    WARNING_BITS |= BOUNDED_TEXT
                    OBS_PHASE = "text-read"
                    value = Atspi.Text.get_text(text, 0, count)
                    if type(value) is str and len(value) <= 64 and " ".join(value.split()) == WARNING:
                        WARNING_BITS |= NORMALIZED_MATCH
                        if value == WARNING:
                            WARNING_BITS |= RAW_MATCH
                        present = True
                        OBS_PHASE = "status-showing"
                        visible |= showing(status) and showing(node)
                        if targets is not None:
                            targets.append((status, node, count))
                        if showing(status):
                            WARNING_BITS |= STATUS_SHOWING
                        if showing(node):
                            WARNING_BITS |= TEXT_SHOWING
            OBS_PHASE = "status-tree"
    return present, visible


def reveal_warning(panel, verify, rebind):
    """Dispatch at most one native accessibility scroll to the exact warning text."""
    global SCROLL_BITS
    targets = []
    present, visible = warning_status(panel, verify, targets)
    if not present or visible:
        return False
    # A status can proxy the same text as its one matching descendant.
    # Accept only one status and one innermost target within it.
    demand(len({id(status) for status, _, _ in targets}) == 1, "warning-mismatch")
    inner = []
    for status, node, count in targets:
        children = list(walk(node))[1:]
        if not any(peer != node and peer in children for _, peer, _ in targets):
            inner.append((status, node, count))
    demand(len(inner) == 1, "warning-mismatch")
    status, node, count = inner[0]
    rebind()
    for peer in (panel, status, node):
        verify(peer)
    text = node.get_text_iface()
    demand(text is not None and Atspi.Text.get_character_count(text) == count, "warning-mismatch")
    value = Atspi.Text.get_text(text, 0, count)
    demand(type(value) is str and len(value) <= 64 and " ".join(value.split()) == WARNING,
           "warning-mismatch")
    verify(node)
    SCROLL_BITS |= SCROLL_ATTEMPTED
    demand(Atspi.Text.scroll_substring_to(text, 0, count, Atspi.ScrollType.ANYWHERE),
           "warning-mismatch")
    SCROLL_BITS |= SCROLL_ACCEPTED
    return True


class Actor:
    def __init__(self, pid, expected, connection):
        self.pid = pid
        self.expected = expected
        self.connection = connection
        self.app_start = process_identity(pid)[1]
        self.root, self.root_key = wait(
            lambda: owned_application(connection, pid, self.app_start), code="renderer-unavailable")
        self.row = None
        self.warning_scroll_attempted = False
        self.b_title_scroll_attempted = False

    def verify_root(self):
        candidate = owned_application(self.connection, self.pid, self.app_start)
        demand(candidate is not None and candidate[1] == self.root_key
               and root_identity(self.connection, self.root, self.pid, self.app_start) == self.root_key,
               "owner-mismatch")

    def button(self, names):
        matches = [node for node in named(self.root, names) if node.get_role() in BUTTON_ROLES]
        assert len(matches) <= 1
        return matches[0] if matches else None

    def recordings(self):
        matches = [node for node in named(self.root, {"Recordings"})
                   if node.get_role() == Atspi.Role.LIST]
        demand(len(matches) <= 1, "ambiguous-target")
        return matches[0] if matches else None

    @staticmethod
    def action_role(node, name):
        return (node.get_role() in BUTTON_ROLES or
                (name in (ROW_A, ROW_B) and node.get_name() == name
                 and node.get_role() == Atspi.Role.COMBO_BOX))

    def has_rows(self):
        root = self.recordings()
        if root is None:
            return False
        rows = {name: sum(self.action_role(node, name) for node in named(root, {name}))
                for name in (ROW_A, ROW_B)}
        demand(max(rows.values()) <= 1, "ambiguous-target")
        return all(rows.values())

    def activate(self, name):
        global STEP
        STEP = "dispatch"
        demand(type(name) is str and (name in DISPATCH or name == INFO), "dispatch-rejected")
        menu_label = self.row if name == INFO else None
        if name == INFO:
            demand(menu_label in (ROW_A, ROW_B), "dispatch-rejected")
            STEP = "open-row-a-info" if menu_label == ROW_A else "open-row-b-info"
            names = (INFO,)
        else:
            STEP, names = DISPATCH[name]

        def scope():
            if name in (ROW_A, ROW_B):
                return self.recordings()
            if menu_label is not None:
                menus = [node for node in named(self.root, {menu_label})
                         if node.get_role() == Atspi.Role.DIALOG]
                demand(len(menus) <= 1, "ambiguous-row-menu")
                return menus[0] if menus else None
            if name == CLOSE:
                panels = named(self.root, {PANEL})
                demand(len(panels) <= 1, "ambiguous-target")
                return panels[0] if panels else None
            return self.root

        reason = "target-absent"

        def available():
            nonlocal reason
            root = scope()
            if root is None:
                reason = "row-menu-absent" if menu_label is not None else "target-absent"
                return None
            matches = [node for node in walk(root) if (node.get_name() or "").strip() in names]
            buttons = [node for node in matches if self.action_role(node, name)]
            visible = [node for node in buttons if showing(node)]
            demand(len(visible) <= 1, "ambiguous-target")
            if visible:
                return visible[0]
            reason = "not-showing" if buttons else "wrong-role" if matches else "target-absent"
            return None

        node = wait(available, code=lambda: reason)
        refresh(node)
        try:
            bind(self.pid, self.expected)
            self.verify_root()
        except (AssertionError, OSError, KeyError):
            raise PanelFailure("owner-mismatch") from None
        demand(node.get_name() in names and self.action_role(node, name) and showing(node), "stale-target")
        demand(node.get_state_set().contains(Atspi.StateType.ENABLED), "disabled")
        interface = node.get_action_iface()
        demand(interface is not None and 0 < interface.get_n_actions() <= 8, "action-unavailable")
        action_names = {"click", "press", "activate"}
        if name in (ROW_A, ROW_B) and node.get_role() == Atspi.Role.COMBO_BOX:
            action_names.add("select")
        actions = [index for index in range(interface.get_n_actions())
                   if (interface.get_action_name(index) or "").lower() in action_names]
        demand(len(actions) == 1, "action-unavailable")
        try:
            # Resolve the exact selected node's destination immediately before
            # dispatch, even when its enclosing application root matched.
            current_scope = scope()
            demand(current_scope is not None, "stale-target")
            verify_peer(node_peer(self.connection, current_scope), self.pid, self.app_start)
            demand(any(candidate.path == node.path and candidate.app.bus_name == node.app.bus_name
                       for candidate in walk(current_scope)), "stale-target")
            verify_peer(node_peer(self.connection, node), self.pid, self.app_start)
        except (AssertionError, OSError, ValueError, IndexError, AttributeError, GLib.Error):
            raise PanelFailure("owner-mismatch") from None
        row_key = (node.app.bus_name, node.path, node.get_role()) if name == ROW_B else None
        demand(interface.do_action(actions[0]), "action-rejected")
        self.row = name if name in (ROW_A, ROW_B) else None
        return row_key

    def navigate_collection(self, collection):
        global STEP
        STEP = "select-collection"
        assert collection == COLLECTION
        if Path("/input/route-preselected").is_file():
            wait(self.has_rows, code="target-absent")
            return
        exact = COLLECTION_NAMES
        if not self.button(exact) and self.button(("Expand sidebar",)):
            self.activate("Expand sidebar")
        if not self.button(exact):
            self.activate("Playlists")
        self.activate("Synthetic Track Info")

    def require_panel(self, title, sections, status, absent):
        global STEP, OBS_PHASE, SCROLL_BITS
        STEP = "observe-panel-a" if title == "Synthetic Track Info A" else "observe-panel-b"
        reason = "landmark-absent"

        SCROLL_BITS = 0
        verified_a = None
        scrolled_b = None
        panel_b = status is None

        def verify_warning_node(node):
            try:
                verify_peer(node_peer(self.connection, node), self.pid, self.app_start)
            except (AssertionError, OSError, ValueError, IndexError, AttributeError, GLib.Error):
                raise PanelFailure("owner-mismatch") from None

        def owned_key(node):
            verify_warning_node(node)
            return node.app.bus_name, node.path

        def loaded():
            global OBS_PHASE
            nonlocal reason, verified_a, scrolled_b
            OBS_PHASE = "landmark"
            panels = named(self.root, {PANEL})
            demand(len(panels) <= 1, "ambiguous-landmark")
            reason = "landmark-absent"
            if not panels:
                return False
            panel = panels[0]
            reason = "wrong-title"
            OBS_PHASE = "title"
            titles = ([node for node in walk(panel) if node.get_name() == title]
                      if verified_a is not None or panel_b else named(panel, {title}))
            if panel_b:
                titles = [node for node in titles if node.get_role() == Atspi.Role.HEADING]
                reason = "b-title-absent" if not titles else "b-title-ambiguous"
            if len(titles) != 1:
                return False
            if panel_b:
                heading = titles[0]
                key = owned_key(panel), owned_key(heading)
                if scrolled_b is not None:
                    demand(key == scrolled_b, "b-title-changed")
                states = heading.get_state_set()
                reason = "b-title-not-visible"
                if not states.contains(Atspi.StateType.VISIBLE):
                    return False
                if not states.contains(Atspi.StateType.SHOWING):
                    reason = "b-title-still-clipped"
                    if not self.b_title_scroll_attempted:
                        if any(node.get_name() == "Synthetic Track Info A" for node in walk(panel)):
                            reason = "stale-a-evidence"
                            return False
                        bind(self.pid, self.expected)
                        demand((owned_key(panel), owned_key(heading)) == key, "b-title-changed")
                        states = heading.get_state_set()
                        demand(heading.get_name() == title
                               and heading.get_role() == Atspi.Role.HEADING
                               and states.contains(Atspi.StateType.VISIBLE), "b-title-changed")
                        if states.contains(Atspi.StateType.SHOWING):
                            return False
                        component = heading.get_component_iface()
                        demand(component is not None, "b-title-scroll-rejected")
                        self.b_title_scroll_attempted = True
                        scrolled_b = key
                        demand(Atspi.Component.scroll_to(component, Atspi.ScrollType.TOP_EDGE),
                               "b-title-scroll-rejected")
                    return False
            if verified_a is not None:
                demand((owned_key(panel), owned_key(titles[0])) == verified_a, "wrong-title")
                reason = "warning-mismatch"
                _, visible = warning_status(panel, verify_warning_node)
                return visible
            for label, files in sections.items():
                OBS_PHASE = "section"
                regions = named(panel, {label})
                reason = "section-absent"
                if not regions:
                    return False
                demand(len(regions) == 1, "ambiguous-landmark")
                reason = "file-rows-mismatch"
                OBS_PHASE = "file-rows"
                matches = named(regions[0], files)
                if {(node.get_name() or "").strip() for node in matches} != files:
                    return False
                for node in (regions[0], *matches):
                    verify_warning_node(node)
            reason = "warning-mismatch"
            present, visible = warning_status(panel, verify_warning_node)
            if status == WARNING and present and not visible and not self.warning_scroll_attempted:
                OBS_PHASE = "stale-content"
                if named(panel, absent):
                    reason = "file-rows-mismatch"
                    return False
                verified_a = owned_key(panel), owned_key(titles[0])
                self.warning_scroll_attempted = True
                reveal_warning(panel, verify_warning_node, lambda: bind(self.pid, self.expected))
                return False
            if status is None and present:
                reason = "stale-a-evidence"
                return False
            if status == WARNING and not visible:
                return False
            reason = "stale-a-evidence" if status is None else "file-rows-mismatch"
            rejected = absent | ({"Previously downloaded files", "Synthetic Track Info A"} if panel_b else set())
            OBS_PHASE = "stale-content"
            if panel_b:
                return not any((node.get_name() or "").strip() in rejected for node in walk(panel))
            return not named(panel, rejected)
        try:
            wait(loaded, code=lambda: reason)
        except Exception:
            if panel_b:
                global POST_B
                POST_B = {"outcome": "unavailable"}
                try:
                    bind(self.pid, self.expected)
                    source = Path("/input/post-b-observer.py")
                    observer = {}
                    exec(compile(source.read_bytes(), str(source), "exec"), observer)
                    POST_B = observer["observe_post_b"](self.root, named, verify_warning_node, Atspi)
                except Exception:
                    # Preserve the original failure and project no partial traversal.
                    pass
            raise

    def require_panel_closed(self):
        global STEP
        STEP = "observe-panel-closed"
        wait(lambda: not named(self.root, {PANEL}), code="panel-still-visible")


def main():
    pid = int(sys.argv[1])
    expected = Path("/pkg/usr/bin/burrata")
    try:
        bind(pid, expected)
    except (AssertionError, OSError, KeyError):
        raise PanelFailure("owner-mismatch") from None
    Atspi.set_timeout(1500, 1500)
    assert Atspi.init() == 0
    connection = Gio.DBusConnection.new_for_address_sync(
        BUS, Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
        None, None)
    actor = Actor(pid, expected, connection)
    decoy = int(sys.argv[2]) if len(sys.argv) == 3 else None
    if decoy:
        root = wait(lambda: application(decoy))
        wait(lambda: named(root, {"Synthetic Track Info"}))
        assert root.get_process_id() != actor.root.get_process_id()
    sequence = {}
    path = Path("/input/track-info.py")
    exec(compile(path.read_bytes(), str(path), "exec"), sequence)
    sequence["panel_actions"](actor)
    if decoy:
        assert not Path("/state/decoy-activated").exists()
    print(json.dumps({"namedPanelActions": True, "panelASections": True, "panelBSwitched": True,
                      "panelClosed": True, **({"decoyExcluded": True} if decoy else {})}, separators=(",", ":")))


if __name__ == "__main__":
    try:
        main()
    except Exception:
        # Emit neither accessibility content nor exception text.
        code = sys.exc_info()[1]
        wire = {}
        path = Path("/input/panel-failure.py")
        exec(compile(path.read_bytes(), str(path), "exec"), wire)
        sys.stdout.buffer.write(wire["encode_actor_failure"](
            STEP, code.code if isinstance(code, PanelFailure) else "accessibility-error",
            OBS_PHASE if not isinstance(code, PanelFailure) and STEP in {"observe-panel-a", "observe-panel-b"} else None,
            exception_type(code),
            (WARNING_BITS | SCROLL_BITS)
            if isinstance(code, PanelFailure) and code.code == "warning-mismatch" else None,
            POST_B))
        raise SystemExit(1)
