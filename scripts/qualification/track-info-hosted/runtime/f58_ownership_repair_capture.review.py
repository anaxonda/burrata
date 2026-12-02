"""Adapters for the existing private Xwayland primitive set. No launch entry point."""
from dataclasses import dataclass
import hashlib
import os
from pathlib import Path
from time import monotonic

from exact_b_xwayland_boundary import ELF, Frame, Refused
import private_x_input_probe as x11


@dataclass(frozen=True)
class OwnedWindow:
    child: object
    xid: int
    root_xid: int
    owner: tuple
    elf_sha256: str


def admit_window(child, xid):
    if (os.environ.get("DISPLAY") != x11.DISPLAY
            or os.environ.get("XAUTHORITY") != str(x11.ROOT / "auth")
            or not x11.XSOCKET.is_socket()
            or Path("/home").exists() or Path("/run/user").exists()
            or Path("/dev/input").exists()):
        raise Refused("private-display-unverified")
    root_xid = x11.pointer_target(root_only=True)
    if type(xid) is not int or xid <= 1 or xid == root_xid:
        raise Refused("owner-mismatch")
    owner = x11.identity(child, xid)
    exe = Path(f"/proc/{child.pid}/exe")
    if exe.resolve(strict=True) != Path("/pkg/usr/bin/burrata"):
        raise Refused("owner-mismatch")
    with exe.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    if digest != ELF or x11.identity(child, xid) != owner:
        raise Refused("owner-mismatch")
    return OwnedWindow(child, xid, root_xid, owner, digest)


def capture(owned):
    if owned.xid == owned.root_xid or x11.identity(owned.child, owned.xid) != owned.owner:
        raise Refused("owner-mismatch")
    rectangle = x11.geometry(owned.xid)
    pixels = x11.read_frame(owned.xid)
    x11.validate_frame(pixels, rectangle[2:])
    if x11.identity(owned.child, owned.xid) != owned.owner or x11.geometry(owned.xid) != rectangle:
        raise Refused("window-changed")
    return Frame(owned.xid, owned.owner, rectangle, monotonic(), bytes(pixels))


def guard_point(owned, frame, point):
    x11.require_point(owned.child, (frame.xid, frame.owner, frame.rectangle, frame.captured_at), point)


def move_pointer(point):
    x11.checked("/usr/bin/xdotool", "mousemove", *map(str, point))


def click_once():
    x11.checked("/usr/bin/xdotool", "click", "--repeat", "1", "1")


def run_owned_close(child, xid, *, observe_b, inspect_frame, playback, await_closed):
    """Call only after the private driver proves this is its one admitted B window."""
    from exact_b_xwayland_boundary import close_b
    owned = admit_window(child, xid)
    return close_b(owned, capture=capture, observe_b=observe_b, inspect_frame=inspect_frame,
                   move_pointer=move_pointer, guard_point=guard_point, click_once=click_once,
                   playback=playback, await_closed=await_closed)
