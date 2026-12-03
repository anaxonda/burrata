"""Held Linux/GitHub adapters. Only the separately routed entry point uses them."""
from contextlib import contextmanager
from hashlib import sha256
from pathlib import Path
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import time
from urllib.error import HTTPError
from urllib.parse import urlsplit
from urllib.request import HTTPRedirectHandler, ProxyHandler, Request, build_opener
from uuid import uuid4

from staging import ARCHIVES

REPO = "anaxonda/burrata"
API = f"https://api.github.com/repos/{REPO}/actions/artifacts"
SYSTEM_PATH = "/usr/sbin:/usr/bin:/sbin:/bin"
CGROUP_ROOT = Path("/sys/fs/cgroup")
PACKAGE = "burrata"
RUNTIME_PACKAGES = ("weston", "dbus-x11", "libglib2.0-bin", "pulseaudio",
                    "pulseaudio-utils", "libasound2-plugins")
APT_RESOLUTION_FIELDS = ("Pre-Depends", "Depends", "Recommends", "Conflicts", "Breaks", "Replaces", "Provides")

ARTIFACT_IDS = {pin.artifact for pin in ARCHIVES.values()}


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


@contextmanager
def operation_deadline(budget, *, maximum=15):
    """Interrupt blocking transport operations while preserving teardown reserve."""
    seconds = min(budget(), maximum)
    if seconds <= 0 or signal.getitimer(signal.ITIMER_REAL) != (0.0, 0.0):
        raise TimeoutError("transport deadline unavailable")

    def expired(_signum, _frame):
        raise TimeoutError("transport operation exceeded budget")

    prior = signal.signal(signal.SIGALRM, expired)
    try:
        signal.setitimer(signal.ITIMER_REAL, seconds)
        yield seconds
        budget()
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, prior)


class Actions:
    def __init__(self, token, budget, opener=None):
        if not token or any(char.isspace() for char in token):
            raise ValueError("missing Actions read credential")
        self.token, self.budget = token, budget
        self.opener = opener or build_opener(ProxyHandler({}), NoRedirect())

    def request(self, url, *, authenticated):
        parsed = urlsplit(url)
        if authenticated and (parsed.scheme, parsed.netloc) != ("https", "api.github.com"):
            raise ValueError("authenticated request outside Actions origin")
        headers = {"Accept": "application/vnd.github+json"}
        if authenticated:
            headers["Authorization"] = f"Bearer {self.token}"
        response = None
        try:
            with operation_deadline(self.budget) as timeout:
                response = self.opener.open(Request(url, headers=headers), timeout=timeout)
            return response
        except BaseException:
            if response is not None:
                response.close()
            raise

    def endpoint(self, artifact):
        if type(artifact) is not int or artifact not in ARTIFACT_IDS:
            raise ValueError("artifact outside exact input set")
        return f"{API}/{artifact}"

    def metadata(self, artifact):
        return self.json(self.endpoint(artifact))

    def json(self, url, *, limit=16_384):
        with self.request(url, authenticated=True) as response:
            with operation_deadline(self.budget):
                data = response.read(limit + 1)
        if len(data) > limit:
            raise ValueError("artifact metadata too large")
        return json.loads(data)

    @contextmanager
    def stream(self, artifact):
        try:
            response = self.request(self.endpoint(artifact) + "/zip", authenticated=True)
        except HTTPError as error:
            with error:
                if error.code != 302:
                    raise
                target = error.headers.get("Location", "")
            parsed = urlsplit(target)
            hostname = parsed.hostname or ""
            if (parsed.scheme != "https" or parsed.username or parsed.password or parsed.port not in (None, 443)
                    or not hostname.endswith((".blob.core.windows.net", ".actions.githubusercontent.com"))):
                raise ValueError("unexpected artifact redirect")
            response = self.request(target, authenticated=False)
        with response:
            yield BudgetedReader(response, self.budget)


