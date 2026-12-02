"""Held route segment for a future hosted native package smoke."""

import hashlib
import http.client
import json
import math
import os
from pathlib import Path
import re
import runpy
import shutil
import sqlite3
import stat
import subprocess
import sys
import tempfile
import uuid
from urllib.parse import urlsplit
import zipfile
from contextlib import closing
import time

ROUTE = {"view": "settings", "settingsCategory": "library", "settingsTarget": "backup-settings"}
STATES = {"pending", "rendered", "loadFailed", "unavailable"}
TOOL = "inspect_backup_settings_content"


def marker(value):
    if (type(value) is not dict or value.keys() != {"kind", "version", "state"}
            or value["kind"] != "backupSettingsContent"
            or type(value["version"]) is not int or value["version"] != 1
            or type(value["state"]) is not str or value["state"] not in STATES):
        raise ValueError("backup-marker-shape")
    return value


def probe(private_automation, read_discovery, control_discovery, *, clock=time.monotonic, sleep=time.sleep):
    """Use preverified owner-bound discovery and an already interactive app."""
    before = marker(private_automation(read_discovery, TOOL, {}, 6))
    if before["state"] != "unavailable":
        raise ValueError("backup-smoke-started-on-target")
    route = private_automation(control_discovery, "navigate_ui", dict(ROUTE), 17)
    if type(route) is not dict or not all(
        route.get(key) == value for key, value in {
            "status": "complete", "destination": "settings",
            "settingsCategory": "library", "settingsTarget": "backup-settings",
        }.items()
    ):
        raise ValueError("backup-route-receipt")
    start = clock()
    deadline = start + 12
    after = None
    while (remaining := deadline - clock()) > 0:
        try:
            sample = marker(private_automation(read_discovery, TOOL, {}, min(6, remaining)))
        except TimeoutError:
            if clock() >= deadline:
                break
            raise
        if clock() > deadline:
            break
        after = sample
        if after["state"] in {"rendered", "loadFailed"}:
            break
        sleep(max(0, min(0.25, deadline - clock())))
    return {
        "offRouteContentState": before["state"], "routeStatus": "complete",
        "onRouteMarker": after, "elapsedMs": round((clock() - start) * 1000),
        "status": ("passed" if after and after["state"] == "rendered" else
                   "failed" if after and after["state"] == "loadFailed" else "inconclusive"),
    }


PACKAGE = "6b599430345836d69d073788e7c5b61e051fe5d5"
PRODUCER_RUN = "46920038817"
ARTIFACT_NAME = f"native-playback-deb-{PACKAGE}"
MAX_ARCHIVE = 1024**3


def require(condition, stage):
    if not condition:
        raise ValueError(stage)


