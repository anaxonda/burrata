"""Held memory-only S8 PCM intake. No recorder or runtime entry point."""
from dataclasses import dataclass
import hashlib
import math
import os
import select
import stat
import struct
import time

TOPIC = "youtube:sgmPxoES4r8"
MI_GENTE = "soundcloud:2412472458"
ELF_SHA256 = "14f8efbb084aa7bd4f93fcbc8165864815f34f5cb6bcc668fd903f3925c6515e"
RATE = 48000
FRAME = struct.Struct("<ff")
BLOCK_MS = 100
FRAMES = RATE * BLOCK_MS // 1000
BLOCK_BYTES = FRAMES * FRAME.size
STARTUP_MS = 20000
END_MS = 26000
ACTIVE_MS = 4500
SIGNAL = 0.005


@dataclass(frozen=True)
class Owner:
    operation: str
    occurrence: str
    generation: int
    seek_serial: int
    candidate: str


@dataclass(frozen=True)
class Route:
    scope: str
    executable_pin: str
    app_epoch: str
    server_epoch: str
    monitor: str


@dataclass(frozen=True)
class Window:
    start_ms: int  # Relative to dispatch on the shared sample clock.
    route: Route
    before: Owner | None
    after: Owner | None
    exclusive: bool
    continuous: bool


def read_bounded(fd, size, deadline):
    block = bytearray()
    while len(block) < size:
        remaining = deadline - time.monotonic()
        if remaining <= 0 or not select.select([fd], [], [], remaining)[0]:
            raise TimeoutError
        fragment = os.read(fd, size - len(block))
        if not fragment:
            break
        block.extend(fragment)
    return block


