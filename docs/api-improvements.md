# API / MCP / CLI improvement log

A running list of gaps and rough edges in Burrata's control surface (the tool
registry served by the API, MCP and `burrata-cli`), found while building and
testing. Every agent and the orchestrator add to it as they go. Items move to
"Done" with the commit that fixed them.

Add one bullet per line under Open. Git keeps both sides of concurrent additions.
After moving an item to Done, check for duplicate or outdated copies.

Format: `- [area] problem → proposed fix (found by, date)`

## Open

- [party] A delayed party_vote_skip request cannot identify the queue occurrence the guest saw → accept an optional expectedEntryId and reject a vote if playback changed before the request reached the host (found by codex party-fixes, 2026-12-11)
- [radio] Station history can mask a failed now-playing read in the API → expose a typed station read status alongside history so clients can distinguish failure from an empty tag (found by codex metadata-fixes, 2026-12-11)
- [enrichment] A recorded miss does not say which catalogs were disconnected or failed → return per-source availability and the next eligible retry time (found by codex metadata-fixes, 2026-12-11)

- [party] Inactive party status gives no indication that playback is disabled → expose availability and a reason so clients can explain why Start is unavailable (found by codex party-fixes, 2026-12-11)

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
- [playback] daemon stream route skipped the direct YouTube resolver because `playback_sources::resolve` needs a foreground trace id; embedded/remote clients got "no playable source" → pass a daemon-stream trace (now behind `DaemonConfig.direct_youtube_streams`) and make it the default for headless hosts (found by claude android-a2, 2026-12-11)
- [playback] native engine decodes only through an `ffmpeg` subprocess, so playback fails on Android ("could not start ffmpeg: Permission denied") → ship ffmpeg as `libffmpeg.so` (exec works from nativeLibraryDir) or add an in-process Symphonia decode path for AAC/Opus (found by claude android-a2, 2026-12-11)
- [playback] `speakers_take` only plays tracks already in the server library, so search results cannot be handed to the server engine → accept full track descriptors (upsert) or expose `playback_command play` ownership-free for single-device hosts (found by claude android-a2, 2026-12-11)
- [diagnostics] `get_playback_snapshot.diagnostics.lastSourceFailure.reason` is the only place the real failure (e.g. ffmpeg start) is visible; add a `resolver_route_report` tool/CLI command returning direct/yt-dlp/ffmpeg decisions for a track id (found by claude android-a2, 2026-12-11)
- [android] pairing: the embedded shell redeems a single-use owner code from an init script; add a `local_session_bootstrap` tool for the trusted in-process host so reloads after session loss re-pair cleanly (found by claude android-a2, 2026-12-11)
- [android] provider credentials: no Keystore-backed `CredentialStore`; the file store is plaintext (0600, backup disabled) → add a Keystore-wrapped store before any connector secret is saved on Android (found by codex review, 2026-12-11)
- [android] helpers: no libfpcalc.so and no Keystore-backed credential store yet → build a small libav/chromaprint-based fpcalc CLI for arm64 and add a Keystore store before release (found by claude android-a2, 2026-12-11)
- [library] local file import (pick_import_audio_sources, preview/apply_local_audio_import) exists only as desktop Tauri commands in src-tauri, so the daemon/web UI (incl. the Android app) cannot add local music → move the local-import pipeline into burrata-service tools (path or granted-tree based) (found by claude android-a2, 2026-12-11)
- [android] with the embedded daemon the on-device owner still gets "manage permission is disabled" for save_connections (and the Keystore store cannot be exercised) → a first-run owner bootstrap should enable manage for the local owner session, or an explicit settings tool should exist (found by claude android-a2, 2026-12-11)
- [daemon/tools] list_directory_roots returns {id,name} with no path, so the web UI's DirectoryBrowserRoot.path is empty → add an optional display path (phone polish agent, 2026-12-11)
- [history] browser (web player) playback does not write playback_history, so Recently played/History stay empty for browser-only listening → record_playback tool the web player calls (phone polish agent, 2026-12-11)
- [history] search_playback_history rejects its documented `availability` filter; limit capped at 100 → accept the filter server-side (phone polish agent, 2026-12-11)
- [tools] list_tracks rejects limit/offset; paging needs ui_list_tracks_page → one paged list tool (phone polish agent, 2026-12-11)
- [setup] manage permission can only be enabled by writing automation.permissions.v1 directly → `burrata-daemon permissions set manage=true` (phone polish agent, 2026-12-11)
- [auth] loopback listener with a fixed --listen port rejects device Bearer tokens; only the automation.json token works → accept device tokens on loopback or document (phone polish agent, 2026-12-11)
- [scan] add_directory_root does not start an index scan → optional auto-scan after add (phone polish agent, 2026-12-11)
- [downloads] operation tracks show failed after a restart while the job is interrupted/resumable → expose interrupted vs failed (shutdown agent, 2026-12-11)
- [diagnostics] no way to see in-flight acquisition/operation workers → active job ids in get_status (shutdown agent, 2026-12-11)
- [lifecycle] RunningDaemon::shutdown returns no summary; no ServiceCtx::shutdown_workers shared by daemon and desktop (shutdown agent, 2026-12-11)
- [cli] status lacks version/commit; no graceful quit; no busy flag (devloop agent, 2026-12-11)
- [cli/status] `burrata-cli status` has no app version or build commit, so install-local and agents cannot confirm which AppImage is running → add `version` and `commit` fields to status (devloop agent, 2026-12-11)
- [cli/lifecycle] no graceful-quit command; installers must SIGTERM the AppImage processes by command-line pattern → add `burrata-cli quit` (idle-gated, `--when-idle`) that stops playback state cleanly and exits (devloop agent, 2026-12-11)
- [cli/status] "is anything playing or about to" needs interpreting `status` strings (playing/loading/buffering) → document the status enum and add a boolean `busy` (devloop agent, 2026-12-11)
- [download operations] After a restart an interrupted job shows as a `failed` track; the cause was only visible in `job.state`. Now `tracks[].interrupted` and `counts.interrupted` are exposed (done). Still open: a first-class `interrupted` track state so clients need not read the job (claude-sonnet, 2026-12-11)
- [diagnostics] No way to see in-flight acquisition or operation workers, so "is anything still running after shutdown" is inferred from slskd poll counts -> add an admin diagnostic (active job ids with state and worker count) to `get_status` (claude-sonnet, 2026-12-11)
- [daemon lifecycle] `RunningDaemon::shutdown` returns nothing and now waits for workers with no timeout -> return a summary (jobs interrupted, wait time) and log slow workers (claude-sonnet, 2026-12-11)
- [desktop/embedded] No shared "stop services" entry point; hosts had to remember each shutdown -> added `ServiceCtx::shutdown_workers()` (done); the embedded share host should call it when it hands the store back (claude-sonnet, 2026-12-11)
- [test harness] The server_downloads `restart()` helper retries the data-dir lock for up to 5 s, which hid the ghost-worker bug -> assert the lock is free immediately now that shutdown is deterministic (claude-sonnet, 2026-12-11)
- [lidarr connector] Lidarr paths cannot be mapped back to library assets unless the daemon can read them; an unreadable or unmapped Lidarr folder means originals are kept and reported as "N of M confirmed" -> add `get_lidarr_import_status` per job with per-file confirmation and a `path_map` self-test (claude-sonnet, 2026-12-11)
- [post-download hook] `PostDownloadOutcome` has no partial state (`Available` carries a message) -> add `ImportStatus::Partial` with kept/confirmed counts (claude-sonnet, 2026-12-11)
- [slskd] Staged files carry a sidecar `source.<ext>.receipt` binding them to a batch; there is no tool to list or discard retained staged transfers of failed jobs -> expose staged-transfer size and a discard action on failed jobs (claude-sonnet, 2026-12-11)
- [playback diagnostics] Direct-route misses, the new `album_crosswalk_skipped` and `next_preparation_retry` trace events, and the BgUtils "still starting" outcome are only visible in raw traces → expose per-request resolver decisions (direct miss, crosswalk skipped, preparation retry) in the playback snapshot / MCP `playback_state` diagnostics (found by claude playback-fixes, 2026-12-11)
- [playback/restore] `restore_queue_snapshot` with `resume:false` still resolves non-radio rows (only live radio is deferred) → add an explicit `loadOnPlay` option or defer all explicit-paused restores in the command and CLI (found by claude playback-fixes, 2026-12-11)
- [youtube support] No MCP/CLI call to warm or inspect the BgUtils helper (state, last readiness failure category) → add a `youtube_support_status`/`warm` tool (found by claude playback-fixes, 2026-12-11)
- [stream] Remote-source policy is invisible: private LAN radio stations are refused by the daemon stream fetcher unless the host is named in `BURRATA_STREAM_TRUSTED_HOSTS` → expose a trusted-stream-hosts setting in `get_settings`/`update_settings` and report the refusal reason (`DESTINATION_DENIED`) instead of a bare 502 (found by claude security-fixes, 2026-12-11)
- [sessions] Local device management cannot show whether a device is a browser session (expiring) or a native device (durable) → add `kind` and `expiresAt` to `token list`/`/v1/tokens` and the share status clients (found by claude security-fixes, 2026-12-11)
- [logout] `POST /v1/web/logout` now answers 503 `REVOCATION_PENDING` when the revocation could not be saved yet → expose pending revocations in `get_network_share`/token list status and a retry command (found by claude security-fixes, 2026-12-11)
- [setup] `/v1/web/setup` is now a minimal public view; provisioning attempt details are only in the local status file and `tls status` → add a local-authenticated `get_tls_status` tool with the sanitized detail for MCP/CLI (found by claude security-fixes, 2026-12-11)
- [pairing] Lockout is per peer with an aggregate cap, but the owner has no way to see or clear lockouts → add pairing-lock status to `get_network_share` and a local `clear_pairing_lock` command (found by claude security-fixes, 2026-12-11)
- [version] Anonymous responses carry only `app=unknown; contract; min-client` → document that clients must authenticate before reading the exact app version/build, and surface it in `get_capabilities` (already authenticated) (found by claude security-fixes, 2026-12-11)
- [cli] `allowPlainHttp` now listens on loopback only → add a CLI flag/tool to show the plain URL and warn in `tls status` when the option is on (found by claude security-fixes, 2026-12-11)
- [guests] `get_track_library_summary` is denied to guests (play counts, timestamps, sessions) → add a guest projection (title/artist/album only) so the web UI track panel can still show a summary (found by claude security-fixes, 2026-12-11)

