"""Offline projection of a collected, bounded hosted APT metadata capture."""
import hashlib
import json
from pathlib import Path
import re
import sys

from verify_mige_jammy_preflight import verify

SECTION_NAMES = ("apt-plan", "apt-uris", "apt-records")


def project(data, head, run):
    if (len(data) > 131072 or not re.fullmatch("[0-9a-f]{40}", head)
            or not re.fullmatch("[0-9]+", run)):
        raise ValueError("capture-identity")
    text = data.decode()
    sections = {}
    for name in SECTION_NAMES:
        begin = f"BEGIN {name}\n"
        end = f"END {name}\n"
        if text.count(begin) != 1 or text.count(end) != 1:
            raise ValueError("capture-framing")
        _, text = text.split(begin, 1)
        section, text = text.split(end, 1)
        sections[name] = section
    sums = {name: hashlib.sha256(text.encode()).hexdigest() for name, text in sections.items()}
    footer = "".join(f"{sums[name]}  /scratch/{name}\n" for name in SECTION_NAMES)
    if text != footer + '{"phase":"signed-plan-captured","installed":false}\n':
        raise ValueError("capture-footer")
    cache = verify(*(sections[name] for name in SECTION_NAMES))
    return {"schema": "burrata.pulse-apt-metadata.v1", "head": head, "run": run, "attempt": 1,
            "phase": "signed-plan-bound", "installed": False, "packageBodiesAcquired": False,
            "scopeCollected": True, "dpkgUnchanged": True, "cacheSha256": cache,
            "sectionSha256": sums, "sections": sections}


if __name__ == "__main__":
    capture, head, run = sys.argv[1:]
    with Path(capture).open("rb") as stream:
        print(json.dumps(project(stream.read(131073), head, run), sort_keys=True))
