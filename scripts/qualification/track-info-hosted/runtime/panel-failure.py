"""Bounded evidence between the private actor and driver."""
import json
import os
import selectors
import subprocess
import time

ACTIONS = (
    "expand-sidebar", "expand-playlists", "select-collection",
    "open-row-a-menu", "open-row-a-info", "open-row-b-menu",
    "open-row-b-info", "close-panel",
)
ACTION_CODES = frozenset({
    "target-absent", "wrong-role", "ambiguous-target", "not-showing",
    "disabled", "stale-target", "action-unavailable", "action-rejected",
    "owner-mismatch", "tree-limit", "accessibility-error", "row-menu-absent", "ambiguous-row-menu",
})
PANEL_CODES = frozenset({
    "landmark-absent", "ambiguous-landmark", "wrong-title", "section-absent",
    "file-rows-mismatch", "warning-mismatch", "stale-a-evidence",
    "tree-limit", "accessibility-error",
})
ALLOWED = {
    **dict.fromkeys(ACTIONS, ACTION_CODES),
    "dispatch": frozenset({"dispatch-rejected"}),
    "bind-renderer": frozenset({"owner-mismatch", "renderer-unavailable", "accessibility-error"}),
    "observe-panel-a": PANEL_CODES - {"stale-a-evidence"},
    "observe-panel-b": PANEL_CODES,
    "observe-panel-closed": frozenset({"panel-still-visible", "tree-limit", "accessibility-error"}),
    "compare-queue": frozenset({"queue-changed", "state-read-failed"}),
    "actor-process": frozenset({"timeout", "invalid-receipt", "actor-exited"}),
}
MAX_REPORT_BYTES = 128


def fallback():
    return {"step": "actor-process", "code": "invalid-receipt"}


def project(step, code):
    if type(step) is str and type(code) is str and code in ALLOWED.get(step, ()):
        return {"step": step, "code": code}
    return fallback()


def unique_object(pairs):
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise ValueError("Duplicate evidence fields")
    return obj


def decode_failed_actor(payload):
    """Caller reads at most MAX_REPORT_BYTES + 1 and reaps before decoding."""
    if type(payload) is not bytes or not 0 < len(payload) <= MAX_REPORT_BYTES:
        return fallback()
    try:
        wire = json.loads(payload.decode("ascii"), object_pairs_hook=unique_object)
    except (UnicodeDecodeError, ValueError, RecursionError):
        return fallback()
    if type(wire) is not dict or set(wire) != {"step", "code"}:
        return fallback()
    # The driver owns these two steps. A child cannot claim them.
    if wire["step"] in ("compare-queue", "actor-process"):
        return fallback()
    return project(wire["step"], wire["code"])


def encode_actor_failure(step, code):
    payload = json.dumps(project(step, code), separators=(",", ":")).encode("ascii")
    assert len(payload) + 1 <= MAX_REPORT_BYTES
    return payload + b"\n"


def run_actor(command, env, timeout=35):
    with subprocess.Popen(command, env=env, stdin=subprocess.DEVNULL,
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as child:
        deadline = time.monotonic() + timeout
        output = bytearray()
        try:
            with selectors.DefaultSelector() as selector:
                selector.register(child.stdout, selectors.EVENT_READ)
                while True:
                    remaining = deadline - time.monotonic()
                    if remaining <= 0 or not selector.select(remaining):
                        raise subprocess.TimeoutExpired("panel actor", timeout)
                    chunk = os.read(child.stdout.fileno(), MAX_REPORT_BYTES + 1 - len(output))
                    if not chunk:
                        break
                    output.extend(chunk)
                    if len(output) > MAX_REPORT_BYTES:
                        return fallback(), None
            child.wait(timeout=max(0, deadline - time.monotonic()))
        except subprocess.TimeoutExpired:
            return project("actor-process", "timeout"), None
        finally:
            if child.poll() is None:
                child.kill()
                child.wait(timeout=2)
        if child.returncode != 0:
            return (decode_failed_actor(bytes(output)) if output else project("actor-process", "actor-exited")), None
        try:
            return None, json.loads(output.decode("ascii"), object_pairs_hook=unique_object)
        except ValueError:
            return fallback(), None
