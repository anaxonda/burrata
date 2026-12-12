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

## Done

- [queue] A page snapshot cannot identify the occurrences inserted during concurrent edits → return queuedEntryIds in request order from the engine mutation (found by codex party-fixes, 2026-12-11)
- [web] add_to_collection / append_playlist_entries / bookmarks / radio / slskd / track files / loudness / waveform / lyrics / YouTube support / membership / album note summaries mapped on the web; new tools notes_album_summaries, get_library_track_membership, append_playlist_entries (web-parity agent, 2026-12-11, commit pending)
- [playback diagnostics] Catalog attempt events do not distinguish output reserve, fallback time and unused candidate slots → expose the planned child budget and skip reason alongside separate extraction and transport counters (found by codex playback-fix2, 2026-12-11)
- [YouTube support] The support API cannot show when timeouts bias learned startup costs → report bounded counts of successful and censored extractions and the current p90 without media IDs or local paths (found by codex playback-fix2, 2026-12-11)

- [sharing] Guest CLI could open the network-wide window but not close it or show its deadline → `guest create --close-network-wide`, and the invitation reply now carries networkWideExpiresInSeconds; a standalone close verb without a new link is still missing (codex security-3 fix, 2026-12-12)
- [sharing] An owner invitation issued during browser setup has no browser QR when ready (the UI shows the same code as a link) → let create_share_invite re-render an outstanding code by value instead of the client building the link (codex security-3 fix, 2026-12-12)
- [stream] Converted downloads are regenerated per request and so are served whole with Accept-Ranges none → expose a bounded immutable download with a validator if resumable converted downloads are wanted (codex security-3 fix, 2026-12-12)
- [stream] Live-station downloads are refused with LIVE_SOURCE; there is no way to record a station for a given duration → accept a duration for station recordings (codex security-3 fix, 2026-12-12)
- [settings] Plain-HTTP slskd and private radio playlists are now accepted on home/tailnet addresses, but Settings does not say which private names count (.local, .lan, .home.arpa, .internal, .ts.net, bare names) → show the accepted forms next to the URL field (codex security-3 fix, 2026-12-12)
- [sharing] The owner QR now fixes itself by issuing a second invitation once the browser certificate is ready (the first code is replaced) → let create_share_invite re-render an outstanding code, so the app code and the browser QR stay the same (claude security-4 fix, 2026-12-12)
- [stream] Remote conversions are capped at 512 MiB and answer 413 TOO_LARGE; a source without Range is spooled only for seeks within the same cap, and an unknown-length one is not → report the cap and the spool decision (and the HLS segment skipped) in the stream response headers or a diagnostics call (claude security-4 fix, 2026-12-12)
- [stream] The loopback input is only served to connections owned by the daemon's account on Linux; other platforms rely on the URL token → pass the input to FFmpeg over a private channel that supports seeking (claude security-4 fix, 2026-12-12)
- [stream] A non-Range source with its MP4 index at the end, an unknown length, or a size over the budget is refused with a generic 502, and the SongRec capture of HLS stations now fetches the recent segments through the policy-checked fetcher (encrypted or byte-range HLS reports an unsupported error) → return distinct error codes (NEEDS_SEEK, TOO_LARGE_TO_SPOOL, HLS_UNSUPPORTED) (claude security-5 fixes, 2026-12-12)
- [stream] Converted downloads now reserve their budget up front and answer 503 BUSY (Retry-After) or 413 before converting; the reservation and remaining budget are not visible → expose download budget use in diagnostics (claude security-5 fixes, 2026-12-12)
