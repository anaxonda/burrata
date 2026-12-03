"""Disabled private role launcher with an optional inert mount-marker fixture."""
from dataclasses import dataclass
import json
import shutil
import socket
import struct
import errno
import select
from contextlib import ExitStack
import tempfile
from pathlib import Path
import os
import subprocess
import sys

from mi_gente_audio_mount_split import APP_TARGET, RECORDER_TARGET, ROOT, role_delta
from mi_gente_tone_exact_card import EXPECTED

SELF = "/input/role_audio_launcher.py"
INPUTS = (SELF, "/input/mi_gente_audio_mount_split.py", "/input/mi_gente_tone_exact_card.py")
ROLES = ("app", "recorder", "observer")
BWRAP = "/input/bwrap"
PYTHON = "/usr/bin/python3"
STATES = "/run/burrata-role-state"
LAYOUT = (
    "--ro-bind", "/usr", "/usr", "--symlink", "usr/bin", "/bin",
    "--symlink", "usr/lib", "/lib", "--ro-bind", "/lib64", "/lib64",
    "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/run", "--tmpfs", "/tmp",
    "--setenv", "PATH", "/usr/bin:/bin", "--setenv", "LANG", "C.UTF-8",
)
ROLE_STATE = (
    ("HOME", "/state/home"), ("XDG_DATA_HOME", "/state/data"),
    ("XDG_CONFIG_HOME", "/state/config"), ("XDG_CACHE_HOME", "/state/cache"),
    ("XDG_STATE_HOME", "/state/state"), ("XDG_RUNTIME_DIR", "/state/runtime"),
    ("TMPDIR", "/tmp"),
)


@dataclass(frozen=True)
class Package:
    root: str
    fixture: str
    pins: dict
    recorder_entry: str
    observer_entry: str


def role_command(role, *, marker=False, package=None, socket_fixture=False):
    if role not in ROLES:
        raise ValueError("role")
    if marker:
        marker_env = ("--setenv", "BURRATA_HOST_MARKER", os.environ["BURRATA_HOST_MARKER"])
        command = (PYTHON, "-B", SELF, "--inspect-socket" if socket_fixture else "--inspect-marker", role)
        payload_mounts = ()
    else:
        marker_env = ()
        if package is None or package.pins != EXPECTED:
            raise ValueError("package-pins")
        if role == "app":
            payload_mounts = ("--ro-bind", package.root, "/pkg", "--ro-bind", package.fixture, "/fixture",
                              "--setenv", "WAYLAND_DISPLAY", "wayland-fixture",
                              "--setenv", "DBUS_SESSION_BUS_ADDRESS", "unix:path=/state/runtime/session-bus",
                              "--setenv", "APPDIR", "/pkg", "--setenv", "BURRATA_MULTI_INSTANCE", "1",
                              "--setenv", "BURRATA_APP_DATA", "/state/data/org.burrata.discovery")
            command = ("/pkg/AppRun",)
        else:
            entry = "/input/" + role + ".py"
            source = package.recorder_entry if role == "recorder" else package.observer_entry
            payload_mounts = ("--ro-bind", source, entry)
            command = (PYTHON, "-I", "-B", entry)
    # A fresh bwrap mount namespace per role. Keep only the outer private network.
    return (
        BWRAP, "--unshare-user", "--unshare-pid", "--unshare-ipc", "--unshare-uts",
        "--die-with-parent", "--new-session", "--clearenv", *LAYOUT,
        "--bind", STATES + "/" + role, "/state",
    ) + (tuple(arg for name in INPUTS for arg in ("--ro-bind", name, name)) if marker else ()) + (
        "--dir", APP_TARGET, "--dir", RECORDER_TARGET,
        *role_delta(role).argv(),
        *(arg for key, value in ROLE_STATE for arg in ("--setenv", key, value)),
        *payload_mounts, *marker_env,
        "--chdir", "/state", "--", *command,
    )


def inspect_marker(role):
    # Check common host and other-role targets, as well as the outer staging roots.
    expected = {
        "app": (True, False, "unix:" + APP_TARGET + "/native"),
        "recorder": (False, True, None),
        "observer": (False, False, None),
    }[role]
    actual = (
        Path(APP_TARGET, "writer.marker").is_file(),
        Path(RECORDER_TARGET, "recorder.marker").is_file(),
        os.environ.get("PULSE_SERVER"),
    )
    hidden = all(not Path(p).exists() for p in (
        ROOT, STATES, "/run/user", "/dev/snd", "/home", os.environ["BURRATA_HOST_MARKER"],
    ))
    return {"ok": actual == expected and hidden,
            "mount_namespace": os.readlink("/proc/self/ns/mnt")}


def prepare_roles():
    for kind in ("writer", "recorder"):
        path = Path(ROOT, kind)
        path.mkdir(parents=True)
        (path / (kind + ".marker")).touch()
    for role in ROLES:
        for folder in ("home", "data", "config", "cache", "state", "runtime", "pulse-runtime"):
            Path(STATES, role, folder).mkdir(parents=True, exist_ok=True)


