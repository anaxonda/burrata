"""Capture the held C-to-B DTO and checkpoint lane on its reviewed GitHub job."""
import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import re
import shutil
import signal
import stat
import subprocess
from tempfile import TemporaryDirectory
import time

from contract import B, C, HERE, require
from verify_runtime import bounded, digest, verify
from packaged import hook
from stock_selectors import APP, CORE, require_passes

MANIFEST = "03a95f53f217d8367a3df493aaa5ec03fd9fade6ac5a95e0e60f7c7b7e25cb46"
LOG_LIMIT = 2 * 1024 * 1024
PAYLOAD_LIMIT = 128 * 1024
GIB = 1024**3
ASSETS = {"dist": "index.html", "src-tauri/resources": "mcp/server.cjs"}
PRODUCT_FIXTURES = {
    "candidate-wire.json": "crates/burrata-core/fixtures/candidate-wire.json",
    "step-b-chapter-hydration.json": "src-tauri/tests/fixtures/step-b-chapter-hydration.json",
    "step-b-chapter-checkpoint.json": "src-tauri/tests/fixtures/step-b-chapter-checkpoint.json",
}
DISPATCH_DEFAULTS = {
    "tests_only": "false", "linux_only": "false", "test_filter": "",
    "test_all_targets": "false", "vitest_files": "", "playback_redteam": "false", "live_only": "false",
}


def git(repo, *args):
    env = dict(os.environ, GIT_NO_REPLACE_OBJECTS="1", GIT_NO_LAZY_FETCH="1")
    return subprocess.check_output(
        ["git", "-C", str(repo), *args], env=env, stderr=subprocess.PIPE, timeout=120
    )


def execution_identity(env, repo_name, ref, execution_sha, event):
    require(re.fullmatch(r"[a-f0-9]{40}", execution_sha) and ref == "refs/heads/codex4-step-c-wire-qualification",
            "Expected full reviewed execution SHA and branch ref")
    expected = {
        "GITHUB_ACTIONS": "true", "GITHUB_EVENT_NAME": "workflow_dispatch",
        "GITHUB_REPOSITORY": repo_name, "GITHUB_SHA": execution_sha, "GITHUB_REF": ref,
        "GITHUB_WORKFLOW_REF": f"{repo_name}/.github/workflows/ci.yml@{ref}",
        "GITHUB_WORKFLOW_SHA": execution_sha, "GITHUB_RUN_ATTEMPT": "1",
        "GITHUB_JOB": "test", "RUNNER_OS": "Linux",
    }
    require(all(env.get(key) == value for key, value in expected.items()), "Unexpected hosted execution identity")
    require(re.fullmatch(r"[1-9][0-9]*", env.get("GITHUB_RUN_ID", "")), "Missing run ID")
    inputs = event["inputs"]
    require(isinstance(inputs, dict) and (inputs.get("full_matrix") is True or inputs.get("full_matrix") == "true")
            and inputs.get("step_c_expected_sha") == execution_sha
            and set(inputs) <= {*DISPATCH_DEFAULTS, "full_matrix", "step_c_expected_sha"}
            and all(inputs.get(key, default) == default
                    or (default == "false" and inputs.get(key) is False)
                    for key, default in DISPATCH_DEFAULTS.items()),
            "Expected exclusive full-matrix input")
    return {"repository": repo_name, "ref": ref, "executionSha": execution_sha,
            "workflow": ".github/workflows/ci.yml", "job": "test",
            "runId": int(env["GITHUB_RUN_ID"]), "attempt": 1}



REVIEWED_PRIOR_QUALIFICATION = "204d57175a2c1b57e290e891dd72409b80ca135c"
FORMATTED_C_PRODUCT = "c818cab43feae81d836d1c20dc4219781b5bb675"
ORIGINAL_C_PRODUCT = "390a75f4644aabb038709b01d83ce44936cc6bde"
REVIEWED_WORKFLOW = "110974c213e2ae4d8ad2bfe0f4a578f866168792"
REVIEWED_DELTA = {
    "scripts/ci/step-c-windows/windows-native-diagnostic.held.patch",
    "scripts/ci/step-c-windows/windows_native.py",
    ".github/workflows/ci.yml",
    "crates/burrata-core/fixtures/candidate-wire.json", "scripts/ci/step-c-compat/candidate-wire.json",
    "scripts/ci/step-c-compat/contract.py",
    "scripts/ci/step-c-compat/host_runner.py", "scripts/ci/step-c-compat/runtime-pins.json",
    "scripts/ci/step-c-compat/packaged/private_runner.py", "scripts/ci/step-c-compat/packaged/package-pins.held.json",
}


