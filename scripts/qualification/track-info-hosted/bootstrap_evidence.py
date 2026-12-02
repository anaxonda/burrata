"""Fixed, scope-bound bootstrap checkpoints. Never serializes exception text."""
import json
import os
from pathlib import Path
import stat
import sys

GATES = frozenset(("driver-load", "mounts", "fixture", "package-pins", "app-run", "discovery-wait",
                   "live-elf", "discovery-file", "listener-owner", "read-tools",
                   "mcp-open", "fixture-read", "panel-actor", "app-reap", "complete"))
STARTUP_PHASES = frozenset(("before-setup", "setup", "profile-opened", "artwork-grants-started",
    "artwork-grants-complete", "store-opening", "store-opened", "downloads-backfill",
    "before-settings-or-history", "store-recovery", "store-recovery-complete",
    "browser-host-join", "browser-host-complete", "browser-bridge-starting",
    "browser-bridge-started", "automation-registering", "automation-registered",
    "background-workers", "setup-complete"))
PROCESS = frozenset(("running", "signal", "zero-exit", "nonzero-exit"))


def marker(path, unit, fields):
    if path.name == "bootstrap-gate":
        if len(fields) != 1 or fields[0] not in GATES:
            raise ValueError("bootstrap-gate")
    elif path.name != "bootstrap-startup" or len(fields) != 2 or fields[0] not in STARTUP_PHASES or fields[1] not in PROCESS:
        raise ValueError("bootstrap-startup")
    temporary = path.with_suffix(".next")
    with temporary.open("x", encoding="ascii") as out:
        os.fchmod(out.fileno(), 0o600)
        out.write(" ".join((unit, *fields)) + "\n")
    temporary.replace(path)


def read(path, unit):
    try:
        with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as source:
            info = os.fstat(source.fileno())
            if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_nlink != 1
                    or stat.S_IMODE(info.st_mode) != 0o600 or not 0 < info.st_size <= 160):
                return ()
            data = source.read(161).decode("ascii")
        fields = data.removesuffix("\n").split(" ")
        return tuple(fields[1:]) if data.endswith("\n") and fields[0] == unit else ()
    except (OSError, UnicodeError):
        return ()


def project(gate, startup):
    result = {}
    if len(gate) == 1 and type(gate[0]) is str and gate[0] in GATES:
        result["bootstrapGate"] = gate[0]
    if (len(startup) == 2 and all(type(field) is str for field in startup)
            and startup[0] in STARTUP_PHASES and startup[1] in PROCESS):
        result.update(lastStartupPhase=startup[0], processOutcome=startup[1])
    return result


if __name__ == "__main__":
    root = Path(sys.argv[1])
    unit = sys.argv[2]
    print(json.dumps(project(read(root / "bootstrap-gate", unit),
                             read(root / "bootstrap-startup", unit)), sort_keys=True))
