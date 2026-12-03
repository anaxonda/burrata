"""Held invocation boundary for one exact private local-tone preflight."""

from hashlib import sha256
import importlib.util
import json
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
SOURCE = "8c7cd58bc455f2de708c8b319f86ddc49a36563b"
PACKAGE = "1e65f73528e513c972818be29b8f6081c549cad6eb679cb503e1feebb9962339"
ELF = "14f8efbb084aa7bd4f93fcbc8165864815f34f5cb6bcc668fd903f3925c6515e"
TONE = "ad6524fe66dc24c64e4cb05e29ec3311a154672e35238cb7aa688f457b97ea8a"
ADAPTER = "89bd14a5bf9331d22095e563258317de4be539e9ace7727925f43072b96c717c"
EXPECTED = {"source": SOURCE, "package": PACKAGE, "elf": ELF, "tone": TONE, "adapter": ADAPTER}
SCHEMA = "burrata.private-local-tone.v1"
CLEANUP = ("unit_empty", "private_sockets_gone", "scratch_removed", "installed_app_untouched")


def pinned_adapter():
    path = HERE / "mi-gente-local-binding" / "s8_streaming_monitor.py"
    code = path.read_bytes()
    if sha256(code).hexdigest() != ADAPTER:
        raise ValueError("adapter-pin")
    spec = importlib.util.spec_from_file_location("held_local_pcm", path)
    module = importlib.util.module_from_spec(spec)
    exec(compile(code, path, "exec"), module.__dict__)
    if module.ELF_SHA256 != ELF or module.LOCAL_TONE_SHA256 != TONE:
        raise ValueError("adapter-identity")
    return module


def invoke_owned_adapter(module, fd, windows, route, owner, close_capture, *,
                         staged_wav, observed_row, clock_origin_ns):
    """Exact inner call. The approved collector supplies owned native and clock observations."""
    return module.collect_local_tone(
        fd, windows, route, owner, close_capture, wav=staged_wav, row=observed_row,
        clock_origin_ns=clock_origin_ns, timeout=26,
    )


def receipt(mode, pins, phase, inner=None, outer=None):
    """Project only fixed fields. Outer cleanup is independent of inner capture close."""
    result = {
        "schema": SCHEMA, "mode": mode, "phase": phase, "passed": False,
        "pins": dict(EXPECTED), "firstMs": None, "firstReadUpperMs": None,
        "activeMs": None, "closedScope": False, "providerReplay": False,
        "exactMixerTimestampVerified": False,
    }
    if mode == "held":
        result["phase"] = "activation-held"
        return result
    if mode not in ("synthetic", "packaged") or pins != EXPECTED:
        raise ValueError("receipt-pins")
    if phase not in ("admission", "bootstrap", "capture", "teardown", "complete"):
        raise ValueError("receipt-phase")
    closed = (
        type(outer) is dict and set(outer) == set(CLEANUP)
        and all(outer[key] is True for key in CLEANUP)
    )
    result["closedScope"] = closed
    if phase != "complete":
        return result
    if not closed or type(inner) is not dict or inner.get("cleanupConfirmed") is not True:
        result["phase"] = "teardown"
        return result
    first, upper, active = (inner.get(key) for key in ("firstMs", "firstReadUpperMs", "activeMs"))
    if (inner.get("outcome") != "private-signal-observed"
            or any(type(value) is not int for value in (first, upper, active))
            or not 0 <= first <= upper < 20_000 or not 4500 <= active <= 26_000):
        result["phase"] = "capture"
        return result
    result.update(passed=True, firstMs=first, firstReadUpperMs=upper, activeMs=active)
    return result


if __name__ == "__main__":
    print(json.dumps(receipt("held", None, "activation-held"), sort_keys=True))
    sys.exit(1)