def supervise_markers():
    prepare_roles()
    outer = os.readlink("/proc/self/ns/mnt")
    namespaces = []
    for role in ROLES:
        result = subprocess.run(role_command(role, marker=True), capture_output=True, timeout=3, check=True)
        receipt = json.loads(result.stdout)
        if receipt["ok"] is not True or receipt["mount_namespace"] == outer:
            raise ValueError("marker-visibility")
        namespaces.append(receipt["mount_namespace"])
    # Namespace identifiers can be recycled after a child exits. Only compare to the outer.
    return {"outcome": "synthetic-mount-markers-verified",
            "separateFromSupervisor": len(namespaces) == len(ROLES), "audioStarted": False}


def outer_marker_command(host_marker, *, socket_fixture=False):
    local = Path(__file__).resolve().parent
    staged_binary = local / "bwrap"
    if staged_binary.is_symlink() or not staged_binary.is_file():
        raise ValueError("staged-bwrap")
    return (
        str(staged_binary), "--unshare-all", "--die-with-parent", "--new-session", "--clearenv", *LAYOUT,
        "--ro-bind", str(staged_binary), BWRAP,
        *(arg for target in INPUTS for arg in ("--ro-bind", str(Path(__file__).resolve() if target == SELF else local / Path(target).name), target)),
        "--setenv", "BURRATA_HOST_MARKER", str(host_marker),
        "--chdir", "/", "--", PYTHON, "-B", SELF, "--supervise-sockets" if socket_fixture else "--supervise-markers",
    )


ENDPOINTS = (("app", "writer", APP_TARGET, "native"),
             ("recorder", "recorder", RECORDER_TARGET, "monitor-read"))


def peer_credentials(connection):
    size = struct.calcsize("3i")
    return struct.unpack("3i", connection.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, size))


def require_absent(path):
    with socket.socket(socket.AF_UNIX) as probe:
        probe.settimeout(1)
        try:
            probe.connect(path)
        except OSError as error:
            if error.errno in (errno.ENOENT, errno.ENOTDIR, errno.EACCES, errno.EPERM):
                return
            raise
    raise ValueError("unexpected-connect")


def socket_paths(kind, target, filename, stage):
    return (f"{target}/{filename}", f"{ROOT}/{kind}/{filename}",
            f"{stage}/{kind}/{filename}", f"/proc/1/root{ROOT}/{kind}/{filename}")


def inspect_sockets(role):
    for descriptor in os.listdir("/proc/self/fd"):
        if int(descriptor) > 2 and Path("/proc/self/fd", descriptor).is_symlink():
            raise ValueError("inherited-role-descriptor")
    with ExitStack() as connections:
        for owner, kind, target, filename in ENDPOINTS:
            direct, *alternatives = socket_paths(kind, target, filename, os.environ["BURRATA_HOST_MARKER"])
            for path in alternatives:
                require_absent(path)
            if role == owner:
                connection = connections.enter_context(socket.socket(socket.AF_UNIX))
                connection.settimeout(1)
                connection.connect(direct)
                # The listener is the outer supervisor, invisible in the inner PID namespace.
                if peer_credentials(connection) != (0, os.getuid(), os.getgid()):
                    raise ValueError("server-peer")
            else:
                require_absent(direct)
        print(json.dumps(inspect_marker(role)), flush=True)
        if sys.stdin.read(1):
            raise ValueError("unexpected-control-input")


def supervise_sockets():
    prepare_roles()
    listeners = {}
    with ExitStack() as resources:
        for owner, kind, _, filename in ENDPOINTS:
            path = Path(ROOT, kind, filename)
            listener = resources.enter_context(socket.socket(socket.AF_UNIX))
            listener.bind(str(path))
            resources.callback(path.unlink)
            listener.listen(1)
            listener.settimeout(1)
            listeners[owner] = listener
        print("socket-fixture-ready", flush=True)
        if sys.stdin.read(1):
            raise ValueError("unexpected-control-input")
        for role in ROLES:
            with subprocess.Popen(role_command(role, marker=True, socket_fixture=True),
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, close_fds=True) as child:
                try:
                    if not select.select([child.stdout], [], [], 3)[0]:
                        raise TimeoutError("role-receipt")
                    receipt = json.loads(child.stdout.readline(512))
                    outer_mount = os.readlink("/proc/self/ns/mnt")
                    if receipt["ok"] is not True or receipt["mount_namespace"] == outer_mount:
                        raise ValueError("role-mount")
                    if role in listeners:
                        with listeners[role].accept()[0] as peer:
                            pid, uid, gid = peer_credentials(peer)
                            if (uid, gid) != (os.getuid(), os.getgid()):
                                raise ValueError("client-credentials")
                            if os.readlink(f"/proc/{pid}/ns/mnt") != receipt["mount_namespace"]:
                                raise ValueError("client-mount")
                            if os.readlink(f"/proc/{pid}/ns/pid") == os.readlink("/proc/self/ns/pid"):
                                raise ValueError("client-pid-namespace")
                            peer.settimeout(1)
                            child.stdin.close()
                            if peer.recv(1) != b"":
                                raise ValueError("unexpected-socket-payload")
                    else:
                        child.stdin.close()
                    if child.wait(timeout=2):
                        raise ValueError("role-exit")
                finally:
                    if child.poll() is None:
                        child.kill()
                        child.wait(timeout=2)
    if any(Path(ROOT, kind, filename).exists() for _, kind, _, filename in ENDPOINTS):
        raise ValueError("socket-cleanup")
    return {"outcome": "synthetic-socket-roles-verified", "appWriterOnly": True,
            "recorderReaderOnly": True, "observerDenied": True, "peersPinned": True,
            "roleDescriptorsClosed": True, "socketNodesRemoved": True, "audioStarted": False}


