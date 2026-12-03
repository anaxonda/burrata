"""Adapt the private Downloads WebView PNG capture to Artist paint samples."""
from dataclasses import dataclass
from hashlib import sha256
from io import BytesIO
import math
from pathlib import Path
import struct
import sys

VIEW = (736, 1020)
PANE = (672, 871)
MAX_BRACKET_MS = 17
TRANSPORT = "codex5-private-downloads-ocr-20261202.py"
TRANSPORT_SHA256 = "51f0d2bbdc52c72de59cf2f04fdc1b2d314ef2840bf7c3844e34f640d74fa6c8"


@dataclass(frozen=True)
class SurfaceReading:
    """Fresh independent owned-surface geometry and WebView clock read."""

    owner: object
    arm: str
    viewport: tuple[int, int]
    pane: tuple[int, int, int, int]
    dpr: int
    unobscured: bool
    clock_ms: float


def capture_transport(actor_root: Path):
    path = actor_root / TRANSPORT
    raw = path.read_bytes()
    if sha256(raw).hexdigest() != TRANSPORT_SHA256:
        raise ValueError("private capture transport changed")
    module = {"__name__": "held_downloads_capture"}
    exec(compile(raw, str(path), "exec"), module)
    return module["capture"]


def bound_geometry(surface, scope, arm, matches_scope):
    if not (type(surface) is SurfaceReading and matches_scope(surface.owner, scope)
            and surface.arm == arm and surface.viewport == VIEW and type(surface.dpr) is int and surface.dpr == 1
            and surface.unobscured is True and type(surface.clock_ms) in (float, int)
            and math.isfinite(surface.clock_ms) and surface.clock_ms >= 0
            and type(surface.pane) is tuple and len(surface.pane) == 4
            and all(type(value) is int for value in surface.pane)):
        raise ValueError("private paint surface unverified or occluded")
    x, y, w, h = surface.pane
    if not (x == 64 and 0 <= y and (w, h) == PANE and x + w == VIEW[0] and y + h <= VIEW[1]):
        raise ValueError("private content pane geometry changed")
    return surface.pane


def project_png(png, pane, timestamp, paint):
    """Decode exactly one owned PNG and sample only the known pane columns."""
    import cairo

    header = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR"
    if (type(png) is not bytes or not 24 <= len(png) <= 8 * 1024 * 1024
            or not png.startswith(header) or struct.unpack(">II", png[16:24]) != VIEW):
        raise ValueError("wrong private WebView PNG dimensions")
    surface = cairo.ImageSurface.create_from_png(BytesIO(png))
    if ((surface.get_width(), surface.get_height()) != VIEW
            or surface.get_format() not in (cairo.FORMAT_RGB24, cairo.FORMAT_ARGB32)):
        raise ValueError("wrong captured surface format")
    has_alpha = surface.get_format() == cairo.FORMAT_ARGB32
    x, y, _, _ = pane
    crop_x, crop_y, _, height = paint.CROP
    stride, data = surface.get_stride(), surface.get_data()
    luma = bytearray()
    try:
        for row in range(y + crop_y, y + crop_y + height):
            for column in range(x + crop_x, x + crop_x + 20 * paint.WIDTH, 20):
                offset = row * stride + column * 4
                pixel = int.from_bytes(data[offset:offset + 4], sys.byteorder)
                if has_alpha and pixel >> 24 != 255:
                    raise ValueError("transparent pixels in the owned paint crop")
                r, g, b = (pixel >> 16) & 255, (pixel >> 8) & 255, pixel & 255
                luma.append((54 * r + 183 * g + 19 * b) >> 8)
    finally:
        data.release()
        surface.finish()
    return paint.PaintFrame(timestamp, bytes(luma))


def capture_frame(scope, arm, read_surface, capture_png, guard, matches_scope, paint):
    """One bounded read. Occlusion, clock uncertainty and geometry fail closed."""
    guard()
    before = read_surface()
    pane = bound_geometry(before, scope, arm, matches_scope)
    png = capture_png()
    guard()
    after = read_surface()
    if bound_geometry(after, scope, arm, matches_scope) != pane:
        raise ValueError("pane moved during capture")
    elapsed = after.clock_ms - before.clock_ms
    if not 0 < elapsed <= MAX_BRACKET_MS:
        raise ValueError("capture clock bracket exceeds frame budget")
    return project_png(png, pane, before.clock_ms + elapsed / 2, paint)
