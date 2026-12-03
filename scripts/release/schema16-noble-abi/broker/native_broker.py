"""Held composition for the exact f58 writer inside a reviewed private worker."""
from hashlib import sha256
from pathlib import Path
import os
import re
import selectors
import socket
import stat
import subprocess
import time

from check import CACHE, require
from export_capsule import CASES
from native_save_actor import NativeSaveActor

READER = CACHE / "codex3-schema17-private-reader-adapter-20261202.py"
READER_PIN = "6466d79e6c0e4e51b57886db8570072ce749d007340ab691dd3168f198d9d79a"
LIMIT = 64 * 1024
F58 = CASES[16][1]
BEGIN = rb"(?m)^\[startup\] phase=store\.open\.begin elapsed_ms=[0-9]+\r?$"
END = rb"(?m)^\[startup\] phase=store\.open\.end elapsed_ms=[0-9]+\r?$"
REFUSAL = b"Database was created by a newer Burrata version"


class Startup:
    def __init__(self):
        self.trace = bytearray()
        self.exit_before_cleanup = None
        self.store_opened = False

    def append(self, data):
        require(len(self.trace) + len(data) <= LIMIT, "startup-trace-bound")
        self.trace.extend(data)

    def poll_owned(self, child):
        status = child.poll()
        if status is not None:
            self.exit_before_cleanup = status
            raise ValueError("owned-writer-early-exit")

    def verify(self, child, owner, scope):
        self.poll_owned(child)
        require(owner() == scope, "startup-owner")
        begin, end = (list(re.finditer(mark, self.trace)) for mark in (BEGIN, END))
        require(len(begin) == len(end) == 1 and begin[0].end() < end[0].start()
                and REFUSAL not in self.trace, "startup-store-trace")
        self.store_opened = True


def qualified_reader():
    raw = READER.read_bytes()
    require(sha256(raw).hexdigest() == READER_PIN, "broker-reader-pin")
    import types
    import sys

    module = types.ModuleType("held_exact_f58_reader")
    module.__file__ = str(READER)
    sys.modules[module.__name__] = module
    exec(compile(raw, str(READER), "exec"), module.__dict__)
    return module.__dict__


class AppEnvironmentError(ValueError):
    """Fixed diagnostic for the exact pre-Popen environment boundary."""


