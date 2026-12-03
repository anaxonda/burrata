"""No-install Noble namespace capability using two verified typelib files."""
import ctypes
import errno
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path, PurePosixPath
import re
import stat
import subprocess
import sys
import tarfile
import tempfile
import urllib.request

HERE = Path(__file__).resolve().parent
BRANCH = "refs/heads/codex-schema16-noble-namespace-two-state-held"
WORKFLOW = f"anaxonda/burrata/.github/workflows/smoke-installed.yml@{BRANCH}"
CLOSURE = "0bce07ebdedaea9c230e02351b482f1a1eed0d161fb30ee1781f0ba04a13ae8d"
CLOSURE_BASELINE = "e7ce54540df0bcc4a4da19428c56e68ce9631009a1bb3e6c80cc261ae11a3279"
APPROVED_STATES = {CLOSURE_BASELINE, "e24bd833f297260bdd60d68c7be62e1a61d0c458fb244bf27b73744370aee45a"}
REQUIRED_TUPLES = {
    ('gir1.2-girepository-2.0', '1.80.1-1', 'amd64', 'ii '),
    ('gir1.2-glib-2.0', '2.80.0-6ubuntu3.10', 'amd64', 'ii '),
    ('libatspi2.0-0t64', '2.52.0-1build1', 'amd64', 'ii '),
    ('libc6', '2.39-0ubuntu8.12', 'amd64', 'ii '),
    ('libcairo-gobject2', '1.18.0-3build1', 'amd64', 'ii '),
    ('libdbus-1-3', '1.14.10-4ubuntu4.1', 'amd64', 'ii '),
    ('libgirepository-1.0-1', '1.80.1-1', 'amd64', 'ii '),
    ('libglib2.0-0t64', '2.80.0-6ubuntu3.10', 'amd64', 'ii '),
    ('libseccomp2', '2.5.5-1ubuntu3.1', 'amd64', 'ii '),
    ('libx11-6', '2:1.8.7-1ubuntu0.1', 'amd64', 'ii '),
    ('libxi6', '2:1.8.1-1ubuntu0.1', 'amd64', 'ii '),
    ('python3-gi', '3.48.2-1', 'amd64', 'ii '),
    ('python3.12-minimal', '3.12.3-1ubuntu0.17', 'amd64', 'ii '),
}
OS_RELEASE = "87458b3b1f1ca0e5c693ade771de7007c3783bdc692fa6b39eb6414bf2af2763"
IMAGE_VERSION = "20261129.29.1"
PACKAGES = {"gir1.2-atspi-2.0": "Atspi-2.0.typelib", "gir1.2-freedesktop": "DBus-1.0.typelib"}
MEMBER_ROOT = "usr/lib/x86_64-linux-gnu/girepository-1.0"
FILE_PINS = {
    "/usr/bin/python3.12": "e50d468e8b0adfb05733f5b87b3cff34829c4a8c1aea50c865aa8bdfe4bb150f",
    "/usr/lib/python3/dist-packages/gi/_gi.cpython-312-x86_64-linux-gnu.so":
        "ccea8fd632c76c13635f6a81b2dc5e7e22a8de396821607e96a236880c3c0ecc",
    "/usr/lib/x86_64-linux-gnu/libatspi.so.0.0.1":
        "4af877d2d235b7eaab015abe6d81b82c82fe506a5d71403b9bbdfcbce99e8141",
}


class Refusal(ValueError):
    pass


def require(ok, reason):
    if not ok:
        raise Refusal(reason)


def digest(raw):
    return hashlib.sha256(raw).hexdigest()


def hash_file(path):
    with Path(path).open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def dispatch(env):
    sha, run = env.get("GITHUB_SHA", ""), env.get("GITHUB_RUN_ID", "")
    expected = {
        "GITHUB_ACTIONS": "true", "GITHUB_REPOSITORY": "anaxonda/burrata",
        "GITHUB_REPOSITORY_ID": "1418340341", "GITHUB_EVENT_NAME": "workflow_dispatch",
        "GITHUB_REF": BRANCH, "GITHUB_WORKFLOW_REF": WORKFLOW,
        "GITHUB_WORKFLOW_SHA": sha, "GITHUB_RUN_ATTEMPT": "1",
        "GITHUB_JOB": "schema16-noble-namespace-two-state",
        "RUNNER_ENVIRONMENT": "github-hosted", "RUNNER_OS": "Linux", "RUNNER_ARCH": "X64",
    }
    require(all(env.get(k) == v for k, v in expected.items())
            and re.fullmatch(r"[0-9a-f]{40}", sha) and re.fullmatch(r"[1-9][0-9]{0,15}", run),
            "dispatch-identity")
    return {"workflowId": 384444986, "sourceCommit": sha, "workflowCommit": sha,
            "runId": int(run), "attempt": 1}


def admit_state(rows, canonical):
    state = digest(canonical(rows))
    require(state in APPROVED_STATES, "installed-state-drift")
    require(REQUIRED_TUPLES.issubset(map(tuple, rows)), "required-package-tuple-drift")
    return state


