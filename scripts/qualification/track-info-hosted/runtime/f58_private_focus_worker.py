"""Private focus-only helper. The held parent bounds it to two seconds."""
import ctypes as c
import hashlib
import json
import os
from pathlib import Path
import sys
from types import SimpleNamespace

sys.path.insert(0, str(Path(__file__).resolve().parent))
import private_x_input_probe as x11
from exact_b_xwayland_boundary import ELF
from f58_private_focus_plan import prepare_focus
from f58_window_inventory_focus import replay_x_focus
from f58_window_inventory_worker import process_owner, read_client, root_children


def private_display():
    authority = x11.ROOT / "auth"
    return (os.environ.get("DISPLAY") == x11.DISPLAY
            and os.environ.get("XAUTHORITY") == str(authority)
            and "WAYLAND_DISPLAY" not in os.environ
            and authority.is_file() and not authority.is_symlink()
            and authority.stat().st_mode & 0o777 == 0o600
            and authority.stat().st_uid == os.geteuid()
            and x11.XSOCKET.is_socket()
            and not any(Path(path).exists() for path in ("/home", "/run/user", "/dev/input")))


def request_focus(xid):
    lib = c.CDLL("libX11.so.6")
    ptr = c.c_void_p
    connect = x11.native(lib, "XOpenDisplay", ptr, c.c_char_p)
    close = x11.native(lib, "XCloseDisplay", c.c_int, ptr)
    set_focus = x11.native(lib, "XSetInputFocus", c.c_int, ptr, c.c_ulong, c.c_int, c.c_ulong)
    synchronize = x11.native(lib, "XSync", c.c_int, ptr, c.c_int)
    display = connect(x11.DISPLAY.encode())
    if not display:
        return False
    try:
        set_focus(display, xid, 0, 0)  # RevertToNone, CurrentTime
        synchronize(display, 0)
        return True
    finally:
        close(display)


def observe(pid, start):
    if not private_display():
        return {"outcome": "private-display-unverified"}
    expected = (pid, start, Path("/pkg/usr/bin/burrata"), ELF)

    def read_process(_deadline):
        owner = process_owner(pid)
        with Path(f"/proc/{pid}/exe").open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        if process_owner(pid) != owner:
            raise ValueError("process changed")
        return (*owner, digest)

    root = x11.pointer_target(root_only=True)
    selected = None

    def once(xid, _deadline):
        nonlocal selected
        if selected is not None:
            return False
        selected = xid
        return request_focus(xid)

    outcome = prepare_focus(
        expected_process=expected, root_xid=root, verify_private=lambda _: private_display(),
        read_process=read_process,
        read_clients=lambda limit, deadline: tuple(read_client(xid, deadline) for xid in root_children(root, limit)),
        read_client=read_client, read_focus=lambda _: replay_x_focus(SimpleNamespace(root_xid=root)),
        set_focus_once=once,
    )
    return {"outcome": outcome, "xid": selected} if outcome == "owned-window-focused" else {"outcome": outcome}


if __name__ == "__main__":
    try:
        if len(sys.argv) != 3 or not all(field.isascii() and field.isdecimal() for field in sys.argv[1:]):
            raise ValueError
        print(json.dumps(observe(int(sys.argv[1]), sys.argv[2]), separators=(",", ":")))
    except (AssertionError, OSError, ValueError, IndexError):
        print('{"outcome":"focus-query-unverified"}')
