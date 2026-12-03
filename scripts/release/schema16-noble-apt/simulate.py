"""Held APT transaction simulation. Accepts only a pinned native Noble baseline."""
import lzma
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

if sys.flags.optimize:
    raise SystemExit("simulation-assertions-required")
ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT))
import inventory
import project_host_closure as projection
from snapshot import materialize

CLOSURE = "593ec0e0265b53337f5e1b06b32b90c73dd4ffd013a44bcc2f812b88feb1cf53"
OS_RELEASE = "87458b3b1f1ca0e5c693ade771de7007c3783bdc692fa6b39eb6414bf2af2763"
APT_INSTALL = re.compile(r"Inst ([a-z0-9][a-z0-9+.-]*)(?::amd64)? \(([^ ]+) .+ \[(amd64|all)\]\)")
APT_CONFIGURE = re.compile(r"Conf ([a-z0-9][a-z0-9+.-]*)(?::amd64)? \(([^ ]+) .+ \[(amd64|all)\]\)")
STATUS = {"install": "i", "hold": "h", "deinstall": "r", "purge": "p", "unknown": "u"}
CURRENT = {"not-installed": "n", "config-files": "c", "half-installed": "H", "unpacked": "U",
           "half-configured": "F", "triggers-awaited": "W", "triggers-pending": "t", "installed": "i"}


def read(path, limit):
    with path.open("rb") as src:
        raw = src.read(limit + 1)
    if len(raw) > limit:
        raise ValueError("simulation-input-bound")
    return raw


def rows_from_status(raw):
    result = {}
    for stanza in raw.decode().strip().split("\n\n"):
        fields = projection.fields(stanza)
        if "Version" not in fields:
            continue
        want, error, current = fields["Status"].split()
        state = STATUS[want] + CURRENT[current] + {"ok": " ", "reinstreq": "R"}[error]
        name, arch = fields["Package"], fields["Architecture"]
        if (name, arch) in result:
            raise ValueError("simulation-duplicate-status")
        result[name, arch] = [name, fields["Version"], arch, state]
    return result


def check_plan(raw, expected):
    installed, configured = {}, {}
    for line in raw.splitlines():
        action = line.partition(" ")[0]
        if action in {"Inst", "Conf", "Remv", "Purg"}:
            matcher, records = (APT_INSTALL, installed) if action == "Inst" else (APT_CONFIGURE, configured)
            match = matcher.fullmatch(line) if action in {"Inst", "Conf"} else None
            if not match or match[1] in records:
                raise ValueError("simulation-unexpected-action")
            records[match[1]] = (match[2], match[3])
    if installed != expected or configured != expected:
        raise ValueError("simulation-delta-mismatch")


def apt_config(root, status):
    return f"""
Dir::Etc::main "/dev/null";
Dir::Etc::parts "{root}/empty";
Dir::Etc::sourcelist "{root}/sources";
Dir::Etc::sourceparts "{root}/empty";
Dir::Etc::preferences "/dev/null";
Dir::Etc::preferencesparts "{root}/empty";
Dir::Etc::trusted "/dev/null";
Dir::Etc::trustedparts "{root}/empty";
Dir::State "{root}/state";
Dir::State::status "{status}";
Dir::State::lists "{root}/lists";
Dir::Cache "{root}/cache";
Dir::Cache::pkgcache "";
Dir::Cache::srcpkgcache "";
Dir::Log "{root}/logs";
APT::Architecture "amd64";
APT::Architectures {{ "amd64"; }};
APT::Install-Recommends "false";
APT::Install-Suggests "false";
APT::Get::List-Cleanup "false";
Acquire::Languages "none";
Acquire::PDiffs "false";
Acquire::GzipIndexes "false";
Acquire::IndexTargets::deb::Packages::KeepCompressed "false";
APT::Update::Error-Mode "any";
Acquire::By-Hash "false";
Acquire::IndexTargets::deb::DEP-11::DefaultEnabled "false";
Acquire::CompressionTypes::Order {{ "xz"; }};
"""


