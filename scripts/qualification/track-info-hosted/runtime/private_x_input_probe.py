"""One XTEST click against an owned GTK fixture on a private Xwayland display."""
import ctypes as c
import json
import os
from pathlib import Path
import re
import runpy
import secrets
import selectors
import socket
import struct
import subprocess
import sys
import time

ROOT = Path("/tmp/x-input-probe")
DISPLAY = ":93"
XSOCKET = Path("/tmp/.X11-unix/X93")
FRAME_LIMIT = 8 * 1024**2
CAPTURE_MAX_AGE = 3


class Spec(c.Structure):
    _fields_ = [("xid", c.c_uint32), ("mask", c.c_uint32)]


class Iterator(c.Structure):
    _fields_ = [("data", c.c_void_p), ("remaining", c.c_int), ("index", c.c_int)]


def native(lib, name, result, *args):
    func = getattr(lib, name)
    func.restype = result
    func.argtypes = args
    return func


def xid_pid(xid):
    xcb = c.CDLL("libxcb.so.1")
    res = c.CDLL("libxcb-res.so.0")
    ptr = c.c_void_p
    connect = native(xcb, "xcb_connect", ptr, c.c_char_p, ptr)
    disconnect = native(xcb, "xcb_disconnect", None, ptr)
    error = native(xcb, "xcb_connection_has_error", c.c_int, ptr)
    query = native(res, "xcb_res_query_client_ids", c.c_uint, ptr, c.c_uint32, c.POINTER(Spec))
    reply = native(res, "xcb_res_query_client_ids_reply", ptr, ptr, c.c_uint, ptr)
    values = native(res, "xcb_res_query_client_ids_ids_iterator", Iterator, ptr)
    value = native(res, "xcb_res_client_id_value_value", c.POINTER(c.c_uint32), ptr)
    length = native(res, "xcb_res_client_id_value_value_length", c.c_int, ptr)
    free = native(c.CDLL(None), "free", None, ptr)
    connection = connect(DISPLAY.encode(), None)
    try:
        assert connection and not error(connection)
        result = reply(connection, query(connection, 1, c.byref(Spec(xid, 2))), None)
        assert result
        try:
            items = values(result)
            assert items.remaining == 1 and length(items.data) == 1
            return value(items.data)[0]
        finally:
            free(result)
    finally:
        disconnect(connection)


def pointer_target(*, root_only=False):
    x11 = c.CDLL("libX11.so.6")
    ptr, word, num = c.c_void_p, c.c_ulong, c.c_int
    open_display = native(x11, "XOpenDisplay", ptr, c.c_char_p)
    close = native(x11, "XCloseDisplay", num, ptr)
    default_root = native(x11, "XDefaultRootWindow", word, ptr)
    query = native(x11, "XQueryPointer", num, ptr, word, *([c.POINTER(word)] * 2),
                   *([c.POINTER(num)] * 4), c.POINTER(c.c_uint))
    connection = open_display(DISPLAY.encode())
    assert connection
    try:
        root_xid = default_root(connection)
        if root_only:
            return root_xid
        root, child = word(), word()
        coords = [num() for _ in range(4)]
        mask = c.c_uint()
        assert query(connection, root_xid, c.byref(root), c.byref(child),
                     *(c.byref(coord) for coord in coords), c.byref(mask))
        return child.value, coords[0].value, coords[1].value
    finally:
        close(connection)


def gtk_peer(role):
    import gi
    gi.require_version("Gtk", "3.0")
    gi.require_version("GdkX11", "3.0")
    from gi.repository import GdkX11, Gtk

    window = Gtk.Window(title="Identical private fixture")
    window.set_default_size(240, 140)
    button = Gtk.Button(label="Record one harmless click")
    window.add(button)
    button.connect("clicked", lambda _: (ROOT / f"{role}.click").open("ab").write(b"x"))
    window.show_all()
    (ROOT / f"{role}.xid").write_text(str(GdkX11.X11Window.get_xid(window.get_window())))
    Gtk.main()


