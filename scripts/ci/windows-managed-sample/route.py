"""Owned Windows stock-order diagnostic. Admission and receipt only."""
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from project_sample import CASES, CREATION, SPOTIFY, project, sample

REPO = "anaxonda/burrata"
REF = "refs/heads/codex-windows-managed-stock-sample-held"
PRODUCT = "36d0981ed0e1ed348321cc3ac18aae41133f0f80"
WORKFLOW = "04209b9d698c0964790c6be00fb4f3bebb39c77b"
SOURCE = Path("src-tauri/src/managed_provider_session.rs")
PREIMAGE = "12fa6ef96edda03a772d498b161f5093b9ab93d2"
PATCHED = "8941f3e5994d0ba64ce6dd373036bf7d5de38471"
OVERLAY = "11c7893c358d708e21c2d2ef5fd0e70de802c1c0c47a49b0c1bb038cadcebf23"
CARGO = ("cargo", "test", "--workspace", "--locked", "--color", "never")
LIMIT = 32 * 1024**2
SCHEMA = "burrata.windows-managed-provider-stock-sample.v1"


def bound(path, limit):
    if path.is_symlink() or not path.is_file():
        raise ValueError("receipt-file-shape")
    with path.open("rb") as stream:
        raw = stream.read(limit + 1)
    if not 0 < len(raw) <= limit:
        raise ValueError("receipt-file-bound")
    return raw


def output(*argv):
    return subprocess.check_output(argv, stdin=subprocess.DEVNULL, timeout=15)


def text(*argv):
    return output(*argv).decode().strip()


def identity(env, read=text):
    expected = {"GITHUB_ACTIONS": "true", "GITHUB_REPOSITORY": REPO,
                "GITHUB_REPOSITORY_ID": "1418340341", "GITHUB_EVENT_NAME": "workflow_dispatch",
                "GITHUB_RUN_ATTEMPT": "1", "GITHUB_JOB": "test", "RUNNER_OS": "Windows",
                "RUNNER_ENVIRONMENT": "github-hosted", "MANAGED_SAMPLE": "true", "GITHUB_REF": REF,
                "GITHUB_WORKFLOW_REF": f"{REPO}/.github/workflows/ci.yml@{REF}"}
    sha, run = env.get("GITHUB_SHA", ""), env.get("GITHUB_RUN_ID", "")
    if (any(env.get(k) != v for k, v in expected.items()) or not re.fullmatch(r"[a-f0-9]{40}", sha)
            or sha != env.get("GITHUB_WORKFLOW_SHA") or sha != env.get("MANAGED_SAMPLE_SHA")
            or not re.fullmatch(r"[1-9][0-9]{0,15}", run)):
        raise ValueError("workflow-admission")
    actual = read("git", "rev-parse", "HEAD", "HEAD^", "HEAD:.github/workflows/ci.yml",
                  f"HEAD:{SOURCE.as_posix()}").splitlines()
    if actual != [sha, PRODUCT, WORKFLOW, PREIMAGE]:
        raise ValueError("checkout-admission")
    return dict(workflowId=383929453, workflowBlob=WORKFLOW, run=int(run), attempt=1,
                job="test", runner="windows-2022", ref=REF, execution=sha, product=PRODUCT,
                overlaySha256=OVERLAY)


def owned_paths(fixture, stage, env):
    root = Path(env["RUNNER_TEMP"]).resolve(strict=True)
    if fixture != root / "burrata-native-playback" or stage != root / "managed-provider-sample":
        raise ValueError("scratch-admission")
    if stage.is_symlink() or fixture.is_symlink():
        raise ValueError("scratch-symlink")


def inode(path):
    info = path.stat()
    if path.is_symlink() or not path.is_dir() or not info.st_ino:
        raise ValueError("evidence-owner")
    return [info.st_dev, info.st_ino]


def record(path, value):
    raw = (json.dumps(value, sort_keys=True, separators=(",", ":")) + "\n").encode()
    if len(raw) > 8192:
        raise ValueError("receipt-bound")
    with path.open("xb") as stream:
        stream.write(raw)


def stock(command, log):
    # Preserve the stock suite.log for the normal decode check. Stop recording
    # after the cap while draining the child, then refuse diagnostic credit.
    total = 0
    with log.open("xb") as saved, subprocess.Popen(command, stdout=subprocess.PIPE) as child:
        while raw := child.stdout.read1(65536):
            take = max(0, LIMIT - total)
            if take:
                saved.write(raw[:take])
                sys.stdout.buffer.write(raw[:take])
                sys.stdout.buffer.flush()
            total += len(raw)
        return child.wait(), total <= LIMIT


def unavailable():
    return {case: {"coverage": "unavailable", "samples": []} for case in ("spotify", "creation")}