def apt(root, status, *args):
    config = root / "apt.conf"
    config.write_text(apt_config(root, status))
    uid, gid = os.getuid(), os.getgid()
    if uid == 0 or gid == 0:
        raise ValueError("simulation-root-caller")
    host_net = os.readlink("/proc/self/ns/net")
    try:
        result = subprocess.run(namespace_command(root, config, uid, gid, host_net, args),
                                env={"PATH": "/usr/bin:/bin", "LC_ALL": "C"},
                                stdin=subprocess.DEVNULL, capture_output=True, timeout=120)
    except OSError as error:
        raise IsolationError("simulation-isolation-launch") from error
    if not result.stdout.startswith(b"NOBLE_APT_ISOLATED\n"):
        raise IsolationError("simulation-isolation")
    result.stdout = result.stdout.removeprefix(b"NOBLE_APT_ISOLATED\n")
    if result.returncode or len(result.stdout) > 256 * 1024 or len(result.stderr) > 64 * 1024:
        raise ValueError("simulation-apt-failed-" + args[-1] if args[-1] in {"update", "check"} else
                         "simulation-apt-failed-install")
    return result.stdout.decode()


class IsolationError(ValueError):
    pass


def namespace_command(root, config, uid, gid, host_net, args):
    return ["/usr/bin/sudo", "-n", "--", "/usr/bin/unshare", "--net", "--",
            "/usr/bin/setpriv", "--reuid", str(uid), "--regid", str(gid), "--clear-groups",
            "--inh-caps=-all", "--ambient-caps=-all", "--bounding-set=-all", "--no-new-privs",
            "--", "/usr/bin/env", "-i", "PATH=/usr/bin:/bin", "LC_ALL=C", f"HOME={root}",
            f"APT_CONFIG={config}", "/usr/bin/python3.12", "-I", "-B", str(ROOT / "isolated_apt.py"),
            str(uid), str(gid), host_net, *args]


def stage_metadata(root, source, closure):
    dist = root / "repo/dists"
    for pin in closure["indexes"]:
        release = dist / pin["pocket"] / "InRelease"
        index = release.parent / pin["index"]
        index.parent.mkdir(parents=True)
        signed = source / "signed"
        blob = read(signed / (pin["pocket"] + (".universe" if pin["component"] == "universe" else "")
                              + ".Packages.xz"), 32 * 1024**2)
        raw_release = read(signed / (pin["pocket"] + ".InRelease"), 1024**2)
        if ((len(blob), projection.digest(blob), projection.digest(raw_release)) !=
                (pin["bytes"], pin["sha256"], pin["inReleaseSha256"])):
            raise ValueError("simulation-metadata-pin")
        index.write_bytes(blob)
        release.write_bytes(raw_release)
    shutil.copyfile(source / "ubuntu-archive-2018.gpg", root / "archive.gpg")
    (root / "sources").write_text("".join(
        f"deb [arch=amd64 signed-by={root}/archive.gpg,{projection.FPR} check-valid-until=no by-hash=no] "
        f"file:{root}/repo {pocket} main universe\n" for pocket in projection.POCKETS))


def verify_apt_lists(root, closure):
    for pin in closure["indexes"]:
        suffix = f'_dists_{pin["pocket"]}_{pin["component"]}_binary-amd64_Packages'
        matches = list((root / "lists").glob("*" + suffix))
        if len(matches) != 1:
            raise ValueError("simulation-apt-index-missing")
        original = root / "repo/dists" / pin["pocket"] / pin["index"]
        with lzma.open(original, "rb") as payload:
            expected = payload.read(128 * 1024**2 + 1)
        if len(expected) > 128 * 1024**2 or read(matches[0], len(expected)) != expected:
            raise ValueError("simulation-apt-index-content")


def identity(env):
    ref = "refs/heads/codex-schema16-noble-apt-slim-held"
    job = "schema16-noble-apt-simulation"
    sha = env.get("GITHUB_SHA", "")
    run = env.get("GITHUB_RUN_ID", "")
    fixed = {"GITHUB_ACTIONS": "true", "GITHUB_REPOSITORY": "anaxonda/burrata",
             "GITHUB_REPOSITORY_ID": "1418340341", "GITHUB_EVENT_NAME": "workflow_dispatch",
             "GITHUB_REF": ref, "GITHUB_WORKFLOW_REF": "anaxonda/burrata/.github/workflows/smoke-installed.yml@" + ref,
             "GITHUB_JOB": job, "GITHUB_RUN_ATTEMPT": "1", "GITHUB_WORKFLOW_SHA": sha,
             "RUNNER_ENVIRONMENT": "github-hosted", "RUNNER_OS": "Linux"}
    if (any(env.get(key) != value for key, value in fixed.items())
            or not re.fullmatch(r"[0-9a-f]{40}", sha) or not re.fullmatch(r"[1-9][0-9]{0,15}", run)):
        raise ValueError("simulation-host-identity")
    return {"workflowId": 384444986, "commit": sha, "run": int(run), "attempt": 1, "job": job}


