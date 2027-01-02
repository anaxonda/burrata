#!/usr/bin/env python3
"""Fail when the built web app grows past its limits (scripts/size-limits.json).

Run after `npm run build`. After a deliberate addition, `--update` records the new
sizes with 3% of room; review that change like any other.
"""
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
LIMITS = ROOT / "scripts/size-limits.json"
KINDS = {"totalJs": (".js",), "totalCss": (".css",), "fonts": (".woff2", ".woff", ".ttf", ".otf")}
# Smaller files are not worth recording one by one.
LISTED = 20_000


def measure(dist: Path):
    """Totals by kind, and file sizes with Vite's content hash taken out of the name."""
    files: dict[str, int] = {}
    # entryJs is what the page asks for first, mainJs the largest chunk (the app itself).
    totals = dict.fromkeys(["entryJs", "mainJs", *KINDS], 0)
    entry = re.search(r'<script type="module"[^>]*src="/?([^"]+)"', (dist / "index.html").read_text())
    if not entry:
        raise SystemExit("check_sizes: no module script in index.html")
    for path in sorted(dist.rglob("*")):
        kind = next((name for name, ends in KINDS.items() if path.suffix in ends), None)
        if not kind:
            continue
        size = path.stat().st_size
        name = re.sub(r"-[A-Za-z0-9_-]{8}(?=\.\w+$)", "", path.relative_to(dist).as_posix())
        files[name] = files.get(name, 0) + size
        totals[kind] += size
        if path == dist / entry[1]:
            totals["entryJs"] = size
        if kind == "totalJs":
            totals["mainJs"] = max(totals["mainJs"], size)
    return totals, files


def check(limits: dict, totals: dict, files: dict) -> list[str]:
    problems = []
    before = limits["files"]
    grown = sorted(
        ((size - before.get(name, 0), name, size) for name, size in files.items()
         if size > before.get(name, 0)),
        reverse=True,
    )
    for kind, limit in limits["bytes"].items():
        if totals[kind] <= limit:
            continue
        ends = KINDS.get(kind, (".js",))
        named = [f"{name} +{extra:,} (now {size:,}{'' if name in before else ', new or small before'})"
                 for extra, name, size in grown if name.endswith(ends)][:5]
        problems.append(f"{kind} is {totals[kind]:,} bytes, limit {limit:,}. Grew most: " + "; ".join(named))
    return problems


def main(argv: list[str]) -> int:
    update = "--update" in argv
    folders = [arg for arg in argv if arg != "--update"]
    totals, files = measure(Path(folders[0]) if folders else ROOT / "dist")
    if update:
        LIMITS.write_text(json.dumps({
            "bytes": {kind: size * 103 // 100 for kind, size in totals.items()},
            "files": {name: size for name, size in files.items() if size >= LISTED},
        }, indent=1, sort_keys=True) + "\n")
        return 0
    problems = check(json.loads(LIMITS.read_text()), totals, files)
    for problem in problems:
        print(problem, file=sys.stderr)
    print("sizes: " + ", ".join(f"{kind} {size:,}" for kind, size in totals.items()))
    return int(bool(problems))


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
