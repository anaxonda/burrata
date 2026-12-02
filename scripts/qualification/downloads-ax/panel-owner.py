"""Run only named Track Info actions on the bound private accessibility tree."""
from collections import deque
import runpy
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
WEBKIT_PIN = "899ea6fa9aa513a9cfca9a7ea408efd7091ae806d05b23c9d6160202db8571cd"
BUTTON_ROLES = {Atspi.Role.PUSH_BUTTON, Atspi.Role.TOGGLE_BUTTON}


STEP = "bind-renderer"


class PanelFailure(Exception):
    def __init__(self, code):
        self.code = code


def demand(condition, code):
    if not condition:
        raise PanelFailure(code)


def bind(pid, expected):
    assert "DISPLAY" not in os.environ and os.environ["GDK_BACKEND"] == "wayland"
    assert {name for _, name in socket.if_nameindex()} == {"lo"}
    assert not Path("/run/user").exists() and not Path("/dev/input").exists()
    proc = Path(f"/proc/{pid}")
    assert (proc / "exe").resolve(strict=True) == expected
    assert same_namespaces(proc)
    app = dict(entry.split(b"=", 1) for entry in (proc / "environ").read_bytes().split(b"\0") if b"=" in entry)
    for key, value in {"GDK_BACKEND": "wayland", "AT_SPI_BUS_ADDRESS": BUS,
                       "DBUS_SESSION_BUS_ADDRESS": SESSION, "WAYLAND_DISPLAY": "burrata-ci-wayland",
                       "XDG_RUNTIME_DIR": "/state/pulse-runtime",
                       "BURRATA_APP_DATA": "/state/data/org.burrata.discovery"}.items():
        assert app.get(key.encode()) == value.encode() and os.environ.get(key) == value
    assert b"DISPLAY" not in app
    assert Path("/state/pulse-runtime/burrata-ci-wayland").is_socket()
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
        demand(runpy.run_path("/input/runtime-hash.py")["sha256_file"](executable) == WEBKIT_PIN, "owner-mismatch")
    for _ in range(16):
        if parent == app_pid:
            demand(process_identity(app_pid)[1] == app_start and
                   process_identity(peer)[1] == start, "owner-mismatch")
            return
        demand(parent > 1 and parent != peer, "owner-mismatch")
        parent, _ = process_identity(parent)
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


def wait(observe, seconds=8, code="accessibility-error"):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        value = observe()
        if value:
            return value
        time.sleep(.08)
    raise PanelFailure(code() if callable(code) else code)


class Actor:
    def __init__(self, pid, expected, connection):
        self.pid = pid
        self.expected = expected
        self.connection = connection
        self.app_start = process_identity(pid)[1]
        self.root = wait(lambda: application(pid), code="renderer-unavailable")
        self.row = None

    def button(self, names):
        matches = [node for node in named(self.root, names) if node.get_role() in BUTTON_ROLES]
        assert len(matches) <= 1
        return matches[0] if matches else None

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
            buttons = [node for node in matches if node.get_role() in BUTTON_ROLES]
            visible = [node for node in buttons if showing(node)]
            demand(len(visible) <= 1, "ambiguous-target")
            if visible:
                return visible[0]
            reason = "not-showing" if buttons else "wrong-role" if matches else "target-absent"
            return None

        node = wait(available, code=lambda: reason)
        node.clear_cache_single()
        try:
            bind(self.pid, self.expected)
            demand(self.root.get_process_id() == self.pid, "owner-mismatch")
        except (AssertionError, OSError, KeyError):
            raise PanelFailure("owner-mismatch") from None
        demand(node.get_name() in names and node.get_role() in BUTTON_ROLES and showing(node), "stale-target")
        demand(node.get_state_set().contains(Atspi.StateType.ENABLED), "disabled")
        interface = node.get_action_iface()
        demand(interface is not None and 0 < interface.get_n_actions() <= 8, "action-unavailable")
        actions = [index for index in range(interface.get_n_actions())
                   if interface.get_action_name(index).lower() in {"click", "press", "activate"}]
        demand(len(actions) == 1, "action-unavailable")
        try:
            # Resolve the exact selected node's destination immediately before
            # dispatch, even when its enclosing application root matched.
            if menu_label is not None or name == CLOSE:
                current_scope = scope()
                demand(current_scope is not None, "stale-target")
                verify_peer(node_peer(self.connection, current_scope), self.pid, self.app_start)
                demand(any(candidate.path == node.path and candidate.app.bus_name == node.app.bus_name
                           for candidate in walk(current_scope)), "stale-target")
            verify_peer(node_peer(self.connection, node), self.pid, self.app_start)
        except (AssertionError, OSError, ValueError, IndexError, AttributeError, GLib.Error):
            raise PanelFailure("owner-mismatch") from None
        demand(interface.do_action(actions[0]), "action-rejected")
        self.row = name if name in (ROW_A, ROW_B) else None

    def navigate_collection(self, collection):
        global STEP
        STEP = "select-collection"
        assert collection == COLLECTION
        exact = COLLECTION_NAMES
        if not self.button(exact) and self.button(("Expand sidebar",)):
            self.activate("Expand sidebar")
        if not self.button(exact):
            self.activate("Playlists")
        self.activate("Synthetic Track Info")

    def require_panel(self, title, sections, status, absent):
        global STEP
        STEP = "observe-panel-a" if title == "Synthetic Track Info A" else "observe-panel-b"
        reason = "landmark-absent"

        def loaded():
            nonlocal reason
            panels = named(self.root, {PANEL})
            demand(len(panels) <= 1, "ambiguous-landmark")
            reason = "landmark-absent"
            if not panels:
                return False
            panel = panels[0]
            reason = "wrong-title"
            if not named(panel, {title}):
                return False
            for label, files in sections.items():
                regions = named(panel, {label})
                reason = "section-absent"
                if not regions:
                    return False
                demand(len(regions) == 1, "ambiguous-landmark")
                reason = "file-rows-mismatch"
                if {(node.get_name() or "").strip() for node in named(regions[0], files)} != files:
                    return False
            warning = "Could not check 1 file on this device."
            reason = "warning-mismatch"
            if bool(named(panel, {warning})) != bool(status):
                return False
            reason = "stale-a-evidence" if status is None else "file-rows-mismatch"
            rejected = absent | ({"Previously downloaded files"} if status is None else set())
            return not named(panel, rejected)
        wait(loaded, code=lambda: reason)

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
            STEP, code.code if isinstance(code, PanelFailure) else "accessibility-error"))
        raise SystemExit(1)
