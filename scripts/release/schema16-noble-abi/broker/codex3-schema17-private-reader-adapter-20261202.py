"""Inner driver for a reviewed private envelope. Imported by its controller."""
from contextlib import contextmanager
import hashlib
import http.client
import ipaddress
import json
import os
from pathlib import Path
import re
import selectors
import signal
import socket
import stat
import subprocess
import time
from dataclasses import dataclass
from urllib.parse import urlsplit

TAG = "b0301fda7ff600b6122b1947b971911642f78b2f"
CURRENT = "f58bf0bb8b16873a454aa0bb55eff043695fa513"
BEGIN = rb"(?m)^\[startup\] phase=store\.open\.begin elapsed_ms=[0-9]+\r?$"
END = rb"(?m)^\[startup\] phase=store\.open\.end elapsed_ms=[0-9]+\r?$"
REFUSAL = rb"(?m)^Failed to setup app: error encountered during setup hook: Database was created by a newer Burrata version\r?$"
LIMIT = 64 * 1024


@dataclass(frozen=True)
class Payload:
    commit: str
    root: Path
    elf_sha256: str
    apprun_sha256: str
    gtk_hook_sha256: str
    gstreamer_hook_sha256: str


class EvidenceFailure(ValueError):
    def __init__(self, category, case=None):
        super().__init__(category)
        self.category = category
        self.case = case


@contextmanager
def evidence(category, case=None):
    try:
        yield
    except EvidenceFailure:
        raise
    except Exception:
        raise EvidenceFailure(category, case) from None


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


INTEGRATION4 = "8c7cd58bc455f2de708c8b319f86ddc49a36563b"


def verify_payload(payload):
    expected_root = {TAG: Path("/pkg-tagged"), CURRENT: Path("/pkg-current"),
                     INTEGRATION4: Path("/pkg-integration4")}[payload.commit]
    require(payload.root == expected_root and payload.root.resolve(strict=True) == expected_root,
            "unexpected payload root")
    for name, expected in (
        ("usr/bin/burrata", payload.elf_sha256),
        ("AppRun", payload.apprun_sha256),
        ("apprun-hooks/linuxdeploy-plugin-gtk.sh", payload.gtk_hook_sha256),
        ("apprun-hooks/linuxdeploy-plugin-gstreamer.sh", payload.gstreamer_hook_sha256),
    ):
        member = payload.root / name
        require(member.resolve(strict=True) == member and member.is_file()
                and os.statvfs(member).f_flag & os.ST_RDONLY and digest(member) == expected,
                "immutable payload member identity")


def classify(trace, status, discovery_present, expect_refusal, *, live_identity):
    require(live_identity is True, "exact live executable was never observed")
    begin = list(re.finditer(BEGIN, trace))
    end = list(re.finditer(END, trace))
    refusal = list(re.finditer(REFUSAL, trace))
    require(len(begin) == 1, "missing or ambiguous Store begin")
    if expect_refusal:
        require(type(status) is int and status != 0 and len(refusal) == 1 and
                begin[0].end() < refusal[0].start() and not end and not discovery_present,
                "missing attributable pre-discovery refusal")
    else:
        require(status is None and len(end) == 1 and begin[0].end() < end[0].start()
                and not refusal and discovery_present, "missing Store readiness")


def probe_tools(path, pid):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as stream:
        info = os.fstat(stream.fileno())
        require(info.st_uid == os.getuid() and info.st_mode & 0o177777 == 0o100600,
                "discovery file ownership")
        raw = stream.read(4097)
    require(0 < len(raw) <= 4096, "discovery size")
    discovery = json.loads(raw)
    url = urlsplit(discovery["url"])
    require(url.scheme == "http" and url.hostname == str(ipaddress.IPv4Address("127.0.0.1"))
            and url.port and url.path == "/automation" and not (url.username or url.password
                                                              or url.query or url.fragment),
            "non-private discovery endpoint")
    token = discovery["token"]
    require(isinstance(token, str) and re.fullmatch(r"[A-Za-z0-9_.~-]{16,256}", token),
            "invalid discovery token")
    proc = Path(f"/proc/{pid}")
    sockets = set()
    for fd_path in (proc / "fd").iterdir():
        try:
            sockets.add(os.readlink(fd_path))
        except FileNotFoundError:
            continue
    rows = [line.split() for line in (proc / "net/tcp").read_text().splitlines()[1:]]
    require(any(row[1] == f"0100007F:{url.port:04X}" and row[3] == "0A"
                and f"socket:[{row[9]}]" in sockets for row in rows), "foreign listener")
    connection = http.client.HTTPConnection("127.0.0.1", url.port, timeout=2)
    try:
        connection.request("GET", "/automation/tools", headers={"Authorization": "Bearer " + token})
        with connection.getresponse() as reply:
            require(reply.status == 200, "private automation authentication failed")
            raw = reply.read(262145)
        require(len(raw) <= 262144, "private tool list exceeds bound")
        tools = json.loads(raw)["tools"]
        require(isinstance(tools, list) and bool(tools), "private tool list is empty")
    finally:
        connection.close()


