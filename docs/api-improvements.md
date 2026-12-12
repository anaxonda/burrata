# API / MCP / CLI improvement log

A running list of gaps and rough edges in Burrata's control surface (the tool
registry served by the API, MCP and `burrata-cli`), found while building and
testing. Every agent and the orchestrator add to it as they go. Items move to
"Done" with the commit that fixed them.

Format: `- [area] problem → proposed fix (found by, date)`

## Open

- [web] 68 UI commands still unmapped with a reason (docs/web-player-parity.md "Not done"): update_track (tool takes a field patch, app sends a whole track), save_connections (settings and write-only credentials split differently), set_import_playback_mode / retry_autotag / review_autotag_candidate (tool results are wrappers the UI does not read), get/set_backup_schedule (host folder), apply/preview portable playlist import (needs text input), apply_selected_*_analysis → give the tools the app's argument and result shapes, or add adapters with tests (found by web-parity agent, 2026-12-11)
- [web] search_tracks only offers library, MusicBrainz, YouTube, SoundCloud, Bandcamp, Soulseek and Monochrome; the app also searches Beatport and Traxsource → add those providers (web-parity agent, 2026-12-11)
- [tools] no registry tool for album navigation (resolve_track_album, get_cached_track_album, remember_track_album_choice), chart fetch/snapshots (get_chart, list_snapshots), catalog artist crosswalk/suggestions, autotag settings/jobs, cached stream analysis, playback waveform, local library entity save/remove, merge_recordings; logic lives in src-tauri rather than a shared crate → move to a shared crate and add tools (web-parity agent, 2026-12-11)
- [tools] agent-shaped results wrap what the app reads (`{stations}`, `{items}`, `{job}`, `{memberships}`, `{removed}`, `{searchId}` vs `{id}`) → consistent naming, or one adapter table shared by clients (web-parity agent, 2026-12-11)
- [lyrics] tools followed only native playback, so a browser client could not use them; now accept `visibleTrack`, but embed (export_lyrics mode embed) and get_youtube_transcript still need server playback → accept trackId/videoId for those too (web-parity agent, 2026-12-11)
- [settings] save_settings on the web sends only changed keys via update_settings; path keys are refused on a headless host, so a Settings form cannot save them from a browser → decide a safe owner-only path editing story (web-parity agent, 2026-12-11)
- [backups] backup schedule and restore have no web-safe flow (host folders, local-only restore) → folder choice from a server-side root list, restore via CLI (web-parity agent, 2026-12-11)
- [playlists] no reorder/remove-entry tool for playlists was exposed when Codex built a 226-track playlist (only create/add) → verify move_playlist_entry/remove are in the registry and documented (Codex user report, 2026-12-07)
- [discovery] discover_music mixes unrelated albums and is provider-dependent; get_release_tracks / get_remote_album_tracks are the reliable path for ordered album tracks → document the recommended album-import flow in the tool descriptions (Codex user report, 2026-12-07)
- [cli] `burrata-cli` exits 3 for "update needed" because it flows through the unreachable path → dedicated exit code (security agent, 2026-12-11)
- [web] web client reports build id "unknown", so it can only warn on app-version differences → inject the build id at build time (security agent, 2026-12-11)
- [party] party tools are called through partyTool() and not listed in http-commands.ts; guests have no "retract vote" → map them and add retract (party agent, 2026-12-11)
- [android] tool parity: every desktop tool must work on Android or be listed as unsupported-on-Android with a reason; Android needs "Share on network" so CLI/MCP can pair with the phone (user, 2026-12-11)
- [diagnostics] daemon doesn't log why the direct YouTube route was skipped/failed (Android "no playable source" took guesswork) → structured resolver-route diagnostics in explain_playback_failure and logs (android agent, 2026-12-11)
- [settings] automation can read settings but most cannot be changed by tool (item 60) → typed update_settings coverage for every Settings page control (orchestrator, 2026-12-10)

## Done
- [web] add_to_collection / append_playlist_entries / bookmarks / radio / slskd / track files / loudness / waveform / lyrics / YouTube support / membership / album note summaries mapped on the web; new tools notes_album_summaries, get_library_track_membership, append_playlist_entries (web-parity agent, 2026-12-11, commit pending)
