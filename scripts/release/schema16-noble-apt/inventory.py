"""Collect bounded, read-only Noble image inventory, without importing GI."""
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import sys

BRANCH = "refs/heads/codex-schema16-noble-inventory-held"
WORKFLOW = f"anaxonda/burrata/.github/workflows/smoke-installed.yml@{BRANCH}"
JOB = "schema16-noble-inventory"
LIB = "/usr/lib/x86_64-linux-gnu"
GIR = f"{LIB}/girepository-1.0"
ATSPI = f"{GIR}/Atspi-2.0.typelib"
PATHS = (
    "/usr/bin/python3.12",
    "/usr/lib/python3/dist-packages/gi/_gi.cpython-312-x86_64-linux-gnu.so",
    ATSPI, f"{GIR}/GLib-2.0.typelib", f"{GIR}/GObject-2.0.typelib",
    f"{GIR}/Gio-2.0.typelib", f"{GIR}/DBus-1.0.typelib",
    f"{LIB}/libatspi.so.0", f"{LIB}/libXRes.so.1", f"{LIB}/libXau.so.6",
    "/usr/bin/Xwayland", "/usr/bin/xauth", "/usr/bin/xprop", "/usr/bin/xdotool",
    "/usr/bin/dbus-daemon", "/usr/bin/weston", "/usr/bin/bwrap", "/usr/bin/systemctl", "/usr/bin/dpkg-query",
)
MAX_OUTPUT = 512 * 1024
OWNER = r"[a-z0-9][a-z0-9+.-]*(?::[a-z0-9][a-z0-9-]*)?"


def canonical(data):
    return (json.dumps(data, sort_keys=True, separators=(",", ":")) + "\n").encode()


def identity(env, os_release):
    sha = env.get("GITHUB_SHA", "")
    version = env.get("ImageVersion", "")
    run = env.get("GITHUB_RUN_ID", "")
    expected = {
        "GITHUB_ACTIONS": "true", "GITHUB_REPOSITORY": "anaxonda/burrata",
        "GITHUB_REPOSITORY_ID": "1418340341", "GITHUB_EVENT_NAME": "workflow_dispatch",
        "GITHUB_REF": BRANCH, "GITHUB_WORKFLOW_REF": WORKFLOW, "GITHUB_JOB": JOB,
        "GITHUB_RUN_ATTEMPT": "1", "GITHUB_WORKFLOW_SHA": sha,
        "RUNNER_ENVIRONMENT": "github-hosted", "RUNNER_OS": "Linux",
        "RUNNER_ARCH": "X64", "ImageOS": "ubuntu24",
    }
    if (any(env.get(key) != value for key, value in expected.items())
            or not re.fullmatch(r"[0-9a-f]{40}", sha)
            or not re.fullmatch(r"[0-9]{1,8}(?:\.[0-9]{1,8}){1,5}", version)
            or not re.fullmatch(r"[1-9][0-9]{0,15}", run)):
        raise ValueError("inventory-dispatch-identity")
    fields = dict(line.split("=", 1) for line in os_release.decode().splitlines()
                  if "=" in line and not line.startswith("#"))
    if fields.get("ID", "").strip('"') != "ubuntu" or fields.get("VERSION_ID", "").strip('"') != "24.04":
        raise ValueError("inventory-distro")
    return {
        "workflowId": 384444986, "sourceCommit": sha, "workflowCommit": sha,
        "runId": int(run), "attempt": 1, "imageOS": "ubuntu24",
        "imageVersion": version, "architecture": "amd64",
        "osReleaseSha256": hashlib.sha256(os_release).hexdigest(),
    }


def query(*args):
    result = subprocess.run(("/usr/bin/dpkg-query", *args), capture_output=True, timeout=8,
                            env={"PATH": "/usr/bin:/bin", "LC_ALL": "C.UTF-8"})
    if len(result.stdout) > MAX_OUTPUT or len(result.stderr) > 8192:
        raise ValueError("inventory-query-bound")
    if result.returncode == 1 and not result.stdout and (
            result.stderr.startswith(b"dpkg-query: no path found matching pattern ")
            or result.stderr.startswith(b"dpkg-query: package '") and b"is not installed" in result.stderr):
        return ""
    if result.returncode:
        raise ValueError("inventory-query-failed")
    return result.stdout.decode("utf-8", "strict")


