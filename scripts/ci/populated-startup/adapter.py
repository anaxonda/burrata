"""Held startup diagnostic core. No runner, installer, or command-line entry point."""
from dataclasses import dataclass
import math
from hashlib import file_digest, sha1
from pathlib import Path
from types import ModuleType


HARNESS_BLOB = "6f6ac4b7b6bcfbee5a9f1d3271f5e2758bbc791e"
@dataclass(frozen=True)
class Arm:
    archive_sha256: str
    binary_sha256: str


def load_harness(path: Path) -> ModuleType:
    source = path.read_bytes()
    blob = sha1(f"blob {len(source)}\0".encode() + source).hexdigest()
    if blob != HARNESS_BLOB:
        raise ValueError("unexpected harness identity")
    harness = ModuleType("pinned_installed_smoke")
    harness.__file__ = str(path.resolve())
    exec(compile(source, harness.__file__, "exec"), harness.__dict__)
    return harness


def verify_binary(arm: Arm, executable: Path) -> None:
    with executable.open("rb") as stream:
        if file_digest(stream, "sha256").hexdigest() != arm.binary_sha256:
            raise ValueError("unexpected installed executable identity")


PAGE_PHASES = (
    "main.start", "shell.mounted", "lifecycle.begin", "shell.interactive", "deferred.begin",
    "nav.responseEnd", "nav.domInteractive", "hydration.ms", "hydration.playbackRead.ms",
    "hydration.playbackApply.ms", "hydration.preferences.ms", "playback.migrate.ms",
    "playback.nativeInit.ms",
)
NATIVE_PHASES = ("processStart", "storageOpen", "migrations", "windowCreated",
                 "firstIpcServed", "deferredWorkStarted")


def numeric(value, minimum=0, maximum=3_600_000):
    return type(value) in (int, float) and minimum <= value <= maximum and math.isfinite(value)


def phases(report, keys):
    return {key: report[key] for key in keys if numeric(report.get(key))} if isinstance(report, dict) else {}


class PollCapture:
    """Synchronous observer for the private, serial harness instance."""

    def __init__(self, clock, started_at, call):
        self.clock = clock
        self.started_at = started_at
        self.call = call
        self.last_absent = self.first_seen = None
        self.first_poll = self.first_status = self.last_without_mark = self.ready_poll = None
        self.attempts = 0
        self.report = None
        self.loop_sample = self.first_poll_entry = self.ready_poll_entry = None

    def harness_monotonic(self):
        # The pinned loop's last clock read before private_automation is the
        # one used in its deadline comparison. Observer reads bypass this hook.
        self.loop_sample = self.clock()
        return self.loop_sample

    def elapsed_ms(self):
        return (self.clock() - self.started_at) * 1000

    def __call__(self, discovery, name, arguments, timeout):
        entered = None if self.loop_sample is None else (self.loop_sample - self.started_at) * 1000
        if self.first_seen is None:
            try:
                present = discovery.exists()
            except OSError:
                present = None
            if present is True:
                self.first_seen = self.elapsed_ms()
            elif present is False:
                self.last_absent = self.elapsed_ms()
        start = self.elapsed_ms()
        self.attempts += 1
        try:
            response = self.call(discovery, name, arguments, timeout)
        finally:
            bounds = [start, self.elapsed_ms()]
            if self.first_poll is None:
                self.first_poll = bounds
                self.first_poll_entry = entered
        if not isinstance(response, dict):
            return response
        if self.first_status is None:
            self.first_status = bounds
        report = response.get("startupTimings")
        interactive = report.get("shell.interactive") if isinstance(report, dict) else None
        # Mirror readiness only to label the request. The pinned loop accepts
        # or rejects the original response and owns the outcome and elapsed gate.
        if type(interactive) in (int, float) and math.isfinite(interactive) and interactive >= 0:
            self.ready_poll = bounds
            self.ready_poll_entry = entered
            self.report = report
        else:
            self.last_without_mark = bounds
        return response

    def projection(self, spawn_return, observed_ready):
        report = self.report if observed_ready else None
        offset = report.get("webview.originAfterAutomationMs") if report is not None else None
        return {
            "runnerMonotonicMsSinceLaunchCall": {
                "spawnReturned": spawn_return,
                "discoveryLastAbsent": self.last_absent,
                "discoveryFirstSeen": self.first_seen,
                "firstPollEntered": self.first_poll_entry,
                "firstPoll": self.first_poll,
                "firstValidStatusPoll": self.first_status,
                "lastStatusWithoutReadyMark": self.last_without_mark,
                "readyPollEntered": self.ready_poll_entry if observed_ready else None,
                "readyPoll": self.ready_poll if observed_ready else None,
                "pollAttempts": self.attempts,
            },
            "webviewNavigationMs": phases(report, PAGE_PHASES),
            "webviewEpochOffsetFromAutomationCreationMs":
                offset if numeric(offset, -599_999, 599_999) else None,
        }
