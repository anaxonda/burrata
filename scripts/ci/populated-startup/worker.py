"""One supervisor-owned launch of the verified stock executable."""
import json
import os
from pathlib import Path
import stat
import sys
from types import SimpleNamespace
import time
from urllib.parse import urlsplit

import adapter
import fixture


def app_identity(executable):
    cgroup = Path("/proc/self/cgroup").read_text().strip()
    if not cgroup.startswith("0::/"):
        raise ValueError("missing cgroup v2 identity")
    membership = Path("/sys/fs/cgroup") / cgroup.removeprefix("0::/")
    group_info = membership.stat()
    group = (cgroup, group_info.st_dev, group_info.st_ino)
    matches = []
    for pid in (membership / "cgroup.procs").read_text().splitlines():
        proc = Path("/proc") / pid
        try:
            if ((proc / "exe").resolve(strict=True) == executable
                    and (proc / "cgroup").read_text().strip() == cgroup):
                ticks = (proc / "stat").read_text().rsplit(") ", 1)[1].split()[19]
                matches.append((pid, ticks, group))
        except FileNotFoundError:
            continue
    if len(matches) != 1:
        raise ValueError("missing or ambiguous private app")
    return matches[0]


def owned_listener(discovery, executable, proc=Path("/proc"), identify=app_identity):
    """Bind the exact private app's socket inode before accepting any response."""
    with os.fdopen(os.open(discovery, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as stream:
        info = os.fstat(stream.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_uid != os.geteuid() or info.st_nlink != 1:
            raise ValueError("unowned discovery")
        raw = stream.read(4097)
    if len(raw) > 4096:
        raise ValueError("oversized discovery")
    endpoint = urlsplit(json.loads(raw)["url"])
    if (endpoint.scheme != "http" or endpoint.hostname != "127.0.0.1" or endpoint.port is None
            or endpoint.username is not None or endpoint.password is not None):
        raise ValueError("unexpected discovery endpoint")
    app = identify(executable)
    local = f"0100007F:{endpoint.port:04X}"
    rows = [line.split() for line in (proc / "net/tcp").read_text().splitlines()[1:]]
    sockets = {row[9] for row in rows if len(row) > 9 and row[1] == local and row[3] == "0A"}
    if len(sockets) != 1 or "0" in sockets:
        raise ValueError("ambiguous discovery listener")
    inode = next(iter(sockets))
    owned = False
    for fd in (proc / app[0] / "fd").iterdir():
        try:
            if os.readlink(fd) == f"socket:[{inode}]":
                owned = True
        except FileNotFoundError:
            continue
    if not owned or identify(executable) != app:
        raise ValueError("listener does not belong to the private app")
    return app, inode, (info.st_dev, info.st_ino), raw


class OwnedAutomation:
    """One app, listener and discovery binding for the entire observation."""

    def __init__(self, call, executable):
        self.call = call
        self.executable = executable
        self.identity = None
        self.invalid = False

    def revalidate(self, discovery):
        if self.invalid:
            raise RuntimeError("private endpoint binding was lost")
        try:
            observed = owned_listener(discovery, self.executable)
        except (OSError, ValueError, KeyError, TypeError, IndexError) as error:
            if self.identity is None:
                raise
            self.invalid = True
            raise RuntimeError("private endpoint binding was lost") from error
        if self.identity is None:
            self.identity = observed
        elif observed != self.identity:
            self.invalid = True
            raise RuntimeError("private endpoint binding changed")
        return self.identity

    def __call__(self, discovery, name, arguments, timeout):
        identity = self.revalidate(discovery)
        snapshot = SimpleNamespace(read_text=lambda **_: identity[3].decode("utf-8"))
        try:
            return self.call(snapshot, name, arguments, timeout)
        finally:
            self.revalidate(discovery)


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
    harness.private_automation = OwnedAutomation(harness.private_automation, executable)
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