def verify_execution_ancestry(repo, execution_sha):
    require(git(repo, "rev-parse", "HEAD").decode().strip() == execution_sha,
            "Qualification checkout differs from the reviewed execution")
    for child, parent in ((execution_sha, C), (C, FORMATTED_C_PRODUCT),
                          (FORMATTED_C_PRODUCT, ORIGINAL_C_PRODUCT), (ORIGINAL_C_PRODUCT, B)):
        require(git(repo, "show", "-s", "--format=%P", child).decode().strip() == parent,
                "Qualification ancestry differs from the reviewed C chain")
    require(git(repo, "rev-parse", f"{execution_sha}:.github/workflows/ci.yml").decode().strip()
            == REVIEWED_WORKFLOW, "Qualification workflow differs from the reviewed bytes")
    changed = git(repo, "diff", "--no-renames", "--name-only", "-z",
                  REVIEWED_PRIOR_QUALIFICATION, execution_sha).decode().split("\0")
    require(changed[-1] == "" and len(changed) == len(REVIEWED_DELTA) + 1
            and set(changed[:-1]) == REVIEWED_DELTA, "Qualification paths differ from the reviewed delta")


def checked_pins(repo):
    raw = bounded(HERE / "runtime-pins.json", 16_384)
    require(digest(raw) == MANIFEST, "Runtime manifest digest")
    pins = json.loads(raw)
    require(git(repo, "show", "-s", "--format=%P", C).decode().strip() == FORMATTED_C_PRODUCT
            and git(repo, "show", "-s", "--format=%P", FORMATTED_C_PRODUCT).decode().strip() == ORIGINAL_C_PRODUCT
            and git(repo, "show", "-s", "--format=%P", ORIGINAL_C_PRODUCT).decode().strip() == B,
            "Unexpected corrected-C ancestry")
    for name, path in PRODUCT_FIXTURES.items():
        fixture = bounded(HERE / name, PAYLOAD_LIMIT)
        require(digest(fixture) == pins["fixtures"][name]
                and fixture == git(repo, "show", f"{C}:{path}"), f"Invalid C fixture {name}")
        if name != "candidate-wire.json":
            require(fixture == git(repo, "show", f"{B}:{path}"), f"Invalid B fixture {name}")
    return pins


@contextmanager
def overlay(repo, root, side, pin):
    checkout = root / side
    git(repo, "worktree", "add", "--detach", str(checkout), pin["commit"])
    try:
        require(git(checkout, "rev-parse", "HEAD", "HEAD^{tree}").decode().split()
                == [pin["commit"], pin["tree"]], f"{side}: source identity")
        playback = checkout / pin["playbackPath"]
        require(digest(playback.read_bytes()) == pin["originalSha256"]
                and digest((checkout / pin["modelsPath"]).read_bytes()) == pin["modelsSha256"],
                f"{side}: source bytes")
        patch = HERE / f"runtime-{side}.patch"
        require(digest(bounded(patch, 65_536)) == pin["patchSha256"], f"{side}: patch bytes")
        git(checkout, "apply", "--check", str(patch))
        git(checkout, "apply", str(patch))
        verify_overlay(checkout, pin)
        yield checkout
        verify_overlay(checkout, pin)
    finally:
        git(repo, "worktree", "remove", "--force", str(checkout))


def verify_overlay(checkout, pin):
    require(digest((checkout / pin["playbackPath"]).read_bytes()) == pin["overlayFileSha256"]
            and digest((checkout / pin["modelsPath"]).read_bytes()) == pin["modelsSha256"]
            and git(checkout, "diff", "--name-only", "HEAD").decode().splitlines() == [pin["playbackPath"]],
            "Unexpected overlay content or tracked changes")


def copy_assets(repo, checkout):
    for relative, sentinel in ASSETS.items():
        source = repo / relative
        require(source.is_dir() and source.resolve() == source
                and (source / sentinel).is_file(), f"Missing or redirected stock CI asset {relative}/{sentinel}")
        for directory, dirs, files in os.walk(source):
            require(all(stat.S_ISDIR((Path(directory) / name).lstat().st_mode) for name in dirs)
                    and all(stat.S_ISREG((Path(directory) / name).lstat().st_mode) for name in files),
                    f"Non-portable entry in stock CI asset {relative}")
        shutil.copytree(source, checkout / relative, symlinks=True)


