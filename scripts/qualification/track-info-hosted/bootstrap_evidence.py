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


MCP_TOOL_CODES = frozenset((
    "FRONTEND_NOT_READY", "OPERATION_FAILED", "TIMEOUT", "REQUEST_TIMEOUT",
    "NETWORK_UNAVAILABLE", "PLAYER_NOT_RUNNING", "INVALID_ARGUMENT", "NOT_FOUND",
    "UNAUTHORIZED", "PERMISSION_DENIED", "RESULT_TOO_LARGE", "BURRATA_UNAVAILABLE",
))
MCP_REASONS = MCP_TOOL_CODES | {
    "TOOL_ERROR", "TRANSPORT_TIMEOUT", "POLL_EXPIRED", "JSON_RPC_ENVELOPE",
    "TOOL_ENVELOPE", "REQUIRED_FIELD_MISSING", "RENDERER_PREDICATE_REJECTED",
    "PROOF_OR_PROTOCOL_REJECTED", "REQUEST_FAILED",
}
MCP_PHASES = frozenset((
    "track-info-mcp-open", "track-info-fixture-read", "track-info-playback",
    "track-info-route-layout", "track-info-b-queue", "track-info-pre-close-queue",
    "track-info-b-post-focus", "track-info-pre-dispatch", "track-info-dismissal",
    "track-info-post-close-queue",
))


class McpDiagnostic(Exception):
    def __init__(self, reason):
        super().__init__(reason if type(reason) is str and reason in MCP_REASONS else "REQUEST_FAILED")


ACTOR_REASONS = frozenset((
    "target-absent", "wrong-role", "ambiguous-target", "not-showing", "disabled",
    "stale-target", "action-unavailable", "action-rejected", "owner-mismatch",
    "tree-limit", "row-menu-absent", "ambiguous-row-menu", "dispatch-rejected",
    "renderer-unavailable", "landmark-absent", "ambiguous-landmark", "wrong-title",
    "section-absent", "file-rows-mismatch", "warning-mismatch", "stale-a-evidence",
    "focus-setup-unverified", "focus-unverified", "queue-changed", "b-readiness-unverified",
    "b-panel-observation-expired", "assertion-error", "type-error", "attribute-error",
    "os-error", "value-error", "runtime-error", "glib-error", "timeout", "other-error",
    "b-seam-x-focus", "b-seam-x-owner", "b-seam-ax-owner", "b-seam-ax-unavailable",
    "b-seam-panel-absent", "b-seam-panel-unverified", "b-seam-row-unfocused",
    "b-seam-row-replaced", "b-seam-row-unverified", "b-seam-modal-showing",
    "b-seam-b-data-unverified", "b-seam-queue-drift", "b-seam-final-owner", "b-seam-target-stale",
    "b-seam-window-unverified", "b-seam-title-unverified", "b-seam-rebind-unverified",
    "b-seam-close-uncertain", "b-seam-close-window-unverified", "b-seam-close-row-unverified",
    "b-seam-close-state-unverified", "b-seam-close-unconfirmed", "b-seam-observer-unavailable",
))


def fixed_actor_reason(value, phase=None):
    if type(value) is not str:
        return None
    if value in ACTOR_REASONS:
        return value
    if value in MCP_REASONS and (phase is None or phase in MCP_PHASES):
        if value != "RENDERER_PREDICATE_REJECTED" or phase in (None, "track-info-route-layout"):
            return value
    return None


def actor_reason(fields, phase):
    if len(fields) == 2 and fields[0] == phase:
        return fixed_actor_reason(fields[1], phase)
    return None


def marker(path, unit, fields):
    if path.name == "bootstrap-gate":
        if len(fields) != 1 or fields[0] not in GATES:
            raise ValueError("bootstrap-gate")
    elif path.name == "actor-reason":
        if len(fields) != 2:
            raise ValueError("actor-reason")
        phase, reason = fields
        if (type(phase) is not str or not phase.startswith("track-info-")
                or not phase.isascii() or not phase.replace("-", "").isalpha()
                or len(phase) > 31 or fixed_actor_reason(reason, phase) is None):
            raise ValueError("actor-reason")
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
    if len(sys.argv) == 4:
        print(json.dumps(actor_reason(read(root / "actor-reason", unit), sys.argv[3])))
    else:
        print(json.dumps(project(read(root / "bootstrap-gate", unit),
                                 read(root / "bootstrap-startup", unit)), sort_keys=True))