class BudgetedReader:
    def __init__(self, stream, budget):
        self.stream, self.budget = stream, budget

    def read(self, count):
        with operation_deadline(self.budget):
            return self.stream.read1(count)


class AptDebLease:
    def __init__(self, ports, installer):
        self.ports, self.installer = ports, installer
        self.attempted = False
        self.expected_tuple = None
        self.command_settled = False
        self.evidence = {"eligibility": "not-checked", "simulationExitCode": None,
                         "installOutcome": "not-run", "installExitCode": None}

    def query(self, *args, teardown=False):
        return self.ports.command("dpkg-query", *args, teardown=teardown)

    def status(self, *, teardown=False):
        result = self.query("-W", "-f=${db:Status-Abbrev}\t${Package}\t${Version}\t${Architecture}", PACKAGE, teardown=teardown)
        if result.returncode == 1 and not result.stdout and b"no packages found matching" in result.stderr:
            return None
        return checked(result).decode().split("\t")

    def install_and_verify_tuple(self):
        if self.status() is not None:
            self.evidence["eligibility"] = "package-preexisting"
            raise ValueError("package pre-existed")
        fields = []
        for name in ("Package", "Version", "Architecture", "Installed-Size"):
            fields.append(checked(self.ports.command("dpkg-deb", "-f", str(self.installer), name)).decode().strip())
        package, version, arch, kib = fields
        if package != PACKAGE or not version or arch != "amd64" or not re.fullmatch(r"[0-9]{1,10}", kib):
            self.evidence["eligibility"] = "invalid-deb-identity"
            raise ValueError("unexpected DEB identity")
        installed = int(kib) * 1024
        if not 0 < installed <= 2 * 1024**3 or shutil.disk_usage("/").free < installed + 1024**3:
            self.evidence["eligibility"] = "insufficient-space"
            raise ValueError("install space unavailable")
        if self.ports.check_budget() < 96:
            self.evidence["eligibility"] = "insufficient-budget"
            raise TimeoutError("insufficient install budget")
        installer = str(self.installer.resolve())
        try:
            plan = self.ports.command("apt-get", "--simulate", "--no-remove", "install", "-y", installer, timeout=15)
        except subprocess.TimeoutExpired:
            self.evidence["eligibility"] = "apt-simulation-timeout"
            raise
        self.evidence["simulationExitCode"] = plan.returncode
        if plan.returncode:
            self.evidence["eligibility"] = "apt-simulation-failed"
            checked(plan)
        if any(line.startswith(b"Remv ") for line in plan.stdout.splitlines()):
            self.evidence["eligibility"] = "apt-plan-removes-packages"
            raise ValueError("APT plan removes packages")
        if self.ports.check_budget() < 76:
            self.evidence["eligibility"] = "insufficient-budget"
            raise TimeoutError("insufficient install budget")
        self.evidence["eligibility"] = "eligible"
        self.expected_tuple = [package, version, arch]
        self.attempted = True
        try:
            result = self.ports.command("sudo", "-n", "timeout", "--kill-after=5s", "65s",
                                        "apt-get", "--no-remove", "install", "-y", installer, timeout=75)
        except subprocess.TimeoutExpired:
            self.evidence["installOutcome"] = "timeout"
            raise
        self.evidence["installExitCode"] = result.returncode
        self.command_settled = result.returncode not in (124, 137) and result.returncode >= 0
        self.evidence["installOutcome"] = ("exited" if self.command_settled else
                                           "timeout" if result.returncode in (124, 137) else "signalled")
        checked(result)
        if self.status() != ["ii ", package, version, arch]:
            raise ValueError("installed tuple mismatch")
        files = checked(self.query("-L", PACKAGE)).decode().splitlines()
        if files.count("/usr/bin/burrata") != 1 or not Path("/usr/bin/burrata").is_file():
            raise ValueError("package-owned ELF missing")
        return Path("/usr/bin/burrata")

    def remove_and_verify_absent(self):
        if not self.attempted:
            return True
        if not self.command_settled:
            return False
        found = self.status(teardown=True)
        if found is None:
            return True
        if len(found) != 4 or found[1:] != self.expected_tuple:
            return False
        if self.ports.check_budget(teardown=True) < 31:
            return False
        checked(self.ports.command("sudo", "-n", "timeout", "--kill-after=5s", "20s",
                                   "dpkg", "--purge", PACKAGE, timeout=30, teardown=True))
        return self.status(teardown=True) is None