def start_private_writer(payload, profile, env, reader):
    """Only the approved envelope can supply the allowlisted private paths/services."""
    require(payload.commit == F58 and payload.root == Path("/pkg-current")
            and payload.elf_sha256 == CASES[16][2], "broker-package")
    reader["verify_payload"](payload)
    allowed = {
        "HOME": "/state/home", "XDG_RUNTIME_DIR": "/state/pulse-runtime",
        "PULSE_SERVER": "unix:/state/pulse-runtime/native",
        "PULSE_SINK": "burrata_smoke", "PULSE_SOURCE": "burrata_smoke.monitor",
        "DBUS_SESSION_BUS_ADDRESS": "unix:path=/run/private/session-bus",
        "AT_SPI_BUS_ADDRESS": "unix:path=/run/private/at-spi-bus",
    }
    if not all(env.get(key) == value for key, value in allowed.items()):
        raise AppEnvironmentError("app-environment")
    require(profile == Path("/state/profile")
            and profile.resolve(strict=True) == profile
            and {name for _, name in socket.if_nameindex()} == {"lo"}, "broker-private-runtime")
    database = profile / "burrata.sqlite"
    info = database.lstat()
    require(set(profile.iterdir()) == {database} and stat.S_ISREG(info.st_mode)
            and info.st_uid == os.getuid() and info.st_nlink == 1
            and stat.S_IMODE(info.st_mode) == 0o600, "broker-profile")
    return subprocess.Popen(
        [payload.root / "AppRun"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE, start_new_session=True,
        env={**env, "APPDIR": str(payload.root), "BURRATA_APP_DATA": str(profile),
             "BURRATA_MULTI_INSTANCE": "1", "BURRATA_STARTUP_TRACE": "1"},
    )


def capture_startup(child, owner, scope, startup, timeout=18):
    """Read bounded stderr from the exact child and keep Store proof separate."""
    fd = child.stderr.fileno()
    deadline = time.monotonic() + timeout
    with selectors.DefaultSelector() as watch:
        watch.register(fd, selectors.EVENT_READ)
        while time.monotonic() < deadline:
            startup.poll_owned(child)
            if watch.select(min(0.05, max(0, deadline - time.monotonic()))):
                chunk = os.read(fd, 4096)
                require(bool(chunk), "startup-trace-eof")
                startup.append(chunk)
                if re.search(END, startup.trace):
                    startup.verify(child, owner, scope)
                    return
    raise ValueError("startup-store-timeout")


def compose_exact_actor(scope, child, profile, output, *, reader, renderer_probe, **bindings):
    """Bind the reviewed native actor to the already started private worker."""
    require(profile == Path("/state/profile"), "broker-profile")
    actor = NativeSaveActor(scope, 16, output, **bindings)

    def renderer():
        require(actor.owner_probe() == scope, "broker-renderer-owner")
        reader["probe_tools"](profile / "automation-read.json", scope.pid)
        require(renderer_probe(scope) is True and actor.owner_probe() == scope,
                "broker-renderer-owner")
        return {"scope": scope, "rendererReady": True, "discoveryBound": True}

    return NativeExportBroker(scope, child, actor, renderer)


class NativeExportBroker:
    """Keep startup, authenticated renderer, route and collection evidence separate."""

    def __init__(self, scope, child, actor, renderer, inspect_trace=capture_startup):
        require(scope.commit == F58 and child.pid == scope.pid
                and actor.scope == scope, "broker-owner-binding")
        self.scope, self.child, self.actor = scope, child, actor
        self.renderer = renderer
        self.inspect_trace = inspect_trace
        self.startup = Startup()
        self.renderer_ready = False
        self.route_ready = False
        self.collected = False

    def owner_probe(self):
        return self.actor.owner_probe()

    def navigate_backup_settings(self):
        require(not self.startup.store_opened, "broker-startup-once")
        self.inspect_trace(self.child, self.owner_probe, self.scope, self.startup)
        require(self.startup.store_opened, "startup-store-trace")
        self.startup.poll_owned(self.child)
        observed = self.renderer()
        require(observed == {"scope": self.scope, "rendererReady": True,
                             "discoveryBound": True}, "broker-renderer")
        self.renderer_ready = True
        reply = self.actor.navigate_backup_settings()
        require(reply.get("scope") == self.scope and all(reply.get(key) == value for key, value in {
            "status": "complete", "destination": "settings", "settingsCategory": "library",
            "settingsTarget": "backup-settings",
        }.items()), "broker-route")
        self.route_ready = True
        return reply

    def observe_create_readiness(self):
        require(self.route_ready, "broker-route")
        self.startup.poll_owned(self.child)
        return self.actor.observe_create_readiness()

    def start_create(self, arguments):
        require(self.route_ready, "broker-route")
        self.startup.poll_owned(self.child)
        return self.actor.start_create(arguments)

    def observe_save_dialog(self):
        return self.actor.observe_save_dialog()

    def prepare_owned_save(self, handle, destination):
        self.startup.poll_owned(self.child)
        return self.actor.prepare_owned_save(handle, destination)

    def accept_owned_save(self, handle, destination, identity):
        self.startup.poll_owned(self.child)
        return self.actor.accept_owned_save(handle, destination, identity)

    def create_reply(self):
        return self.actor.create_reply()

    def get_backup_job(self, job):
        self.startup.poll_owned(self.child)
        return self.actor.get_backup_job(job)

    def collect(self):
        require(not self.collected, "broker-collect-once")
        self.collected = True
        status = self.child.poll()  # Observe before collector can send any signal.
        if status is not None:
            self.startup.exit_before_cleanup = status
        evidence = self.actor.collect()
        return {**evidence, "preCleanupExitStatus": self.startup.exit_before_cleanup,
                "storeOpened": self.startup.store_opened, "rendererReady": self.renderer_ready,
                "routeReady": self.route_ready}
