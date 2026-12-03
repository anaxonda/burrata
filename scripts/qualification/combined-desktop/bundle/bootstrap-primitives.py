"""Private namespace bootstrap driver. Prints only projected evidence."""
import errno
import runpy
import http.client
import json
import os
from pathlib import Path
import re
import signal
import stat
import subprocess
import time

PKG = Path("/pkg")
BIN = PKG / "usr/bin/burrata"
APP_RUN = PKG / "AppRun"
RESOURCES = PKG / "usr/lib/Burrata/resources"
WAV = Path("/fixture/proof.wav")
APP_DATA = Path("/state/data/org.burrata.discovery")
DISCOVERY = APP_DATA / "automation-read.json"
EXACT_PINS = {
    BIN: "045d958f39ca828215a57ce6c842aaf7d8415f337f0f0a7da5339382c9190506",
    APP_RUN: "fb29060ff8f84a00d5f3cf3dadc0de00cae2feecb4606707987479d21211ec2e",
    PKG / "apprun-hooks/linuxdeploy-plugin-gtk.sh":
        "b817312524dc34aff9faa0f2cf1f91f8a17cede909816cde85f11e7fcf8882a5",
    PKG / "apprun-hooks/linuxdeploy-plugin-gstreamer.sh":
        "bebd9b6fd3db9804cb581d21117afa948d7adb33edce9ed6174cef20921f20ad",
}


def digest(path):
    with path.open("rb") as stream:
        return runpy.run_path("/input/runtime-hash.py")["sha256_file"](stream)


def verify_pins(pins):
    for path, expected in pins.items():
        assert path.resolve(strict=True) == path and path.is_file(), "Payload member"
        assert digest(path) == expected, "Payload pin"


def failure_category(error):
    categories = {
        "Payload member": "payload-identity",
        "Payload pin": "payload-identity",
        "Writable mount": "mount-isolation",
        "Read-only mount": "mount-isolation",
        "AppRun exited before discovery": "startup-exited",
        "Discovery timeout": "discovery-timeout",
        "Live ELF identity": "process-identity",
        "Discovery endpoint": "discovery-endpoint",
        "Discovery listener owner": "listener-ownership",
        "Discovery mode or size": "discovery-file",
        "Process remains": "app-teardown",
        "Private panel actor failed": "private-panel-actor",
        "Panel changed playback": "panel-queue-changed",
    }
    if isinstance(error, AssertionError) and len(error.args) == 1:
        return categories.get(str(error.args[0]), "bootstrap-check")
    return "bootstrap-error"


def verify_mount(root):
    mounts = []
    for row in Path("/proc/self/mountinfo").read_text().splitlines():
        fields = row.split(" - ", 1)[0].split()
        if fields[4] == root or fields[4].startswith(root + "/"):
            mounts.append(fields)
    assert any(fields[4] == root for fields in mounts), "Read-only mount"
    assert all("ro" in fields[5].split(",") for fields in mounts), "Writable mount"


def verify_read_only(path):
    try:
        fd = os.open(path, os.O_WRONLY)
    except OSError as error:
        assert error.errno == errno.EROFS, "Read-only mount"
    else:
        os.close(fd)
        raise AssertionError("Writable mount")


def owned_listener(pid, port):
    proc = Path(f"/proc/{pid}")
    links = set()
    for path in (proc / "fd").iterdir():
        try:
            links.add(os.readlink(path))
        except FileNotFoundError:
            continue
    for row in (proc / "net/tcp").read_text().splitlines()[1:]:
        fields = row.split()
        if fields[1] == f"0100007F:{port:04X}" and fields[3] == "0A":
            if f"socket:[{fields[9]}]" in links:
                return True
    return False


def read_discovery(path):
    assert path.parent.resolve(strict=True) == path.parent, "Discovery parent"
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as stream:
        info = os.fstat(stream.fileno())
        assert stat.S_ISREG(info.st_mode) and info.st_uid == os.getuid(), "Discovery owner"
        assert stat.S_IMODE(info.st_mode) == 0o600 and 0 < info.st_size < 4096, "Discovery mode or size"
        raw = stream.read(4097)
    assert 0 < len(raw) < 4096, "Discovery size"
    data = json.loads(raw)
    match = re.fullmatch(r"http://127\.0\.0\.1:([1-9][0-9]{0,4})/automation", data["url"])
    assert match and int(match[1]) <= 65535, "Discovery endpoint"
    token = data["token"]
    assert isinstance(token, str) and re.fullmatch(r"[A-Za-z0-9_.~-]{16,256}", token), "Discovery credential"
    return int(match[1]), token