def installed_state(read_query):
    fmt = "${Package}\t${Version}\t${Architecture}\t${db:Status-Abbrev}\n"
    rows = {}
    for line in read_query("-W", f"-f={fmt}").splitlines():
        name, version, arch, status = line.split("\t")
        if (not re.fullmatch(r"[a-z0-9][a-z0-9+.-]*", name)
                or not re.fullmatch(r"[0-9A-Za-z.+:~\-]{1,160}", version)
                or not re.fullmatch(r"[a-z0-9][a-z0-9-]*", arch)
                or not re.fullmatch(r"[uicrhpa][ncHUFWti][ R]", status)
                or (name, arch) in rows):
            raise ValueError("inventory-package-row")
        rows[name, arch] = [name, version, arch, status]
    if not 0 < len(rows) <= 8192:
        raise ValueError("inventory-package-count")
    return [rows[key] for key in sorted(rows)]


def owners(path, read_query):
    matches = set()
    for line in read_query("-S", "--", path).splitlines():
        packages, delimiter, matched = line.partition(": ")
        if not delimiter or matched != path:
            raise ValueError("inventory-owner-row")
        for package in packages.split(", "):
            if not re.fullmatch(OWNER, package):
                raise ValueError("inventory-owner-name")
            matches.add(package)
    return sorted(matches)


def file_evidence(path, read_query):
    candidate = Path(path)
    listed_by = owners(path, read_query)
    try:
        physical = candidate.resolve(strict=True)
    except FileNotFoundError:
        return {"path": path, "status": "missing", "listedBy": listed_by}
    if not physical.is_relative_to("/usr"):
        raise ValueError("inventory-file-outside-usr")
    fd = os.open(physical, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC)
    with os.fdopen(fd, "rb") as stream:
        before = os.fstat(stream.fileno())
        if not stat.S_ISREG(before.st_mode) or not 0 < before.st_size <= 64 * 1024**2:
            raise ValueError("inventory-file-shape")
        digest = hashlib.sha256()
        remaining = before.st_size
        while remaining:
            chunk = stream.read(min(remaining, 1024 * 1024))
            if not chunk:
                raise ValueError("inventory-file-short")
            digest.update(chunk)
            remaining -= len(chunk)
        after = os.fstat(stream.fileno())
        if stream.read(1) or before.st_mtime_ns != after.st_mtime_ns or candidate.resolve(strict=True) != physical:
            raise ValueError("inventory-file-changed")
    return {"path": path, "status": "present", "listedBy": listed_by,
            "resolvedPath": str(physical), "resolvedListedBy": owners(str(physical), read_query),
            "bytes": before.st_size, "sha256": digest.hexdigest()}


def collect(env, os_release, read_query=query, evidence=file_evidence):
    bound = identity(env, os_release)
    rows = installed_state(read_query)
    by_package = {(name, arch): (version, state) for name, version, arch, state in rows}
    registry = []
    if any(name == "at-spi2-core" and state == "ii " for name, _, _, state in rows):
        registry = [path for path in read_query("-L", "at-spi2-core").splitlines()
                    if path.endswith("/at-spi2-registryd")]
        if len(registry) > 1 or any(not re.fullmatch(r"/usr/(?:libexec|lib/at-spi2-core|lib/x86_64-linux-gnu)/at-spi2-registryd", path)
                                    for path in registry):
            raise ValueError("inventory-registry-path")
    files = [evidence(path, read_query) for path in (*PATHS, *registry)]
    typelib = next(item for item in files if item["path"] == ATSPI)
    package = by_package.get(("gir1.2-atspi-2.0", "amd64"))
    if typelib["status"] == "missing":
        provenance = "package-installed-file-missing" if package and package[1] == "ii " else "package-and-file-unavailable"
    elif (package and package[1] == "ii " and typelib["resolvedPath"] == ATSPI
          and set(typelib["listedBy"]) in ({"gir1.2-atspi-2.0"}, {"gir1.2-atspi-2.0:amd64"})):
        provenance = "canonical-dpkg-owned-file"
    else:
        provenance = "typelib-provenance-unverified"
    return {
        "schema": "burrata.noble-atspi-inventory.v1", "scope": "installed-inventory-only",
        "identity": bound, "installedStateSha256": hashlib.sha256(canonical(rows)).hexdigest(),
        "packageState": rows, "files": files, "typelibProvenance": provenance,
        "loaderEnvironmentPresent": {key: key in env for key in
                                     ("GI_TYPELIB_PATH", "LD_LIBRARY_PATH", "PYTHONPATH")},
    }


if __name__ == "__main__":
    with open("/etc/os-release", "rb") as source:
        release = source.read(8193)
    if len(release) > 8192 or sys.version_info[:2] != (3, 12) or not sys.flags.isolated:
        raise SystemExit("inventory-interpreter-or-distro")
    receipt = canonical(collect(os.environ, release))
    if len(receipt) > MAX_OUTPUT:
        raise SystemExit("inventory-receipt-bound")
    with open(sys.argv[1], "xb") as output:
        output.write(receipt)
