"""Held exact B-only Xwayland action contract. Tested with inert collaborators."""
from dataclasses import dataclass
import json
from pathlib import Path
from time import monotonic

MAX_WIDTH = 1280
MAX_HEIGHT = 960
MAX_BYTES = 8 * 1024**2
MAX_AGE = 3
SOURCE = "292e800c8672ed01dc7e41a422a6d6350efeb17c"
PIN_PATH = Path("/input/package-pins.json")
ELF = json.loads(PIN_PATH.read_bytes())["files"]["usr/bin/burrata"] if PIN_PATH.is_file() else None


class Refused(ValueError):
    """Fixed failure code only."""


@dataclass(frozen=True)
class Frame:
    xid: int
    owner: tuple
    rectangle: tuple
    captured_at: float
    pixels: bytes


def check_frame(frame, owned, *, now=monotonic):
    if frame.xid <= 0 or frame.xid != owned.xid or frame.owner != owned.owner:
        raise Refused("owner-mismatch")
    x, y, width, height = frame.rectangle
    if x < 0 or y < 0 or not 0 < width <= MAX_WIDTH or not 0 < height <= MAX_HEIGHT:
        raise Refused("frame-bounds")
    if not 0 < len(frame.pixels) <= MAX_BYTES:
        raise Refused("frame-bounds")
    if not 0 <= now() - frame.captured_at <= MAX_AGE:
        raise Refused("frame-expired")


def validate_verdict(value):
    expected = {"sourceCommit", "scope", "bFileVerified", "ownedClientFrame", "panelBTitleShowing",
                "oneOrdinaryClose", "panelClosed", "queueUnchanged", "ownedTeardown"}
    if type(value) is not dict or value.keys() != expected:
        return False
    if value["sourceCommit"] != SOURCE or value["scope"] != "exact-private-xwayland-b-close":
        return False
    booleans = expected - {"sourceCommit", "scope", "panelBTitleShowing"}
    return (type(value["panelBTitleShowing"]) is bool
            and all(value[key] is True for key in booleans))


def close_b(owned, *, capture, observe_b, inspect_frame, move_pointer, guard_point,
            click_once, playback, await_closed):
    """Callbacks are frozen private-driver code. No user-supplied command or coordinates."""
    if owned.elf_sha256 != ELF or owned.root_xid == owned.xid:
        raise Refused("owner-mismatch")
    before = playback()
    proof = observe_b()
    if (proof["newControlInCurrentSection"] is not True
            or any(proof[key] is not False for key in (
                "aTitleName", "aTitleText", "oldCurrent", "oldHistorical", "oldUnverified",
                "previousSection", "warningName", "warningText"))):
        raise Refused("b-file-unverified")
    frame = capture(owned)
    check_frame(frame, owned)
    visual = inspect_frame(frame)
    if (type(visual) is not dict or visual.keys() != {"bTitleShowing", "closeRectangle"}
            or type(visual["bTitleShowing"]) is not bool):
        raise Refused("visual-unconfirmed")
    rectangle = visual["closeRectangle"]
    if type(rectangle) is not tuple or len(rectangle) != 4 or any(type(v) is not int for v in rectangle):
        raise Refused("visual-unconfirmed")
    left, top, width, height = rectangle
    x, y, frame_width, frame_height = frame.rectangle
    if not (0 <= left < left + width <= frame_width and 0 <= top < top + height <= frame_height):
        raise Refused("point-outside-client")
    point = x + left + width // 2, y + top + height // 2
    move_pointer(point)
    guard_point(owned, frame, point)
    check_frame(frame, owned)
    click_once()
    if await_closed() is not True:
        raise Refused("panel-close-unconfirmed")
    if playback() != before:
        raise Refused("queue-changed")
    return {"sourceCommit": SOURCE, "scope": "exact-private-xwayland-b-close",
            "bFileVerified": True, "ownedClientFrame": True,
            "panelBTitleShowing": visual["bTitleShowing"], "oneOrdinaryClose": True,
            "panelClosed": True, "queueUnchanged": True}
