"""One supervisor-owned launch of the verified stock executable."""
from hashlib import sha256
import json
from pathlib import Path
import sys
from types import SimpleNamespace
import time

import adapter
import fixture


def app_identity(executable):
    cgroup = Path("/proc/self/cgroup").read_text().strip()
    if not cgroup.startswith("0::/"):
        raise ValueError("missing cgroup v2 identity")
    membership = Path("/sys/fs/cgroup") / cgroup.removeprefix("0::/")
    matches = []
    for pid in (membership / "cgroup.procs").read_text().splitlines():
        proc = Path("/proc") / pid
        try:
            if (proc / "exe").resolve(strict=True) == executable:
                matches.append((pid, (proc / "stat").read_text().rsplit(") ", 1)[1].split()[19]))
        except FileNotFoundError:
            continue
    if len(matches) != 1:
        raise ValueError("missing or ambiguous private app")
    return matches[0]


def timing(harness, process, discovery, started, spawn_return):
    original_call, original_time = harness.private_automation, harness.time
    capture = adapter.PollCapture(original_time.monotonic, started, original_call)
    harness.time = SimpleNamespace(monotonic=capture.harness_monotonic, sleep=original_time.sleep)
    harness.private_automation = capture
    try:
        harness.wait_for_interactive(process, discovery, started)
    except harness.SmokeFailure as failure:
        if failure.stage != "startup":
            raise
        return {"outcome": "process-exited" if process.poll() is not None else "readiness-timeout"}
    finally:
        harness.private_automation, harness.time = original_call, original_time

    projected = capture.projection(spawn_return, True)
    runner = projected["runnerMonotonicMsSinceLaunchCall"]
    ready = runner["readyPoll"]
    prior = runner["lastStatusWithoutReadyMark"]
    entered = runner["readyPollEntered"]
    lower = prior[0] if prior else 0
    if not (ready and entered is not None and 0 <= lower <= entered < 15_000
            and entered <= ready[0] <= ready[1] <= 16_000):
        raise ValueError("invalid ready bracket")
    return {"outcome": "ready-observed", "readyBracketMs": [lower, ready[1]], **projected}


def main(root, digest, executable, harness_path):
    deadline = time.monotonic() + 8
    while not (root / "go").is_file():
        if time.monotonic() >= deadline:
            return 1
        time.sleep(0.05)
    harness = adapter.load_harness(harness_path)
    adapter.verify_binary(adapter.Arm("", digest), executable)
    home = root / "startup-home"
    (home / "tmp").mkdir(parents=True)
    app_data = home / "appdata" / "org.burrata.discovery"
    app_data.mkdir(parents=True)
    (track_id, title), seed = fixture.seed(app_data, home / "media", harness.SCHEMA)
    env = harness.platform_environment(home, app_data)
    env.pop("DISPLAY", None)
    harness.start_linux_audio(env, root)
    harness.start_headless_weston(env, root)
    discovery = app_data / "automation.json"
    if discovery.exists():
        raise ValueError("pre-existing private discovery")
    started = time.monotonic()
    process = harness.launch_app(executable, env, root, headless_weston=True)
    spawn_return = (time.monotonic() - started) * 1000
    result = timing(harness, process, discovery, started, spawn_return)
    result.update(profileSeedSha256=seed, fixtureRows=fixture.COUNT, functionalAction=False)
    if result["outcome"] == "ready-observed":
        identity = app_identity(executable)
        try:
            reply = harness.private_automation(discovery, "get_track", {"trackId": track_id}, 0.5)
            track = reply.get("track", {})
            result["functionalAction"] = track.get("id") == track_id and track.get("title") == title
            summary = harness.private_automation(discovery, "get_app_status", {"detail": "summary"}, 0.5)
            result["nativeProcessMs"] = adapter.phases(summary.get("startupPhasesMs"), adapter.NATIVE_PHASES)
        except (OSError, ValueError, KeyError, TypeError, AttributeError,
                harness.SmokeFailure, harness.http.client.HTTPException):
            result["outcome"] = "follow-up-incomplete"
        if app_identity(executable) != identity:
            raise ValueError("private app identity changed")
        if not result["functionalAction"]:
            result["outcome"] = "functional-action-failed"
    with (root / "result.tmp").open("x") as stream:
        json.dump(result, stream, allow_nan=False)
    (root / "result.tmp").rename(root / "result.json")
    return 0


if __name__ == "__main__":
    directory, digest, elf, source = sys.argv[1:]
    raise SystemExit(main(Path(directory), digest, Path(elf), Path(source)))
