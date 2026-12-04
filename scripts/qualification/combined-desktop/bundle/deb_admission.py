"""Materialize exact installed startup pins and admit the DEB package members."""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import stat
import sys

from observe import load_driver
from deb_runtime import SMOKE_SHA

PRODUCT = "ad043f60dbf4db211c30eed909511eb315ee4752"
TREE = "e4b4d7531e842a2689d1c7307e743abea9296417"
REF = "codex2-ad043f60-deb-live-pidfd-startup-held"
HERE = Path(__file__).resolve().parent
EXPECTED = {
    "productSha": PRODUCT, "productTree": TREE, "producerRun": 47217375084,
    "producerHead": "e26703b194c6b28a04cdb8edf01fc36f49db3300", "producerWorkflow": 383929454,
    "artifactId": 15783595000, "zipBytes": 265502406,
    "zipSha256": "ea850a3dedd8a522ad72ff54611db10ae6ebdfc80fbaf92f2101360bd84a3684",
    "custodyRun": 47232335790, "custodyArtifactId": 15785374416,
    "custodyReceiptSha256": "71b958b5d48734834c8a184bb81d1cd36f34f54b5c7f0b70b86a3d762382fd23",
    "debBytes": 265502244, "debSha256": "bb78a50a25bf4c2ec762d4ffe3c05c0948e770f2b5a6f7414735319255585ffe",
    "attempt": 1, "observerWorkflow": 383929453,
}
RESOURCE_ROOT = Path("/usr/lib/Burrata/resources")
APP = Path("/usr/bin/burrata")
TOOL_ROOT = "tools/x86_64-unknown-linux-gnu"
MCP_NAMES = ("mcp/server.cjs", f"{TOOL_ROOT}/burrata-mcp", f"{TOOL_ROOT}/node")


def custody():
    raw = (HERE / "deb-custody-receipt.json").read_bytes()
    if hashlib.sha256(raw).hexdigest() != EXPECTED["custodyReceiptSha256"]:
        raise ValueError("Exact verified DEB custody receipt required")
    evidence = json.loads(raw)
    fields = {
        "schema": "burrata.deb-custody.v1",
        **{key: EXPECTED[key] for key in
           ("producerRun", "producerWorkflow", "producerHead", "productSha", "productTree")},
        "archive": {"id": EXPECTED["artifactId"], "size": EXPECTED["zipBytes"], "sha256": EXPECTED["zipSha256"]},
        "scope": {"kind": "hosted-owned-deb-stream", "collected": True, "scratchRemoved": True},
        "deb": {"member": "Burrata_0.1.66_amd64.deb", "bytes": EXPECTED["debBytes"], "sha256": EXPECTED["debSha256"]},
        "control": {"Package": "burrata", "Version": "0.1.66", "Architecture": "amd64"},
    }
    protected = {str(path).removeprefix("/") for path in (APP, *(RESOURCE_ROOT / leaf for leaf in MCP_NAMES))}
    if (set(evidence) != set(fields) | {"members"} or any(evidence[key] != value for key, value in fields.items())
            or set(evidence["members"]) != protected):
        raise ValueError("DEB custody package, tuple or member set")
    return evidence


def check_custody_archive(run, artifact):
    head = "877e63fd5f9160424a8efda800fe2f1b8034b0ef"
    branch = "codex2-ad043f60-deb-custody-held"
    expected_run = dict(id=EXPECTED["custodyRun"], workflow_id=383929453, head_sha=head,
                        head_branch=branch, event="workflow_dispatch", run_attempt=1,
                        status="completed", conclusion="success")
    expected_artifact = dict(id=EXPECTED["custodyArtifactId"], name="burrata-deb-custody-receipt",
                             size_in_bytes=854, expired=False,
                             digest="sha256:2cd6e770429953364bc85831048d7760af907c27744ba9a44b74ce8dd287e110")
    expected_link = dict(id=EXPECTED["custodyRun"], head_sha=head, head_branch=branch)
    for actual, expected in ((run, expected_run), (artifact, expected_artifact),
                             (artifact["workflow_run"], expected_link)):
        if any(actual.get(key) != value for key, value in expected.items()):
            raise ValueError("Original DEB custody archive identity")
    custody()


def file_identity(path, size):
    if path.resolve(strict=True) != path or not path.is_file():
        raise ValueError("Noncanonical DEB input or installed member")
    digest = hashlib.sha256()
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as source:
        original = os.fstat(source.fileno())
        if not stat.S_ISREG(original.st_mode) or original.st_size != size:
            raise ValueError("DEB evidence size or type changed")
        count = 0
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            count += len(chunk)
            if count > original.st_size:
                raise ValueError("DEB evidence grew while hashing")
            digest.update(chunk)
        final = os.fstat(source.fileno())
        if (count != original.st_size or final.st_size != original.st_size
                or final.st_mtime_ns != original.st_mtime_ns or final.st_ctime_ns != original.st_ctime_ns):
            raise ValueError("DEB evidence changed while hashing")
    return {"size": count, "sha256": digest.hexdigest()}


