"""Adapter for the installed smoke's Linux display, audio and launch helpers."""
import hashlib
import importlib.util
import json
import math
import os
from pathlib import Path
import re
import signal
import stat
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
CASES = ("startup", "automation-ready")
CHECKS = ("launchToInteractiveMs", "pageToInteractiveMs")
RECEIPT_LIMIT = 64 * 1024


class TaskError(Exception):
    pass


class Interrupted(Exception):
    pass


def valid_string(value, pattern):
    return isinstance(value, str) and re.fullmatch(pattern, value) is not None


def read_receipt(path):
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NONBLOCK), "rb") as source:
        if not stat.S_ISREG(os.fstat(source.fileno()).st_mode):
            raise TaskError("Expected a regular receipt file.")
        data = source.read(RECEIPT_LIMIT + 1)
    if len(data) > RECEIPT_LIMIT:
        raise TaskError("Receipt exceeds the size limit.")
    receipt = json.loads(data)
    if (not isinstance(receipt, dict) or type(receipt.get("schemaVersion")) is not int
            or receipt["schemaVersion"] != 1 or receipt.get("platform") != "linux"
            or not valid_string(receipt.get("sourceCommit"), r"[0-9a-f]{40}")
            or not valid_string(receipt.get("sourceRunId"), r"[1-9][0-9]{0,19}")
            or not valid_string(receipt.get("binarySha256"), r"[0-9a-f]{64}")
            or receipt.get("status") not in ("passed", "failed")):
        raise TaskError("Expected a versioned Linux receipt with valid build identity.")
    return receipt


def identity(receipt):
    return {key: receipt[key] for key in ("sourceCommit", "sourceRunId", "binarySha256")}


def timing(data):
    if not isinstance(data, dict):
        return {}
    return {key: value for key in CHECKS
            if type(value := data.get(key)) in (float, int) and 0 <= value <= 60_000
            and math.isfinite(value)}


def project_receipt(receipt):
    result = {"schemaVersion": 1, "platform": "linux", **identity(receipt),
              "status": receipt["status"]}
    if receipt.get("kind") == "dev-harness":
        if receipt.get("case") not in CASES:
            raise TaskError("Unknown dev harness case.")
        result.update(kind="dev-harness", case=receipt["case"])
        result["startupTiming"] = timing(receipt.get("startupTiming"))
    elif "kind" not in receipt:
        checks = receipt.get("checks")
        if not isinstance(checks, dict):
            raise TaskError("Expected projected installed CI checks.")
        result.update(kind="installed-ci", startupTiming=timing(checks.get("startupTiming")))
        native = checks.get("nativeAudio")
        queue = checks.get("queueUndo")
        result["nativeSampled"] = isinstance(native, dict) and native.get("sampled") is True
        result["queueUndoBranchC"] = isinstance(queue, dict) and queue.get("observedBranch") == "C"
    else:
        raise TaskError("Unsupported receipt type.")
    return result


def file_identity(info):
    return info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns


def verify_candidate(path, receipt):
    # The explicit receipt is the trust anchor, obtained independently from CI.
    # A locally generated task receipt is not qualification evidence.
    if "kind" in receipt or receipt["status"] != "passed":
        raise TaskError("A passing installed CI receipt is required.")
    projected = project_receipt(receipt)
    if (not projected["nativeSampled"] or not projected["queueUndoBranchC"]
            or "launchToInteractiveMs" not in projected["startupTiming"]):
        raise TaskError("Installed CI receipt lacks required qualification checks.")
    if not path.is_file() or not os.access(path, os.X_OK):
        raise TaskError("Expected an executable staged Linux candidate.")
    with path.open("rb") as source:
        before = os.fstat(source.fileno())
        if source.read(4) != b"\x7fELF" or not 4 < before.st_size <= 1024**3:
            raise TaskError("Expected a bounded native Linux executable.")
        source.seek(0)
        digest = hashlib.file_digest(source, "sha256").hexdigest()
        after = path.stat()
    if file_identity(before) != file_identity(after):
        raise TaskError("Candidate changed during verification.")
    if digest != receipt["binarySha256"]:
        raise TaskError("Candidate does not match the qualified executable digest.")
    return file_identity(after)


def private_subdir(parent, name):
    directory = parent / name
    directory.mkdir(mode=0o700, exist_ok=True)
    info = directory.lstat()
    if (not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid()
            or info.st_mode & 0o022):
        raise TaskError("Expected an owned local task directory.")
    return directory


def task_directory(name):
    return private_subdir(private_subdir(ROOT, ".cache"), name)


