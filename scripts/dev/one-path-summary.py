#!/usr/bin/env python3
"""Regenerate the Status table in docs/one-path.md from its command rows.

    scripts/dev/one-path-summary.py          rewrite the table between the markers
    scripts/dev/one-path-summary.py --check  exit 1 when the table is stale

Everything is derived: the row table gives each command's path and HTTP adapter;
src-tauri/src gives, for each command with a shared tool, whether the desktop
command body calls the shared service code (service_tool, burrata_service::) or
still holds its own copy of the logic. Edit only the rows, never the table.
"""
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DOC = ROOT / "docs/one-path.md"
BEGIN, END = "<!-- one-path-summary:begin -->", "<!-- one-path-summary:end -->"
SHARED_CALLS = ("service_tool(", "service_typed(", "shared_tool(", "shared_stations(", "shared_tool::<", "burrata_service::", "run_service_tool(")


def rows(text):
    out = []
    for line in text.split("## Commands", 1)[1].splitlines():
        cells = [c.strip() for c in line.strip().strip("|").split("|")]
        if line.startswith("| `") and len(cells) >= 4:
            out.append((cells[0].strip("`"), cells[1], cells[3]))
    return out


def command_bodies():
    bodies = {}
    for path in (ROOT / "src-tauri/src").rglob("*.rs"):
        source = path.read_text(encoding="utf-8")
        for match in re.finditer(r"#\[tauri::command\][^\n]*\n(?:\s*#\[[^\n]*\n)*\s*(?:pub(?:\([a-z]+\))? )?(?:async )?fn (\w+)", source):
            start = match.end()
            nxt = re.search(r"\n#\[tauri::command\]|\n(?:pub(?:\([a-z]+\))? )?(?:async )?fn |\n}\n", source[start:])
            bodies[match.group(1)] = source[start : start + (nxt.start() if nxt else 4000)]
    return bodies


def summary(text):
    data = rows(text)
    bodies = command_bodies()
    count = lambda pred: sum(1 for r in data if pred(r))
    shared = [r for r in data if r[1] == "shared tool"]
    calls = [r for r in shared if any(c in bodies.get(r[0], "") for c in SHARED_CALLS)]
    lines = [
        BEGIN,
        "| | Count |",
        "|---|---|",
        f"| UI commands | {len(data)} |",
        f"| Reach a shared tool over HTTP | {len(shared)} (pass-through {count(lambda r: r[1] == 'shared tool' and r[2].startswith('pass-through'))}, adapted {count(lambda r: r[1] == 'shared tool' and not r[2].startswith('pass-through'))}) |",
        f"| Desktop command calls the shared service code | {len(calls)} of {len(shared)} |",
        f"| Desktop command still has its own copy of the logic | {len(shared) - len(calls)} of {len(shared)} |",
        f"| Browser-local or empty result | {count(lambda r: r[1] in ('browser-local', 'empty result'))} |",
        f"| Desktop-only by nature | {count(lambda r: r[1] == 'desktop-only by nature')} |",
        f"| Open (no shared tool yet) | {count(lambda r: r[1] == 'open')} |",
        END,
    ]
    return "\n".join(lines)


def main():
    text = DOC.read_text(encoding="utf-8")
    table = summary(text)
    if BEGIN in text:
        new = re.sub(re.escape(BEGIN) + ".*?" + re.escape(END), lambda _: table, text, flags=re.S)
    else:
        new = re.sub(r"(## Status\n\n)\|.*?\n\n", lambda m: m.group(1) + table + "\n\n", text, count=1, flags=re.S)
    if "--check" in sys.argv:
        sys.exit(0 if new == text else 1)
    DOC.write_text(new, encoding="utf-8")
    print(table)


main()
