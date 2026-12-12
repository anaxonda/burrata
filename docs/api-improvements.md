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
- [playback] daemon stream route skipped the direct YouTube resolver because `playback_sources::resolve` needs a foreground trace id; embedded/remote clients got "no playable source" → pass a daemon-stream trace (now behind `DaemonConfig.direct_youtube_streams`) and make it the default for headless hosts (found by claude android-a2, 2026-12-11)
- [playback] native engine decodes only through an `ffmpeg` subprocess, so playback fails on Android ("could not start ffmpeg: Permission denied") → ship ffmpeg as `libffmpeg.so` (exec works from nativeLibraryDir) or add an in-process Symphonia decode path for AAC/Opus (found by claude android-a2, 2026-12-11)
- [playback] `speakers_take` only plays tracks already in the server library, so search results cannot be handed to the server engine → accept full track descriptors (upsert) or expose `playback_command play` ownership-free for single-device hosts (found by claude android-a2, 2026-12-11)
- [diagnostics] `get_playback_snapshot.diagnostics.lastSourceFailure.reason` is the only place the real failure (e.g. ffmpeg start) is visible; add a `resolver_route_report` tool/CLI command returning direct/yt-dlp/ffmpeg decisions for a track id (found by claude android-a2, 2026-12-11)
- [android] pairing: the embedded shell redeems a single-use owner code from an init script; add a `local_session_bootstrap` tool for the trusted in-process host so reloads after session loss re-pair cleanly (found by claude android-a2, 2026-12-11)
- [android] provider credentials: no Keystore-backed `CredentialStore`; the file store is plaintext (0600, backup disabled) → add a Keystore-wrapped store before any connector secret is saved on Android (found by codex review, 2026-12-11)
- [android] helpers: no libfpcalc.so and no Keystore-backed credential store yet → build a small libav/chromaprint-based fpcalc CLI for arm64 and add a Keystore store before release (found by claude android-a2, 2026-12-11)
- [library] local file import (pick_import_audio_sources, preview/apply_local_audio_import) exists only as desktop Tauri commands in src-tauri, so the daemon/web UI (incl. the Android app) cannot add local music → move the local-import pipeline into burrata-service tools (path or granted-tree based) (found by claude android-a2, 2026-12-11)
- [android] with the embedded daemon the on-device owner still gets "manage permission is disabled" for save_connections (and the Keystore store cannot be exercised) → a first-run owner bootstrap should enable manage for the local owner session, or an explicit settings tool should exist (found by claude android-a2, 2026-12-11)

## Done