def inspect(fd, windows, expected_route, expected_owner, deadline, candidate, first_read):
    if (not isinstance(expected_owner, Owner) or expected_owner.candidate != candidate
            or not expected_owner.operation or not expected_owner.occurrence
            or type(expected_owner.generation) is not int or expected_owner.generation <= 0
            or type(expected_owner.seek_serial) is not int or expected_owner.seek_serial < 0):
        return "owner-unavailable", None, 0
    if (not isinstance(expected_route, Route) or expected_route.executable_pin != ELF_SHA256 or not all(
        type(value) is str and value for value in vars(expected_route).values()
    )):
        return "stream-attribution-denied", None, 0
    if not 2 <= len(windows) <= 1 + END_MS // BLOCK_MS:
        return "capture-shape-denied", None, 0
    first_frame = None
    active_frames = 0
    ended = False
    for index, window in enumerate(windows):
        if (type(window.start_ms) is not int or window.start_ms != (index - 1) * BLOCK_MS):
            return "capture-gap", None, 0
        if window.route != expected_route or window.exclusive is not True or window.continuous is not True:
            return "stream-attribution-denied", None, 0
        owners = (window.before, window.after)
        if (index == 0 and owners != (None, None)) or (
            index > 0 and owners not in ((None, None), (expected_owner, expected_owner))
        ):
            return "owner-unavailable", None, 0
        if first_frame is not None and owners != (expected_owner, expected_owner):
            return "owner-unavailable", None, 0
        block = read_bounded(fd, BLOCK_BYTES, deadline)
        read_at = time.monotonic_ns() if first_read is not None and first_frame is None else None
        if len(block) != BLOCK_BYTES:
            return "capture-truncated", None, 0
        first_active = None
        peak_square_sum = 0.0
        for offset, (left, right) in enumerate(FRAME.iter_unpack(block)):
            if not math.isfinite(left) or not math.isfinite(right):
                return "nonfinite-signal", None, 0
            peak = max(abs(left), abs(right))
            peak_square_sum += peak * peak
            if first_active is None and peak >= SIGNAL:
                first_active = offset
        del block
        if index == 0 and first_active is not None:
            return "baseline-not-quiet", None, 0
        if first_active is not None:
            if owners != (expected_owner, expected_owner):
                return "owner-unavailable", None, 0
            measured_frames = FRAMES - first_active if first_frame is None else FRAMES
            if ended or peak_square_sum < measured_frames * SIGNAL ** 2:
                return "signal-gap", None, 0
            if first_frame is None:
                first_frame = window.start_ms * (RATE // 1000) + first_active
                if first_frame >= STARTUP_MS * (RATE // 1000):
                    return "late-signal", None, 0
                if first_read is not None:
                    first_read.append(read_at)
                active_frames = FRAMES - first_active
            else:
                active_frames += FRAMES
        elif first_frame is not None and active_frames < ACTIVE_MS * (RATE // 1000):
            return "signal-gap", None, 0
        elif first_frame is not None:
            ended = True

    if read_bounded(fd, 1, deadline):
        return "capture-trailing-data", None, 0
    if first_frame is None:
        return "no-signal", None, 0
    if active_frames < ACTIVE_MS * (RATE // 1000):
        return "insufficient-signal", None, 0
    return "private-signal-observed", first_frame // (RATE // 1000), active_frames // (RATE // 1000)

LOCAL_TONE_SHA256 = "ad6524fe66dc24c64e4cb05e29ec3311a154672e35238cb7aa688f457b97ea8a"
LOCAL_TONE = "local:" + LOCAL_TONE_SHA256
LOCAL_TONE_WAV_BYTES = 960044


def collect_local_tone(fd, windows, route, owner, cleanup, *, wav, row, clock_origin_ns, timeout=26):
    """Admit only the pinned content-derived row for the held local check."""
    admitted = (
        type(wav) is bytes and len(wav) == LOCAL_TONE_WAV_BYTES
        and hashlib.sha256(wav).hexdigest() == LOCAL_TONE_SHA256
        and row == LOCAL_TONE and clock_origin_ns is not None
    )
    return _collect(fd, windows, route, owner, cleanup, timeout, LOCAL_TONE, clock_origin_ns,
                    admitted, enforce_clock=True)


def collect(fd, windows, route, owner, cleanup, *, timeout=26, candidate=TOPIC, clock_origin_ns=None):
    """Keep the existing public candidate admission contract."""
    return _collect(fd, windows, route, owner, cleanup, timeout, candidate, clock_origin_ns,
                    candidate in (TOPIC, MI_GENTE))


def _collect(fd, windows, route, owner, cleanup, timeout, candidate, clock_origin_ns,
             admitted, *, enforce_clock=False):
    """Take sole ownership of a pipe fd, then always close it and verify cleanup."""
    closed = False
    collected = False
    first_read = [] if clock_origin_ns is not None else None
    try:
        if type(timeout) not in (int, float) or not 0 < timeout <= 26:
            raise ValueError
        if not admitted or (
            clock_origin_ns is not None and (type(clock_origin_ns) is not int or clock_origin_ns < 0)
        ):
            raise ValueError
        if not stat.S_ISFIFO(os.fstat(fd).st_mode):
            raise ValueError
        os.set_blocking(fd, False)
        outcome, first_ms, active_ms = inspect(
            fd, windows, route, owner, time.monotonic() + timeout, candidate, first_read,
        )
    except TimeoutError:
        outcome, first_ms, active_ms = "capture-expired", None, 0
    except (OSError, TypeError, ValueError, AttributeError):
        outcome, first_ms, active_ms = "capture-unavailable", None, 0
    finally:
        try:
            os.close(fd)
            closed = True
        except OSError:
            pass
        try:
            collected = cleanup() is True
        except Exception:
            pass
    if not closed or not collected:
        outcome, first_ms, active_ms = "cleanup-unverified", None, 0
    result = {"outcome": outcome, "firstMs": first_ms, "activeMs": active_ms,
              "cleanupConfirmed": closed and collected, "runtimeHeld": True}
    if first_read is not None:
        upper = first_read[0] - clock_origin_ns if outcome == "private-signal-observed" else -1
        result["firstReadUpperMs"] = (upper + 999999) // 1000000 if upper >= 0 else None
        if enforce_clock and outcome == "private-signal-observed" and (
            result["firstReadUpperMs"] is None
            or not first_ms <= result["firstReadUpperMs"] < STARTUP_MS
        ):
            result.update(outcome="clock-unverified", firstMs=None, activeMs=0, firstReadUpperMs=None)
    return result
