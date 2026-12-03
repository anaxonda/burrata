"""Materialize exact installed startup pins and admit the DEB package members."""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

from observe import load_driver
from deb_runtime import SMOKE_SHA

PRODUCT = "ad043f60dbf4db211c30eed909511eb315ee4752"
TREE = "e4b4d7531e842a2689d1c7307e743abea9296417"
REF = "codex2-ad043f60-deb-startup-held"
HERE = Path(__file__).resolve().parent
EXPECTED = {
    "productSha": PRODUCT, "productTree": TREE, "producerRun": 47217375084,
    "producerHead": "e26703b194c6b28a04cdb8edf01fc36f49db3300", "producerWorkflow": 383929454,
    "artifactId": 15783595000, "zipBytes": 265502406,
    "zipSha256": "ea850a3dedd8a522ad72ff54611db10ae6ebdfc80fbaf92f2101360bd84a3684",
    "custodyReceiptSha256": "7f19e0c32dcdc486f29104f0e096b9e3e36baf718dcf8da7767cac999acd571b",
    "attempt": 1, "observerWorkflow": 383929453,
}
TOOL_ROOT = "tools/x86_64-unknown-linux-gnu"
MCP_NAMES = ("mcp/server.cjs", f"{TOOL_ROOT}/burrata-mcp", f"{TOOL_ROOT}/node")


def canonical(value):
    return (json.dumps(value, sort_keys=True, separators=(",", ":")) + "\n").encode()


def materialize(raw, expected_digest, env):
    if len(raw) > 16_384 or hashlib.sha256(raw).hexdigest() != expected_digest:
        raise ValueError("DEB startup template digest")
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
    stock = load_driver(smoke_path, SMOKE_SHA)
    package, version, arch = [subprocess.check_output(
        ["dpkg-deb", "-f", str(deb), key], text=True, timeout=10
    ).strip() for key in ("Package", "Version", "Architecture")]
    if package != "burrata" or version not in {"0.1.66", "0.1.66-1"} or arch != "amd64":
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
    custody_raw = (HERE / "custody-receipt.json").read_bytes()
    if hashlib.sha256(custody_raw).hexdigest() != EXPECTED["custodyReceiptSha256"]:
        raise ValueError("Common-build custody pins")
    members = json.loads(custody_raw)["members"]
    paths = {app: members["usr/bin/burrata"], **{
        resources / rel: members[f"usr/lib/Burrata/resources/{rel}"] for rel in MCP_NAMES
    }}
    for path, digest in paths.items():
        if (not path.is_relative_to("/usr") or path.resolve(strict=True) != path
                or not path.is_file() or str(path) not in inventory):
            raise ValueError("Installed member identity")
        with path.open("rb") as source:
            actual = hashlib.sha256()
            for chunk in iter(lambda: source.read(1024 * 1024), b""):
                actual.update(chunk)
            if actual.hexdigest() != digest:
                raise ValueError("Installed common-build member differs")
    console = resources / TOOL_ROOT / "burrata-mcp"
    return dict(package=package, version=version, architecture=arch, app=str(app), console=str(console),
                paths={str(path): digest for path, digest in paths.items()})


if __name__ == "__main__":
    action, *args = sys.argv[1:]
    if action == "config":
        template, digest = args
        with Path(template).open("rb") as source:
            data = materialize(source.read(16_385), digest, os.environ)
    elif action == "install":
        data = install(*map(Path, args))
    else:
        raise SystemExit(2)
    sys.stdout.buffer.write(canonical(data))