def capture(fixture, stage, binding):
    if text("node", "--version") != "v24.21.0" or not text("rustc", "--version").startswith("rustc 1.100.1 (20ddd0171 "):
        raise ValueError("toolchain-admission")
    if output("git", "diff", "--cached", "--name-only"):
        raise ValueError("index-admission")
    if fixture.resolve(strict=True) != fixture or not (fixture / "sine-440hz.wav").is_file():
        raise ValueError("stock-fixture-admission")
    original = bound(SOURCE, 512 * 1024)
    normalized = output("git", "cat-file", "blob", PREIMAGE)
    if original.replace(b"\r\n", b"\n") != normalized:
        raise ValueError("source-admission")
    encoded_patch = bound(HERE / "managed-provider-sample.patch.b64", 64 * 1024)
    raw_patch = base64.b64decode(b"".join(encoded_patch.split()), validate=True)
    if hashlib.sha256(raw_patch).hexdigest() != OVERLAY:
        raise ValueError("patch-admission")
    stage.mkdir()
    stage_id = inode(stage)
    patch = stage / "sample.patch"
    with patch.open("xb") as stream:
        stream.write(raw_patch)
    apply = ("git", "-c", "core.autocrlf=false", "apply")
    provisional = dict(schema=SCHEMA, identity=binding, owner=stage_id, suite="unavailable",
                       projection="unavailable", reverse="unavailable", samples=unavailable())
    log = fixture / "suite.log"
    try:
        SOURCE.write_bytes(normalized)
        output(*apply, "--check", str(patch))
        output(*apply, str(patch))
        if text("git", "hash-object", "--no-filters", str(SOURCE)) != PATCHED:
            raise ValueError("patched-source-admission")
        try:
            code, within_bound = stock(CARGO, log)
            provisional["suite"] = "passed" if code == 0 else "failed"
            if not within_bound:
                provisional["projection"] = "refused"
                return 1
            try:
                with log.open(encoding="utf-8", errors="strict") as stream:
                    provisional["samples"] = project(stream)
            except (ValueError, UnicodeError):
                provisional["projection"] = "refused"
                return 1
            provisional["projection"] = (
                "observed" if any(item["samples"] for item in provisional["samples"].values()) else "unavailable")
            return code
        finally:
            output(*apply, "--reverse", "--check", str(patch))
            output(*apply, "--reverse", str(patch))
            if SOURCE.read_bytes() != normalized:
                raise ValueError("reversal-parity")
            provisional["reverse"] = "passed"
    finally:
        SOURCE.write_bytes(original)
        if SOURCE.read_bytes() != original or inode(stage) != stage_id:
            raise ValueError("restoration-ownership")
        provisional["restore"] = "passed"
        record(stage / "provisional.json", provisional)


def verify_projection(value):
    if set(value) != {"schema", "identity", "owner", "suite", "projection", "reverse", "samples", "restore"}:
        raise ValueError("receipt-shape")
    if (value["suite"] not in {"passed", "failed", "unavailable"}
            or value["projection"] not in {"observed", "unavailable", "refused"}
            or value["reverse"] not in {"passed", "unavailable"}
            or set(value["samples"]) != {"spotify", "creation"}):
        raise ValueError("receipt-enum")
    for key, selector in (("spotify", SPOTIFY), ("creation", CREATION)):
        section = value["samples"][key]
        if set(section) != {"coverage", "samples"} or type(section["samples"]) is not list:
            raise ValueError("receipt-samples")
        rows = section["samples"]
        if section["coverage"] != ("observed" if rows else "unavailable"):
            raise ValueError("receipt-coverage")
        if [entry["case"] for entry in rows] != CASES[selector][:len(rows)]:
            raise ValueError("receipt-order")
        fields = ("case", "phase", "kind", "transport", "receipt")
        for entry in rows:
            if set(entry) != set(fields):
                raise ValueError("receipt-sample-fields")
            sample("managed-provider-ci-v1 " + " ".join(f"{key}={entry[key]}" for key in fields))
    has_samples = any(section["samples"] for section in value["samples"].values())
    if (has_samples != (value["projection"] == "observed")
            or has_samples and value["suite"] != "failed"):
        raise ValueError("receipt-coverage-scope")


def seal(fixture, stage, binding, decode):
    value = json.loads(bound(stage / "provisional.json", 8192))
    verify_projection(value)
    if (value["schema"] != SCHEMA or value["identity"] != binding or value["owner"] != inode(stage)
            or value["restore"] != "passed" or os.path.lexists(fixture)
            or decode not in {"success", "failure"}):
        raise ValueError("receipt-teardown")
    if bound(SOURCE, 512 * 1024).replace(b"\r\n", b"\n") != output("git", "cat-file", "blob", PREIMAGE):
        raise ValueError("receipt-restoration")
    del value["owner"]
    value["stockDecode"] = decode
    value["fixtureRemoved"] = True
    record(stage / "receipt.json", value)


if __name__ == "__main__":
    if not sys.flags.isolated or len(sys.argv) != 4:
        raise SystemExit("diagnostic admission")
    action, *paths = sys.argv[1:]
    fixture, stage = map(Path, paths)
    owned_paths(fixture, stage, os.environ)
    pin = identity(os.environ)
    if action == "capture":
        raise SystemExit(capture(fixture, stage, pin))
    if action == "seal":
        seal(fixture, stage, pin, os.environ.get("MANAGED_SAMPLE_DECODE"))
    else:
        raise SystemExit("diagnostic action")
