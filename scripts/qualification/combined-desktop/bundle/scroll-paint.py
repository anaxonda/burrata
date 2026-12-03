"""Bounded in-memory content paint observer for the paired bottom wheel hold."""
from dataclasses import dataclass
from collections import Counter
import json
import math

WIDTH, HEIGHT = 24, 871
MAX_FRAMES = 112
MAX_GAP_MS = 34


@dataclass(frozen=True)
class PaintFrame:
    timestamp_ms: float
    luma: bytes


@dataclass(frozen=True)
class PaintArm:
    arm: str
    viewport: tuple[int, int]
    crop: tuple[int, int, int, int]
    playing_row: str
    frames: object   # one-shot iterator, same clock as the owned WebView


# Root-local content columns; exclude the sidebar, leading playback icon and
# trailing action controls. Sample x=128+20*i, a row at every CSS y.
CROP = (128, 0, 480, HEIGHT)


def sample_rgba(timestamp_ms, rgba):
    """Project one ephemeral RGBA compositor crop. Never store the source pixels."""
    if type(rgba) not in (bytes, bytearray) or len(rgba) != CROP[2] * HEIGHT * 4:
        raise ValueError("wrong compositor crop shape")
    stride = CROP[2] * 4
    projected = bytearray()
    for y in range(HEIGHT):
        for x in range(WIDTH):
            index = y * stride + x * 20 * 4
            red, green, blue = rgba[index:index + 3]
            projected.append((54 * red + 183 * green + 19 * blue) >> 8)
    return PaintFrame(timestamp_ms, bytes(projected))


def profile(frame):
    if type(frame.luma) is not bytes or len(frame.luma) != WIDTH * HEIGHT:
        raise ValueError("wrong content luma sample")
    value = frame.luma
    return [0] + [sum(abs(value[i + x] - value[i + x - WIDTH]) for x in range(WIDTH))
                  for i in range(WIDTH, len(value), WIDTH)]


def valid_time(value):
    return type(value) in (int, float) and math.isfinite(value) and value >= 0


def distance(left, right):
    return sum(abs(a - b) for a, b in zip(left, right, strict=True))


def observe_arm(capture, raw_geometry, arm):
    if (type(capture) is not PaintArm or capture.arm != arm
            or capture.viewport != (736, 1020) or capture.crop != CROP):
        raise ValueError("wrong content-paint cohort")
    geometry = [json.loads(line) for line in raw_geometry.splitlines()]
    ids = geometry[0]["joinArm"]["rowIds"]
    if geometry[0]["joinArm"]["playingRowId"] != capture.playing_row or capture.playing_row not in ids:
        raise ValueError("wrong active playback row")
    playing_ordinal = geometry[5]["settled"]["rows"][ids.index(capture.playing_row)][0]
    if not all(frame.get("playingRowOrdinal") == playing_ordinal
               for sample in geometry[5:11] for frame in [sample["settled"], *sample["frames"]]):
        return "inconclusive"
    events = [geometry[i]["wheel"][0][0] for i in range(6, 12)]
    if not all(valid_time(time) for time in events) or not all(
            180 <= end - start <= 300 for start, end in zip(events, events[1:])):
        raise ValueError("wrong bottom wheel clock")
    first, reverse = events[0], events[-1]
    settled = geometry[5]["settled"]
    stable_start = settled["time"]
    for frame in reversed(geometry[5]["frames"]):
        if abs(frame["top"] - settled["max"]) > 0.5:
            break
        stable_start = frame["time"]
    slices = []
    for row_id, row in zip(ids, settled["rows"], strict=True):
        top = round(row[1] - settled["top"])
        bot = round(top + row[2])
        if row_id != capture.playing_row and top >= 0 and bot <= HEIGHT and bot - top >= 42:
            slices.append((top + 13, bot - 13))
    previous = None
    references = []
    baseline = []
    blank = jerk = pending_blank = pending_jerk = unexplained = False
    covered = set()
    count = 0
    for frame in capture.frames:
        count += 1
        if count > MAX_FRAMES:
            return "inconclusive"
        if type(frame) is not PaintFrame or not valid_time(frame.timestamp_ms):
            return "inconclusive"
        time = frame.timestamp_ms
        if not first - 85 <= time < reverse or (previous is not None and not 0 < time - previous <= MAX_GAP_MS):
            return "inconclusive"
        previous = time
        signature = profile(frame)
        if time < first:
            if time < stable_start:
                continue
            if len(references) == 0:
                references.append(signature)
            else:
                baseline = [(lo, hi, ref) for lo, hi in slices
                            if sum(ref := references[0][lo:hi]) >= 300
                            and distance(ref, signature[lo:hi]) <= 0.22 * sum(ref)]
            continue
        if len(baseline) < 3:
            return "inconclusive"
        covered.add(sum(event <= time for event in events[:-1]))
        blank_rows = changed_rows = 0
        offsets = Counter()
        for lo, hi, ref in baseline:
            energy = sum(ref)
            same = signature[lo:hi]
            if sum(same) <= 0.22 * energy:
                blank_rows += 1
            elif (error := distance(ref, same)) >= 0.50 * energy:
                changed_rows += 1
                shifted, offset = min((distance(ref, signature[lo + offset:hi + offset]), offset)
                                      for offset in (*range(-12, -2), *range(3, 13)))
                if shifted <= min(0.28 * energy, 0.45 * error):
                    offsets[offset] += 1
        blank_now = blank_rows * 3 >= len(baseline) * 2
        jerk_now = max(offsets.values(), default=0) * 3 >= len(baseline) * 2
        clean = (blank_rows + changed_rows) * 3 < len(baseline)
        unexplained |= not clean and not blank_now and not jerk_now
        blank |= clean and pending_blank
        jerk |= clean and pending_jerk
        pending_blank |= blank_now
        pending_jerk |= jerk_now
    if previous is None or reverse - previous > MAX_GAP_MS or covered != {1, 2, 3, 4, 5}:
        return "inconclusive"
    if blank and jerk:
        return "blanking-and-row-jerk"
    if blank:
        return "transient-blanking"
    if jerk:
        return "row-jerk"
    return "inconclusive" if pending_blank or pending_jerk or unexplained else "no-flash-observed"


def observe_pair(artist, library, artist_geometry, library_geometry):
    if (type(artist) is not PaintArm or type(library) is not PaintArm
            or artist.playing_row != library.playing_row):
        raise ValueError("paired capture does not share playback identity")
    observations = {
        "artist": observe_arm(artist, artist_geometry, "artist"),
        "library": observe_arm(library, library_geometry, "library"),
    }
    outcomes = set(observations.values())
    verdict = ("flash-observed" if outcomes - {"no-flash-observed", "inconclusive"}
               else "inconclusive" if "inconclusive" in outcomes else "no-flash-observed")
    return verdict, observations
