"""Held future hosted consumer. Import-only launch entry after separate review."""
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import sys
import tempfile
from uuid import uuid4
from zipfile import ZipFile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from portable_hash import sha256_stream
from package_custody import verify_archive, downloads, require
from intake import verify_intake
from teardown import collected
from bootstrap_evidence import project as project_bootstrap

STAGE = Path("/var/tmp")
ARTIFACT = 15628904070
SOURCE_RUN = 46920303988
GIB = 1024**3
PANEL_FAILURE_PHASES = frozenset((
    "track-info-ax-bind",
    "track-info-x-window",
    "track-info-private-focus",
    "track-info-b-activated",
    "track-info-b-root",
    "track-info-b-panel",
    "track-info-b-projection",
    "track-info-b-stale",
    "track-info-b-file",
    "track-info-b-queue",
    "track-info-b-ready",
    "track-info-b-post-focus",
    "track-info-selection",
    "track-info-title",
    "track-info-pre-dispatch",
    "track-info-escape",
))


def hosted_admission(env):
    require(env.get("GITHUB_ACTIONS") == "true" and env.get("RUNNER_OS") == "Linux"
            and env.get("GITHUB_EVENT_NAME") == "workflow_dispatch" and env.get("GITHUB_RUN_ATTEMPT") == "1"
            and env.get("GITHUB_REPOSITORY") == "anaxonda/burrata"
            and re.fullmatch(r"[a-f0-9]{40}", env.get("GITHUB_SHA", "")) is not None
            and env.get("GITHUB_SHA") == env.get("TRACK_INFO_REVIEWED_SHA"),
            "hosted-admission")


def artifact_admission(metadata, envelope):
    origin = metadata["workflow_run"]
    require(metadata["id"] == ARTIFACT == envelope["artifactId"]
            and metadata["name"] == envelope["name"] and metadata["expired"] is False
            and metadata["size_in_bytes"] == envelope["zipBytes"]
            and metadata["digest"] == "sha256:" + envelope["zipSha256"]
            and origin["id"] == SOURCE_RUN == envelope["run"]
            and origin["head_sha"] == downloads.HARNESS, "artifact-admission")


def resources():
    fs = subprocess.check_output(["findmnt", "-T", str(STAGE), "-n", "-o", "FSTYPE"],
                                 text=True, timeout=4).strip()
    disk = os.statvfs(STAGE)
    memory = re.findall(r"^MemAvailable:\s+(\d+) kB$", Path("/proc/meminfo").read_text(), re.M)
    require(fs == "ext4" and disk.f_bavail * disk.f_frsize >= 6 * GIB and disk.f_favail >= 10000
            and len(memory) == 1 and int(memory[0]) >= 5705728, "hosted-resources")


def package_members(payload, custody):
    contract = runpy.run_path(str(HERE / "runtime/description-package-pins.py"))
    root = payload.resolve(strict=True)
    files = {}
    for name in contract["MEMBERS"]:
        path = (root / name).resolve(strict=True)
        require(path.is_relative_to(root) and path.is_file(), "package-member")
        with path.open("rb") as stream:
            files[name] = sha256_stream(stream)
    report = {"schema": contract["SCHEMA"], "sourceCommit": downloads.PRODUCT, "sourceTree": downloads.TREE,
              "installerRun": SOURCE_RUN, "installerArtifact": ARTIFACT,
              "packageSha256": custody["appImageSha256"], "payloadPath": str(root), "files": files}
    contract["parse"](json.dumps(report).encode())
    return report


def project(raw, custody, pins, unit, *, terminal, runtime_stage_absent):
    flags = {"bFileVerified", "ownedClientFrame", "panelBTitleShowing", "oneOrdinaryClose",
             "panelClosed", "queueUnchanged", "ownedTeardown"}
    require(type(raw) is dict and raw.keys() == flags | {"scope", "sourceCommit", "stoppedState"}
            and all(raw[k] is True for k in flags) and raw["sourceCommit"] == downloads.PRODUCT
            and raw["scope"] == "exact-private-xwayland-b-close" and raw["stoppedState"] == "unchanged"
            and terminal is True and runtime_stage_absent is True, "track-info-receipt")
    return {"schema": "burrata.hosted-track-info.v1", **custody, "unit": unit,
            "binarySha256": pins["files"]["usr/bin/burrata"], "stoppedState": "unchanged",
            "ownedUnitCollected": True, **{key: True for key in sorted(flags)}}


def project_failure(raw, custody, pins, unit, *, terminal, runtime_stage_absent):
    evidence = raw.get("panelEvidence") if isinstance(raw, dict) and terminal is True else None
    if not (isinstance(evidence, dict) and evidence.keys() == {"panelBTitleShowing", "panelClosed"}
            and all(value is None or type(value) is bool for value in evidence.values())
            and (evidence["panelClosed"] is not True or evidence["panelBTitleShowing"] is True)):
        evidence = {"panelBTitleShowing": None, "panelClosed": None}
    startup = raw.get("bootstrapEvidence") if isinstance(raw, dict) and terminal is True else None
    if not isinstance(startup, dict):
        startup = {}
    fixed_bootstrap = project_bootstrap((startup.get("bootstrapGate"),),
                                        (startup.get("lastStartupPhase"), startup.get("processOutcome")))
    stopped = raw.get("stoppedState") if isinstance(raw, dict) and terminal is True else None
    phase = {}
    if (terminal is True and runtime_stage_absent is False and isinstance(raw, dict)
            and raw.get("passed") is False
            and raw.get("ownedUnitCollected") is True and raw.get("ownedStageRemoved") is False):
        label = raw.get("lastPhase")
        if type(label) is str and label in PANEL_FAILURE_PHASES:
            phase["lastPhase"] = label
    return {"schema": "burrata.hosted-track-info.v1", **custody, "unit": unit,
            "binarySha256": pins["files"]["usr/bin/burrata"], "passed": False,
            "ownedUnitCollected": terminal is True, "runtimeStageRemoved": runtime_stage_absent is True,
            "packageStageRemoved": False, "stoppedState": stopped if stopped in ("unchanged", "drift") else "unavailable",
            **evidence, **fixed_bootstrap, **phase}


