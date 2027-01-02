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
# SAME in the table, but the call cannot be passed through unchanged. Each has an adapter.
NOT_VERBATIM = {
    "search_playback_history": "the app takes `options`; the tool takes its fields",
    "lookup_media_context": "the tool asks for `confirmed`",
}
# Not SAME in the table, and passed on unchanged all the same: the tool takes the app's arguments
# and answers what the page reads.
VERBATIM = """
ack_backup_frontend_preferences ack_backup_playback_restore ack_factory_reset
apply_backup_settings apply_local_audio_import automation_layout_complete
automation_playback_complete automation_player_panel_complete automation_queued_playback_update
automation_search_controls_complete automation_search_ui_complete automation_ui_navigation_complete
browse_directory_browser cancel_playback_resolution cancel_remote_read catalog_artist_corroborate
create_track_bookmark enrich_search_result
export_playback_diagnostics export_portable_playlist get_analysis_status_for_assets
get_automation_status get_backup_frontend_preferences get_backup_playback_restore
get_cached_stream_media_analysis get_cached_track_album get_current_track_lyrics get_diagnostics
get_factory_reset_status get_lastfm_top_track_artwork 
get_playing_track_detections get_playlist_enrichment_status get_release_setup
get_restore_work_policy get_saved_track_detections import_local_file import_local_playlist
list_asset_presence_for_paths list_assets_for_paths list_jobs list_local_album_matches
locate_missing_track_file migrate_native_playback playlist_watcher_running
preview_local_audio_import preview_restored_playlist_sync register_chapter_track relocate_assets
remember_track_album_choice remove_missing_track_file_record resolve_recording_metadata
resolve_track_album resolve_youtube_link resume_reviewed_restored_playlist_sync
review_restored_automatic_work save_current_track_lyrics_to_file save_settings
scan_local_playlists search_current_track_lyric_candidates seed_subsonic
select_current_track_lyric_candidate set_automation_frontend_ready set_automation_permissions
set_import_playback_mode set_playing_track_detection_enabled set_playlist_enrichment_enabled
set_preferred_track_file start_organize_downloads start_stream_media_analysis
submit_backup_checkpoint sync_playlists translate_current_track_lyrics undo_relocate_assets
update_track_bookmark verify_spotify_album_membership
""".split()
# Rows the window does not answer yet. Each is named with what will settle it.
PENDING = {}
ANY_ROW = re.compile(r"^\| `(\w+)` \| (SAME|ADAPTED|MISSING|UI ONLY|UNUSED)[^|]*\|([^|]*)\|", re.M)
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


def rust_list(file, name):
    text = (ROOT / "src-tauri/src/player_window" / file).read_text()
    block = re.search(name + r": &\[&str\] = &\[(.*?)\];", text, re.S)
    return re.findall(r'"(\w+)"', block[1]) if block else []


def answered_in_window():
    return (
        rust_list("adapted.rs", "ADAPTED")
        + rust_list("native.rs", "NATIVE")
        + rust_list("companion.rs", "ANSWERED")
        + rust_list("mod.rs", "SHARED")
        + ["call_shared_tool"]
    )


def unanswered(passed):
    """Rows no one answers, and commands answered twice."""
    answers = collections.Counter(answered_in_window() + [name for name, _ in passed] + list(PENDING))
    problems = []
    for command, status, _ in ANY_ROW.findall(DOC.read_text()):
        if status != "UNUSED" and not answers[command]:
            problems.append(f"nothing answers: {command}")
    problems += [f"answered {count} times: {name}" for name, count in answers.items() if count > 1]
    rows = {command for command, _, _ in ANY_ROW.findall(DOC.read_text())}
    problems += [f"answered but not in the table: {name}" for name in answers if name not in rows]
    return problems


# What Tauri fills in itself; every other parameter of a command is the page's to give.
INJECTED = re.compile(r"\bState\b|\bAppHandle\b|\bWindow\b|\bWebviewWindow\b|\bWebview\b")


def parameters():
    """The names each command takes from the page, as the page spells them."""
    found = {}
    start = re.compile(r"#\[tauri::command([^\]]*)\]\s*(?:#\[[^\]]*\]\s*)*(?:pub(?:\([a-z]+\))?\s+)?(?:async\s+)?fn\s+(\w+)[^(]*\(")
    for path in sorted((ROOT / "src-tauri/src").rglob("*.rs")):
        if "player_window" in path.parts:
            continue
        text = path.read_text()
        for mark in start.finditer(text):
            depth, part, parts = 0, "", []
            for char in text[mark.end():]:
                if char in "(<[":
                    depth += 1
                elif char in ")>]":
                    if char == ")" and depth == 0:
                        break
                    depth -= 1
                if char == "," and depth == 0:
                    parts.append(part)
                    part = ""
                else:
                    part += char
            names = []
            for item in parts + [part]:
                item = re.sub(r"//[^\n]*|#\[[^\]]*\]", "", item).strip()
                if not item or INJECTED.search(item.split(":", 1)[-1]):
                    continue
                name = item.split(":", 1)[0].strip().removeprefix("mut ").lstrip("_")
                if "snake_case" not in mark[1]:
                    head, *rest = name.split("_")
                    name = head + "".join(word.title() for word in rest)
                names.append(name)
            found[mark[2]] = names
    return found


def forwarded():
    """The window's table of commands it passes to the player, as Rust."""
    registry = json.loads(REGISTRY.read_text())
    entries = registry if isinstance(registry, list) else registry.get("commands") or registry.get("tools")
    tools = {entry["name"] for entry in entries}
    pairs, unknown = [], []
    for command, status, cell in ANY_ROW.findall(DOC.read_text()):
        cell = cell.strip()
        tool = command if cell in ("same name", "") else cell.strip("`")
        if not (command in VERBATIM or (status == "SAME" and command not in NOT_VERBATIM)):
            continue
        if command in answered_in_window():
            continue
        if tool not in tools:
            unknown.append(f"{command}: no tool {tool}")
        pairs.append((command, tool))
    unknown += unanswered(pairs)
    text = (
        "//! Commands the window passes to the player unchanged, with the tool that answers each.\n"
        "//! Written by `scripts/dev/player_split_functions.py --rust` from\n"
        "//! `docs/specs/player-split-functions.md`; do not edit.\n"
        "#[rustfmt::skip]\n"
        "pub(super) const FORWARDED: &[(&str, &str)] = &[\n"
        + "".join(f'    ("{command}", "{tool}"),\n' for command, tool in sorted(pairs))
        + "];\n"
    )
    takes = parameters()
    shared = set(rust_list("mod.rs", "SHARED"))
    asked = sorted(({command for command, _ in pairs} | set(answered_in_window())) - shared)
    unknown += [f"{command}: no such command to read parameters from" for command in asked if command not in takes]
    text += (
        "\n/// The parameters of each command the window answers for the player: what the app's own\n"
        "/// command takes from the page, and so all that is taken over from it.\n"
        "#[rustfmt::skip]\n"
        "pub(super) const PARAMETERS: &[(&str, &[&str])] = &[\n"
        + "".join(
            f'    ("{command}", &[' + ", ".join(f'"{name}"' for name in takes.get(command, [])) + "]),\n"
            for command in asked
        )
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