def sha(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def validate_source(run, artifact, source_run, artifact_id):
    require(run.get("id") == source_run and run.get("head_sha") == PACKAGE
            and run.get("path") == ".github/workflows/release.yml"
            and run.get("event") == "workflow_dispatch" and run.get("run_attempt") == 1
            and run.get("status") == "completed" and run.get("conclusion") == "success",
            "release-producer-pin")
    require(artifact.get("id") == artifact_id and artifact.get("expired") is False
            and artifact.get("name") == ARTIFACT_NAME
            and (artifact.get("workflow_run") or {}).get("id") == source_run
            and re.fullmatch(r"sha256:[0-9a-f]{64}", artifact.get("digest") or ""),
            "release-artifact-pin")
    require(type(artifact.get("size_in_bytes")) is int
            and 0 < artifact["size_in_bytes"] <= MAX_ARCHIVE, "release-artifact-size")


def extract_deb(archive, destination):
    with zipfile.ZipFile(archive) as bundle:
        members = [row for row in bundle.infolist() if row.filename.endswith(".deb")]
        require(len(members) == 1, "deb-member-count")
        member = members[0]
        require(not member.is_dir() and 0 < member.file_size <= MAX_ARCHIVE
                and not stat.S_ISLNK(member.external_attr >> 16), "deb-member")
        with bundle.open(member) as source, destination.open("xb") as output:
            shutil.copyfileobj(source, output)
    return sha(destination)


def prepare(destination, source_run, artifact_id, expected):
    prefix = "repos/anaxonda/burrata/actions/"
    def api(path):
        return ["gh", "api", prefix + path]

    producer = json.loads(subprocess.check_output(api(f"runs/{source_run}"), timeout=30))
    artifact = json.loads(subprocess.check_output(api(f"artifacts/{artifact_id}"), timeout=30))
    validate_source(producer, artifact, source_run, artifact_id)
    require(artifact["digest"] == f"sha256:{expected}", "archive-review-pin")
    with tempfile.TemporaryDirectory() as directory:
        archive = Path(directory) / "artifact.zip"
        with archive.open("wb") as stream:
            subprocess.run(api(f"artifacts/{artifact_id}/zip"), stdout=stream, check=True, timeout=120)
        require(0 < archive.stat().st_size <= MAX_ARCHIVE
                and sha(archive) == artifact["digest"][7:], "artifact-archive-digest")
        package = extract_deb(archive, destination)
    with destination.with_suffix(".json").open("x", encoding="utf-8") as stream:
        json.dump({"archiveSha256": expected, "packageSha256": package,
                   "artifactRunId": source_run, "artifactId": artifact_id}, stream)


def seed(smoke, app_data):
    db = app_data / "burrata.sqlite"
    require(not db.exists(), "fresh-profile")
    with closing(sqlite3.connect(db)) as store, store:
        store.executescript(smoke["SCHEMA"].read_text(encoding="utf-8"))
        store.execute("INSERT INTO settings(key,value) VALUES(?,?)", (
            "automation.permissions.v1", '{"read":true,"control":true,"manage":false}',
        ))


def discovery(path):
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as stream:
        info = os.fstat(stream.fileno())
        require(stat.S_ISREG(info.st_mode) and info.st_uid == os.getuid()
                and info.st_nlink == 1 and stat.S_IMODE(info.st_mode) == 0o600, "discovery-owner")
        data = stream.read(4097)
    require(0 < len(data) <= 4096, "discovery-size")
    value = json.loads(data)
    url = urlsplit(value["url"])
    require(url.scheme == "http" and url.hostname == "127.0.0.1" and url.port
            and url.path == "/automation" and not (url.username or url.password or url.query or url.fragment)
            and re.fullmatch(r"[A-Za-z0-9_.~-]{16,256}", value["token"]), "discovery-shape")
    return url.port, value["token"]


def group_members(group):
    members = []
    for entry in Path("/proc").iterdir():
        if entry.name.isdecimal():
            try:
                if os.getpgid(int(entry.name)) == group:
                    members.append(entry)
            except ProcessLookupError:
                pass
    return members


def listener_owned(process, app, port):
    if process.poll() is not None:
        return False
    address = f"0100007F:{port:04X}"
    rows = [row.split() for row in Path("/proc/net/tcp").read_text().splitlines()[1:]]
    listening = {f"socket:[{row[9]}]" for row in rows if row[1] == address and row[3] == "0A"}
    if len(listening) != 1:
        return False
    for owner in group_members(process.pid):
        try:
            if (owner / "exe").samefile(app) and any(
                os.readlink(fd) in listening for fd in (owner / "fd").iterdir()
            ):
                return True
        except (FileNotFoundError, PermissionError):
            continue
    return False


def tools(port, token):
    with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=2)) as client:
        client.request("GET", "/automation/tools", headers={"Authorization": "Bearer " + token})
        with client.getresponse() as reply:
            data = reply.read(262145)
            require(reply.status == 200 and len(data) <= 262144, "tool-registry")
    rows = json.loads(data)["tools"]
    return {row["name"]: row for row in rows}


def verified_elf(payload, app):
    member = payload / app.relative_to("/")
    require(member.is_file() and not member.is_symlink() and member.resolve().is_relative_to(payload),
            "deb-executable-member")
    elf = sha(member)
    require(sha(app) == elf, "elf-digest")
    return elf


def private_call(port, token, name, arguments, timeout):
    with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)) as client:
        client.request("POST", "/automation/call", json.dumps({"name": name, "arguments": arguments}),
                       {"Authorization": "Bearer " + token, "Content-Type": "application/json"})
        with client.getresponse() as reply:
            data = reply.read(524289)
            require(reply.status == 200 and len(data) <= 524288, "automation-response")
    value = json.loads(data)
    require(not value.get("isError") and isinstance(value.get("structuredContent"), dict),
            "automation-operation")
    return value["structuredContent"]["result"]


