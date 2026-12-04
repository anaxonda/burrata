"""Owned installed-DEB bootstrap with the stock Jammy Xvfb/DBus launch path."""
import json
import os
from pathlib import Path
import re
import select
import signal
import stat
import subprocess
import sys
import time

from ctypes import CDLL, get_errno
from observe import load_driver
from owned_session import OwnedSession
from payload_tree import verify
from startup_diagnostic import run_startup

SMOKE_SHA = "e32f15667f73d970e929d11abc1ec38302c6566b85fd9637b9fbd0602c9e443c"
COMMON_SHA = "d3631f5fb992937ee4086f8240a8c1d5480e7141e18f5d64b222371ee1416520"
MCP_SHA = "53c6d96f44aa994e4e7d35121614d3567358a5957db24021e145188253cf9905"
INPUT = Path("/input")
STATE = Path("/state")
MUSIC = Path("/fixture/downloads")
APP_DATA = STATE / "data/org.burrata.discovery"
DISCOVERY = APP_DATA / "automation-read.json"


def scope_path(proc):
    paths = [row[3:] for row in (proc / "cgroup").read_text().splitlines() if row.startswith("0::")]
    if len(paths) != 1:
        raise ValueError("Unified private scope required")
    return paths[0]


def process_identity(proc):
    fields = (proc / "stat").read_text().rsplit(") ", 1)[1].split()
    return int(fields[1]), int(fields[19])


def owner_candidate(pid, app, cgroup, launcher, *, proc_root=Path("/proc")):
    node = proc_root / str(pid)
    if (node.joinpath("exe").resolve(strict=True) != app or scope_path(node) != cgroup
            or not node.joinpath("ns/net").samefile(proc_root / "self/ns/net")):
        return None
    parent, ticks = process_identity(node)
    seen = {pid}
    for _ in range(12):
        if parent == launcher:
            return pid, ticks
        if parent <= 1 or parent in seen:
            return None
        seen.add(parent)
        parent, _ = process_identity(proc_root / str(parent))
    return None


def network_is_private():
    rows = Path("/proc/net/dev").read_text().splitlines()[2:]
    return {row.split(":", 1)[0].strip() for row in rows} == {"lo"}


def admit_scope(unit, common):
    if (not re.fullmatch(r"burrata-deb-(probe|startup)-[a-f0-9-]{36}\.service", unit)
            or scope_path(Path("/proc/self")) != f"/system.slice/{unit}"
            or os.geteuid() == 0 or not network_is_private()
            or set(os.environ) & {"GH_TOKEN", "GITHUB_TOKEN", "ACTIONS_RUNTIME_TOKEN",
                                  "DISPLAY", "WAYLAND_DISPLAY", "DBUS_SESSION_BUS_ADDRESS", "PULSE_SERVER"}):
        raise ValueError("Private installed scope admission")
    common.verify_mount("/input")
    common.verify_mount("/fixture")
    common.verify_read_only(MUSIC / "zulu-present.wav")
    with (STATE / (unit + ".entered")).open("x") as target:
        target.write(unit + "\n")


def require_read_only_file(path):
    if not path.is_absolute() or path.resolve(strict=True) != path:
        raise ValueError("Noncanonical DEB mount member")
    fd = os.open(path, os.O_RDONLY | os.O_CLOEXEC | os.O_NOFOLLOW | os.O_NONBLOCK)
    try:
        if not stat.S_ISREG(os.fstat(fd).st_mode):
            raise ValueError("Nonregular DEB mount member")
        if not os.fstatvfs(fd).f_flag & os.ST_RDONLY:
            raise ValueError("Writable DEB mount member")
    finally:
        os.close(fd)


def probe_member_mounts():
    system_file = Path("/usr/bin/true")
    system_stat = system_file.stat()
    if system_stat.st_uid != 0 or system_stat.st_mode & (stat.S_IWGRP | stat.S_IWOTH):
        raise ValueError("Invalid stock system mount control")
    require_read_only_file(system_file)
    require_read_only_file(INPUT / "mount-control")
    writable = STATE / "mount-control"
    try:
        require_read_only_file(writable)
    except ValueError as error:
        if str(error) != "Writable DEB mount member":
            raise
    else:
        raise ValueError("Writable DEB mount control was admitted")
    with writable.open("ab") as target:
        target.write(b"probe\n")


