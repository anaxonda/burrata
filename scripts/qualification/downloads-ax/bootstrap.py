"""Held exact joined-package description bridge."""
import os
from pathlib import Path
import subprocess
import time


def load(name):
    path = Path("/input") / name
    ns = {"__name__": "private_downloads"}
    exec(compile(path.read_bytes(), str(path), "exec"), ns)
    return ns


render_failure = {}
BOOTSTRAP_PHASES = frozenset({
    "bootstrap-load", "mount-check", "payload-check", "launch",
    "discovery-wait", "startup-exited", "startup-timeout", "executable-check",
    "read-discovery", "listener-check", "read-tools", "mcp-handshake",
    "fixture-jobs", "renderer-layout", "control-discovery", "downloads-route",
    "ax-actor", "ax-postcheck", "app-teardown",
})
bootstrap_phase = "bootstrap-load"


def checkpoint(phase):
    global bootstrap_phase
    assert phase in BOOTSTRAP_PHASES
    bootstrap_phase = phase



def bootstrap(env):
    global render_failure
    checkpoint("bootstrap-load")
    common = load("bootstrap-primitives.py")
    download = load("downloads.py")
    mcp = load("mcp-client.py")
    route = load("downloads-route.py")
    pins = load("description-package-pins.py")["parse"](Path("/input/package-pins.json").read_bytes())
    bin_path, app_run = common["BIN"], common["APP_RUN"]
    checkpoint("mount-check")
    common["verify_mount"]("/pkg")
    common["verify_mount"]("/fixture")
    common["verify_read_only"](bin_path)
    music = download["MUSIC"]
    common["verify_read_only"](music / "zulu-present.wav")
    assert {item.name for item in music.iterdir()} == {"zulu-present.wav"}
    checkpoint("payload-check")
    common["verify_pins"]({Path("/pkg") / name: digest for name, digest in pins["files"].items()})
    pin = pins["files"]["usr/bin/burrata"]
    app_data, discovery = common["APP_DATA"], common["DISCOVERY"]
    assert not discovery.exists()
    args = [str(app_run)]
    app_env = {**env, "APPDIR": "/pkg", "BURRATA_APP_DATA": str(app_data),
               "BURRATA_ISOLATED_MUSIC_ROOT": str(music), "BURRATA_MULTI_INSTANCE": "1",
               "GDK_BACKEND": "wayland", "DBUS_SESSION_BUS_ADDRESS": "unix:path=/run/private/session-bus"}
    checkpoint("launch")
    child = subprocess.Popen(args, env=app_env, start_new_session=True, stdin=subprocess.DEVNULL,
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        checkpoint("discovery-wait")
        deadline = time.monotonic() + 25
        while not discovery.exists():
            if child.poll() is not None:
                checkpoint("startup-exited")
                raise RuntimeError("AppRun exited before discovery")
            if time.monotonic() >= deadline:
                checkpoint("startup-timeout")
                raise RuntimeError("Discovery timeout")
            time.sleep(.05)
        checkpoint("executable-check")
        executable = Path(f"/proc/{child.pid}/exe")
        assert executable.resolve(strict=True) == bin_path and common["digest"](executable) == pin
        checkpoint("read-discovery")
        port, token = common["read_discovery"](discovery)
        checkpoint("listener-check")
        assert common["owned_listener"](child.pid, port)
        checkpoint("read-tools")
        common["probe_tools"](port, token)
        checkpoint("mcp-handshake")
        command = [str(mcp["MCP"])]
        with mcp["session"](command, env, discovery, "read", common["stop"], read_tools=download["TOOLS"] | {"inspect_playback_layout"}) as client:
            checkpoint("fixture-jobs")
            evidence = download["qualify"](client)
            before_render = download["playback"](client)
            checkpoint("renderer-layout")
            mcp["poll_layout"](client, mcp["renderer"])
            render_failure.update(phase="downloads-collection-route", code="route-not-confirmed")
            checkpoint("control-discovery")
            control_port, control_token = common["read_discovery"](app_data / "automation.json")
            assert control_port == port and control_token != token
            assert child.poll() is None and executable.resolve(strict=True) == bin_path
            assert common["owned_listener"](child.pid, control_port)
            checkpoint("downloads-route")
            route["open_collection"](control_port, control_token)
            del control_token, token
            assert download["playback"](client) == before_render
            evidence["downloadsRouteTwoRowsAcknowledged"] = True
            render_failure.clear()
            render_failure.update(phase="description-actor", code="typed-description-unavailable",
                                  downloadsRouteTwoRowsAcknowledged=True)
            checkpoint("ax-actor")
            result = subprocess.run(
                ["/usr/bin/python3", "-I", "-B", "/input/downloads-status-description-entry.py", str(child.pid)],
                env=app_env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL, timeout=55)
            assert download["playback"](client) == before_render
            checkpoint("ax-postcheck")
            assert download["jobs"](client) == [
                (download["ALPHA"], "downloading", 37), (download["ZULU"], "completed", 100),
            ]
            render_failure.update(queueUnchanged=True, exactJobsMatched=True)
            assert result.returncode == 0 and 0 < len(result.stdout) <= 512
            description = checked_description(result.stdout)
            evidence.pop("uiEvidence")
            evidence.update(queueUnchangedAfterDescription=True, exactJobsMatchedAfterDescription=True,
                            description=description)
        assert child.poll() is None and common["owned_listener"](child.pid, port)
    finally:
        try:
            common["stop"](child)
        except Exception:
            checkpoint("app-teardown")
            raise
    return {"mode": "exact-staged", "sourceCommit": pins["sourceCommit"],
            "sourceTree": pins["sourceTree"], "installerRun": pins["installerRun"],
            "installerArtifact": pins["installerArtifact"], "packageSha256": pins["packageSha256"], "exactListenerOwned": True,
            "appAndMcpReaped": True, "downloadsDescription": evidence}


def checked_description(raw):
    import json

    result = json.loads(raw)
    assert type(result) is dict and set(result) == {"passed", "outcome"}
    assert type(result["passed"]) is bool and type(result["outcome"]) is str
    observer = load("downloads-status-description.py")
    failures = observer["FAILURES"] | {"bind", "open-activity", "view-all", "jobs-observer"}
    assert result["outcome"] in ({"verified-description-and-value"} if result["passed"] else failures)
    return result