def execute(receipt, env):
    if (env.get("ImageOS"), env.get("RUNNER_ARCH"), env.get("ImageVersion")) != ("ubuntu24", "X64", "20261129.29.1"):
        raise ValueError("simulation-image")
    if projection.digest(read(Path("/etc/os-release"), 8192)) != OS_RELEASE:
        raise ValueError("simulation-distro")
    closure_raw = read(ROOT / "closure.json", 131072)
    if projection.digest(closure_raw) != CLOSURE:
        raise ValueError("simulation-closure-pin")
    closure = json.loads(closure_raw)
    host_status = Path("/var/lib/dpkg/status")
    original = read(host_status, 16 * 1024**2)
    actual = inventory.installed_state(inventory.query)
    rows = rows_from_status(original)
    if [rows[key] for key in sorted(rows)] != actual:
        raise ValueError("simulation-status-inventory")
    base = projection.digest(inventory.canonical(actual))
    if base not in closure["baselineFingerprints"]:
        raise ValueError("simulation-unreviewed-baseline")
    receipt["base"] = base
    with tempfile.TemporaryDirectory(prefix="noble-apt-sim-", dir="/tmp") as directory:
        root = Path(directory)
        for name in ("empty", "state", "lists", "cache", "logs", "metadata"):
            (root / name).mkdir()
        source = root / "metadata"
        receipt["phase"] = "snapshot-fetch"
        materialize(source, ROOT / "metadata/ubuntu-archive-2018.gpg", closure)
        receipt["phase"] = "snapshot-signature"
        signed_catalog, index_pins = projection.catalog(source)
        if index_pins != closure["indexes"]:
            raise ValueError("simulation-index-set")
        expected, selected = {}, {}
        for pin in closure["packages"]:
            name = pin["Package"]
            row, = [record for record in signed_catalog[name] if all(record[key] == value for key, value in pin.items())]
            expected[name] = pin["Version"], pin["Architecture"]
            selected[name] = row
        target = projection.projected_state(rows, selected)
        if len(expected) != 131 or target != closure["derivedStateSha256"][base]:
            raise ValueError("simulation-projected-state")
        receipt["phase"] = "apt-index"
        stage_metadata(root, source, closure)
        status = root / "original.status"
        status.write_bytes(original)
        apt(root, status, "update")
        verify_apt_lists(root, closure)
        receipt["phase"] = "apt-baseline-check"
        apt(root, status, "--simulate", "check")
        receipt["phase"] = "apt-plan"
        plan = apt(root, status, "--simulate", "--no-remove", "--no-download", "install", *closure["required"])
        check_plan(plan, expected)
        receipt["phase"] = "apt-projected-check"
        final = root / "projected.status"
        projected = original.rstrip() + b"\n\n" + b"\n".join(
            ("\n".join(f"{key}: {row[key]}" for key in
                       ("Package", "Architecture", "Version", "Multi-Arch", "Essential", "Pre-Depends",
                        "Depends", "Breaks", "Conflicts", "Provides", "Replaces") if key in row)
             + "\nStatus: install ok installed\n").encode() for _, row in sorted(selected.items()))
        final_rows = rows_from_status(projected)
        if projection.digest(inventory.canonical([final_rows[key] for key in sorted(final_rows)])) != target:
            raise ValueError("simulation-project-status")
        apt(root, final, "--simulate", "check")
        receipt["phase"] = "host-state-check"
        if read(host_status, 16 * 1024**2) != original or inventory.installed_state(inventory.query) != actual:
            raise ValueError("simulation-host-state-changed")
    receipt.update(phase="complete", result="passed", target=target, newPackages=131,
                   changedPackages=0, removedPackages=0, projectedDependencyCheck=True,
                   packageStateUnchanged=True, networkIsolationAndPrivilegeDrop=True)


def main(output, env):
    receipt = dict(schema="burrata.noble-save-host-apt-simulation.v2", phase="host-identity",
                   result="failed", closureSha256=CLOSURE)
    try:
        receipt["identity"] = identity(env)
        receipt["phase"] = "baseline"
        execute(receipt, env)
    except IsolationError:
        receipt["phase"] = "apt-isolation"
    except (OSError, ValueError, KeyError, AssertionError, subprocess.SubprocessError):
        pass
    with output.open("xb") as stream:
        stream.write(inventory.canonical(receipt))
    return 0 if receipt["result"] == "passed" else 1


if __name__ == "__main__":
    if len(sys.argv) != 2 or os.environ.get("NOBLE_APT_SIMULATION_REVIEWED") != "1" or not sys.flags.isolated:
        raise SystemExit("APT simulation held")
    raise SystemExit(main(Path(sys.argv[1]), os.environ))
