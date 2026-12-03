"""Combine reviewed producer metadata and payload custody without reading installers."""
from hashlib import sha256
import json
from pathlib import Path
import re
import subprocess
import sys

from jsonschema import Draft7Validator
from collect_desktop_producer import RUN, WORKFLOW, EXECUTION, PRODUCT, EXPECTED

HEAD = "79bb11fc9011fd3c852c28401518bf8a2035d96c"
TREE = "90c4ed87ddccd1b16361ceb567dc9249a3759860"
MANIFEST = "c2dae947c280e23657c28c511f1bcdc91a360621259c7bd10bdfbf95d4afc865"
TOOL_ROOT = "usr/lib/Burrata/resources/tools/x86_64-unknown-linux-gnu"
MEMBERS = {"AppRun", "usr/bin/burrata", f"{TOOL_ROOT}/burrata-mcp", f"{TOOL_ROOT}/node",
           "usr/lib/Burrata/resources/mcp/server.cjs",
           "usr/lib/x86_64-linux-gnu/webkit2gtk-4.1/WebKitWebProcess"}


def encoded(obj):
    return (json.dumps(obj, sort_keys=True, separators=(",", ":")) + "\n").encode()


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def check_hex(value):
    return isinstance(value, str) and re.fullmatch(r"[0-9a-f]{64}", value) is not None


def template(bundle, producer, custody):
    if digest(bundle / "COMPONENTS.sha256") != MANIFEST:
        raise ValueError("Unreviewed observer bundle")
    subprocess.run(["sha256sum", "--check", "--strict", "--quiet", "COMPONENTS.sha256"],
                   cwd=bundle, check=True)
    run = producer["producer"]
    expected = {"id": RUN, "workflow_id": WORKFLOW, "head_sha": EXECUTION, "head_branch": "main",
                "event": "workflow_dispatch", "run_attempt": 1, "status": "completed", "conclusion": "success"}
    if run != expected or producer["productSha"] != PRODUCT or set(producer["jobs"]) != set(EXPECTED):
        raise ValueError("Reviewed terminal producer required")
    artifact, = (item for item in producer["artifacts"] if item["name"] == f"burrata-linux-x64-{PRODUCT}")
    zip_hash = artifact["digest"].removeprefix("sha256:")
    if artifact["expired"] is not False or not check_hex(zip_hash) or artifact["digest"] != f"sha256:{zip_hash}":
        raise ValueError("Expected valid producer archive metadata")
    identity = {"producerRun": RUN, "producerHead": EXECUTION, "artifactId": artifact["id"],
                "productSha": PRODUCT, "productTree": TREE,
                "zipBytes": artifact["size_in_bytes"], "zipSha256": zip_hash}
    members = custody["members"]
    smoke, = (item for item in producer["artifacts"] if item["name"] == f"smoke-evidence-linux-x64-{PRODUCT}")
    fields = {"schema", "appImageSha256", "members", "appImageBytes", "appImageMember",
              "smokeArtifactId", "smokeZipSha256", "smokeReceiptSha256", "scope"}
    if (set(custody) != set(identity) | fields
            or custody["schema"] != "burrata.desktop-custody.v1"
            or custody["scope"] != {"kind": "hosted-owned-squashfs", "collected": True, "scratchRemoved": True}
            or any(custody[key] != value for key, value in identity.items())
            or custody["smokeArtifactId"] != smoke["id"] or smoke["expired"] is not False
            or smoke["digest"] != f"sha256:{custody['smokeZipSha256']}"
            or not all(check_hex(custody[key]) for key in ("smokeZipSha256", "smokeReceiptSha256"))
            or not re.fullmatch(r"installers/[A-Za-z0-9_.+-]+\.AppImage", custody["appImageMember"])
            or type(custody["appImageBytes"]) is not int or not 1 <= custody["appImageBytes"] <= 1_610_612_736
            or set(members) != MEMBERS
            or not all(check_hex(value) for value in (*members.values(), custody["appImageSha256"]))):
        raise ValueError("Independent payload custody does not match producer")
    actors = {}
    for file in sorted(bundle.glob("*actor-pin.json")):
        pin, = json.loads(file.read_text()).items()
        if pin[0] in actors:
            raise ValueError("Duplicate actor pin")
        actors[pin[0]] = pin[1]
    routes = bundle / "routes"
    track_module, track_fixture = routes / "track_info_lane.py", routes / "track-info-combined.fixture.json"
    actors["trackInfo"] = dict(module=track_module.name, sha256=digest(track_module), fixture=track_fixture.name,
                              fixtureSha256=digest(track_fixture), seconds=55)
    schema = json.loads((bundle / "receipt.schema.json").read_text())
    provenance = {**identity, "producerWorkflow": WORKFLOW, "appImageSha256": custody["appImageSha256"],
                  "executableSha256": members["usr/bin/burrata"], "observerHead": HEAD,
                  "observerWorkflow": 383929453, "observerRun": None, "attempt": 1,
                  "fixtureSha256": sha256(encoded({"bundleManifest": MANIFEST, "actors": actors})).hexdigest()}
    Draft7Validator(schema["properties"]["provenance"]).validate({**provenance, "observerRun": 1})
    return {"provenance": provenance, "members": members, "actors": actors}


if __name__ == "__main__":
    bundle, producer, custody, expected_custody_sha, out = sys.argv[1:]
    custody = Path(custody)
    if not check_hex(expected_custody_sha) or digest(custody) != expected_custody_sha:
        raise ValueError("Independent reviewed custody digest required")
    value = template(Path(bundle), json.loads(Path(producer).read_text()), json.loads(custody.read_text()))
    with Path(out).open("xb") as output:
        output.write(encoded(value))
