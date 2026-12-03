"""Admit a reviewed set of route actors for an already-owned session."""
import hashlib
from pathlib import Path
import signal

from observe import ACTOR_ORDER, incomplete, load_driver

BUILT_IN = {"downloads"}
MAX_SECONDS = 55


def load_actor_bindings(session, directory, specs):
    if not isinstance(specs, dict) or not specs.keys() <= set(ACTOR_ORDER) - BUILT_IN:
        raise ValueError("Unexpected route actor")
    admitted = {}
    for lane, spec in specs.items():
        if set(spec) != {"module", "sha256", "fixture", "fixtureSha256", "seconds"}:
            raise ValueError("Route actor pin shape")
        paths = {}
        for key in ("module", "fixture"):
            name = spec[key]
            if not isinstance(name, str) or Path(name).name != name:
                raise ValueError("Route member name")
            paths[key] = directory / name
            if paths[key].resolve(strict=True) != paths[key] or not paths[key].is_file():
                raise ValueError("Route member identity")
        fixture = paths["fixture"].read_bytes()
        if len(fixture) > 32_768 or hashlib.sha256(fixture).hexdigest() != spec["fixtureSha256"]:
            raise ValueError("Route fixture pin")
        seconds = spec["seconds"]
        if type(seconds) is not int or not 1 <= seconds <= MAX_SECONDS:
            raise ValueError("Route deadline")
        actor = load_driver(paths["module"], spec["sha256"])
        admitted[lane] = _bind(session, actor.observe, lane, fixture, seconds)
    return admitted


def _expired(_sig, _frame):
    raise TimeoutError("Route actor deadline")


def _bind(session, observe, lane, fixture, seconds):
    def invoke():
        if not session.owns_session():
            return incomplete("ownership")
        if signal.getitimer(signal.ITIMER_REAL) != (0.0, 0.0):
            return incomplete("protocol")
        previous = signal.signal(signal.SIGALRM, _expired)
        try:
            signal.setitimer(signal.ITIMER_REAL, seconds)
            result = observe(session, lane, fixture)
            return result if session.owns_session() else incomplete("ownership")
        finally:
            signal.setitimer(signal.ITIMER_REAL, 0)
            signal.signal(signal.SIGALRM, previous)
    return invoke