def run_test(argv, checkout, env, log, target, reserve, deadline):
    with log.open("xb") as output, subprocess.Popen(
        argv, cwd=checkout, env=env, stdout=output, stderr=subprocess.STDOUT, start_new_session=True,
    ) as process:
        try:
            while process.poll() is None:
                require(time.monotonic() < deadline, "Runtime deadline reached")
                require(log.stat().st_size <= LOG_LIMIT, "Runtime log exceeds bound")
                require(shutil.disk_usage(target).free >= reserve
                        and shutil.disk_usage(checkout).free >= reserve, "Runtime storage floor reached")
                time.sleep(0.25)
        finally:
            if process.poll() is None:
                try:
                    os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
        require(time.monotonic() < deadline, "Runtime deadline reached")
        require(shutil.disk_usage(target).free >= reserve
                and shutil.disk_usage(checkout).free >= reserve, "Runtime storage floor reached")
        return process.returncode


def capture(side, pin, pins, checkout, scratch, target, reserve, deadline, invoke):
    payload = scratch / f"{side}-runtime.json"
    log = scratch / f"{side}-runtime.log"
    env = {key: value for key, value in os.environ.items() if not key.startswith("BURRATA_HELD_")}
    env.update(CARGO_TARGET_DIR=str(target), CARGO_TERM_COLOR="never", CARGO_NET_OFFLINE="true",
               RUST_MIN_STACK="16777216", BURRATA_NATIVE_YOUTUBE_SEARCH="0",
               BURRATA_DIRECT_YOUTUBE="0", BURRATA_BANDCAMP_PLAYBACK="0",
               BURRATA_HELD_RUNTIME_OUT=str(payload),
               BURRATA_HELD_CANDIDATES=str(HERE / "candidate-wire.json"),
               BURRATA_HELD_HYDRATION_FIXTURE=str(HERE / "step-b-chapter-hydration.json"))
    receipt = {key: pin[key] for key in
               ("commit", "tree", "argv", "overlayFileSha256", "modelsSha256", "patchSha256")}
    if side == "c":
        env["BURRATA_HELD_CHECKPOINT_FIXTURE"] = str(HERE / "step-b-chapter-checkpoint.json")
    else:
        predecessor = scratch / "c-runtime.json"
        env["BURRATA_HELD_C_RUNTIME"] = str(predecessor)
        receipt["cPayloadSha256"] = digest(bounded(predecessor, PAYLOAD_LIMIT))
    code = invoke(pin["argv"], checkout, env, log, target, reserve, deadline)
    require(code == 0, f"{side}: exact runtime test exited {code}")
    log_bytes = bounded(log, LOG_LIMIT)
    named_pass = rb"(?m)^test " + re.escape(pin["test"].encode()) + rb" \.\.\. ok$"
    require(len(re.findall(named_pass, log_bytes)) == 1
            and len(re.findall(rb"(?m)^test result: ok\. 1 passed; 0 failed;", log_bytes)) == 1,
            f"{side}: exact runtime test pass missing")
    receipt.update(exitCode=code, logSha256=digest(log_bytes),
                   payloadSha256=digest(bounded(payload, PAYLOAD_LIMIT)), fixtureSha256=pins["fixtures"])
    record = (json.dumps(receipt) + "\n").encode()
    (scratch / f"{side}-command.json").write_bytes(record)
    return {"commandReceiptSha256": digest(record), "logSha256": receipt["logSha256"]}


def stock_test_layout(repo, target, stock_log):
    raw = bounded(stock_log, 8 * 1024 * 1024)
    names = re.findall(
        rb"(?m)^ +Running unittests src/lib\.rs \("
        rb"(src-tauri/target/debug/(?:deps|build/burrata/[0-9a-f]+/out)/burrata_lib-[0-9a-f]+)\)\r?$",
        raw,
    )
    require(len(names) == 1, "Stock app library test path is missing or ambiguous")
    name = names[0].decode("ascii")
    executable = repo / name
    require(executable.resolve().is_relative_to(target)
            and executable.is_file() and os.access(executable, os.X_OK), "Stock app library test binary unavailable")
    return "build-out" if "/out/" in name else "deps"


