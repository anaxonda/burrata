# API / MCP / CLI improvement log

A running list of gaps and rough edges in Burrata's control surface (the tool
registry served by the API, MCP and `burrata-cli`), found while building and
testing. Every agent and the orchestrator add to it as they go. Items move to
"Done" with the commit that fixed them.

Format: `- [area] problem → proposed fix (found by, date)`

## Open

- [web] 294 UI commands unsupported in the web player; 119 have same-name tools but are unmapped (bookmarks, enqueue_download, slskd, track files, search_tracks, …), 175 have no tool (lyrics, youtube_support_*, analysis, backups, autotag review, notes_album_summaries, …) → item 74: map, add tools, hide desktop-only controls, test that every UI command is mapped or explicitly desktop-only (orchestrator, 2026-12-11)
- [playlists] no reorder/remove-entry tool for playlists was exposed when Codex built a 226-track playlist (only create/add) → verify move_playlist_entry/remove are in the registry and documented (Codex user report, 2026-12-07)
- [discovery] discover_music mixes unrelated albums and is provider-dependent; get_release_tracks / get_remote_album_tracks are the reliable path for ordered album tracks → document the recommended album-import flow in the tool descriptions (Codex user report, 2026-12-07)
- [cli] `burrata-cli` exits 3 for "update needed" because it flows through the unreachable path → dedicated exit code (security agent, 2026-12-11)
- [web] web client reports build id "unknown", so it can only warn on app-version differences → inject the build id at build time (security agent, 2026-12-11)
- [party] party tools are called through partyTool() and not listed in http-commands.ts; guests have no "retract vote" → map them and add retract (party agent, 2026-12-11)
- [android] tool parity: every desktop tool must work on Android or be listed as unsupported-on-Android with a reason; Android needs "Share on network" so CLI/MCP can pair with the phone (user, 2026-12-11)
- [diagnostics] daemon doesn't log why the direct YouTube route was skipped/failed (Android "no playable source" took guesswork) → structured resolver-route diagnostics in explain_playback_failure and logs (android agent, 2026-12-11)
- [settings] automation can read settings but most cannot be changed by tool (item 60) → typed update_settings coverage for every Settings page control (orchestrator, 2026-12-10)
- [cli/status] `burrata-cli status` has no app version or build commit, so install-local and agents cannot confirm which AppImage is running → add `version` and `commit` fields to status (devloop agent, 2026-12-11)
- [cli/lifecycle] no graceful-quit command; installers must SIGTERM the AppImage processes by command-line pattern → add `burrata-cli quit` (idle-gated, `--when-idle`) that stops playback state cleanly and exits (devloop agent, 2026-12-11)
- [cli/status] "is anything playing or about to" needs interpreting `status` strings (playing/loading/buffering) → document the status enum and add a boolean `busy` (devloop agent, 2026-12-11)

## Done