def observe(deb, receipt, root):
    receipt["phase"] = "install"
    smoke = runpy.run_path(str(Path(__file__).with_name("smoke-installed.py")))
    require(sha(deb) == receipt["packageSha256"], "deb-digest")
    home = root / "home"
    (home / "tmp").mkdir(parents=True)
    app_data = root / "appdata" / "org.burrata.discovery"
    app_data.mkdir(parents=True)
    seed(smoke, app_data)
    env = smoke["platform_environment"](home, app_data)
    env = {key: value for key, value in env.items()
           if key in {"PATH", "HOME", "TMPDIR", "TEMP", "TMP", "LANG", "LC_ALL",
                      "BURRATA_MULTI_INSTANCE", "BURRATA_APP_DATA", "XDG_DATA_HOME",
                      "XDG_CONFIG_HOME", "XDG_CACHE_HOME"}}
    env["XDG_RUNTIME_DIR"] = str(root / "runtime")
    Path(env["XDG_RUNTIME_DIR"]).mkdir(mode=0o700)
    payload = root / "deb-payload"
    subprocess.run(["dpkg-deb", "--extract", deb, payload], check=True, timeout=60,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    app, _, _ = smoke["install_linux"](deb, root)
    receipt["executableSha256"] = verified_elf(payload, app)
    read = app_data / "automation-read.json"
    control = app_data / "automation.json"
    smoke["start_linux_audio"](env, root)
    process = smoke["launch_app"](app, env, root)
    smoke["wait_for_app"](process, read, root / "installed-app.stderr.log")
    port, token = discovery(read)
    full_port, full_token = discovery(control)
    require(port == full_port and token != full_token, "credential-separation")

    def owned_endpoint(path):
        require(path in (read, control), "discovery-role")
        pinned = (port, token) if path == read else (full_port, full_token)
        require(discovery(path) == pinned and listener_owned(process, app, port), "owned-loopback")
        return pinned

    def owned_call(path, name, args, timeout):
        return private_call(*owned_endpoint(path), name, args, timeout)

    read_tools = tools(*owned_endpoint(read))
    full_tools = tools(*owned_endpoint(control))
    require(read_tools.get(TOOL, {}).get("scope") == "read"
            and "navigate_ui" not in read_tools
            and full_tools.get("navigate_ui", {}).get("scope") == "control",
            "automation-scopes")
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        status = owned_call(read, "get_app_status", {}, 0.5)
        interactive = status.get("startupTimings", {}).get("shell.interactive")
        if type(interactive) in (int, float) and math.isfinite(interactive) and interactive >= 0:
            break
        time.sleep(0.1)
    else:
        raise ValueError("frontend-readiness")
    receipt["readPermissionVerified"] = True
    receipt["phase"] = "route-observation"
    receipt.update(probe(owned_call, read, control))


def workflow_identity(env):
    ref = "refs/heads/codex6-backup-settings-hosted-smoke"
    repo = "anaxonda/burrata"
    sha = env.get("GITHUB_SHA", "")
    require(env.get("GITHUB_ACTIONS") == "true"
            and env.get("GITHUB_REPOSITORY") == repo and env.get("GITHUB_REF") == ref
            and env.get("GITHUB_EVENT_NAME") == "workflow_dispatch"
            and env.get("GITHUB_RUN_ATTEMPT") == "1"
            and bool(re.fullmatch(r"[0-9a-f]{40}", sha))
            and sha == env.get("EXPECTED_HARNESS") == env.get("GITHUB_WORKFLOW_SHA")
            and env.get("GITHUB_WORKFLOW_REF") == f"{repo}/.github/workflows/smoke-installed.yml@{ref}",
            "workflow-identity")


def unit_path(unit):
    require(re.fullmatch(r"burrata-backup-route-[0-9a-f]{32}\.service", unit), "unit-name")
    return f"/system.slice/{unit}"


def unit_collected(unit, *, deadline=10):
    path = Path("/sys/fs/cgroup") / unit_path(unit).lstrip("/")
    end = time.monotonic() + deadline
    expected = {"LoadState=not-found", "ActiveState=inactive", "MainPID=0"}
    while True:
        state = subprocess.run(
            ["systemctl", "show", unit, "-p", "LoadState", "-p", "ActiveState",
             "-p", "MainPID", "-p", "ControlGroup"],
            capture_output=True, text=True, timeout=5,
        )
        fields = set(state.stdout.splitlines())
        if fields.difference({"ControlGroup="}) == expected and not path.exists():
            return True
        if time.monotonic() >= end:
            return False
        time.sleep(0.2)


def project_worker(path, request):
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as stream:
        info = os.fstat(stream.fileno())
        require(stat.S_ISREG(info.st_mode) and info.st_uid == os.getuid()
                and info.st_nlink == 1 and stat.S_IMODE(info.st_mode) == 0o600,
                "worker-receipt-owner")
        raw = stream.read(4097)
    require(0 < len(raw) <= 4096, "worker-receipt-bound")
    def unique_fields(pairs):
        value = dict(pairs)
        require(len(value) == len(pairs), "worker-receipt-duplicate")
        return value

    result = json.loads(raw, object_pairs_hook=unique_fields)
    output_keys = {"phase", "status", "executableSha256", "readPermissionVerified",
                   "offRouteContentState", "routeStatus", "onRouteMarker", "elapsedMs"}
    require(type(result) is dict and result.keys() <= request.keys() | output_keys
            and all(key in result and type(result[key]) is type(value) and result[key] == value
                    for key, value in request.items() if key not in output_keys), "worker-receipt-pins")
    phase, status = result.get("phase"), result.get("status")
    require(phase in ("install", "owned-frontend", "route-observation")
            and status in ("passed", "failed", "inconclusive"), "worker-receipt-stage")
    digest = result.get("executableSha256")
    if phase != "install" or digest is not None:
        require(type(digest) is str and re.fullmatch(r"[0-9a-f]{64}", digest), "worker-elf")
    if phase == "route-observation":
        require(result.get("readPermissionVerified") is True, "worker-read-authority")
    else:
        require("readPermissionVerified" not in result, "worker-read-authority")
    route_keys = {"offRouteContentState", "routeStatus", "onRouteMarker", "elapsedMs"}
    if route_keys.intersection(result):
        require(phase == "route-observation" and route_keys <= result.keys()
                and result["offRouteContentState"] == "unavailable" and result["routeStatus"] == "complete"
                and type(result["elapsedMs"]) is int and 0 <= result["elapsedMs"] <= 18000,
                "worker-route-proof")
        value = result["onRouteMarker"]
        content = marker(value)["state"] if value is not None else None
        expected = {"rendered": "passed", "loadFailed": "failed"}.get(content, "inconclusive")
        require(status == expected, "worker-content-status")
    else:
        require(status == "failed", "worker-missing-route-proof")
    return {key: result[key] for key in output_keys if key in result}


def run_scope(deb, receipt, runner_temp):
    root = Path(tempfile.mkdtemp(prefix="backup-route-scope-", dir=runner_temp))
    unit = f"burrata-backup-route-{uuid.uuid4().hex}.service"
    receipt["scratchRetained"] = True
    receipt["phase"] = "collection"
    identity = ("GITHUB_ACTIONS", "GITHUB_REPOSITORY", "GITHUB_REF", "GITHUB_EVENT_NAME",
                "GITHUB_RUN_ATTEMPT", "GITHUB_SHA", "GITHUB_WORKFLOW_SHA",
                "GITHUB_WORKFLOW_REF", "EXPECTED_HARNESS")
    unit_environment = [f"--setenv={key}={os.environ.get(key, '')}" for key in identity]
    request = root / "request.json"
    request_value = dict(receipt)
    request.write_text(json.dumps(request_value), encoding="utf-8")
    request.chmod(0o600)
    completed = collected = False
    if unit_collected(unit, deadline=0):
        try:
            result = subprocess.run(
                ["sudo", "-n", "systemd-run", "--system", "--wait", "--pipe", "--collect", "--quiet",
                 f"--unit={unit}", f"--uid={os.getuid()}", f"--gid={os.getgid()}",
                 "--slice=system.slice", "--property=KillMode=control-group",
                 "--property=RuntimeMaxSec=800", "--property=TimeoutStopSec=10",
                 "--property=SendSIGKILL=yes", *unit_environment, sys.executable, str(Path(__file__).resolve()),
                 "worker", str(deb), str(root), unit],
                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                timeout=820,
            )
            completed = result.returncode == 0
        except (OSError, subprocess.SubprocessError):
            pass
        finally:
            try:
                subprocess.run(["sudo", "-n", "systemctl", "stop", unit], timeout=15,
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)
            except (OSError, subprocess.SubprocessError):
                pass
            try:
                collected = unit_collected(unit)
            except (OSError, subprocess.SubprocessError):
                collected = False
    receipt["unitCollected"] = collected
    try:
        output = project_worker(root / "worker-result.json", request_value)
    except (OSError, ValueError, TypeError):
        receipt["workerResultValid"] = False
        receipt["status"] = "failed"
        receipt["phase"] = "worker-receipt"
    else:
        receipt.update(output)
        receipt["workerResultValid"] = True
        if not completed:
            receipt.update(status="failed", phase="worker-exit")
    if not collected:
        receipt.update(status="failed", phase="collection")
    else:
        shutil.rmtree(root)
        receipt["scratchRetained"] = False


def worker(deb, root, unit):
    require(Path("/proc/self/cgroup").read_text().strip() == "0::" + unit_path(unit), "worker-unit")
    receipt = json.loads((root / "request.json").read_text(encoding="utf-8"))
    try:
        observe(deb, receipt, root)
    except Exception:
        receipt["status"] = "failed"
    target = root / "worker-result.json"
    fd = os.open(target, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as stream:
        json.dump(receipt, stream)


def main():
    workflow_identity(os.environ)
    if len(sys.argv) == 5 and sys.argv[1] == "worker":
        worker(Path(sys.argv[2]), Path(sys.argv[3]), sys.argv[4])
        return
    source, artifact, run = (os.environ.get(key, "") for key in
                             ("SOURCE_RUN", "ARTIFACT_ID", "GITHUB_RUN_ID"))
    archive, harness = (os.environ.get(key, "") for key in ("ARCHIVE_SHA", "GITHUB_SHA"))
    require(source == PRODUCER_RUN
            and all(re.fullmatch(r"[1-9][0-9]{0,19}", item) for item in (artifact, run))
            and re.fullmatch(r"[0-9a-f]{64}", archive)
            and re.fullmatch(r"[0-9a-f]{40}", harness), "pins")
    deb = Path(os.environ["RUNNER_TEMP"]) / "backup-route-pinned.deb"
    if sys.argv[1:] == ["prepare"]:
        prepare(deb, int(source), int(artifact), archive)
        return
    require(sys.argv[1:] == ["observe"], "held-entry")
    handoff = json.loads(deb.with_suffix(".json").read_text(encoding="utf-8"))
    require(handoff.get("archiveSha256") == archive and handoff.get("artifactRunId") == int(source)
            and handoff.get("artifactId") == int(artifact)
            and re.fullmatch(r"[0-9a-f]{64}", handoff.get("packageSha256") or ""), "prepare-handoff")
    receipt = {"schema": "burrata.backup-settings-native-route-smoke.v1",
               "sourceCommit": PACKAGE, "harnessCommit": harness, "harnessRunId": run,
               "artifactRunId": source, "artifactId": artifact, "archiveSha256": archive,
               "packageSha256": handoff["packageSha256"], "executableSha256": None, "routeRequest": ROUTE, "syntheticProfile": True,
               "status": "failed", "unitCollected": False}
    try:
        run_scope(deb, receipt, Path(os.environ["RUNNER_TEMP"]))
    except Exception:
        receipt["status"] = "failed"
    finally:
        with Path("backup-route-receipt.json").open("x", encoding="utf-8") as stream:
            json.dump(receipt, stream, sort_keys=True, indent=2)
    if receipt["status"] != "passed" or not receipt["unitCollected"]:
        raise SystemExit("Hosted Backup Settings readiness not established; see projected receipt")


if __name__ == "__main__":
    try:
        main()
    except Exception:
        raise SystemExit("Hosted Backup Settings smoke refused a prerequisite") from None