def collect(repo, scratch, identity, stock_digest, stock_log, admission, reserve, timeout, invoke=run_test):
    pins = checked_pins(repo)
    target = (repo / "src-tauri/target").resolve(strict=True)
    require(target.is_dir(), "Missing warm CI target")
    layout = stock_test_layout(repo, target, stock_log)
    deadline = time.monotonic() + timeout
    captures = {}
    for side in ("c", "b"):
        pin = pins["sides"][side]
        require(all(shutil.disk_usage(path).free >= admission for path in (scratch, target)),
                "Insufficient scratch or target space for next overlay")
        with overlay(repo, scratch, side, pin) as checkout:
            copy_assets(repo, checkout)
            require(all(shutil.disk_usage(path).free >= reserve for path in (checkout, target)),
                    "Insufficient space after stock asset staging")
            captures[side] = capture(side, pin, pins, checkout, scratch, target, reserve, deadline, invoke)
    result = verify(scratch)
    return {
        "schemaVersion": 1, "lane": "step-c-b-runtime-compat", **identity,
        "productSha": C, "predecessorSourceSha": B,
        "runtimeManifestSha256": MANIFEST, "stockReceiptSetSha256": stock_digest, "stockTestLayout": layout,
        "captures": captures,
        "fixtures": pins["fixtures"], "sources": pins["sides"], "runtime": result,
        "candidate": {"writtenAndReread": 5, "decodeRejected": 3},
        "splitCheckpoint": {"selectedOccurrenceRestored": True, "duplicateOccurrenceRejected": True,
                            "mixedRevisionRejected": True},
    }


def verify_stock(repo, stock, expected_sha):
    checks = repo / "scripts/check_crate_qualification.py"
    subprocess.run(["python3", "-B", str(checks), str(stock), "--expected-sha", expected_sha],
                   cwd=repo, check=True, timeout=120)
    require_passes(bounded(stock / "core-tests.log", 8 * 1024 * 1024).decode(), CORE)
    require_passes(bounded(stock / "app-tests.log", 8 * 1024 * 1024).decode(), APP)
    receipt_digests = {path.name: digest(bounded(path, 65_536)) for path in sorted(stock.glob("*.log.json"))}
    require(len(receipt_digests) == 8, "Expected eight verified stock command receipts")
    return digest(json.dumps(receipt_digests, sort_keys=True).encode())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("repo", "stock-bundle", "output", "packaged-output"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    for name in ("repository", "ref", "execution-sha"):
        parser.add_argument(f"--{name}", required=True)
    args = parser.parse_args()
    try:
        packaged_token = os.environ.pop("GH_TOKEN", "")
        repo = args.repo.resolve(strict=True)
        temp = Path(os.environ["RUNNER_TEMP"]).resolve(strict=True)
        require(args.output.resolve(strict=False).parent == temp and
                args.output.name == f"step-c-b-runtime-compat-{args.execution_sha}.json",
                "Use a new dedicated receipt directly under RUNNER_TEMP")
        require(args.packaged_output.resolve(strict=False).parent == temp and
                args.packaged_output.name == f"step-c-packaged-b-{args.execution_sha}.json",
                "Use a new dedicated packaged receipt directly under RUNNER_TEMP")
        require(not any(os.path.lexists(path) for path in (args.output, args.packaged_output)),
                "Receipt already exists")
        identity = execution_identity(os.environ, args.repository, args.ref, args.execution_sha,
                                      json.loads(bounded(Path(os.environ["GITHUB_EVENT_PATH"]), 262_144)))
        verify_execution_ancestry(repo, args.execution_sha)
        # The stock native build generates untracked Tauri ACL files in this checkout.
        require(not git(repo, "diff", "--name-only", "HEAD"), "Qualification tracked source is dirty")
        stock = args.stock_bundle.resolve(strict=True)
        require(stock == temp / "step-a-receipts" / "bundle", "Unexpected stock receipt path")
        stock_digest = verify_stock(repo, stock, args.execution_sha)
        with TemporaryDirectory(prefix="step-c-b-compat-", dir=temp) as scratch:
            receipt = collect(repo, Path(scratch), identity, stock_digest, stock / "app-tests.log",
                              6 * GIB, GIB, 25 * 60)
            publication = Path(scratch) / "public-receipt.json"
            publication.write_text(json.dumps(receipt, indent=2) + "\n")
            publication.chmod(0o400)
            (Path(scratch) / "c-runtime.json").chmod(0o400)
            os.link(publication, args.output)
            packaged_ok = hook.run(Path(scratch), publication, args.packaged_output,
                                   repo / "scripts/release/smoke-installed.py",
                                   dict(os.environ, GH_TOKEN=packaged_token))
        require(packaged_ok, "Packaged B reader reported a typed failure")
    except (ValueError, KeyError, OSError, TypeError, subprocess.SubprocessError) as error:
        parser.exit(1, f"Held C runtime compatibility failed: {error}\n")


if __name__ == "__main__":
    main()