def baseline(env):
    require(env.get("ImageOS") == "ubuntu24" and env.get("ImageVersion") == IMAGE_VERSION
            and os.uname().machine == "x86_64" and sys.version_info[:2] == (3, 12)
            and sys.flags.isolated and hash_file("/etc/os-release") == OS_RELEASE, "runner-image-drift")
    spec = importlib.util.spec_from_file_location("reviewed_inventory", HERE.parent / "schema16-noble-inventory/inventory.py")
    inventory = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(inventory)
    status = Path("/var/lib/dpkg/status")
    raw_state = hash_file(status)
    state = admit_state(inventory.installed_state(inventory.query), inventory.canonical)
    require(all(hash_file(path) == pin for path, pin in FILE_PINS.items()), "distro-abi-file-drift")
    require(Path("/usr/lib/x86_64-linux-gnu/libatspi.so.0").resolve(strict=True)
            == Path("/usr/lib/x86_64-linux-gnu/libatspi.so.0.0.1"), "distro-library-alias-drift")
    for member in PACKAGES.values():
        require(not os.path.lexists("/" + MEMBER_ROOT + "/" + member), "canonical-typelib-already-present")
    require(hash_file(status) == raw_state, "dpkg-state-changed-during-sample")
    return state, raw_state


def load_closure(raw):
    require(digest(raw) == CLOSURE, "signed-closure-digest")
    closure = json.loads(raw)
    require(closure["installedStateSha256"] == CLOSURE_BASELINE
            and closure["inventoryImageVersion"] == IMAGE_VERSION
            and closure["inventoryRun"] == 47208873052
            and {item["Package"] for item in closure["selected"]} == set(PACKAGES)
            and len(closure["selected"]) == 2, "signed-closure-shape")
    return closure


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


def acquire(snapshot, row, destination):
    require(snapshot == "20261129T000000Z" and row["Architecture"] == "amd64"
            and re.fullmatch(r"pool/main/[a-z]/[a-z0-9+.-]+/[a-zA-Z0-9+._~-]+\.deb", row["Filename"])
            and 0 < row["Size"] <= 64 * 1024, "archive-row")
    url = f"https://snapshot.ubuntu.com/ubuntu/{snapshot}/{row['Filename']}"
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())
    with opener.open(url, timeout=10) as response:
        raw = response.read(row["Size"] + 1)
    require(len(raw) == row["Size"] and digest(raw) == row["SHA256"], "archive-authentication")
    with destination.open("xb") as output:
        output.write(raw)


def member_bytes(tar, entry, maximum):
    require(entry.isfile() and not entry.mode & 0o7000 and 0 < entry.size <= maximum, "unexpected-tar-member")
    source = tar.extractfile(entry)
    with source:
        raw = source.read(maximum + 1)
    require(len(raw) == entry.size, "short-tar-member")
    return raw


def control_audit(raw, row):
    audit = {}
    control = None
    with tarfile.open(fileobj=io.BytesIO(raw), mode="r:") as tar:
        for entry in tar:
            name = entry.name.removeprefix("./")
            if name in ("", ".") and entry.isdir():
                continue
            require(name in {"control", "md5sums", "conffiles", "preinst", "postinst", "prerm", "postrm", "config", "triggers"}
                    and name not in audit, "unexpected-control-entry")
            data = member_bytes(tar, entry, 64 * 1024)
            audit[name] = digest(data)
            if name == "control":
                control = data.decode()
    require(control is not None, "missing-control")
    fields = {}
    for line in control.splitlines():
        if line and not line[0].isspace():
            key, delimiter, value = line.partition(": ")
            require(bool(delimiter) and key not in fields, "control-field-shape")
            fields[key] = value
    for key in ("Package", "Version", "Architecture", "Depends", "Provides", "Replaces",
                "Pre-Depends", "Conflicts", "Breaks", "Recommends"):
        require(fields.get(key, "") == row.get(key, ""), "control-metadata-mismatch")
    executable_control = bool(set(audit) - {"control", "md5sums"})
    return audit, executable_control


def typelib(raw, member):
    found = None
    expected = f"{MEMBER_ROOT}/{member}"
    with tarfile.open(fileobj=io.BytesIO(raw), mode="r:") as tar:
        for entry in tar:
            name = entry.name.removeprefix("./")
            if name != expected:
                continue
            require(found is None, "duplicate-typelib")
            found = member_bytes(tar, entry, 512 * 1024)
    require(found is not None and found.startswith(b"GOBJ\nMETADATA\r\n\x1a"), "missing-or-invalid-typelib")
    return found


def deb_tar(mode, path):
    raw = subprocess.check_output(("/usr/bin/dpkg-deb", mode, str(path)), timeout=8,
                                  env={"PATH": "/usr/bin:/bin", "LC_ALL": "C.UTF-8"})
    require(len(raw) <= 2 * 1024**2, "deb-tar-bound")
    return raw