def matches_live_app(epoch, scope, app):
    pid, ticks = epoch
    proc = Path(f"/proc/{pid}")
    return (process_identity(proc)[1] == ticks and scope_path(proc) == scope
            and scope_path(Path("/proc/self")) == scope
            and proc.joinpath("exe").resolve(strict=True) == app
            and proc.joinpath("ns/net").samefile("/proc/self/ns/net"))


def pin_live_app(epoch, scope, app):
    if not matches_live_app(epoch, scope, app):
        raise ValueError("Private app identity before pidfd")
    fd = os.pidfd_open(epoch[0])
    try:
        if not matches_live_app(epoch, scope, app):
            raise ValueError("Private app identity after pidfd")
        return fd
    except BaseException:
        os.close(fd)
        raise


def collect_attested_descendant(epoch, scope, app, fd):
    """Wait on the live-attested handle, even if the process has since exited."""
    if epoch is None:
        return True
    pid, _ = epoch
    proc = Path(f"/proc/{pid}")
    if not proc.exists():
        return True
    if fd is None:
        return False
    try:
        poller = select.poll()
        poller.register(fd, select.POLLIN)
        if not poller.poll(0):
            if not matches_live_app(epoch, scope, app):
                return False
            signal.pidfd_send_signal(fd, signal.SIGTERM)
        if not poller.poll(1500):
            return False
        try:
            reaped = os.waitid(os.P_PIDFD, fd, os.WEXITED | os.WNOHANG)
        except ChildProcessError:
            # A remaining non-child must disappear independently.
            pass
        else:
            if reaped is not None and reaped.si_pid != pid:
                return False
    except (OSError, ValueError, IndexError):
        return not proc.exists()
    deadline = time.monotonic() + .5
    while proc.exists() and time.monotonic() < deadline:
        time.sleep(.025)
    return not proc.exists()


def probe_pidfd():
    # Signal zero checks handle support and permission without delivering a signal.
    fd = os.pidfd_open(os.getpid())
    try:
        signal.pidfd_send_signal(fd, 0)
        watcher = select.poll()
        watcher.register(fd, select.POLLIN)
        if watcher.poll(0):
            raise ValueError("Unexpected readiness of live private probe pidfd")
    finally:
        os.close(fd)


def enable_private_subreaper():
    # Linux PR_SET_CHILD_SUBREAPER, scoped to the private diagnostic Python process.
    if not hasattr(os, "P_PIDFD"):
        raise ValueError("PID-bound reap support unavailable")
    if CDLL(None, use_errno=True).prctl(36, 1, 0, 0, 0) != 0:
        raise OSError(get_errno(), "Private subreaper admission")


def probe_adopted_reap():
    # The short-lived wrapper exits first. Its inert descendant must be adopted here.
    wrapper = subprocess.run([sys.executable, "-I", "-S", "-c", """
import os
pid = os.fork()
if pid == 0:
    os._exit(73)
print(pid, flush=True)
"""], stdout=subprocess.PIPE, stdin=subprocess.DEVNULL, timeout=2, check=True)
    raw = wrapper.stdout.strip()
    if not raw.isdigit() or len(raw) > 10:
        raise ValueError("Invalid adopted pidfd probe ID")
    pid = int(raw)
    proc = Path(f"/proc/{pid}")
    parent, ticks = process_identity(proc)
    scope = scope_path(Path("/proc/self"))
    if parent != os.getpid() or scope_path(proc) != scope:
        raise ValueError("Private pidfd probe was not adopted")
    fd = os.pidfd_open(pid)
    try:
        if process_identity(proc) != (parent, ticks) or scope_path(proc) != scope:
            raise ValueError("Private pidfd probe identity changed")
        watcher = select.poll()
        watcher.register(fd, select.POLLIN)
        if not watcher.poll(1000):
            raise ValueError("Private pidfd probe did not exit")
        event = os.waitid(os.P_PIDFD, fd, os.WEXITED | os.WNOHANG)
        if event is None or event.si_pid != pid or event.si_code != os.CLD_EXITED \
                or event.si_status != 73 or proc.exists():
            raise ValueError("Private pidfd probe was not reaped")
    finally:
        os.close(fd)