def probe_tools(port, token):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=2)
    try:
        connection.request("GET", "/automation/tools", headers={"Authorization": "Bearer " + token})
        with connection.getresponse() as response:
            assert response.status == 200, "Read-only automation tools"
            raw = response.read(256 * 1024 + 1)
            assert len(raw) <= 256 * 1024, "Tool response size"
        tools = json.loads(raw)["tools"]
        assert isinstance(tools, list) and tools, "Empty automation tools"
    finally:
        connection.close()


def stop(child, whole_group=False):
    if whole_group and child.poll() is None:
        if child.stdin is not None:
            child.stdin.close()
        try:
            child.wait(timeout=1)
        except subprocess.TimeoutExpired:
            pass
    if child.poll() is None:
        os.killpg(child.pid, signal.SIGTERM)
        try:
            child.wait(timeout=3)
        except subprocess.TimeoutExpired:
            os.killpg(child.pid, signal.SIGKILL)
            child.wait(timeout=3)
    if whole_group:
        try:
            os.killpg(child.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        else:
            until = time.monotonic() + 2
            while time.monotonic() < until:
                try:
                    os.killpg(child.pid, 0)
                except ProcessLookupError:
                    break
                time.sleep(.05)
            else:
                raise AssertionError("MCP process group remains")
    assert not Path(f"/proc/{child.pid}").exists(), "Process remains"


proof = None
renderer_code = Path("/input/renderer.py")
if renderer_code.is_file():
    proof = {"__name__": "private_renderer"}
    exec(compile(renderer_code.read_bytes(), str(renderer_code), "exec"), proof)


def load_private_module(name):
    path = Path("/input") / name
    if not path.is_file():
        return None
    namespace = {"__name__": "private_track_info"}
    exec(compile(path.read_bytes(), str(path), "exec"), namespace)
    return namespace


track_info = load_private_module("track-info.py")
track_mcp = load_private_module("mcp-client.py")
startup_phases = load_private_module("startup-phases.py")
startup_failure = {}
panel_wire = load_private_module("panel-failure.py")
panel_failure = {}


def launch(env, expected, fixture_mode=None, track_id=None, tracks=None):
    args = [str(APP_RUN)]
    if fixture_mode:
        args.extend(["-I", "-B", "/input/bootstrap-stub.py", fixture_mode])
    assert not DISCOVERY.exists(), "Discovery predates startup"
    if track_id:
        env = {**env, "BURRATA_NATIVE_OUTPUT_QUALIFICATION": "1"}
    if startup_phases:
        env = {**env, "BURRATA_STARTUP_TRACE": "1"}
    profile = APP_DATA.parent if fixture_mode == "wrong-profile" else APP_DATA
    app_env = {**env, "APPDIR": str(PKG), "BURRATA_APP_DATA": str(profile),
               "BURRATA_MULTI_INSTANCE": "1",
               "BURRATA_ISOLATED_MUSIC_ROOT": str(track_info["MUSIC"]) if tracks is not None else "/fixture",
               "GDK_BACKEND": "wayland", "DBUS_SESSION_BUS_ADDRESS": "unix:path=/run/private/session-bus"}
    child = subprocess.Popen(
        args, start_new_session=True, env=app_env,
        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE if startup_phases else subprocess.DEVNULL,
    )
    reporter = startup_phases["Reporter"](child.stderr) if startup_phases else None
    try:
        until = time.monotonic() + 19
        while not DISCOVERY.exists():
            assert child.poll() is None, "AppRun exited before discovery"
            assert time.monotonic() < until, "Discovery timeout"
            time.sleep(.05)
        image = Path(f"/proc/{child.pid}/exe")
        assert image.resolve(strict=True) == BIN and digest(image) == expected, "Live ELF identity"
        port, token = read_discovery(DISCOVERY)
        assert owned_listener(child.pid, port), "Discovery listener owner"
        probe_tools(port, token)
        if track_id:
            control_path = APP_DATA / "automation.json"
            control_port, control_token = read_discovery(control_path)
            assert control_port == port and control_token != token and owned_listener(child.pid, control_port)
            del control_token, token
            command = ([str(proof["MCP"])] if not fixture_mode else
                       ["/usr/bin/python3", "-I", "-B", "/input/mcp-stub.py"])
            proof["qualify"](command, env, DISCOVERY, control_path, track_id, stop)
        track_evidence = {}
        if tracks is not None:
            command = ([str(track_mcp["MCP"])] if not fixture_mode else
                       ["/usr/bin/python3", "-I", "-B", "/input/track-info-mcp-stub.py"])
            with track_mcp["session"](command, env, DISCOVERY, "read", stop,
                                      read_tools=track_info["TOOLS"]) as client:
                track_evidence = track_info["qualify"](client, tracks)
                if Path("/input/panel-atspi.py").is_file():
                    try:
                        before = track_info["playback"](client)
                    except Exception:
                        panel_failure.update(panel_wire["project"]("compare-queue", "state-read-failed"))
                        raise
                    actor = ["/usr/bin/python3", "-I", "-B", "/input/panel-atspi.py", str(child.pid)]
                    decoy = None
                    if fixture_mode:
                        decoy = subprocess.Popen(
                            ["/usr/bin/python3", "-I", "-B", "/input/panel-gtk.py", "decoy"],
                            env=app_env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL, start_new_session=True)
                        actor.append(str(decoy.pid))
                    try:
                        issue, reported = panel_wire["run_actor"](actor, app_env)
                        if issue:
                            panel_failure.update(issue)
                            raise AssertionError("Private panel actor failed")
                        labels = {"namedPanelActions", "panelASections", "panelBSwitched", "panelClosed"}
                        if fixture_mode:
                            labels.add("decoyExcluded")
                        if type(reported) is not dict or set(reported) != labels or not all(
                                value is True for value in reported.values()):
                            panel_failure.update(panel_wire["fallback"]())
                            raise AssertionError("Private panel actor failed")
                        try:
                            after = track_info["playback"](client)
                        except AssertionError:
                            panel_failure.update(panel_wire["project"]("compare-queue", "queue-changed"))
                            raise
                        except Exception:
                            panel_failure.update(panel_wire["project"]("compare-queue", "state-read-failed"))
                            raise
                        if after != before:
                            panel_failure.update(panel_wire["project"]("compare-queue", "queue-changed"))
                            raise AssertionError("Panel changed playback")
                        track_evidence["panelEvidence"] = reported
                    finally:
                        if decoy:
                            stop(decoy)
            track_evidence["readOnlyMcpReaped"] = True
        assert child.poll() is None, "App exited during probe"
        return track_evidence
    except Exception:
        if reporter and not DISCOVERY.exists():
            startup_failure.update(reporter.project(child.poll()))
        raise
    finally:
        stop(child)
        if reporter:
            reporter.thread.join(timeout=.4)
        # The shell removes the entire owned disk-backed stage once the unit is gone.
        if fixture_mode:
            DISCOVERY.unlink(missing_ok=True)
            (APP_DATA / "automation.json").unlink(missing_ok=True)


def bootstrap(env):
    verify_mount("/pkg")
    verify_mount("/fixture")
    verify_read_only(BIN)
    fixture = track_info["MUSIC"] if track_info else WAV
    verify_read_only(fixture / "current.wav" if track_info else fixture)
    tracks = track_info["expected"](APP_DATA) if track_info else None
    if track_info:
        track_info["prepare_startup"](APP_DATA)
    track_evidence = {}
    assert RESOURCES.is_dir() and RESOURCES.resolve() == RESOURCES
    assert list(Path("/fixture").iterdir()) == [fixture]
    mode = Path("/input/mode").read_text().strip()
    assert mode in {"exact", "fixture"}
    if mode == "exact":
        verify_pins(EXACT_PINS)
        if proof:
            verify_pins(proof["PINS"])
        track_id = proof["seed"](APP_DATA, WAV, Path("/input/schema.sql")) if proof else None
        if track_mcp:
            verify_pins(track_mcp["PINS"])
        track_evidence = launch(env, EXACT_PINS[BIN], track_id=track_id, tracks=tracks)
    else:
        pin = Path("/input/elf.sha256").read_text().strip()
        try:
            verify_pins({BIN: "0" * 64})
        except AssertionError as error:
            assert str(error) == "Payload pin"
        else:
            raise AssertionError("Invalid pin accepted")
        verify_pins({BIN: pin, APP_RUN: EXACT_PINS[APP_RUN]})
        if tracks is not None:
            track_evidence = launch(env, pin, "track-info", tracks=tracks)
        elif proof:
            track_id = proof["seed"](APP_DATA, WAV, Path("/input/schema.sql"))
            launch(env, pin, "valid", track_id)
            proof["negative_assertions"](track_id)
        else:
            launch(env, pin, "valid")
        for case, failure in (() if proof or track_info else (("wrong-port", "Discovery listener owner"),
                              ("wrong-host", "Discovery endpoint"),
                              ("wrong-mode", "Discovery mode or size"),
                              ("wrong-profile", "AppRun exited before discovery"))):
            try:
                launch(env, pin, case)
            except AssertionError as error:
                assert str(error) == failure
            else:
                raise AssertionError("Invalid discovery accepted")
    return {"mode": mode, "appRunVerified": True, "liveElfVerified": True,
            "privateDiscoveryListenerVerified": True, "readOnlyAutomationToolsResponded": True,
            "appReaped": True, "negativeDiscoveryCases": mode == "fixture" and proof is None and track_info is None,
            "profileMismatchRejected": mode == "fixture" and proof is None and track_info is None,
            "readOnlyMountsVerified": True,
            **({"rendererWav": proof["results"]} if proof else {}),
            **({"trackInfo": track_evidence} if track_info else {})}
