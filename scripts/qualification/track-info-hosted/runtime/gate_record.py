"""Fixed wire payload for a future scope-bound diagnostic marker."""
import re

from observer import Gate

SCOPE = re.compile(r"burrata-private-track-b-[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}\.service")


def fixed_gate(value):
    try:
        return Gate(value).value
    except (TypeError, ValueError):
        return "unavailable"


def encode(unit, value):
    if not SCOPE.fullmatch(unit):
        raise ValueError("invalid-track-info-scope")
    return f"{unit} {fixed_gate(value)}\n".encode("ascii")


def decode(raw, unit):
    if not SCOPE.fullmatch(unit) or len(raw) > 128:
        return "unavailable"
    for value in Gate:
        if raw == encode(unit, value):
            return value.value
    return "unavailable"
