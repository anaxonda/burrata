"""Fixed Enter-only private Wayland client and owned AT-SPI row geometry."""
import hashlib
import os
from pathlib import Path
import re
import socket
import stat
import struct
import subprocess
import time

DISPLAY = "burrata-ci-wayland"
RUNTIME = Path("/run/private")
WESTON = Path("/usr/bin/weston")
WTYPE = Path("/usr/bin/wtype")
WTYPE_SHA = "d760e193e31b65f6158462fdb295c101780495ae760852301a42cfb907357bc5"
GLOBAL = re.compile(rb"^interface:\s*'([^']+)',\s*version:\s*[0-9]+,\s*name:\s*[0-9]+\s*$", re.M)


def keyboard_protocol(registry):
    if len(registry) > 32_768:
        return False
    names = GLOBAL.findall(registry)
    return names.count(b"wl_seat") == names.count(b"zwp_virtual_keyboard_manager_v1") == 1


def fd_peer(connection, expected_pid, expected_uid):
    raw = connection.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, struct.calcsize("3i"))
    pid, uid, _ = struct.unpack("3i", raw)
    if (pid, uid) != (expected_pid, expected_uid):
        raise ValueError("Foreign Wayland socket peer")


class PrivateKeyboard:
    def __init__(self, weston, env, registry):
        self.weston = weston
        self.display = RUNTIME / DISPLAY
        self.available = keyboard_protocol(registry)
        if not self.available:
            return
        if env.get("XDG_RUNTIME_DIR") != str(RUNTIME) or env.get("WAYLAND_DISPLAY") != DISPLAY:
            raise ValueError("Unexpected private Wayland environment")
        if not WTYPE.is_file():
            self.available = False
            return
        if not self.helper_matches():
            self.available = False
            return
        self.identity = self.compositor_identity()

    def helper_matches(self):
        return (WTYPE.resolve(strict=True) == WTYPE
                and hashlib.sha256(WTYPE.read_bytes()).hexdigest() == WTYPE_SHA)

    def compositor_identity(self):
        if self.weston.poll() is not None:
            raise ValueError("Private Weston exited")
        proc = Path(f"/proc/{self.weston.pid}/exe")
        if proc.resolve(strict=True) != WESTON or self.display.resolve(strict=True) != self.display:
            raise ValueError("Private Weston identity")
        info = self.display.lstat()
        if not stat.S_ISSOCK(info.st_mode) or info.st_uid != os.getuid():
            raise ValueError("Private Wayland socket identity")
        runtime = RUNTIME.lstat()
        if not stat.S_ISDIR(runtime.st_mode) or runtime.st_uid != os.getuid() or stat.S_IMODE(runtime.st_mode) != 0o700:
            raise ValueError("Private Wayland runtime identity")
        return (info.st_dev, info.st_ino)

    def enter(self, focused):
        if not self.available:
            raise ValueError("Private keyboard unavailable")
        if self.compositor_identity() != self.identity:
            raise ValueError("Private Wayland socket replaced")
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
            connection.settimeout(2)
            connection.connect(str(self.display))
            fd_peer(connection, self.weston.pid, os.getuid())
            if (self.compositor_identity() != self.identity or not self.helper_matches()
                    or focused() is not True):
                raise ValueError("Private input target lost")
            connection.setblocking(True)
            fd = connection.fileno()
            subprocess.run([str(WTYPE), "-k", "Return"], pass_fds=(fd,),
                           env={"WAYLAND_SOCKET": str(fd), "LANG": "C.UTF-8"},
                           stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                           stderr=subprocess.DEVNULL, check=True, timeout=3)


def rect(search, node):
    search.owned(node)
    component = node.get_component_iface()
    if component is None:
        return None
    try:
        reading = search.a.Component.get_extents(component, search.a.CoordType.WINDOW)
    except Exception:
        # The existing WebKit bridge can omit the Component rectangle.
        return None
    search.owned(node)
    if reading is None:
        return None
    x, y, width, height = reading.x, reading.y, reading.width, reading.height
    if not all(type(value) is int and -8192 < value < 8192 for value in (x, y, width, height)):
        return None
    if min(width, height) <= 0:
        return None
    return x, y, width, height


def sample(search, titles):
    def read():
        result = {}
        for title in titles:
            row, summary = search.row(title)
            search.owned(row)
            identity = search.actor.geometry_identity(row)
            row_box, summary_box = rect(search, row), rect(search, summary)
            if row_box is None or summary_box is None:
                return None
            result[title] = identity, row_box, summary_box
        return result

    previous = read()
    for _ in range(3):
        if previous is None:
            return None
        time.sleep(.075)
        current = read()
        if current == previous:
            return current
        previous = current
    return None


def assert_rows(reading):
    assert len({identity for identity, _, _ in reading.values()}) == 3
    rows = sorted(reading, key=lambda title: reading[title][1][1])
    end = None
    for title in rows:
        _, (x, y, width, height), (sx, sy, sw, sh) = reading[title]
        assert x <= sx and sx + sw <= x + width
        assert y <= sy and sy + sh <= y + height
        assert end is None or end <= y
        end = y + height
    return rows


def reflow(before, expanded, closed, title):
    if before is None or expanded is None or closed is None:
        return "unbound"
    order = assert_rows(before)
    assert assert_rows(expanded) == assert_rows(closed) == order
    assert before == closed
    assert all(before[item][0] == expanded[item][0] for item in order)
    delta = expanded[title][1][3] - before[title][1][3]
    assert delta > 0
    assert expanded[title][2] == before[title][2]
    for later in order[order.index(title) + 1:]:
        assert expanded[later][1][1] - before[later][1][1] >= delta
    assert order[-1] != title
    return "pass"
