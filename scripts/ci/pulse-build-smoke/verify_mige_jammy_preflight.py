"""Offline validator for the three bounded hosted Pulse preflight sections."""
import re

from mige_jammy_cache_bind import MAX_BYTES, MAX_ROWS, bind

FIELDS = {"Package", "Version", "Architecture", "Filename", "SHA256", "Size"}


def verify(plan, uris, records):
    if sum(len(section.encode()) for section in (plan, uris, records)) > MAX_BYTES:
        raise ValueError("capture-size")
    planned = set()
    for line in plan.splitlines():
        if line.startswith(("Remv ", "Purg ")):
            raise ValueError("removal")
        if not line.startswith("Inst "):
            continue
        match = re.fullmatch(r"Inst ([a-z0-9.+-]+)(?::amd64)? \(([^ ]+) .+ \[(amd64|all)\]\)", line)
        if not match or match.groups() in planned or len(planned) >= MAX_ROWS:
            raise ValueError("plan-row")
        planned.add(match.groups())
    signed = {}
    for stanza in records.strip().split("\n\n"):
        fields = {}
        for line in stanza.splitlines():
            name, sep, value = line.partition(": ")
            if not sep or name in fields or name not in FIELDS:
                raise ValueError("signed-fields")
            fields[name] = value
        if set(fields) != FIELDS or not re.fullmatch(r"[0-9]{1,12}", fields["Size"]):
            raise ValueError("signed-fields")
        key = tuple(fields[k] for k in ("Package", "Version", "Architecture"))
        row = {"package": key[0], "version": key[1], "architecture": key[2],
               "filename": fields["Filename"], "sha256": fields["SHA256"], "size": int(fields["Size"])}
        if key in signed and row != signed[key]:
            raise ValueError("ambiguous-signed-record")
        signed[key] = row
    if not planned or planned != set(signed):
        raise ValueError("closure-mismatch")
    return bind(uris, list(signed.values()))