def canonical(value):
    return (json.dumps(value, sort_keys=True, separators=(",", ":")) + "\n").encode()


def materialize(raw, expected_digest, env):
    if len(raw) > 16_384 or hashlib.sha256(raw).hexdigest() != expected_digest:
        raise ValueError("DEB startup template digest")
    custody()
    data = json.loads(raw)
    if set(data) != {"provenance", "actors"} or type(data["actors"]) is not dict or len(data["actors"]) != 8:
        raise ValueError("DEB startup seed keys")
    pin = data["provenance"]
    if (set(pin) != set(EXPECTED) | {"observerRun", "observerHead", "fixtureSha256"}
            or any(pin[key] != value for key, value in EXPECTED.items())
            or not re.fullmatch(r"[0-9a-f]{40}", pin["observerHead"])):
        raise ValueError("DEB startup provenance")
    fixture = {"bundleManifest": hashlib.sha256((HERE / "COMPONENTS.sha256").read_bytes()).hexdigest(),
               "actors": data["actors"]}
    if hashlib.sha256(canonical(fixture)).hexdigest() != pin["fixtureSha256"]:
        raise ValueError("DEB startup fixture identity")
    gates = {"GITHUB_ACTIONS": "true", "GITHUB_EVENT_NAME": "workflow_dispatch", "GITHUB_RUN_ATTEMPT": "1",
             "GITHUB_REPOSITORY": "anaxonda/burrata", "GITHUB_SHA": pin["observerHead"],
             "GITHUB_WORKFLOW_SHA": pin["observerHead"],
             "GITHUB_WORKFLOW_REF": f"anaxonda/burrata/.github/workflows/ci.yml@refs/heads/{REF}"}
    if (any(env.get(key) != val for key, val in gates.items())
            or pin["observerRun"] is not None or not re.fullmatch(r"[1-9][0-9]{0,18}", env.get("GITHUB_RUN_ID", ""))):
        raise ValueError("DEB startup workflow identity")
    pin["observerRun"] = int(env["GITHUB_RUN_ID"])
    return data


def install(deb, smoke_path, stage):
    evidence = custody()
    deb_pin = {"size": evidence["deb"]["bytes"], "sha256": evidence["deb"]["sha256"]}
    if file_identity(deb, deb_pin["size"]) != deb_pin:
        raise ValueError("Raw DEB bytes differ from verified custody")
    stock = load_driver(smoke_path, SMOKE_SHA)
    package, version, arch = [subprocess.check_output(
        ["dpkg-deb", "-f", str(deb), key], text=True, timeout=10
    ).strip() for key in ("Package", "Version", "Architecture")]
    if (package, version, arch) != tuple(evidence["control"][key] for key in ("Package", "Version", "Architecture")):
        raise ValueError("DEB control tuple")
    current = subprocess.run(["dpkg-query", "-W", "-f=${db:Status-Status}", package],
                             capture_output=True, text=True, timeout=10)
    if current.returncode == 0 and current.stdout not in {"not-installed", "config-files"}:
        raise ValueError("Runner already has Burrata")
    (stage / "install-begun").write_text(package + "\n")
    app, resources, installed = stock.install_linux(deb, stage)
    actual = subprocess.check_output(["dpkg-query", "-W", "-f=${Version}\t${Architecture}\t${db:Status-Status}", package],
                                     text=True, timeout=10)
    if installed != package or actual != f"{version}\t{arch}\tinstalled":
        raise ValueError("Installed DEB tuple mismatch")
    inventory = set(subprocess.check_output(["dpkg-query", "-L", package], text=True, timeout=10).splitlines())
    if (app, resources) != (APP, RESOURCE_ROOT) or file_identity(deb, deb_pin["size"]) != deb_pin:
        raise ValueError("Installed canonical paths or raw DEB changed")
    paths = {}
    for member, expected in evidence["members"].items():
        path = Path("/") / member
        if str(path) not in inventory or file_identity(path, expected["size"]) != expected:
            raise ValueError("Installed DEB member differs from verified custody")
        paths[path] = expected["sha256"]
    console = resources / TOOL_ROOT / "burrata-mcp"
    return dict(package=package, version=version, architecture=arch, app=str(app), console=str(console),
                paths={str(path): digest for path, digest in paths.items()})


if __name__ == "__main__":
    action, *args = sys.argv[1:]
    if action == "config":
        template, digest = args
        with Path(template).open("rb") as source:
            data = materialize(source.read(16_385), digest, os.environ)
    elif action == "custody-metadata":
        check_custody_archive(*(json.loads(Path(path).read_bytes()) for path in args))
        raise SystemExit(0)
    elif action == "install":
        data = install(*map(Path, args))
    else:
        raise SystemExit(2)
    sys.stdout.buffer.write(canonical(data))
