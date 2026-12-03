"""Held Windows-only test overlay for the Step C full matrix."""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

PRODUCT = "7308f3e4fc7e2e48c74d9b9871b6be62a4d67317"
CARRIER = "abb62185e8f1325647a497a9db7a89bbb18bd409"
UNIFIED_CARRIER = "d347f8b09a4b0d088a623686b16f99e750090580"
WORKFLOW = "110974c213e2ae4d8ad2bfe0f4a578f866168792"
REF = "refs/heads/codex4-step-c-wire-qualification"
FOCUS_LOG_LIMIT = 4 * 1024 * 1024
PATCH_SHA = "866485e3a139795c9c0e1e2b13b0def0a2616a7237d6eab9f4be7ab42ec72a4e"
FILES = {
    "src-tauri/src/native_http.rs": "b8a18ae2abb40c99870a3cb667aa7a91ceb0b93e",
    "src-tauri/src/managed_provider_session.rs": "12fa6ef96edda03a772d498b161f5093b9ab93d2",
}
SELECTORS = {
    "spotify": "managed_provider_session::tests::typed_worker_preserves_spotify_diagnostics_and_transport_classes",
    "creation-receipt": "managed_provider_session::verification_creation_receipt_tests::typed_worker_receipt_preserves_dispatch_without_string_framing_and_rejects_wrong_attempt",
    "range-missing-handshake": "native_output::native_http::tests::missing_range_handshake_cleanup_cancels_seek_and_releases_fixture",
    "range-positive-control": "native_output::native_http::tests::stream_download_cancellation_interrupts_seek_waiting_for_range_headers",
}
CARGO = ["cargo", "test", "--workspace", "--locked", "--color", "never"]


def output(*args):
    return subprocess.check_output(args)


def text(*args):
    return output(*args).decode().strip()


def admit(env):
    required = {
        "GITHUB_ACTIONS": "true", "GITHUB_EVENT_NAME": "workflow_dispatch", "GITHUB_RUN_ATTEMPT": "1",
        "GITHUB_REPOSITORY": "anaxonda/burrata", "GITHUB_REF": REF, "RUNNER_OS": "Windows",
        "STEP_C_WINDOWS_DIAGNOSTICS": "true", "GITHUB_JOB": "test",
        "GITHUB_WORKFLOW_REF": f"anaxonda/burrata/.github/workflows/ci.yml@{REF}",
    }
    if any(env.get(name) != value for name, value in required.items()):
        raise ValueError("workflow admission")
    sha = env.get("GITHUB_SHA", "")
    if (not re.fullmatch(r"[0-9a-f]{40}", sha) or sha != env.get("STEP_C_EXPECTED_SHA")
            or sha != env.get("GITHUB_WORKFLOW_SHA")):
        raise ValueError("workflow identity")
    if (text("git", "rev-parse", "HEAD", "HEAD:.github/workflows/ci.yml").splitlines()
            != [sha, WORKFLOW] or text("git", "show", "-s", "--format=%P", "HEAD") != CARRIER
            or text("git", "show", "-s", "--format=%P", CARRIER) != UNIFIED_CARRIER
            or text("git", "show", "-s", "--format=%P", UNIFIED_CARRIER) != PRODUCT):
        raise ValueError("checkout identity")
    if (not text("rustc", "--version").startswith("rustc 1.100.1 (20ddd0171 ")
            or text("node", "--version") != "v24.21.0"):
        raise ValueError("toolchain identity")


def capture(command, logfile, env, selector=None):
    line_prefix = f"test {selector} ... " if selector else None
    matches = []
    remaining = FOCUS_LOG_LIMIT
    with logfile.open("wb") as stream, subprocess.Popen(
            command, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as process:
        for line in process.stdout:
            if selector:
                remaining -= stream.write(line[:remaining])
            else:
                stream.write(line)
            sys.stdout.buffer.write(line)
            sys.stdout.buffer.flush()
            if line_prefix and line.startswith(line_prefix.encode()):
                matches.append(line.decode(errors="replace").strip()[len(line_prefix):])
        status = process.wait()
    exact = ("pass" if matches == ["ok"] else "fail" if matches == ["FAILED"] else "unobserved")
    return {"exitCode": status, "result": exact if selector else ("pass" if status == 0 else "fail")}


def run(fixture_dir, evidence, env):
    evidence.mkdir(mode=0o700)
    receipt = {"schema": "burrata.step-c-windows-native-diagnostic.v1",
               "source": PRODUCT, "carrierParent": CARRIER, "execution": env.get("GITHUB_SHA"),
               "setup": "incomplete", "reverse": "not-needed", "restore": "not-needed",
               "focused": {name: None for name in SELECTORS}, "workspace": None}
    overlay = Path(__file__).with_name("windows-native-diagnostic.held.patch")
    originals = {}
    normalized = {}
    patched = False
    try:
        admit(env)
        if hashlib.sha256(overlay.read_bytes().replace(b"\r\n", b"\n")).hexdigest() != PATCH_SHA:
            raise ValueError("overlay identity")
        if output("git", "diff", "--cached", "--name-only"):
            raise ValueError("index changed")
        for filename, expected in FILES.items():
            if text("git", "rev-parse", "HEAD:" + filename) != expected:
                raise ValueError("source blob identity")
            data = Path(filename).read_bytes()
            source = output("git", "cat-file", "blob", expected)
            if data.replace(b"\r\n", b"\n") != source:
                raise ValueError("source working copy")
            originals[filename] = data
            normalized[filename] = source
        receipt["restore"] = "incomplete"
        for filename, source in normalized.items():
            Path(filename).write_bytes(source)
        local_patch = evidence.parent / (evidence.name + ".patch")
        with local_patch.open("xb") as stream:
            stream.write(overlay.read_bytes().replace(b"\r\n", b"\n"))
        apply = ["git", "-c", "core.autocrlf=false", "apply"]
        subprocess.run(apply + ["--check", str(local_patch)], check=True)
        subprocess.run(apply + [str(local_patch)], check=True)
        patched = True
        receipt["reverse"] = "incomplete"
        receipt["setup"] = "pass"
        run_env = dict(env, BURRATA_WINDOWS_DIAGNOSTIC="1")
        for phase, selector in SELECTORS.items():
            receipt["focused"][phase] = capture(
                CARGO + [selector, "--", "--exact", "--show-output"],
                evidence / (phase + ".log"), run_env, selector)
        receipt["workspace"] = capture(CARGO, fixture_dir / "suite.log", run_env)
    finally:
        try:
            if patched:
                subprocess.run(apply + ["--reverse", "--check", str(local_patch)], check=True)
                subprocess.run(apply + ["--reverse", str(local_patch)], check=True)
                if any(Path(path).read_bytes() != data for path, data in normalized.items()):
                    raise ValueError("reverse patch parity")
                receipt["reverse"] = "pass"
        finally:
            try:
                if receipt["restore"] == "incomplete":
                    for filename, data in originals.items():
                        Path(filename).write_bytes(data)
                    if not all(Path(filename).read_bytes() == data for filename, data in originals.items()):
                        raise ValueError("working copy restoration parity")
                    receipt["restore"] = "pass"
            finally:
                (evidence / "receipt.json").write_text(json.dumps(receipt, indent=2) + "\n")
    phases = [*receipt["focused"].values(), receipt["workspace"]]
    return 0 if all(item == {"result": "pass", "exitCode": 0} for item in phases) else 1


if __name__ == "__main__":
    raise SystemExit(run(Path(sys.argv[1]), Path(sys.argv[2]).resolve(), os.environ))
