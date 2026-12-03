"""Held, read-only transport for a private recorder's PCM byte stream."""

from dataclasses import dataclass
import math
import select
import socket
import time

from s8_streaming_monitor import (
    ACTIVE_MS, BLOCK_BYTES, BLOCK_MS, END_MS, FRAME, FRAMES, RATE, SIGNAL, STARTUP_MS,
)

ENDPOINT = "/state/pulse-runtime/monitor-read"
MS = 1_000_000


class Refused(ValueError):
    pass


@dataclass(frozen=True)
class Reading:
    first_read_upper_ms: int
    active_frames: int


def held_connect(*, test_only=True):
    """Connect to the fixed recorder-only path only after separately approved activation."""
    if test_only:
        raise Refused("activation-held")
    stream = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    try:
        stream.settimeout(1)
        stream.connect(ENDPOINT)
        return stream
    except BaseException:
        stream.close()
        raise


class Reader:
    def __init__(self, stream, *, clock_ns=time.monotonic_ns):
        if stream.family != socket.AF_UNIX or (stream.type & socket.SOCK_STREAM) != socket.SOCK_STREAM:
            raise Refused("wrong-transport")
        self.stream = stream
        self.clock = clock_ns
        self.stream.setblocking(False)
        self.pre_read = None
        self.spent = False

    def _read(self, deadline_ns):
        block = bytearray()
        while len(block) != BLOCK_BYTES:
            left = deadline_ns - self.clock()
            if left <= 0 or not select.select([self.stream], [], [], left / 1_000_000_000)[0]:
                raise Refused("read-expired")
            try:
                chunk = self.stream.recv(BLOCK_BYTES - len(block))
            except BlockingIOError:
                continue
            if not chunk:
                raise Refused("truncated-stream")
            block.extend(chunk)
        completed = self.clock()
        if completed >= deadline_ns:
            raise Refused("read-expired")
        return bytes(block), completed

    def arm(self):
        """Read one quiet block before the action, using the same monotonic clock."""
        if self.pre_read is not None or self.spent:
            raise Refused("pre-roll-spent")
        try:
            block, completed = self._read(self.clock() + 1000 * MS)
            first, _ = signal(block)
            if first is not None:
                raise Refused("pre-roll-not-quiet")
            self.pre_read = completed
        except BaseException:
            self.close()
            raise

    def capture(self, request_origin_ns):
        """Measure the upper bound from the original pre-dispatch timestamp."""
        if self.spent:
            raise Refused("capture-spent")
        self.spent = True
        try:
            if (type(request_origin_ns) is not int or self.pre_read is None
                    or not 0 <= self.pre_read <= request_origin_ns <= self.clock()):
                raise Refused("request-clock")
            startup = request_origin_ns + STARTUP_MS * MS
            end = request_origin_ns + END_MS * MS
            upper = None
            active = 0
            for _ in range(END_MS // BLOCK_MS):
                block, completed = self._read(startup if upper is None else end)
                first, energy = signal(block)
                if first is None:
                    if active:
                        raise Refused("signal-gap")
                    continue
                if upper is None:
                    upper = (completed - request_origin_ns + MS - 1) // MS
                    if upper >= STARTUP_MS:
                        raise Refused("late-first-read")
                frames = FRAMES - first if not active else FRAMES
                if energy < frames * SIGNAL ** 2:
                    raise Refused("signal-gap")
                active += frames
                if active >= ACTIVE_MS * RATE // 1000:
                    return Reading(upper, active)
            raise Refused("capture-exhausted")
        finally:
            self.close()

    def close(self):
        self.stream.close()


def signal(block):
    first, energy = None, 0.0
    for index, (left, right) in enumerate(FRAME.iter_unpack(block)):
        if not math.isfinite(left) or not math.isfinite(right):
            raise Refused("nonfinite-pcm")
        peak = max(abs(left), abs(right))
        if first is None and peak >= SIGNAL:
            first = index
        energy += peak * peak
    return first, energy


if __name__ == "__main__":
    print('{"outcome":"activation-held","writerAdmissionVerified":false}')
    raise SystemExit(1)