def run_child(payload, profile, env, expect_refusal):
    """Run inside one fixture-owned private unit with externally verified teardown."""
    with evidence("payload-pin"):
        verify_payload(payload)
    with evidence("profile-boundary"):
        require(profile.parent == Path("/state/profiles") and profile.resolve(strict=True) == profile,
                "profile is outside fixture root")
        entries = list(profile.iterdir())
        require(all(item.name == "burrata.sqlite" and stat.S_ISREG(item.lstat().st_mode)
                    and item.stat().st_nlink == 1 for item in entries),
                "unexpected data in fresh fixture")
    with evidence("private-runtime"):
        require({name for _, name in socket.if_nameindex()} == {"lo"},
                "runner is outside the loopback-only namespace")
        require("DISPLAY" not in env and env.get("GDK_BACKEND") == "wayland"
                and env.get("DBUS_SESSION_BUS_ADDRESS") == "unix:path=/run/private/session-bus",
                "missing private runtime services")
    discover = tuple(profile / name for name in ("automation.json", "automation-read.json"))
    readiness_path = discover[0 if payload.commit == TAG else 1]
    trace = bytearray()
    started = time.monotonic()
    with evidence("process-start"), subprocess.Popen(
        [payload.root / "AppRun"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE, start_new_session=True,
        env={**env, "APPDIR": str(payload.root), "BURRATA_APP_DATA": str(profile),
             "BURRATA_MULTI_INSTANCE": "1", "BURRATA_STARTUP_TRACE": "1"},
    ) as child, selectors.DefaultSelector() as watch:
        try:
            watch.register(child.stderr, selectors.EVENT_READ)
            exe = Path(f"/proc/{child.pid}/exe")
            expected = payload.root / "usr/bin/burrata"
            live_identity = False
            seen_discovery = False
            status = None
            while time.monotonic() - started < 18:
                try:
                    if status is None and not live_identity and exe.resolve(strict=True) == expected:
                        live_identity = digest(exe) == payload.elf_sha256
                        require(live_identity, "live executable digest mismatch")
                except FileNotFoundError:
                    pass
                seen_discovery |= any(os.path.lexists(path) for path in discover)
                if watch.select(.025):
                    chunk = os.read(child.stderr.fileno(), 4096)
                    trace.extend(chunk)
                    require(len(trace) <= LIMIT, "startup trace exceeded bound")
                    if not chunk:
                        watch.unregister(child.stderr)
                status = child.poll()
                if status is not None:
                    if watch.get_map():
                        continue  # Read the terminal trace to EOF before classification.
                    break
                if not expect_refusal and re.search(END, trace) and readiness_path.exists():
                    with evidence("private-discovery"):
                        probe_tools(readiness_path, child.pid)
                    status = child.poll()
                    break
            else:
                category = "private-discovery" if re.search(END, trace) else "startup-markers"
                raise EvidenceFailure(category)
            seen_discovery |= any(os.path.lexists(path) for path in discover)
            if status is not None and (not expect_refusal or not re.search(REFUSAL, trace)):
                raise EvidenceFailure("early-exit")
            if not live_identity:
                raise EvidenceFailure("live-elf-identity")
            with evidence("startup-markers"):
                classify(trace, status, seen_discovery, expect_refusal, live_identity=live_identity)
            return {"sourceCommit": payload.commit, "liveElfPath": str(expected),
                    "liveElfSha256": payload.elf_sha256,
                    "storeOpened": not expect_refusal, "exactRefusal": expect_refusal,
                    "refusalExitStatus": status if expect_refusal else None}
        finally:
            if child.poll() is None:
                try:
                    os.killpg(child.pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
                try:
                    child.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    os.killpg(child.pid, signal.SIGKILL)
                    child.wait(timeout=3)