def block_runtime():
    """Apply a native syscall filter before importing any GI module."""
    lib = ctypes.CDLL("/usr/lib/x86_64-linux-gnu/libseccomp.so.2")
    lib.seccomp_init.argtypes = [ctypes.c_uint32]
    lib.seccomp_init.restype = ctypes.c_void_p
    lib.seccomp_rule_add.argtypes = [ctypes.c_void_p, ctypes.c_uint32, ctypes.c_int, ctypes.c_uint]
    lib.seccomp_syscall_resolve_name.argtypes = [ctypes.c_char_p]
    lib.seccomp_load.argtypes = [ctypes.c_void_p]
    lib.seccomp_release.argtypes = [ctypes.c_void_p]
    ctx = lib.seccomp_init(0x7fff0000)  # SCMP_ACT_ALLOW
    require(bool(ctx), "no-service-filter-init")
    try:
        for name in (b"socket", b"socketpair", b"connect", b"execve", b"execveat", b"fork",
                     b"vfork", b"clone", b"clone3", b"io_uring_setup"):
            number = lib.seccomp_syscall_resolve_name(name)
            require(number >= 0 and lib.seccomp_rule_add(ctx, 0x00050000 | errno.EPERM, number, 0) == 0,
                    "no-service-filter-rule")
        require(lib.seccomp_load(ctx) == 0, "no-service-filter-load")
    finally:
        lib.seccomp_release(ctx)


def probe(overlay):
    require(os.environ.get("GI_TYPELIB_PATH") == str(overlay), "overlay-path")
    block_runtime()
    import gi
    gi.require_version("Atspi", "2.0")
    gi.require_version("GIRepository", "2.0")
    from gi.repository import Atspi, GIRepository
    repo = GIRepository.Repository.get_default()
    for name in ("Atspi", "DBus"):
        path = repo.get_typelib_path(name)
        require(path is not None and Path(path).parent == overlay, "typelib-source-mismatch")
    require(repo.get_version("Atspi") == "2.0" and hasattr(Atspi, "Accessible"), "namespace-unavailable")
    print("namespace-loaded")


def observe(env, receipt):
    stage = "baseline"
    try:
        initial = baseline(env)
        receipt["admittedInstalledStateSha256"] = initial[0]
        closure = load_closure((HERE / "closure.json").read_bytes())
        with tempfile.TemporaryDirectory(prefix="noble-namespace-") as directory:
            root = Path(directory)
            overlay = root / "typelibs"
            overlay.mkdir(mode=0o700)
            receipt["archives"] = []
            for row in closure["selected"]:
                stage = "archive"
                package = row["Package"]
                archive = root / (package + ".deb")
                acquire(closure["snapshot"], row, archive)
                stage = "control"
                audit, executable_control = control_audit(deb_tar("--ctrl-tarfile", archive), row)
                receipt["archives"].append({"package": package, "sha256": row["SHA256"], "controlFiles": audit})
                require(not executable_control, "scripts-or-triggers-present")
                stage = "typelib"
                name = PACKAGES[package]
                data = typelib(deb_tar("--fsys-tarfile", archive), name)
                with (overlay / name).open("xb") as output:
                    output.write(data)
                receipt["archives"][-1]["typelibSha256"] = digest(data)
            stage = "namespace"
            process = subprocess.run(
                ("/usr/bin/python3.12", "-I", "-B", __file__, "--probe", str(overlay)),
                env={"PATH": "/usr/bin:/bin", "LANG": "C.UTF-8", "HOME": str(root),
                     "GI_TYPELIB_PATH": str(overlay)}, stdin=subprocess.DEVNULL,
                capture_output=True, timeout=15,
            )
            require(process.returncode == 0 and process.stdout == b"namespace-loaded\n", "isolated-namespace-refused")
            stage = "teardown"
        require(not root.exists(), "overlay-cleanup-unconfirmed")
        receipt["scratchRemoved"] = True
        stage = "final-inventory"
        require(baseline(env) == initial, "dpkg-state-changed")
        receipt.update(result="overlay-namespace-capable", installedStateUnchanged=True)
        return 0
    except Refusal as error:
        receipt.update(result="refused", stage=stage, reason=str(error))
    except (OSError, ValueError, subprocess.SubprocessError, tarfile.TarError):
        receipt.update(result="refused", stage=stage, reason="operation-failed")
    return 1


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--probe":
        probe(Path(sys.argv[2]))
    elif len(sys.argv) == 2:
        info = dispatch(os.environ)
        receipt = {"schema": "burrata.noble-atspi-overlay-capability.v1", "identity": info,
                   "closureSha256": CLOSURE, "imageVersion": IMAGE_VERSION,
                   "closureBaselineSha256": CLOSURE_BASELINE, "installedStateUnchanged": False, "scratchRemoved": False}
        status = observe(os.environ, receipt)
        with open(sys.argv[1], "x", encoding="utf-8") as output:
            json.dump(receipt, output, sort_keys=True)
            output.write("\n")
        raise SystemExit(status)
    else:
        raise SystemExit("unexpected invocation")