def checked(result):
    if result.returncode:
        raise RuntimeError("runner operation failed")
    return result.stdout


class SystemdScope:
    def __init__(self, ports, root, label):
        self.ports, self.root, self.label = ports, root, label
        self.unit = f"burrata-startup-{uuid4().hex}.service"
        self.attempted = False
        self.cgroup = None
        self.cgroup_inode = None

    def unit_state(self):
        data = checked(self.ports.command("systemctl", "--user", "show", self.unit,
                                         "-p", "ActiveState", "-p", "ControlGroup", "-p", "MainPID", teardown=True))
        return dict(line.split("=", 1) for line in data.decode().splitlines())

    def bind(self, state):
        path = state.get("ControlGroup", "")
        if not path.startswith("/") or Path(path).name != self.unit or ".." in Path(path).parts:
            raise ValueError("unexpected systemd control group")
        cgroup = CGROUP_ROOT / path.lstrip("/")
        pid = state.get("MainPID", "")
        if (not re.fullmatch(r"[1-9][0-9]*", pid)
                or f"0::{path}" not in Path(f"/proc/{pid}/cgroup").read_text().splitlines()
                or not cgroup.resolve().is_relative_to(CGROUP_ROOT.resolve())
                or not populated(cgroup)):
            raise ValueError("scope containment unavailable")
        self.cgroup_inode = cgroup.stat().st_ino
        self.cgroup = cgroup

    def run(self, executable, *, native_phases):
        if native_phases:
            raise ValueError("native follow-up disabled")
        self.attempted = True
        checked(self.ports.command(
            "systemd-run", "--user", "--quiet", "--unit", self.unit, "-p", "Type=exec",
            "-p", "KillMode=control-group", "-p", "RemainAfterExit=yes", "-p", "TimeoutStopSec=5s", "-p", "RuntimeMaxSec=55s",
            "-p", "StandardOutput=null", "-p", "StandardError=null", "-p", "NoNewPrivileges=yes",
            "/usr/bin/env", "-i", f"PATH={SYSTEM_PATH}", "LANG=C.UTF-8",
            sys.executable, "-B", str(Path(__file__).with_name("worker.py").resolve()),
            str(self.root), self.label, str(executable), str(self.ports.harness),
        ))
        self.bind(self.unit_state())
        (self.root / "go").touch(exist_ok=False)
        result = self.root / "result.json"
        while not result.exists():
            self.ports.check_budget()
            if not populated(self.cgroup) and not result.exists():
                raise RuntimeError("worker stopped before receipt")
            time.sleep(0.05)
        with result.open("rb") as stream:
            payload = stream.read(16_385)
        if len(payload) > 16_384:
            raise ValueError("worker result too large")
        return json.loads(payload)

    def close_and_verify_empty(self):
        if not self.attempted:
            return True
        self.ports.command("systemctl", "--user", "stop", self.unit, timeout=9, teardown=True)
        state = self.unit_state()
        if self.cgroup is None or state.get("ActiveState") not in ("inactive", "failed"):
            return False
        if state.get("ControlGroup") not in ("", "/" + str(self.cgroup.relative_to(CGROUP_ROOT))):
            return False
        try:
            return self.cgroup.stat().st_ino == self.cgroup_inode and not populated(self.cgroup)
        except FileNotFoundError:
            return not self.cgroup.exists()


def populated(cgroup):
    events = dict(line.split() for line in (cgroup / "cgroup.events").read_text().splitlines())
    if events.get("populated") not in ("0", "1"):
        raise ValueError("unreadable cgroup population")
    return events["populated"] == "1"