WARNING = "Could not check 1 file on this device."


def gtk_warning_peer(role):
    import gi
    gi.require_version("Gtk", "3.0")
    gi.require_version("GdkX11", "3.0")
    from gi.repository import GdkX11, GLib, Gtk

    window = Gtk.Window(title="Identical private warning fixture")
    window.set_default_size(300, 140)
    scroll = Gtk.ScrolledWindow()
    scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.ALWAYS)
    body = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
    spacer = Gtk.Label(label="Synthetic panel content", valign=Gtk.Align.START)
    spacer.set_size_request(1, 310)
    body.add(spacer)
    status = Gtk.Label(label=WARNING if role == "warning-present" else "")
    status.set_size_request(1, 24)
    body.add(status)
    scroll.add(body)
    window.add(scroll)
    window.show_all()
    (ROOT / f"{role}.xid").write_text(str(GdkX11.X11Window.get_xid(window.get_window())))
    adjustment = scroll.get_vadjustment()

    def report():
        viewport = adjustment.get_page_size()
        top = adjustment.get_value()
        upper = adjustment.get_upper()
        y = status.get_allocation().y
        height = status.get_allocated_height()
        present = status.get_text() == WARNING
        data = {
            "scrollable": upper > viewport > 0,
            "atBottom": viewport > 0 and top + viewport >= upper - 1,
            "contentOffset": top,
            "warningPresent": present,
            "warningBelowFold": present and viewport > 0 and y >= top + viewport,
            "warningVisible": present and viewport > 0 and top <= y and y + height <= top + viewport + 1,
        }
        temporary = ROOT / f"{role}.tmp"
        temporary.write_text(json.dumps(data))
        temporary.replace(ROOT / f"{role}.json")
        return True

    GLib.timeout_add(25, report)
    Gtk.main()


def checked(*args):
    return subprocess.check_output(args, stderr=subprocess.DEVNULL, timeout=3, text=True)


def identity(child, xid):
    if child.poll() is not None or xid_pid(xid) != child.pid:
        raise ValueError("window owner changed")
    proc = Path(f"/proc/{child.pid}")
    fields = (proc / "stat").read_text().rsplit(") ", 1)[1].split()
    return child.pid, fields[19], (proc / "exe").resolve(strict=True)


def geometry(xid):
    report = checked("/usr/bin/xwininfo", "-id", str(xid))
    if "Map State: IsViewable" not in report:
        raise ValueError("window is not viewable")
    labels = ("Absolute upper-left X", "Absolute upper-left Y", "Width", "Height")
    x, y, width, height = (int(re.search(rf"^\s*{label}:\s*(-?\d+)\s*$", report, re.M)[1])
                           for label in labels)
    screen_w, screen_h = map(int, checked("/usr/bin/xdotool", "getdisplaygeometry").split())
    if not (0 < width <= 1280 and 0 < height <= 960 and x >= 0 and y >= 0
            and x + width <= screen_w and y + height <= screen_h):
        raise ValueError("window outside capture bounds")
    return x, y, width, height