def consume_after_review(archive, metadata, result):
    hosted_admission(os.environ)
    require(os.getuid() != 0, "runner-user")
    result = result.parent.resolve(strict=True) / result.name
    require(not os.path.lexists(result), "receipt-exists")
    subprocess.run(["sha256sum", "--status", "--strict", "-c", "SHA256SUMS"],
                   cwd=HERE, check=True, timeout=10)
    resources()
    envelope = downloads.load(HERE / "artifact-envelope.json", 8192)
    artifact_admission(metadata, envelope)
    custody = verify_archive(archive, envelope)
    require(custody["appImageSha256"] == "e1fe37a2cc66c7fd0424d35c317d6bd5f4a4acf2b76b149f14b5737246161569",
            "observed-appimage-pin")
    units = subprocess.check_output(["systemctl", "--user", "list-units", "--all", "--plain",
                                     "--no-legend", "--no-pager", "burrata-private-*.service"],
                                    timeout=4)
    require(not units.strip(), "private-lane")
    marker = result.with_suffix(".attempted")
    with marker.open("x") as out:
        out.write(f"{SOURCE_RUN} {ARTIFACT}\n")
    unit = f"burrata-private-track-b-{uuid4()}.service"
    scratch = Path(tempfile.mkdtemp(prefix="burrata-hosted-track-package.", dir=STAGE))
    package = scratch / "burrata.AppImage"
    with ZipFile(archive) as zipped, zipped.open("burrata.AppImage") as source, package.open("xb") as out:
        shutil.copyfileobj(source, out, 1024 * 1024)
    verify_intake(package, custody)
    package.chmod(0o700)
    subprocess.run(["timeout", "90s", "bwrap", "--unshare-all", "--die-with-parent",
                    "--ro-bind", "/usr", "/usr", "--ro-bind", "/lib", "/lib", "--ro-bind", "/lib64", "/lib64",
                    "--proc", "/proc", "--dev", "/dev", "--bind", str(scratch), "/work",
                    "--ro-bind", str(package), "/fixture.AppImage", "--chdir", "/work",
                    "/fixture.AppImage", "--appimage-extract"], stdout=subprocess.DEVNULL, check=True, timeout=100)
    payload = scratch / "payload"
    unpacked = scratch / "squashfs-root"
    require(unpacked.is_dir() and not unpacked.is_symlink(), "package-unpack")
    unpacked.rename(payload)
    payload.chmod(0o700)
    pins = package_members(payload, custody)
    require(pins["files"]["usr/bin/burrata"] == "3f64151b69c8bdaf86b8c12c3832c48060efef415d250f24a7c1b1180a111d36",
            "observed-elf-pin")
    (scratch / "pins.json").write_text(json.dumps(pins))
    try:
        completed = subprocess.run(["bash", str(HERE / "private-runtime.sh"),
                                    "--admitted-hosted-track-info", str(payload), unit],
                                   stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                   timeout=240, check=False)
    except (OSError, subprocess.SubprocessError, KeyboardInterrupt):
        subprocess.run(["systemctl", "--user", "stop", unit], capture_output=True, timeout=20, check=False)
        raise
    raw = None
    if 0 < len(completed.stdout) <= 4096:
        try:
            raw = json.loads(completed.stdout, object_pairs_hook=downloads.unique)
        except (ValueError, UnicodeError):
            pass
    try:
        rows = subprocess.check_output(["systemctl", "--user", "show", unit, "-p", "LoadState",
                                       "-p", "ActiveState", "-p", "MainPID"], text=True, timeout=4)
        terminal = collected(rows)
    except (OSError, subprocess.SubprocessError):
        terminal = False
    absent = not any(STAGE.glob(unit.removesuffix(".service") + ".*"))
    try:
        require(completed.returncode == 0, "runtime-refused")
        typed = project(raw, custody, pins, unit, terminal=terminal, runtime_stage_absent=absent)
        shutil.rmtree(scratch)
        typed.update(passed=True, runtimeStageRemoved=True, packageStageRemoved=True)
    except ValueError:
        typed = project_failure(raw, custody, pins, unit, terminal=terminal, runtime_stage_absent=absent)
    with result.open("x") as out:
        json.dump(typed | {"consumerRun": int(os.environ["GITHUB_RUN_ID"]),
                           "consumerSha": os.environ["GITHUB_SHA"]}, out, sort_keys=True)
        out.write("\n")
    require(typed["passed"] is True, "runtime-refused")


if __name__ == "__main__":
    if sys.argv[1:] != ["--resources"]:
        raise SystemExit("held; no direct launch")
    resources()