class GitHubPorts:
    def __init__(self, *, token, harness, image, version, manager_env, job_started_epoch):
        self.harness, self.image, self.version = harness.resolve(), image, version
        self.manager_env = manager_env
        elapsed = time.time() - job_started_epoch
        if not 0 <= elapsed < 540:
            raise TimeoutError("workflow setup exceeded work budget")
        self.started = time.monotonic() - elapsed
        self.actions = Actions(token, self.check_budget)

    def check_budget(self, teardown=False):
        remaining = (600 if teardown else 540) - (time.monotonic() - self.started)
        if remaining <= 0:
            raise TimeoutError("runner budget exhausted")
        return remaining

    def command(self, *command, timeout=10, teardown=False):
        env = {"PATH": SYSTEM_PATH, "LANG": "C.UTF-8", "LC_ALL": "C.UTF-8", "HOME": self.manager_env["HOME"]}
        if command[0] in ("systemctl", "systemd-run"):
            env.update({key: self.manager_env[key] for key in ("XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS")
                        if key in self.manager_env})
        return subprocess.run(command, env=env, stdin=subprocess.DEVNULL, capture_output=True,
                              timeout=min(timeout, self.check_budget(teardown)))

    def preflight(self, root):
        if (os.geteuid() == 0 or not (CGROUP_ROOT / "cgroup.controllers").is_file()
                or shutil.disk_usage(root).free < 6 * 1024**3
                or shutil.disk_usage("/").free < 6 * 1024**3):
            raise ValueError("disposable runner prerequisites unavailable")
        for tool in ("weston", "pulseaudio", "pactl", "dbus-run-session", "dpkg", "dpkg-deb", "apt-get", "sudo"):
            if shutil.which(tool, path=SYSTEM_PATH) is None:
                raise ValueError("runner dependency unavailable")
        for package in RUNTIME_PACKAGES:
            status = checked(self.command("dpkg-query", "-W", "-f=${db:Status-Abbrev}", package))
            if status != b"ii ":
                raise ValueError("private runtime prerequisite not installed")
        checked(self.command("systemctl", "--user", "show-environment"))
        return self.image, self.version

    def metadata(self, artifact):
        return self.actions.metadata(artifact)

    def stream(self, artifact):
        return self.actions.stream(artifact)

    def prerequisite_digest(self, installer):
        fields = []
        for field in APT_RESOLUTION_FIELDS:
            value = checked(self.command("dpkg-deb", "-f", str(installer), field))
            fields.append(b" ".join(value.split()))
        return sha256(b"\0".join(fields)).hexdigest()

    def installed_dependency_digest(self):
        inventory = checked(self.command(
            "dpkg-query", "-W", "-f=${db:Status-Abbrev}\t${Package}\t${Architecture}\t${Version}\n"))
        rows = [line for line in inventory.splitlines() if line.startswith(b"ii \t")
                and line.split(b"\t", 2)[1] != PACKAGE.encode()]
        if not rows:
            raise ValueError("installed dependency inventory unavailable")
        return sha256(b"\n".join(sorted(rows))).hexdigest()

    def installed_runtime_versions(self):
        packages = (*RUNTIME_PACKAGES, "libwebkit2gtk-4.1-0", "libgtk-3-0")
        versions = {}
        for name in packages:
            raw = checked(self.command("dpkg-query", "-W", "-f=${db:Status-Abbrev}\t${Version}", name))
            status, version = raw.decode("ascii").split("\t")
            if status != "ii " or not re.fullmatch(r"[A-Za-z0-9.+:~_-]{1,96}", version):
                raise ValueError("installed runtime version unavailable")
            versions[name] = version
        return versions

    def package_lease(self, installer):
        return AptDebLease(self, installer)

    def sample_scope(self, root, ordinal, label):
        return SystemdScope(self, root, label)
