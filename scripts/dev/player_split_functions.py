#!/usr/bin/env python3
"""Raw list of the desktop app's Tauri commands, for docs/specs/player-split-functions.md.

python3 scripts/dev/player_split_functions.py           print: command, file:line, tools the body calls
python3 scripts/dev/player_split_functions.py --check   fail when a command is not in the table exactly once
"""
import collections
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
DOC = ROOT / "docs/specs/player-split-functions.md"
TOOL_CALL = re.compile(
    r'\b(?:service_tool|shared_tool|service_typed|service_field|shared_stations|service_all_items|'
    r'app_side_tool|organize_tool|handlers::call)\b(?:::<[^(]*>)?\(\s*(?:[^;"]*?,\s*)?"([a-z0-9_]+)"')


def commands():
    sources = {p: p.read_text() for p in sorted((ROOT / "src-tauri/src").rglob("*.rs"))}
    lib = sources[ROOT / "src-tauri/src/lib.rs"]
    marker = "tauri::generate_handler!["
    block = lib[lib.index(marker) + len(marker):]
    block = block[:block.index("]);")]
    names = [item.strip().split("::")[-1] for item in block.split(",") if item.strip()]
    found = {}
    start = re.compile(r"#\[tauri::command[^\]]*\]")
    name_of = re.compile(r"\bfn\s+(\w+)")
    for path, text in sources.items():
        marks = [m for m in start.finditer(text)]
        for index, mark in enumerate(marks):
            end = marks[index + 1].start() if index + 1 < len(marks) else len(text)
            body = text[mark.end():end]
            # The command ends at its first closing brace in the left column.
            body = body[:body.find("\n}") + 2] if "\n}" in body else body
            name = name_of.search(body)
            if name:
                tools = sorted(set(TOOL_CALL.findall(body)))
                line = text.count("\n", 0, mark.start()) + 1
                found[name.group(1)] = (path.relative_to(ROOT).as_posix(), line, tools)
    return names, found


def main():
    names, found = commands()
    if "--check" not in sys.argv:
        for name in names:
            path, line, tools = found.get(name, ("?", 0, []))
            print(f"{name}\t{path}:{line}\t{','.join(tools)}")
        return 0
    rows = collections.Counter(re.findall(r"^\| `(\w+)` \|", DOC.read_text(), re.M))
    problems = [f"not in the table: {n}" for n in names if n not in rows]
    problems += [f"in the table but not a command: {n}" for n in rows if n not in names]
    problems += [f"listed {c} times: {n}" for n, c in rows.items() if c > 1]
    for problem in problems:
        print(problem)
    print(f"{len(names)} commands, {len(problems)} problems")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