def read_frame(xid):
    data = bytearray()
    deadline = time.monotonic() + 3
    with subprocess.Popen(["/usr/bin/xwd", "-silent", "-nobdrs", "-id", str(xid)],
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as child:
        try:
            with selectors.DefaultSelector() as selector:
                selector.register(child.stdout, selectors.EVENT_READ)
                while selector.select(max(0, deadline - time.monotonic())):
                    chunk = os.read(child.stdout.fileno(), min(65536, FRAME_LIMIT + 1 - len(data)))
                    if not chunk:
                        break
                    data.extend(chunk)
                    if len(data) > FRAME_LIMIT:
                        raise ValueError("frame exceeds byte cap")
                    if time.monotonic() >= deadline:
                        raise ValueError("frame deadline exceeded")
                else:
                    raise ValueError("frame deadline exceeded")
            if child.wait(timeout=max(0, deadline - time.monotonic())) != 0:
                raise ValueError("frame capture failed")
        finally:
            if child.poll() is None:
                child.kill()
                child.wait(timeout=2)
    return data


def validate_frame(data, size):
    if not 100 <= len(data) <= FRAME_LIMIT:
        raise ValueError("invalid frame length")
    header = struct.unpack_from(">25I", data)
    offset, version, form, _, width, height = header[:6]
    bits_per_pixel, stride = header[11:13]
    pixels = offset + header[19] * 12
    if not (version == 7 and form == 2 and (width, height) == size
            and 101 <= offset <= len(data) and data[offset - 1] == 0
            and bits_per_pixel in (16, 24, 32) and stride * 8 >= width * bits_per_pixel
            and 0 < pixels < len(data) and pixels + stride * height == len(data)):
        raise ValueError("invalid XWD geometry or pixel extent")


def capture(child, xid):
    if type(xid) is not int or xid <= 0 or xid == pointer_target(root_only=True):
        raise ValueError("client window XID required")
    owner = identity(child, xid)
    rectangle = geometry(xid)
    validate_frame(read_frame(xid), rectangle[2:])
    if owner != identity(child, xid) or rectangle != geometry(xid):
        raise ValueError("window changed during capture")
    return xid, owner, rectangle, time.monotonic()


def require_point(child, observation, point):
    xid, owner, rectangle, captured_at = observation
    if not 0 <= time.monotonic() - captured_at <= CAPTURE_MAX_AGE:
        raise ValueError("frame observation expired")
    if identity(child, xid) != owner or geometry(xid) != rectangle:
        raise ValueError("stale window observation")
    x, y, width, height = rectangle
    px, py = point
    if not (x <= px < x + width and y <= py < y + height):
        raise ValueError("point outside captured window")
    if pointer_target() != (xid, px, py):
        raise ValueError("pointer position or top window changed")
    if time.monotonic() - captured_at > CAPTURE_MAX_AGE:
        raise ValueError("frame observation expired")


class TrackInfoFixtureController:
    """Fixture-only dispatch seam for a separately reviewed Track Info actor."""

    def __init__(self, child, xid):
        self.child = child
        self.xid = xid
        self.owner = identity(child, xid)
        self.dispatched = False

    def dispatch(self, action, point):
        if action != "fixture-click" or self.dispatched:
            raise ValueError("fixture action refused")
        observation = capture(self.child, self.xid)
        if observation[1] != self.owner:
            raise ValueError("window owner changed")
        require_point(self.child, observation, point)
        self.dispatched = True
        checked("/usr/bin/xdotool", "click", "--repeat", "1", "1")


def expect_rejection(action, reason):
    try:
        action()
    except ValueError as error:
        if str(error) != reason:
            raise
        return
    raise AssertionError("unsafe synthetic action passed the gate")


def check_warning_fixture(start, wait):
    for role, expected in (("warning-present", True), ("warning-absent", False)):
        child = start(sys.executable, "-I", "-B", __file__, role)
        path = ROOT / f"{role}.xid"
        report = ROOT / f"{role}.json"
        wait(lambda: path.is_file() and path.stat().st_size and report.is_file())
        xid = int(path.read_text())
        initial = identity(child, xid)
        checked("/usr/bin/xdotool", "windowmove", str(xid), "80", "80", "windowraise", str(xid))
        point = (180, 130)
        checked("/usr/bin/xdotool", "mousemove", *map(str, point))
        assert capture(child, xid)[1] == initial
        before = json.loads(report.read_text())
        assert before["scrollable"] and not before["atBottom"] and not before["warningVisible"]
        assert before["warningPresent"] is expected and before["warningBelowFold"] is expected
        for _ in range(10):
            if json.loads(report.read_text())["atBottom"]:
                break
            frame = capture(child, xid)
            assert frame[1] == initial
            require_point(child, frame, point)
            checked("/usr/bin/xdotool", "click", "--repeat", "1", "5")
            time.sleep(.18)
        assert capture(child, xid)[1] == initial
        after = json.loads(report.read_text())
        assert after["atBottom"] and after["contentOffset"] > before["contentOffset"]
        assert after["warningPresent"] is expected and after["warningVisible"] is expected
        assert not after["warningBelowFold"]


def run_probe(*, track_info_fixture=False, warning_fixture=False, header_fixture=False):
    ROOT.mkdir(mode=0o700)
    auth = ROOT / "auth"
    auth.touch(mode=0o600)
    # Keep the cookie out of arguments and tool output.
    subprocess.run(["/usr/bin/xauth", "-f", str(auth)], input=f"add {DISPLAY} . {secrets.token_hex(16)}\n",
                   text=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True, timeout=3)
    owned = []

    def start(*args):
        child = subprocess.Popen(args, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        owned.append(child)
        return child

    def wait(check):
        until = time.monotonic() + 6
        while time.monotonic() < until:
            assert all(child.poll() is None for child in owned), "fixture child exited"
            if check():
                return
            time.sleep(.03)
        raise ValueError("fixture observation timed out")

    def no_network():
        for family in ("tcp", "tcp6"):
            table = Path(f"/proc/net/{family}")
            if table.exists():
                assert not any(line.split()[3] == "0A" for line in table.read_text().splitlines()[1:])
        assert not any("rfb" in line.lower() for line in Path("/proc/net/unix").read_text().splitlines())

    def display_ready():
        if not XSOCKET.is_socket():
            return False
        try:
            width, height = map(int, checked("/usr/bin/xdotool", "getdisplaygeometry").split())
            return width >= 600 and height >= 240
        except subprocess.CalledProcessError:
            return False

    try:
        XSOCKET.parent.mkdir(mode=0o1777)
        start("/usr/bin/weston", "--backend=headless", "--socket=private-probe-wayland",
              "--shell=kiosk-shell.so", "--idle-time=0", "--no-config")
        wait((ROOT / "private-probe-wayland").is_socket)
        server = start("/usr/bin/Xwayland", DISPLAY, "-auth", str(auth), "-geometry", "640x480",
                       "-nolisten", "tcp")
        wait(display_ready)
        no_network()
        if header_fixture:
            runpy.run_path("/header-fixture.py")["check"](
                ROOT, __file__, start, wait, checked, identity, capture, require_point, expect_rejection)
        elif warning_fixture:
            check_warning_fixture(start, wait)
        else:
            check_click_fixture(start, wait)
        assert server.poll() is None
        no_network()
    finally:
        for child in reversed(owned):
            if child.poll() is None:
                child.terminate()
            try:
                child.wait(timeout=2)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait(timeout=2)
    assert not XSOCKET.exists(), "owned X socket remains"
    if header_fixture:
        print(json.dumps({"mode": "track-info-b-header-gtk-fixture", "ownedHeaderRevealed": True,
                          "oneOwnedClose": True, "decoyExcluded": True, "rawFrameRetained": False,
                          "noTcpOrRfbListener": True, "ownedProcessesReapedAndXSocketRemoved": True}))
        return
    if warning_fixture:
        print(json.dumps({"mode": "track-info-warning-gtk-fixture", "belowFoldRevealed": True,
                          "absentAtScrollEnd": True, "windowIdentityVerified": True,
                          "rawFrameRetained": False, "noTcpOrRfbListener": True,
                          "ownedProcessesReapedAndXSocketRemoved": True}))
        return
    print(json.dumps({"xresPidMatchesXid": True, "coveredPointRejected": True,
                      "boundedFrameVerified": True, "staleWindowAndPointRejected": True,
                      "oneOwnedClick": True, "decoyUnchanged": True, "noTcpListener": True,
                      "noRfbServer": True,
                      "ownedProcessesReapedAndXSocketRemoved": True,
                      **({"mode": "track-info-gtk-fixture", "rootCaptureRejected": True,
                          "expiredFrameRejected": True, "exactAppLaunchHeld": True,
                          "singleFixtureDispatch": True} if track_info_fixture else {})}))


def check_click_fixture(start, wait):
    peers = {}
    for role in ("owned", "decoy"):
        child = start(sys.executable, "-I", "-B", __file__, role)
        path = ROOT / f"{role}.xid"
        wait(lambda: path.is_file() and path.stat().st_size)
        xid = int(path.read_text())
        assert xid_pid(xid) == child.pid
        peers[role] = child, xid
        checked("/usr/bin/xdotool", "windowmove", str(xid), "80", "80",
                "windowraise", str(xid))
    owner, xid = peers["owned"]
    decoy, decoy_xid = peers["decoy"]
    assert xid_pid(decoy_xid) != owner.pid
    checked("/usr/bin/xdotool", "mousemove", "200", "150")
    assert pointer_target() == (decoy_xid, 200, 150), "decoy must cover the target initially"
    assert not (ROOT / "decoy.click").exists() and not (ROOT / "owned.click").exists()
    checked("/usr/bin/xdotool", "windowmove", str(decoy_xid), "360", "80")
    expect_rejection(lambda: capture(owner, pointer_target(root_only=True)), "client window XID required")
    expect_rejection(lambda: capture(owner, decoy_xid), "window owner changed")
    observation = capture(owner, xid)
    expired = (*observation[:3], time.monotonic() - CAPTURE_MAX_AGE - 1)
    expect_rejection(lambda: require_point(owner, expired, (200, 150)), "frame observation expired")
    expect_rejection(lambda: require_point(owner, observation, (10, 10)), "point outside captured window")
    expect_rejection(lambda: require_point(owner, observation, (201, 150)),
                     "pointer position or top window changed")
    checked("/usr/bin/xdotool", "windowmove", str(xid), "100", "80")
    expect_rejection(lambda: require_point(owner, observation, (200, 150)), "stale window observation")
    checked("/usr/bin/xdotool", "windowunmap", str(xid))
    expect_rejection(lambda: require_point(owner, observation, (200, 150)), "window is not viewable")
    checked("/usr/bin/xdotool", "windowmap", str(xid))
    observation = capture(owner, xid)
    checked("/usr/bin/xdotool", "windowmove", str(decoy_xid), "100", "80",
            "windowraise", str(decoy_xid))
    expect_rejection(lambda: require_point(owner, observation, (200, 150)),
                     "pointer position or top window changed")
    checked("/usr/bin/xdotool", "windowmove", str(decoy_xid), "360", "80")
    controller = TrackInfoFixtureController(owner, xid)
    expect_rejection(lambda: controller.dispatch("open-track-info", (200, 150)), "fixture action refused")
    controller.dispatch("fixture-click", (200, 150))
    expect_rejection(lambda: controller.dispatch("fixture-click", (200, 150)), "fixture action refused")
    wait(lambda: (ROOT / "owned.click").is_file() and (ROOT / "owned.click").stat().st_size)
    assert (ROOT / "owned.click").read_bytes() == b"x" and not (ROOT / "decoy.click").exists()
    assert decoy.poll() is None


if __name__ == "__main__":
    assert os.environ["DISPLAY"] == DISPLAY and os.environ["XAUTHORITY"] == str(ROOT / "auth")
    assert {name for _, name in socket.if_nameindex()} == {"lo"}
    assert not Path("/run/user").exists() and not Path("/dev/input").exists()
    if sys.argv[1:] in (["owned"], ["decoy"]):
        gtk_peer(sys.argv[1])
    elif sys.argv[1:] in (["warning-present"], ["warning-absent"]):
        gtk_warning_peer(sys.argv[1])
    elif sys.argv[1:] == ["--warning-fixture"]:
        run_probe(warning_fixture=True)
    elif sys.argv[1:] in (["header-owned"], ["header-decoy"]):
        runpy.run_path("/header-fixture.py")["gtk_peer"](ROOT, sys.argv[1])
    elif sys.argv[1:] == ["--b-header-fixture"]:
        run_probe(header_fixture=True)
    elif sys.argv[1:] in ([], ["--track-info-fixture"]):
        run_probe(track_info_fixture=bool(sys.argv[1:]))
    else:
        raise SystemExit("Only the private GTK fixture is enabled.")