def run_socket_fixture():

    workspace = Path(__file__).resolve().parent
    if not fixture_resources_ok(workspace):
        return {"outcome": "resource-pressure-refused", "audioStarted": False}
    with tempfile.TemporaryDirectory(prefix="role-socket-", dir=workspace) as scratch:
        stage = Path(scratch)
        with subprocess.Popen(outer_marker_command(stage, socket_fixture=True), stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, close_fds=True, bufsize=0) as outer:
            try:
                if not select.select([outer.stdout], [], [], 3)[0]:
                    raise TimeoutError("supervisor-ready")
                if outer.stdout.readline(128) != b"socket-fixture-ready\n":
                    raise ValueError("supervisor-ready")
                for _, kind, target, filename in ENDPOINTS:
                    for path in socket_paths(kind, target, filename, str(stage)):
                        require_absent(path)
                output, _ = outer.communicate(timeout=18)
                if outer.returncode or len(output) > 1024:
                    raise ValueError("supervisor-exit")
                receipt = json.loads(output)
                if receipt["outcome"] != "synthetic-socket-roles-verified":
                    raise ValueError("supervisor-receipt")
            finally:
                if outer.poll() is None:
                    outer.kill()
                    outer.wait(timeout=3)
    if stage.exists():
        raise ValueError("stage-cleanup")
    return {**receipt, "hostDeniedWhileListening": True, "ownedStageRemoved": True}

def marker_resources_ok(available_kib, free_bytes):
    return available_kib >= 1024 * 1024 and free_bytes >= 64 * 1024 * 1024


def fixture_resources_ok(workspace):
    available_kib = next(int(line.split()[1]) for line in Path("/proc/meminfo").read_text().splitlines()
                         if line.startswith("MemAvailable:"))
    return marker_resources_ok(available_kib, shutil.disk_usage(workspace).free)


def run_inert_fixture():
    workspace = Path(__file__).resolve().parent
    if not fixture_resources_ok(workspace):
        return {"outcome": "resource-pressure-refused", "audioStarted": False}
    with tempfile.TemporaryDirectory(prefix="role-marker-", dir=workspace) as scratch:
        marker = Path(scratch, "host.marker")
        marker.touch()
        result = subprocess.run(outer_marker_command(marker), capture_output=True, timeout=12, check=True)
        return json.loads(result.stdout)


if __name__ == "__main__":
    # Private role commands are constructed for review only. The non-app marker
    # invocation is separate and cannot load a package or an audio endpoint.
    if sys.argv[1:] == ["--supervise-markers"] and sys.argv[0] == SELF:
        try:
            print(json.dumps(supervise_markers()))
        except (OSError, subprocess.SubprocessError, ValueError, KeyError):
            print(json.dumps({"outcome": "marker-namespace-refused", "audioStarted": False}))
            raise SystemExit(1)
    elif len(sys.argv) == 3 and sys.argv[1] == "--inspect-marker" and sys.argv[0] == SELF:
        print(json.dumps(inspect_marker(sys.argv[2])))
    elif sys.argv[1:] == ["--supervise-sockets"] and sys.argv[0] == SELF:
        print(json.dumps(supervise_sockets()))
    elif len(sys.argv) == 3 and sys.argv[1] == "--inspect-socket" and sys.argv[0] == SELF:
        inspect_sockets(sys.argv[2])
    elif sys.argv[1:] in (["--inert-markers"], ["--inert-sockets"]):
        sockets = sys.argv[1:] == ["--inert-sockets"]
        mode = "socket-roles" if sockets else "mount-markers"
        try:
            receipt = run_socket_fixture() if sockets else run_inert_fixture()
        except (OSError, subprocess.SubprocessError, ValueError, StopIteration, KeyError):
            receipt = {"outcome": mode + "-refused", "audioStarted": False}
        print(json.dumps(receipt))
        raise SystemExit(receipt["outcome"] != "synthetic-" + mode + "-verified")
    else:
        print(json.dumps({"outcome": "activation-held", "audioStarted": False}))
        raise SystemExit(1)