def probe_dependencies():
    names = ("libwebkit2gtk-4.1-0", "libgtk-3-0", "libasound2",
             "gstreamer1.0-plugins-good", "gstreamer1.0-plugins-bad", "gstreamer1.0-libav")
    query = subprocess.run(
        ["/usr/bin/dpkg-query", "-W", "-f=${db:Status-Status}\n", *names],
        capture_output=True, text=True, timeout=4,
    )
    if query.returncode != 0 or query.stdout.splitlines() != ["installed"] * len(names):
        raise ValueError("Required pre-existing DEB runtime dependencies unavailable")
    for name in ("pactl", "xauth", "dpkg-deb", "xdpyinfo", "dbus-send", "dbus-daemon", "Xvfb"):
        if not os.access(f"/usr/bin/{name}", os.X_OK):
            raise ValueError("Required pre-existing DEB host helper unavailable")


def probe_launcher(common, stock, unit):
    common.verify_mount("/pkg")
    inert = Path("/pkg/probe.py")
    require_read_only_file(inert)
    private = STATE / "wrapper-probe"
    private.mkdir(mode=0o700)
    home = private / "home"
    home.mkdir(mode=0o700)
    (home / "tmp").mkdir(mode=0o700)
    env = stock.platform_environment(home, private / "app-data")
    env["GDK_BACKEND"] = "x11"
    audio = app = None
    try:
        audio = stock.start_linux_audio(env, private)
        app = stock.launch_app(inert, env, private)
        deadline = time.monotonic() + 8
        marker = private / "ready"
        scope = f"/system.slice/{unit}"
        targets = [Path("/usr/bin/Xvfb").resolve(strict=True), Path("/usr/bin/dbus-daemon").resolve(strict=True)]
        while app.poll() is None and time.monotonic() < deadline:
            if marker.is_file() and not marker.is_symlink():
                raw = marker.read_text().strip()
                if not re.fullmatch(r"[1-9][0-9]{0,9}", raw):
                    raise ValueError("Invalid inert wrapper probe result")
                inert_exe = Path(sys.executable).resolve(strict=True)
                if not owner_candidate(int(raw), inert_exe, scope, app.pid):
                    raise ValueError("Inert bind executable ownership")
                for executable in targets:
                    found = []
                    for proc in Path("/proc").iterdir():
                        if proc.name.isdecimal():
                            try:
                                if owner_candidate(int(proc.name), executable, scope, app.pid):
                                    found.append(proc.name)
                            except (OSError, ValueError, IndexError):
                                pass
                    if len(found) != 1:
                        raise ValueError("Ambiguous stock wrapper process")
                return
            time.sleep(.05)
        raise ValueError("Stock wrapper readiness probe refused")
    finally:
        try:
            stock.stop_process(app, private)
        finally:
            stock.stop_process(audio, private)


