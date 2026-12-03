"""Held startup diagnostic core. No runner, installer, or command-line entry point."""
from dataclasses import dataclass
import math
from hashlib import file_digest, sha1
from pathlib import Path
from types import ModuleType, SimpleNamespace


HARNESS_BLOB = "6f6ac4b7b6bcfbee5a9f1d3271f5e2758bbc791e"
HARD_GATE_MS = 5000
ORDER = ("B", "C", "C", "B")
RUNTIME_KEYS = (
    "XDG_RUNTIME_DIR", "GDK_BACKEND", "WAYLAND_DISPLAY", "LIBGL_ALWAYS_SOFTWARE",
    "PULSE_SERVER", "PULSE_SINK", "PULSE_SOURCE",
)


@dataclass(frozen=True)
class Arm:
    archive_sha256: str
    binary_sha256: str


ARMS = {
    "B": Arm(
        "8fb8e4a5bc37709d93b9fe8fb9ebad145c4e8b51249d22a5957014d1f223d816",
        "4987d541df1dcc925f4e37c89f6f130302f5b23426588d77538dfb94e1cbee19",
    ),
    "C": Arm(
        "964d8fb46fd0ff433b2c4d20f6ef96e1385b28f9a469c44d0dace3a738eb2754",
        "c41f72998597906ebe44379010efef78ed145292dc810332b6639d3cf19cecf6",
    ),
}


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


def sample(harness, arm: Arm, executable: Path, scope, *, native_phases=False) -> dict:
    """Scope is a context manager returning (scratch path, private runtime env).

    The reviewed runner must own all descendants from before runtime startup to
    after app exit, even if a helper raises before returning a process handle.
    It must raise if cleanup cannot prove the scope is empty. It must never
    suppress an exception. No concrete scope provider ships in this draft.
    """
    verify_binary(arm, executable)
    observation = None
    with scope as (temp, runtime_env):
        startup_home = temp / "startup-home"
        (startup_home / "tmp").mkdir(parents=True)
        app_data = startup_home / "appdata" / "org.burrata.discovery"
        app_data.mkdir(parents=True)
        env = harness.platform_environment(startup_home, app_data)
        env.update({key: runtime_env[key] for key in RUNTIME_KEYS})
        env.pop("DISPLAY", None)
        started_at = harness.time.monotonic()
        process = harness.launch_app(executable, env, temp, headless_weston=True)
        spawn_return = (harness.time.monotonic() - started_at) * 1000
        discovery = app_data / "automation.json"
        original_call = harness.private_automation
        original_time = harness.time
        capture = PollCapture(original_time.monotonic, started_at, original_call)
        harness.time = SimpleNamespace(monotonic=capture.harness_monotonic, sleep=original_time.sleep)
        harness.private_automation = capture
        try:
            timing = harness.wait_for_interactive(process, discovery, started_at)
        except harness.SmokeFailure as failure:
            if failure.stage != "startup":
                raise
            outcome = "process-exited" if process.poll() is not None else "readiness-timeout"
            observation = {"outcome": outcome, "launchToInteractiveMs": None,
                           "pageToInteractiveMs": None, "withinHardCeiling": None}
        else:
            launch_ms = timing["launchToInteractiveMs"]
            observation = {"outcome": "observed", "launchToInteractiveMs": launch_ms,
                           "pageToInteractiveMs": timing["pageToInteractiveMs"],
                           "withinHardCeiling": 0 <= launch_ms <= HARD_GATE_MS}
        finally:
            harness.private_automation = original_call
            harness.time = original_time

        observed_ready = observation["outcome"] == "observed"
        observation.update(capture.projection(spawn_return, observed_ready))
        observation["nativeProcessMs"] = None
        if observed_ready and native_phases:
            try:
                summary = original_call(discovery, "get_app_status", {"detail": "summary"}, 0.5)
            except (OSError, ValueError, KeyError, TypeError, harness.http.client.HTTPException, harness.SmokeFailure):
                pass
            else:
                if isinstance(summary, dict):
                    observation["nativeProcessMs"] = phases(summary.get("startupPhasesMs"), NATIVE_PHASES) or None
    if observation is None:
        raise RuntimeError("scope suppressed a sample failure")
    return {**observation, "cleanup": "verified"}


def paired_samples(harness, prepare_arm, scope_for, *, native_phases=False) -> list[dict]:
    """The caller must stop if identity, preparation, or scope cleanup raises."""
    outputs = []
    for ordinal, label in enumerate(ORDER, start=1):
        executable = prepare_arm(label, ARMS[label])
        result = sample(harness, ARMS[label], executable, scope_for(ordinal, label), native_phases=native_phases)
        outputs.append({"ordinal": ordinal, "arm": label, **result})
    return outputs
