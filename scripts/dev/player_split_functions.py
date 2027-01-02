#!/usr/bin/env python3
"""Raw list of the desktop app's Tauri commands, for docs/specs/player-split-functions.md.

python3 scripts/dev/player_split_functions.py           print: command, file:line, tools the body calls
python3 scripts/dev/player_split_functions.py --rust    write the window's table of forwarded commands
python3 scripts/dev/player_split_functions.py --check   fail when a command is not in the table exactly once
"""
import collections
import json
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
DOC = ROOT / "docs/specs/player-split-functions.md"
FORWARDED_RS = ROOT / "src-tauri/src/player_window/forwarded.rs"
REGISTRY = ROOT / "crates/burrata-service/data/commands.json"
# SAME in the table, but the call cannot be passed through unchanged. Each needs an adapter.
NOT_VERBATIM = {
    "search_playback_history": "the app takes `options`; the tool takes its fields",
    "get_song_radio": "the tool has no `persist` argument",
    "lookup_media_context": "the tool asks for `confirmed`",
    "start_local_waveform_analysis": "the app answers the job id alone",
    "get_local_waveform_analysis_status": "job id wrapping differs",
    "cancel_local_waveform_analysis": "job id wrapping differs",
}
SAME_ROW = re.compile(r"^\| `(\w+)` \| SAME[^|]*\|([^|]*)\|", re.M)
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


def forwarded():
    """The window's table of commands it passes to the player, as Rust."""
    registry = json.loads(REGISTRY.read_text())
    entries = registry if isinstance(registry, list) else registry.get("commands") or registry.get("tools")
    tools = {entry["name"] for entry in entries}
    pairs, unknown = [], []
    for command, cell in SAME_ROW.findall(DOC.read_text()):
        cell = cell.strip()
        tool = command if cell in ("same name", "") else cell.strip("`")
        if command in NOT_VERBATIM:
            continue
        if tool not in tools:
            unknown.append(f"{command}: no tool {tool}")
        pairs.append((command, tool))
    text = (
        "//! Commands the window passes to the player unchanged, with the tool that answers each.\n"
        "//! Written by `scripts/dev/player_split_functions.py --rust` from the SAME rows of\n"
        "//! `docs/specs/player-split-functions.md`; do not edit.\n"
        "#[rustfmt::skip]\n"
        "pub(super) const FORWARDED: &[(&str, &str)] = &[\n"
        + "".join(f'    ("{command}", "{tool}"),\n' for command, tool in sorted(pairs))
        + "];\n"
    )
    return text, unknown


def main():
    if "--rust" in sys.argv:
        text, unknown = forwarded()
        for problem in unknown:
            print(problem)
        FORWARDED_RS.write_text(text)
        return 1 if unknown else 0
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
    text, unknown = forwarded()
    problems += unknown
    if not FORWARDED_RS.is_file() or FORWARDED_RS.read_text() != text:
        problems.append("forwarded.rs is out of date: run with --rust")
    for problem in problems:
        print(problem)
    print(f"{len(names)} commands, {len(problems)} problems")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