class ExtractedSession(OwnedSession):
    def __init__(self, config, installed, stock, common, mcp):
        super().__init__({}, config["provenance"], {}, common, mcp, None)
        self.stock = stock
        self.app = Path(installed["app"])
        self.console = Path(installed["console"])
        self.installed = installed
        self.epoch = None
        self.app_pidfd = None
        self.scope = scope_path(Path("/proc/self"))
        self.managed = []
        self.discovery = None

    def start(self):
        home = STATE / "home"
        env = self.stock.platform_environment(home, APP_DATA)
        env.update(XDG_RUNTIME_DIR="/state/runtime", XDG_STATE_HOME="/state/state",
                   BURRATA_ISOLATED_MUSIC_ROOT=str(MUSIC), BURRATA_READINESS_DIAGNOSTIC="1",
                   GDK_BACKEND="x11")
        for name, digest in self.installed["paths"].items():
            path = Path(name)
            require_read_only_file(path)
            self.common.verify_pins({path: digest})
        if DISCOVERY.exists() or DISCOVERY.is_symlink():
            raise ValueError("Stale read endpoint")
        self.managed.append(self.stock.start_linux_audio(env, STATE))
        self.child = self.stock.launch_app(self.app, env, STATE)
        self.managed.append(self.child)
        deadline = time.monotonic() + 25
        while self.child.poll() is None and time.monotonic() < deadline:
            if DISCOVERY.exists():
                self.port, self.token = self.common.read_discovery(DISCOVERY)
                choices = self.candidates()
                if len(choices) == 1:
                    self.epoch = choices[0]
                    self.discovery = DISCOVERY.stat()
                    if self.owns_session():
                        self.app_pidfd = pin_live_app(self.epoch, self.scope, self.app)
                        break
            time.sleep(.05)
        else:
            raise ValueError("Installed app discovery and ownership timeout")
        self.client = self.stack.enter_context(self.mcp.session(
            [str(self.console)], env, DISCOVERY, "read", self.common.stop,
            read_tools={"get_track", "get_app_status", "inspect_playback_layout"},
        ))
        self.admitted = True

    def candidates(self):
        candidates = []
        for proc in Path("/proc").iterdir():
            if not proc.name.isdecimal():
                continue
            pid = int(proc.name)
            try:
                identity = owner_candidate(pid, self.app, self.scope, self.child.pid)
                if identity and self.common.owned_listener(pid, self.port):
                    candidates.append(identity)
            except (OSError, ValueError):
                continue
        return candidates

    def owns_session(self):
        if self.epoch is None or self.child is None or self.child.poll() is not None:
            return False
        try:
            return (self.candidates() == [self.epoch]
                    and os.path.samestat(self.discovery, DISCOVERY.stat())
                    and self.common.read_discovery(DISCOVERY) == (self.port, self.token))
        except (OSError, ValueError, AssertionError):
            return False

    def owned_startup_candidates(self):
        # The alternate installed smoke chain has no independently admitted AX collector.
        return [], False

    def close(self):
        try:
            self.stack.close()
        finally:
            try:
                for child in reversed(self.managed):
                    self.stock.stop_process(child, STATE)
                app_pid_gone = collect_attested_descendant(self.epoch, self.scope, self.app, self.app_pidfd)
            finally:
                if self.app_pidfd is not None:
                    os.close(self.app_pidfd)
                    self.app_pidfd = None
        return {"collected": bool(self.child and app_pid_gone and all(child.poll() is not None for child in self.managed))}


def main(action, unit):
    common = load_driver(INPUT / "bootstrap-primitives.py", COMMON_SHA)
    admit_scope(unit, common)
    if action == "probe":
        probe_member_mounts()
        probe_dependencies()
        probe_pidfd()
        enable_private_subreaper()
        probe_adopted_reap()
        for name in ("dbus-run-session", "xvfb-run", "pulseaudio"):
            if not os.access(f"/usr/bin/{name}", os.X_OK):
                raise ValueError("Installed smoke runtime dependency")
        CDLL("libwebkit2gtk-4.1.so.0")
        stock = load_driver(INPUT / "scripts/release/smoke-installed.py", SMOKE_SHA)
        probe_launcher(common, stock, unit)
        return
    if action != "observe":
        raise ValueError("Unknown DEB runtime phase")
    config = json.loads((INPUT / "deb-config.json").read_bytes())
    paths = json.loads((INPUT / "deb-payload.json").read_bytes())
    common.verify_mount("/pkg")
    verify(Path("/pkg"), INPUT / "payload-tree.json", paths["treeSha256"])
    stock = load_driver(INPUT / "scripts/release/smoke-installed.py", SMOKE_SHA)
    mcp = load_driver(INPUT / "mcp-client.py", MCP_SHA)
    enable_private_subreaper()
    report = run_startup(ExtractedSession(config, paths, stock, common, mcp), None, config["provenance"])
    print(json.dumps(report, sort_keys=True))


if __name__ == "__main__":
    main(*sys.argv[1:])