- [catalog enrichment] undo_enrichment restores a whole change set by track ID → accept selected fields and an expected revision and return restored and skipped fields (found by codex metadata-fixes, 2026-12-11)
- [catalog enrichment] set_enrichment_backfill controls only the sweep → expose independent review-only policy and worker availability (found by codex metadata-fixes, 2026-12-11)
- [artist identity] catalog_artist_crosswalk conflates temporary failure, ambiguity and absence → return a detailed outcome with evidence and retry guidance (found by codex metadata-fixes, 2026-12-11)
- [library connectors] No import-only recovery command for an ambiguous scan POST or retained handoff → expose per-file manifest status, command association and a verified retry or cleanup action (found by codex dataloss-fixes, 2026-12-11)
- [library connectors] Folder visibility cannot prove reverse mappings or Jellyfin mount equivalence → add a read-only root, round-trip and file identity preflight for each server (found by codex dataloss-fixes, 2026-12-11)
- [slskd] Retained batches and staged receipts cannot be inspected or explicitly discarded via automation → expose digest verification, conflicts and space usage with a separate confirmed discard operation (found by codex dataloss-fixes, 2026-12-11)
- [library] Local music import was desktop-only (Tauri commands) → done here: `preview_local_folder_import` / `apply_local_folder_import` address files by registered root id and relative path with per-file seals; the desktop commands now share `burrata_service::local_import` (found by claude android-a2, 2026-12-11)
- [library] Registering a folder needs a host path typed by an owner (web) or a native picker → add a `request_folder_access` flow whose result is a root id, so Android can use SAF content URIs without the all-files permission (found by claude android-a2, 2026-12-11)
- [sharing] `set_network_share` is Unsupported in the standalone daemon and only the Android daemon (`share_toggle`) can switch its LAN listener at runtime → offer the same runtime toggle in burrata-daemon with an owner-only tool (found by claude android-a2, 2026-12-11)
- [sharing] Devices paired to a phone's share are never allowed to manage it (separate remote policy) → a per-device "may manage" grant that the on-device owner can give (found by claude android-a2, 2026-12-11)
- [android] Remote client mode loads the other server's own UI in the WebView with a pinned certificate → a first-class `remote_servers` registry (name, address, fingerprint) readable by the UI instead of a native bridge (found by claude android-a2, 2026-12-11)
- [tools] There was no list of which tools a host supports → `crates/burrata-daemon/tests/android_tool_parity.json` is the ledger for the Android daemon; expose it as `get_capabilities.tools` (found by claude android-a2, 2026-12-11)

