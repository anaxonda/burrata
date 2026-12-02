"""Private f58 composition. Loaded by the installed-package driver, never a CLI."""
import os
from pathlib import Path
from types import SimpleNamespace
import json
import secrets
import subprocess
import time

from f58_packaged_track_checkpoint import record_track_phase
import private_x_input_probe as x11
from f58_b_readiness import readiness
from stopped import start as record_db_baseline
from panel_evidence import write as write_panel
from verify_private_output import unique_fields
import track_b_observe_actor as named
from exact_b_xwayland_boundary import Refused
from exact_b_xwayland_observers import STALE, observe_and_close, replay_x_focus
from exact_b_xwayland_owned_capture import admit_window


def start_xwayland(env, owned):
    x11.ROOT.mkdir(mode=0o700)
    x11.XSOCKET.parent.mkdir(mode=0o1777, exist_ok=True)
    auth = x11.ROOT / "auth"
    auth.touch(mode=0o600, exist_ok=False)
    subprocess.run(
        ["/usr/bin/xauth", "-f", str(auth)],
        input=f"add {x11.DISPLAY} . {secrets.token_hex(16)}\n",
        text=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True, timeout=3,
    )
    child = subprocess.Popen(
        ["/usr/bin/Xwayland", x11.DISPLAY, "-auth", str(auth), "-geometry", "1280x800",
         "-nolisten", "tcp"],
        env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        start_new_session=True,
    )
    owned.append(child)
    env.update(DISPLAY=x11.DISPLAY, XAUTHORITY=str(auth), GDK_BACKEND="x11")
    env.pop("WAYLAND_DISPLAY")
    deadline = time.monotonic() + 6
    while child.poll() is None and time.monotonic() < deadline:
        if x11.XSOCKET.is_socket():
            check = subprocess.run(
                ["/usr/bin/xdotool", "getdisplaygeometry"], env=env,
                capture_output=True, timeout=2,
            )
            if check.returncode == 0 and check.stdout.split() == [b"1280", b"800"]:
                for family in ("tcp", "tcp6"):
                    table = Path(f"/proc/net/{family}")
                    if table.exists() and any(line.split()[3] == "0A"
                                              for line in table.read_text().splitlines()[1:]):
                        raise Refused("unexpected-listener")
                if "rfb" in Path("/proc/net/unix").read_text().lower():
                    raise Refused("unexpected-listener")
                return
        time.sleep(.05)
    raise Refused("private-display-unavailable")


def run(child, playback, navigate):
    record_track_phase("track-info-ax-bind")
    expected = Path("/pkg/usr/bin/burrata")
    named.bind(child.pid, expected)
    named.Atspi.set_timeout(1500, 1500)
    if named.Atspi.init() != 0:
        raise Refused("private-atspi-unavailable")
    gio = named.Gio
    connection = gio.DBusConnection.new_for_address_sync(
        named.BUS, gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
        | gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION, None, None,
    )
    try:
        actor = named.Actor(child.pid, expected, connection)
        return run_sequence(child, actor, playback, navigate)
    finally:
        connection.close_sync(None)


def observer_pin():
    pins = json.loads(Path("/input/package-pins.json").read_bytes())
    return {"sourceCommit": pins["sourceCommit"], "sourceTree": pins["sourceTree"],
            "run": pins["installerRun"], "elfSha256": pins["files"]["usr/bin/burrata"]}


def run_sequence(child, actor, playback, navigate):
    def verify(node):
        if node == actor.root:
            actor.verify_root()
        node.clear_cache_single()
        named.verify_peer(named.node_peer(actor.connection, node), actor.pid, actor.app_start)

    record_track_phase("track-info-selection")
    before = playback()
    navigate()
    actor.navigate_collection(named.COLLECTION)
    actor.activate(named.ROW_A)
    actor.activate(named.INFO)
    actor.require_panel(
        "Synthetic Track Info A",
        {"Files on this device": {"current.wav"},
         "Previously downloaded files": {"historical.wav"}},
        "Could not check 1 file on this device.", absent={"control.wav", "unverified.wav"},
    )
    row_key = actor.activate(named.ROW_B)
    actor.activate(named.INFO)
    record_track_phase("track-info-b-activated")

    def find_panels(deadline):
        panels = []
        for node in named.walk(actor.root):
            if time.monotonic() >= deadline:
                raise Refused("b-panel-observation-expired")
            if (node.get_name() or "").strip() == named.PANEL and named.showing(node):
                panels.append(node)
                if len(panels) == 2:
                    break
        return panels

    flags = readiness(
        verify_root=actor.verify_root, find_panels=find_panels, verify_node=verify,
        atspi=named.Atspi, stale=STALE, playback=playback, before=before,
        record=record_track_phase,
    )
    if not all(flags.values()):
        raise Refused("b-readiness-unverified")
    record_db_baseline(Path("/state/data/org.burrata.discovery"),
                       Path("/state/runtime/db-before"), os.environ["BURRATA_PRIVATE_UNIT"])
    record_track_phase("track-info-private-focus")
    response = subprocess.run(
        ["/usr/bin/python3", "-I", "-B", "/input/f58_private_focus_worker.py",
         str(child.pid), str(actor.app_start)],
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        check=True, timeout=2,
    )
    if not 0 < len(response.stdout) <= 128:
        raise Refused("focus-setup-unverified")
    result = json.loads(response.stdout, object_pairs_hook=unique_fields)
    if (type(result) is not dict or result.keys() != {"outcome", "xid"}
            or result["outcome"] != "owned-window-focused" or type(result["xid"]) is not int):
        raise Refused("focus-setup-unverified")
    record_track_phase("track-info-x-window")
    xid, mask = replay_x_focus(SimpleNamespace(root_xid=x11.pointer_target(root_only=True)))
    # X11 None (0) and PointerRoot (1) are focus sentinels, not client XIDs.
    if xid <= 1 or xid != result["xid"] or mask:
        raise Refused("focus-unverified")
    owned = admit_window(child, xid)
    actor.verify_root()
    if playback() != before:
        raise Refused("queue-changed")
    result = observe_and_close(owned, root=actor.root, verify=verify, atspi=named.Atspi,
                               playback=playback, expected_queue=before, row_key=row_key,
                               package_pin=observer_pin(),
                               verify_root=actor.verify_root,
                               report_panel=lambda title, closed: write_panel(
                                   Path("/state/runtime/panel-evidence"), os.environ["BURRATA_PRIVATE_UNIT"],
                                   title, closed))
    if playback() != before:
        raise Refused("queue-changed")
    return result
