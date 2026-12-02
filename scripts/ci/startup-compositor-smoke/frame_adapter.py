"""Project an owned virtual-output presentation stream into the startup collector."""
from dataclasses import dataclass

from collector import HEX, MAX_CAPTURE, bracket, require
from sampler import Owner

MAX_FRAMES = 4096
NS_PER_MS = 1_000_000


@dataclass(frozen=True)
class Surface:
    """Opaque identities established by the private compositor broker."""
    owner: Owner
    surface_id: str
    compositor_id: str
    output_id: str


@dataclass(frozen=True)
class Clock:
    """Host launch timestamp and independently verified compositor clock identity."""
    launch_ns: int
    host_domain: str
    presentation_domain: str

    def bounds(self, earliest_ns, latest_ns):
        require(isinstance(self.host_domain, str) and HEX.fullmatch(self.host_domain)
                and self.host_domain == self.presentation_domain, "unshared-monotonic-clock")
        require(all(type(value) is int for value in (self.launch_ns, earliest_ns, latest_ns))
                and 0 <= self.launch_ns <= earliest_ns <= latest_ns, "bad-presentation-time")
        require(latest_ns - self.launch_ns <= MAX_CAPTURE * NS_PER_MS, "frame-capture-deadline")
        result = [(earliest_ns - self.launch_ns) / NS_PER_MS, (latest_ns - self.launch_ns) / NS_PER_MS]
        bracket(result)
        return result


@dataclass(frozen=True)
class FrameContent:
    surface: Surface
    ordinal: int
    frame_id: str
    useful: bool


@dataclass(frozen=True)
class Presentation:
    surface: Surface
    ordinal: int
    frame_id: str
    outcome: str
    timestamp_ns: int
    uncertainty_ns: int
    received_ns: int


class FrameAdapter:
    """Fail-closed capture beginning at surface map and ending at first useful frame."""

    def __init__(self, surface, clock, *, limit=MAX_FRAMES):
        surface.owner.validate()
        require(all(isinstance(key, str) and HEX.fullmatch(key)
                    for key in (surface.surface_id, surface.compositor_id, surface.output_id)),
                "invalid-owned-surface")
        require(type(limit) is int and 0 < limit <= MAX_FRAMES, "frame-count-bound")
        self.surface = surface
        self.clock = clock
        self.limit = limit
        self.state = "new"
        self.previous = None
        self.first = None
        self.tokens = set()

    def mapped(self, surface, earliest_ns, latest_ns, *, observed_from_map):
        require(self.state == "new", "unexpected-frame-state")
        self.state = "failed"
        require(surface == self.surface, "foreign-surface")
        require(observed_from_map is True, "missing-map-coverage")
        self.previous = {"kind": "owned-surface-map", "sequence": 0,
                         "hostBracketMs": self.clock.bounds(earliest_ns, latest_ns), "usefulContent": False}
        self.state = "mapped"

    def invalidate(self):
        """Poison the capture when the broker reports a lost or replaced binding."""
        self.state = "failed"

    def acknowledge(self, content, event, *, dropped):
        require(self.state == "mapped", "unexpected-frame-state")
        self.state = "failed"
        require(content.surface == event.surface == self.surface, "foreign-surface")
        require(type(dropped) is int and dropped == 0, "presentation-observations-dropped")
        ordinal = self.previous["sequence"] + 1
        require(ordinal <= self.limit, "frame-count-bound")
        require(type(content.ordinal) is int and type(event.ordinal) is int
                and content.ordinal == event.ordinal == ordinal, "presentation-sequence-gap")
        require(isinstance(content.frame_id, str) and HEX.fullmatch(content.frame_id)
                and content.frame_id == event.frame_id and content.frame_id not in self.tokens,
                "unbound-or-replayed-frame")
        require(type(content.useful) is bool, "invalid-frame-classification")
        require(event.outcome == "presented", "frame-was-not-presented")
        require(all(type(value) is int for value in (event.timestamp_ns, event.uncertainty_ns, event.received_ns))
                and event.uncertainty_ns >= 0, "bad-presentation-time")
        earliest = event.timestamp_ns - event.uncertainty_ns
        latest = min(event.timestamp_ns + event.uncertainty_ns, event.received_ns)
        require(event.received_ns <= self.clock.launch_ns + MAX_CAPTURE * NS_PER_MS,
                "frame-capture-deadline")
        bounds = self.clock.bounds(earliest, latest)
        require(self.previous["hostBracketMs"][1] <= bounds[0], "ambiguous-presentation-order")
        record = {"kind": "presentation", "sequence": ordinal, "hostBracketMs": bounds,
                  "usefulContent": content.useful, "presented": True}
        self.tokens.add(content.frame_id)
        if content.useful:
            self.first = record
            self.state = "complete"
        else:
            self.previous = record
            self.state = "mapped"
        return content.useful

    def finish(self):
        require(self.state == "complete", "first-useful-presentation-unproven")
        self.state = "finished"
        return self.surface.owner, self.surface.surface_id, {
            "source": "owned-compositor-presentation", "completeFromSurfaceMap": True,
            "droppedFrames": 0, "lastWithoutUsefulContent": self.previous,
            "firstUsefulPresentation": self.first,
        }