## Done

- [queue] A page snapshot cannot identify the occurrences inserted during concurrent edits → return queuedEntryIds in request order from the engine mutation (found by codex party-fixes, 2026-12-11)
- [web] add_to_collection / append_playlist_entries / bookmarks / radio / slskd / track files / loudness / waveform / lyrics / YouTube support / membership / album note summaries mapped on the web; new tools notes_album_summaries, get_library_track_membership, append_playlist_entries (web-parity agent, 2026-12-11, commit pending)

- [album navigation] Web clients could not resolve a listing’s album or reopen an edition choice → share the desktop resolver and expose cached lookup, reviewed choices, membership and artwork by server identity (found by codex webgap-nav, 2026-12-11)
- [artist navigation] Web clients lacked catalog suggestions, corroboration and relation links → expose shared provider lookups and rebuild corroboration evidence from the anchor on the server (found by codex webgap-nav, 2026-12-11)
- [playback diagnostics] Catalog attempt events do not distinguish output reserve, fallback time and unused candidate slots → expose the planned child budget and skip reason alongside separate extraction and transport counters (found by codex playback-fix2, 2026-12-11)
- [YouTube support] The support API cannot show when timeouts bias learned startup costs → report bounded counts of successful and censored extractions and the current p90 without media IDs or local paths (found by codex playback-fix2, 2026-12-11)
- [ui automation] No UI-geometry/layout audit tool: layout overflow, clipping and target-size checks had to be hand-rolled over raw CDP with a mocked Tauri invoke → add a bridge `ui_layout_report` (elements past the viewport, clipped text, targets under 44px) so agents can audit the phone layout in the real app (found by claude mobile-audit, 2026-12-12)
- [web/mock] The frontend has no fixture transport for a headless browser: running the real Svelte UI at phone sizes needs ~40 hand-mocked commands (get_settings, list_tracks_page, browse_directory_browser...) → ship a reusable dev fixture transport under scripts/web-smoke (found by claude mobile-audit, 2026-12-12)
- [directory browser] browse_directory_browser returns subfolders without item counts → add `itemCount`/`audioCount` per DirectoryChild so the phone Folders list can show counts cheaply (found by claude mobile-audit, 2026-12-12)

- 2026-12-12 (junco fixes): `error.diagnostics` (reason, provider, attempts) on SOURCE_UNAVAILABLE is only returned on `/v1/stream`; the `/v1/call` playback tools and MCP do not yet expose the typed reason. The slskd `downloadSubfolder` setting is reachable via `save_connections`/`get_connections` but has no dedicated CLI flag.
