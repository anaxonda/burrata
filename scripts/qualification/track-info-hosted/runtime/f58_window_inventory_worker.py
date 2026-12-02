"""Read-only private X11 inventory worker. Call only with a two-second timeout."""
import ctypes as c
import hashlib
import os
from pathlib import Path
import sys
from time import monotonic
from types import SimpleNamespace

import private_x_input_probe as x11
from exact_b_xwayland_boundary import ELF
from f58_window_inventory_focus import replay_x_focus
from f58_owned_window_control import WindowSample, verify_window


def root_children(root, limit):
    lib = c.CDLL("libX11.so.6")
    ptr, xid = c.c_void_p, c.c_ulong
    open_display = x11.native(lib, "XOpenDisplay", ptr, c.c_char_p)
    close = x11.native(lib, "XCloseDisplay", c.c_int, ptr)
    release = x11.native(lib, "XFree", c.c_int, ptr)
    query = x11.native(lib, "XQueryTree", c.c_int, ptr, xid, c.POINTER(xid),
                       c.POINTER(xid), c.POINTER(c.POINTER(xid)), c.POINTER(c.c_uint))
    display = open_display(x11.DISPLAY.encode())
    if not display:
        raise ValueError("private X connection unavailable")
    children = c.POINTER(xid)()
    try:
        observed_root, parent, count = xid(), xid(), c.c_uint()
        if not query(display, root, c.byref(observed_root), c.byref(parent),
                     c.byref(children), c.byref(count)):
            raise ValueError("private tree unavailable")
        if observed_root.value != root or parent.value != 0 or count.value > limit:
            raise ValueError("private tree bounds failed")
        return tuple(children[index] for index in range(count.value))
    finally:
        if children:
            release(children)
        close(display)


def process_owner(pid):
    proc = Path(f"/proc/{pid}")
    start = (proc / "stat").read_text().rsplit(") ", 1)[1].split()[19]
    return pid, start, (proc / "exe").resolve(strict=True)


class WindowAttributes(c.Structure):
    # Xlib.h XWindowAttributes
    _fields_ = [(name, c.c_int) for name in ("x", "y", "width", "height", "border_width", "depth")] + [
        ("visual", c.c_void_p), ("root", c.c_ulong),
    ] + [(name, c.c_int) for name in ("window_class", "bit_gravity", "win_gravity", "backing_store")] + [
        ("backing_planes", c.c_ulong), ("backing_pixel", c.c_ulong), ("save_under", c.c_int),
        ("colormap", c.c_ulong), ("map_installed", c.c_int), ("map_state", c.c_int),
        ("all_event_masks", c.c_long), ("your_event_mask", c.c_long),
        ("do_not_propagate_mask", c.c_long), ("override_redirect", c.c_int), ("screen", c.c_void_p),
    ]


def map_state(xid):
    lib = c.CDLL("libX11.so.6")
    ptr = c.c_void_p
    connect = x11.native(lib, "XOpenDisplay", ptr, c.c_char_p)
    close = x11.native(lib, "XCloseDisplay", c.c_int, ptr)
    attributes = x11.native(lib, "XGetWindowAttributes", c.c_int, ptr, c.c_ulong,
                            c.POINTER(WindowAttributes))
    display = connect(x11.DISPLAY.encode())
    if not display:
        raise ValueError("private X connection unavailable")
    try:
        result = WindowAttributes()
        if not attributes(display, xid, c.byref(result)) or result.map_state not in (0, 1, 2):
            raise ValueError("map state unavailable")
        return result.map_state
    finally:
        close(display)


def read_client(xid, deadline):
    pid = x11.xid_pid(xid)
    before = process_owner(pid)
    if monotonic() >= deadline:
        raise TimeoutError
    state = map_state(xid)
    if x11.xid_pid(xid) != pid or process_owner(pid) != before:
        raise ValueError("window identity changed")
    return WindowSample(xid, before, state == 2)


def observe(pid, expected_start):
    if (os.environ.get("DISPLAY") != x11.DISPLAY or os.environ.get("XAUTHORITY") != str(x11.ROOT / "auth")
            or not x11.XSOCKET.is_socket() or any(Path(path).exists()
               for path in ("/home", "/run/user", "/dev/input"))):
        return "window-query-unverified"
    expected = (pid, expected_start, Path("/pkg/usr/bin/burrata"))
    if process_owner(pid) != expected:
        return "window-owner-changed"
    with Path(f"/proc/{pid}/exe").open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != ELF:
            return "window-owner-changed"
    root = x11.pointer_target(root_only=True)
    outcome = verify_window(
        expected_owner=expected, root_xid=root,
        read_clients=lambda limit, deadline: tuple(read_client(xid, deadline) for xid in root_children(root, limit)),
        read_focus=lambda _: replay_x_focus(SimpleNamespace(root_xid=root)),
        read_client=read_client,
    )
    return outcome if process_owner(pid) == expected else "window-owner-changed"


if __name__ == "__main__":
    try:
        if len(sys.argv) != 3 or not all(part.isascii() and part.isdecimal() for part in sys.argv[1:]):
            raise ValueError
        result = observe(int(sys.argv[1]), sys.argv[2])
    except (AssertionError, OSError, ValueError, IndexError):
        result = "window-query-unverified"
    print(result)