def save_receipt(receipt):
    payload = project_receipt(receipt)
    with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", suffix=".json",
                                     prefix="dev-", dir=task_directory("evidence"), delete=False) as output:
        print(json.dumps(payload, indent=2), file=output)
        return Path(output.name).name


def load_smoke():
    spec = importlib.util.spec_from_file_location("installed_smoke", ROOT / "scripts/release/smoke-installed.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def execute(task, case, executable, receipt, smoke):
    executable = executable.resolve(strict=True)
    verified = verify_candidate(executable, receipt)
    with tempfile.TemporaryDirectory(prefix="session-", dir=task_directory("dev-profiles")) as directory:
        temp = Path(directory)
        if len(os.fsencode(temp / "pulse-runtime/burrata-ci-wayland")) > 107:
            raise TaskError("Checkout path is too long for the private Linux display socket.")
        home = temp / "home"
        data = temp / "data"
        app_data = data / "org.burrata.discovery"
        config, cache, state, scratch = (temp / name for name in ("config", "cache", "state", "tmp"))
        for path in (home, app_data, config, cache, state, scratch):
            path.mkdir(parents=True, mode=0o700)
        # Use an allowlist instead of platform_environment, which inherits
        # arbitrary environment, including proxies, credentials and overrides.
        env = {
            "PATH": "/usr/bin:/bin", "LANG": "C.UTF-8", "HOME": str(home),
            "XDG_CONFIG_HOME": str(config), "XDG_CACHE_HOME": str(cache),
            "XDG_STATE_HOME": str(state), "XDG_DATA_HOME": str(data),
            "TMPDIR": str(scratch), "BURRATA_APP_DATA": str(app_data),
            "BURRATA_MULTI_INSTANCE": "1",
        }
        owned = []
        try:
            owned.append(smoke.start_linux_audio(env, temp))
            owned.append(smoke.start_headless_weston(env, temp))
            if file_identity(executable.stat()) != verified:
                raise TaskError("Candidate changed before launch.")
            started = time.monotonic()
            app = smoke.launch_app(executable, env, temp, headless_weston=True)
            owned.append(app)
            discovery = app_data / "automation-read.json"
            smoke.wait_for_app(app, discovery, temp / "installed-app.stderr.log")
            if task == "profile" or case == "automation-ready":
                status = smoke.private_automation(discovery, "get_app_status", {"detail": "summary"}, 5)
                if not isinstance(status, dict) or status.get("running") is not True:
                    raise TaskError("Read-only automation readiness is unavailable.")
            if task == "profile":
                print(f"Isolated profile ready at .cache/dev-profiles/{temp.name}. Press Ctrl-C to stop.", flush=True)
                if app.wait() != 0:
                    raise TaskError("Isolated candidate exited unsuccessfully.")
                return None
            result = {"schemaVersion": 1, "platform": "linux", "kind": "dev-harness",
                      **identity(receipt), "case": case, "status": "passed"}
            if case == "startup":
                measured = timing(smoke.wait_for_interactive(app, discovery, started))
                if set(measured) != set(CHECKS):
                    raise TaskError("Startup timing is unavailable.")
                result["startupTiming"] = measured
            return result
        finally:
            cleanup_failed = False
            for process in reversed(owned):
                try:
                    smoke.stop_process(process, temp)
                except Exception:
                    cleanup_failed = True
            # systemd retains the whole process tree even when a root exits.
            if cleanup_failed:
                raise TaskError("Could not stop an isolated task process.")


def interrupted(_signum, _frame):
    raise Interrupted


def main(args):
    if len(args) == 2 and args[0] == "receipt":
        print("Saved receipt:", save_receipt(read_receipt(Path(args[1]))))
    elif (len(args) == 4 and args[0] in ("profile", "harness") and args[1] in CASES
          and sys.platform == "linux"
          and (args[0] == "harness" or args[1] == "automation-ready")):
        # Only start services through the transient task unit.
        if not valid_string(os.environ.get("INVOCATION_ID"), r"[0-9a-f]{32}"):
            raise TaskError("Run isolated tasks through dev.mjs and user systemd.")
        signal.signal(signal.SIGTERM, interrupted)
        signal.signal(signal.SIGINT, interrupted)
        result = execute(args[0], args[1], Path(args[2]), read_receipt(Path(args[3])), load_smoke())
        if result:
            print(json.dumps(result))
    else:
        raise TaskError("Invalid dev task arguments.")


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except Interrupted:
        sys.exit(130)
    except TaskError as error:
        print(error, file=sys.stderr)
        sys.exit(2)
    except Exception:
        print("The dev task could not complete.", file=sys.stderr)
        sys.exit(1)
