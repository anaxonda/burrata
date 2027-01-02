# Separate player: every window command and where it goes (0.1.69, step 2)

Read from the code at c3fb5ff70 on 1 Jan 2027. **Nothing was built or run**: "SAME" means the code reads as the same call, not that a test has shown equal results. The separate player is the default on Linux, Windows and macOS, so nothing here may be dropped without a reason.

Regenerate the raw list: `python3 scripts/dev/player_split_functions.py`. Fail on an unlisted command: add `--check` (a test should run that).

## How to read the tables

- **SAME**: app command and daemon reach the same service function with the same arguments and result. A different tool name alone is still SAME.
- **ADAPTED**: a daemon route exists, but arguments, result or side effects differ. The note says how.
- **UI ONLY**: needs the window, a dialog, drag and drop or this process. It stays in the window.
- **MISSING**: the window would lose this. Group A-D and size S (under ~50 lines), M (50-250) or L (more, or a new mechanism). Sizes are estimates.
- **UNUSED**: registered, but nothing in `src/` calls it (literal and templated names searched). Not needed in the split; delete or keep.
- **(P)**: the tool's answer depends on who calls. It is SAME only once the window has owner rights (see below).
- **OS**: `L`, `W`, `M` = the work or behaviour is system-specific and must be tried on Linux, Windows, macOS. Empty = shared code.
- Paths: `T/` = `src-tauri/src/`, `D/` = `crates/burrata-daemon/src/`, `S/` = `crates/burrata-service/src/`, `E/` = `crates/burrata-engine/src/`, `P:` = `src/lib/http-commands-parity.ts`. Evidence is the app command, then the daemon handler.

## Totals

| Area | Commands | SAME | ADAPTED | UI ONLY | MISSING | UNUSED |
|---|---|---|---|---|---|---|
| Playback, queue and output | 28 | 13 | 2 | 2 | 6 | 5 |
| Library, tracks and notes | 44 | 35 | 8 | 0 | 0 | 1 |
| Playlists and collections | 40 | 32 | 1 | 0 | 7 | 0 |
| Remote playlists, accounts and sign-in | 38 | 28 | 1 | 0 | 7 | 2 |
| Imports, browser companion and enrichment | 36 | 20 | 1 | 3 | 9 | 3 |
| Search, artists, releases, charts and radio | 71 | 54 | 16 | 1 | 0 | 0 |
| Downloads, Soulseek and media servers | 42 | 32 | 6 | 0 | 2 | 2 |
| Files, folders, analysis and lyrics | 77 | 35 | 30 | 5 | 4 | 3 |
| Settings, backups, updates and reset | 40 | 14 | 6 | 3 | 17 | 0 |
| Window, sharing, remote mode and automation | 40 | 3 | 7 | 19 | 10 | 1 |
| **All** | 456 | **266** | **78** | **33** | **62** | **17** |


### Corrections to the rough name match (391 covered, 64 not)

It is not usable as a coverage figure: "matched" included commands that do not work for an owner window.

- `list_jobs`, `get_diagnostics`, `check_dependencies`, `get_analysis_status_for_assets`, `cancel_remote_read`, `cancel_playback_resolution` count as mapped in the web tables but answer empty or null.
- `save_current_track_lyrics_to_file` is filed under "native file dialogs"; it has no dialog and writes into the audio file.
- `retry_download` and `set_import_playback_mode` are marked exact but answer another shape.
- `get_autotag_jobs` and `get_analysis_status` would silently return only the first 100 rows.
- Tools that exist but answer "unsupported" on the desktop daemon: playlist enrichment, browser import request, sign-in window.

## Threat model: the local credentials

At each start the player draws two values of 32 random bytes, valid for that process only. They reach programs through one file in the library folder that only the same user can read (`automation.json`: 0600, on Windows a protected access list naming the user; written atomically, removed on a clean stop). `token` is for tools (CLI, MCP, daemon admin) and has the automation surface's rights: no file paths, and the switches for assistants ("Allow agents to drive the UI" and the others) apply. `windowToken` is for the owner's window, which reads only that field through its native side, and has the owner's rights on the routes under `/v1/window/`. **Each value is refused on the other's routes.** The window routes exist only on the loopback listener, and only when the player is started for a window.

| Who | What stops them |
|---|---|
| An AI assistant using MCP, or a program using the CLI | It holds `token` only; the window routes refuse it |
| Web pages in a browser (cross-site, DNS rebinding) | Any `Origin` header is refused on the window routes, `Host` must be exactly the listener's address, forwarded headers are refused, no CORS |
| Network clients, paired devices, guests, party guests | The network listeners have no window routes and do not know either value |
| Read-only and paired-device tokens on this computer | Not accepted on the window routes; their rights are unchanged (`tests/fixtures/window_rights.txt`) |
| Another user of the same computer | File permissions; 256 random bits; constant-time comparison |
| A program that takes over the port after a crash | Both values die with the restart, so a left-over file gives away nothing; an older lasting token is never sent |
| The web view, URLs, storage, logs, backups | Only the window's native side holds its value; it is never in a URL, argument, environment or error text; backups take named databases and files |
| Replayed answers | The window routes have their own idempotency cache |

**What this does not stop: a hostile program running as the same user**, including an assistant with a shell. It can read the whole file, `windowToken` too, as it can read and change the library database. The split into two values keeps honest tools, and a leaked tool value, inside tool rights; it is not a boundary between processes of one user, and the app before the split had none either.

Destructive tools keep their preview and one-time confirmation. Reset, restore and history clearing stay refused to every network caller.

## Owner rights: the first thing to build

Today every network caller of the daemon is treated as a stranger to the host's files, even the owner. The window must not be. No current daemon credential gives it that.

| What the daemon does to a network caller | Where | Needed for the local window |
|---|---|---|
| `CallerScope` defaults to `Remote`: no file paths in results (all (P) rows); folder roots without path; `create_backup` may not overwrite; settings without `playlistDirectories`, `djXmlTargetMusicRoot` | S/tracks.rs:75, D/lib.rs:923 | `LocalApp` for the window's calls |
| Playback events and results are cleaned before they reach any client, owner included | D/playback.rs:32-52, S/events_http.rs:99-115, S/handlers/ui_gaps.rs:111 | Full rows for the window |
| Some tools strip paths whoever calls | S/handlers/bookmarks.rs:25, ui_gaps.rs:692 and :724, S/support.rs:33 (`safe_job`) | Make them follow the caller |
| `query_tracks` forced to read-only rules | D/remote_http.rs:886 | Full rules |
| Catastrophic tools refused (`restore_backup`, reset, clear history); `factory_reset` refused even to the embedded owner | D/remote.rs:48-71, D/remote_http.rs:703 | All four, still with the two-step confirmation |
| Manage tools need `remoteManage` (off by default) and the manage switch; destructive ones ask for preview + token | D/remote.rs:148, S/policy.rs:29, D/remote_http.rs:1835 | No assistant switches or remote tiers (as `WindowHandler`, S/policy.rs:168-215) |
| Sign-in window refused to paired devices | D/remote_http.rs:715, D/service.rs:141 | Window opens it itself (group C) |
| "Someone at this device" rules for device sync | S/device_sync/mod.rs:1076 | Window counts as local |
| No `local_guard` (lyrics, detection, stream analysis) | D/lib.rs:962 | Daemon-side equivalent |

### Differences that exist on purpose for guests and paired devices

These stay for guests and paired devices and must never apply to the window: all rows above, plus guest tool deny list and settings allow list (D/remote.rs:317, :473, :499), guest sharing gates and library scope (D/guest_access.rs, D/remote_http.rs:726, :820-860), listening-sort refusal (D/remote_http.rs:726), no paid AI or host sign-ins for guests (S/dispatch.rs:63, D/service.rs:325), guest-only handler branches (`is_guest_call` in S/handlers/{radio,remote,playlists,playback,artist_places,artist_places_local,dictionaries}.rs), guest event filter (D/guest_access.rs:1261), party rules (D/party.rs:48-69). In the web interface: guest gate, browser-kept likes, playlists and history, four-call limit (src/lib/http-transport.ts:227-262). The window must not reuse the web `HttpTransport` rules (`supportsOnWeb`, empty results, `DESKTOP_ONLY_*`): it needs its own table where the app's argument shapes are kept.


### Playback, queue and output (28)

| Command | Status | Daemon | Group/size | OS | Note | Evidence |
|---|---|---|---|---|---|---|
| `get_playback_snapshot` | SAME (P) | same name |  |  |  | T/lib.rs:4219; S/handlers/webui.rs:1145 |
| `playback_command` | SAME | same name |  |  | Same function. Window must drive daemon playback, not the browser player; daemon strips the answer for network callers (S/handlers/ui_gaps.rs:105-112). | T/lib.rs:4223; S/handlers/webui.rs:1444 |
| `migrate_native_playback` | MISSING |  | B/M |  | Daemon marks the profile native without the window's saved queue (D/lib.rs:657-663): an unmigrated profile loses its queue. Upgrade test needed. | T/lib.rs:4212 |
| `cancel_playback_resolution` | MISSING |  | A/S |  | No tool; must cancel native pending sources (T/lib.rs:5128). | T/lib.rs:5128 |
| `warm_track_previews` | UNUSED |  |  |  | No caller in the interface. | T/lib.rs:8300 |
| `resolve_candidate_audio` | UNUSED |  |  |  | No caller in the interface. | T/lib.rs:7876 |
| `choose_play_anyway_source` | SAME | same name |  |  |  | T/lib.rs:8238; S/handlers/remote.rs:505 |
| `get_live_playback_estimates` | SAME | same name |  |  |  | T/lib.rs:8837; S/handlers/webui.rs:1156 |
| `get_playback_waveform` | SAME | same name |  |  |  | T/lib.rs:8851; S/handlers/ui_gaps.rs:767 |
| `record_playback` | ADAPTED | same name |  |  | App returns the bool; tool {recorded}. | T/lib.rs:2099; S/handlers/history.rs:34 |
| `record_radio_history` | UNUSED |  |  |  | No caller in the interface. | T/lib.rs:2077 |
| `record_radio_song_playback` | SAME | same name |  |  |  | T/lib.rs:4087; S/handlers/ui_gaps.rs:780 |
| `search_playback_history` | SAME (P) | same name |  |  |  | T/lib.rs:2115; S/handlers/history.rs:26 |
| `clear_playback_history` | MISSING | same name | B/S |  | As above. | T/lib.rs:2136; S/handlers/destructive.rs:145 |
| `remove_playback_history_entry` | MISSING |  | A/S |  | No tool. Wiring: two calls, dryRun then confirmationToken. | T/lib.rs:2141 |
| `set_loudness_album_context` | UNUSED |  |  |  | No caller in the interface. | T/lib.rs:9604 |
| `get_loudness_decision_for_asset` | UNUSED |  |  |  | No caller in the interface. | T/lib.rs:9592 |
| `get_loudness_settings` | SAME | same name |  |  |  | T/lib.rs:9574; S/handlers/webui.rs:1141 |
| `set_loudness_settings` | SAME | same name |  |  |  | T/lib.rs:9579; S/handlers/webui.rs:1131 |
| `get_mpv_status` | UI ONLY |  |  | LWM | Window starts the external player (needs ytDlpPath from get_settings). | T/lib.rs:1052 |
| `player_failure_choice` | UI ONLY |  |  | L | The window's own failure screen; only from that window, while it is shown. | T/lib.rs |
| `open_in_mpv` | UI ONLY |  |  | LWM | Window starts the external player (needs ytDlpPath from get_settings). | T/lib.rs:1056 |
| `match_artist_playback_sources` | SAME | same name |  |  |  | T/lib.rs:9533; S/handlers/ui_gaps.rs:166 |
| `set_import_playback_mode` | ADAPTED | same name |  |  | App returns the Track, tool {trackId,mode}; web calls it exact. Interface ignores the result. | T/lib.rs:4868; S/handlers/provider_host.rs:51 |
| `get_playback_diagnostics_status` | SAME | same name |  |  |  | T/lib.rs:8441; S/handlers/diagnostics.rs:40 |
| `set_playback_diagnostics_enabled` | SAME | same name |  |  | Same service function. | T/lib.rs:8452; S/handlers/settings.rs:323 |
| `clear_playback_diagnostics` | SAME | same name |  |  |  | T/lib.rs:8459; S/handlers/diagnostics.rs:63 |
| `export_playback_diagnostics` | MISSING |  | A/M | LWM | Report is assembled in the app (T/lib.rs:8727-8830); move to service, window only saves. Wiring: the tool returns {report, eventCount}; the window saves the file. | T/lib.rs:8727 |
| `get_diagnostics` | MISSING |  | A/S |  | Startup problems of the player; web returns []. Wiring: the restore-cleanup warning of server libraries is not included. | T/lib.rs:8433 |

### Library, tracks and notes (44)

| Command | Status | Daemon | Group/size | OS | Note | Evidence |
|---|---|---|---|---|---|---|
| `list_tracks` | SAME | same name |  |  |  | T/lib.rs:6156; S/handlers/webui.rs:652 |
| `list_tracks_page` | SAME (P) | `ui_list_tracks_page` |  |  | Renamed tool (see daemon column). | T/lib.rs:6196; S/handlers/guest_library.rs:17 |
| `list_track_prefix` | SAME | same name |  |  |  | T/lib.rs:6238; S/handlers/ui_gaps.rs:604 |
| `get_tracks` | SAME | same name |  |  |  | T/lib.rs:6258; S/handlers/webui.rs:670 |
| `list_favorite_track_ids` | SAME | same name |  |  |  | T/lib.rs:6144; S/handlers/webui.rs:828 |
| `get_track_details` | SAME (P) | same name |  |  |  | T/lib.rs:4956; S/handlers/webui.rs:769 |
| `get_track_library_summary` | SAME | same name |  |  |  | T/lib.rs:2127; S/handlers/webui.rs:894 |
| `set_favorite` | SAME | same name |  |  |  | T/lib.rs:7277; S/handlers/webui.rs:1336 |
| `set_disposition` | SAME | same name |  |  |  | T/lib.rs:7287; S/handlers/ui_gaps.rs:316 |
| `update_track` | ADAPTED | same name |  |  | App re-reads the stored track; the tool answers a stripped one. | T/lib.rs:7326; S/handlers/library_edit.rs:165 |
| `preview_unsorted_library_entries` | SAME | same name |  |  |  | T/lib.rs:7301; S/handlers/ui_gaps.rs:857 |
| `remove_unsorted_library_entries` | SAME | same name |  |  |  | T/lib.rs:7314; S/handlers/ui_gaps.rs:865 |
| `list_local_album_matches` | ADAPTED | same name |  |  | App asks with host paths (T/lib.rs:2865), tool without (S/handlers/ui_gaps.rs:692), whatever the caller. | T/lib.rs:2857; S/handlers/ui_gaps.rs:692 |
| `set_local_album_match` | SAME | same name |  |  |  | T/lib.rs:2876; S/handlers/ui_gaps.rs:698 |
| `get_library_entity` | SAME (P) | same name |  |  |  | T/lib.rs:2897; S/handlers/guest_library.rs:18 |
| `get_library_track_membership` | SAME | same name |  |  |  | T/lib.rs:2911; S/handlers/webui.rs:954 |
| `list_library_entities` | SAME (P) | `ui_list_library_entities` |  |  | Renamed tool (see daemon column). | T/lib.rs:2937; S/handlers/guest_library.rs:18 |
| `list_library_albums_for_track` | SAME (P) | same name |  |  |  | T/lib.rs:2955; S/handlers/webui.rs:885 |
| `list_library_entity_tracks` | SAME (P) | same name |  |  |  | T/lib.rs:2968; S/handlers/guest_library.rs:18 |
| `save_library_artist` | SAME | same name |  |  | Same service function. | T/lib.rs:2988; S/handlers/ui_gaps.rs:332 |
| `save_library_album` | SAME | same name |  |  | Same service function. | T/lib.rs:3007; S/handlers/ui_gaps.rs:341 |
| `remove_library_entity_save` | SAME | same name |  |  |  | T/lib.rs:2996; S/handlers/ui_gaps.rs:368 |
| `save_library_tracks` | SAME | same name |  |  | Same service function. | T/lib.rs:3027; S/handlers/library_edit.rs:281 |
| `list_release_owned_tracks` | SAME | same name |  |  |  | T/lib.rs:2842; S/handlers/ui_gaps.rs:228 |
| `local_ownership` | SAME | same name |  |  | Same service function. | T/ownership.rs:5; S/handlers/ui_gaps.rs:394 |
| `filter_owned_for_download` | SAME | same name |  |  | Same service function. | T/ownership.rs:13; S/handlers/ui_gaps.rs:394 |
| `merge_recordings` | SAME | same name |  |  |  | T/lib.rs:7504; S/handlers/ui_gaps.rs:757 |
| `register_chapter_track` | ADAPTED | same name |  |  | Tool strips paths even for the owner (S/handlers/ui_gaps.rs:724). | T/lib.rs:4033; S/handlers/ui_gaps.rs:724 |
| `enrich_chapters` | SAME | same name |  |  |  | T/lib.rs:2182; S/handlers/ui_gaps.rs:713 |
| `list_genres` | SAME | same name |  |  |  | T/lib.rs:4909; S/handlers/webui.rs:820 |
| `check_downloads_page` | SAME (P) | same name |  |  |  | T/lib.rs:6169; S/handlers/ui_gaps.rs:849 |
| `remove_missing_downloads` | ADAPTED | same name |  |  | Result {removed}. | T/lib.rs:6182; S/handlers/library_files.rs:662 |
| `notes_list` | SAME | `list_notes` |  |  | Same function; tool has another name (list_notes, get_notes, set_note, delete_note). | T/lib.rs:7100; S/handlers/notes.rs:24 |
| `notes_get` | SAME | `get_notes` |  |  | Same function; tool has another name (list_notes, get_notes, set_note, delete_note). | T/lib.rs:7110; S/handlers/notes.rs:25 |
| `notes_set` | SAME | `set_note` |  |  | Same function; tool has another name (list_notes, get_notes, set_note, delete_note). | T/lib.rs:7120; S/handlers/notes.rs:26 |
| `notes_delete` | SAME | `delete_note` |  |  | Same function; tool has another name (list_notes, get_notes, set_note, delete_note). | T/lib.rs:7130; S/handlers/notes.rs:32 |
| `notes_markers` | SAME | same name |  |  | Same service function. | T/lib.rs:7141; S/handlers/webui.rs:1047 |
| `notes_album_summaries` | SAME | same name |  |  | Same service function. | T/lib.rs:7160; S/handlers/webui.rs:945 |
| `create_track_bookmark` | ADAPTED | same name |  |  | Tool answers safe_bookmark (file fields stripped even for the owner, S/handlers/bookmarks.rs:25). | T/lib.rs:7029; S/handlers/bookmarks.rs:45 |
| `update_track_bookmark` | ADAPTED | same name |  |  | Tool answers safe_bookmark (file fields stripped even for the owner, S/handlers/bookmarks.rs:25). | T/lib.rs:7049; S/handlers/bookmarks.rs:98 |
| `delete_track_bookmark` | ADAPTED | same name |  |  | Result {deleted}. | T/lib.rs:7068; S/handlers/bookmarks.rs:144 |
| `list_all_track_bookmarks` | SAME | `list_track_bookmarks` |  |  | Renamed tool (see daemon column). | T/lib.rs:7079; S/handlers/bookmarks.rs:62 |
| `list_track_bookmarks` | ADAPTED | same name |  |  | App returns all bookmarks of the track; the tool pages (100) and strips file fields. | T/lib.rs:7016; S/handlers/bookmarks.rs:62 |
| `list_asset_artist_matches_page` | UNUSED |  |  |  | No caller in the interface. | T/lib.rs:9494 |

### Playlists and collections (40)

| Command | Status | Daemon | Group/size | OS | Note | Evidence |
|---|---|---|---|---|---|---|
| `list_collections` | SAME | same name |  |  |  | T/lib.rs:7363; S/handlers/webui.rs:1083 |
| `list_deleted_collections` | SAME | same name |  |  |  | T/lib.rs:7378; S/handlers/library_edit.rs:321 |
| `delete_collection` | SAME | same name |  |  |  | T/lib.rs:7388; S/handlers/webui.rs:1404 |
| `restore_collection` | SAME | same name |  |  |  | T/lib.rs:7400; S/handlers/library_edit.rs:325 |
| `create_collection` | SAME | same name |  |  |  | T/lib.rs:7416; S/handlers/webui.rs:1380 |
| `rename_collection` | SAME | same name |  |  |  | T/lib.rs:7425; S/handlers/webui.rs:1388 |
| `remove_from_collection` | SAME | same name |  |  |  | T/lib.rs:7438; S/handlers/webui.rs:1412 |
| `add_to_collection` | SAME | same name |  |  | Same service function. | T/lib.rs:7451; S/handlers/webui.rs:967 |
| `append_playlist_entries` | SAME | same name |  |  |  | T/lib.rs:7471; S/handlers/webui.rs:967 |
| `move_playlist_entry` | SAME | same name |  |  | Same service function. | T/lib.rs:9987; S/handlers/playlists.rs:238 |
| `get_playlist_artwork` | SAME | same name |  |  |  | T/lib.rs:2924; S/handlers/webui.rs:1096 |
| `get_sidebar_layout` | SAME | same name |  |  |  | T/lib.rs:1074; S/handlers/webui.rs:1113 |
| `save_sidebar_layout` | SAME | same name |  |  |  | T/lib.rs:1582; S/handlers/webui.rs:1434 |
| `get_playlist_hierarchy` | SAME | same name |  |  |  | T/lib.rs:9801; S/handlers/webui.rs:1105 |
| `save_playlist_hierarchy` | SAME (P) | same name |  |  |  | T/lib.rs:9805; S/handlers/portable.rs:571 |
| `place_imported_playlist_items` | SAME (P) | same name |  |  |  | T/lib.rs:9817; S/handlers/portable.rs:376 |
| `preview_portable_playlist_export` | SAME (P) | same name |  |  |  | T/lib.rs:9827; S/handlers/portable.rs:185 |
| `render_portable_playlist_export` | SAME (P) | same name |  |  |  | T/lib.rs:9840; S/handlers/portable.rs:185 |
| `export_portable_playlist` | MISSING |  | A/S |  | Writes a file into the playlist/download folder and returns its path; tools only render text. | T/lib.rs:9854 |
| `preview_portable_playlist_import` | SAME | same name |  |  |  | T/lib.rs:9871; S/handlers/portable.rs:264 |
| `apply_portable_playlist_import` | SAME (P) | same name |  |  |  | T/lib.rs:9884; S/handlers/portable.rs:281 |
| `resolve_portable_playback_candidate` | ADAPTED (P) | same name |  |  | Web mapping sends id plus visible names, not the whole track (listingRef). The window must keep sending what the app sends, or the daemon must have the row. | T/lib.rs:9896; S/handlers/portable.rs:314 |
| `preview_history_playlist_export` | SAME (P) | same name |  |  |  | T/lib.rs:9909; S/handlers/portable.rs:238 |
| `render_history_playlist_export` | SAME (P) | same name |  |  |  | T/lib.rs:9921; S/handlers/portable.rs:238 |
| `get_history_mirror_options` | SAME | same name |  |  |  | T/lib.rs:9937; S/handlers/portable.rs:444 |
| `set_history_mirror_options` | SAME | same name |  |  |  | T/lib.rs:9941; S/handlers/portable.rs:451 |
| `preview_restored_playlist_sync` | MISSING |  | B/S |  | No tool. | T/lib.rs:9953 |
| `resume_reviewed_restored_playlist_sync` | MISSING |  | B/S |  | No tool. | T/lib.rs:9964 |
| `get_playlist_mirror_options` | SAME | same name |  |  |  | T/lib.rs:2023; S/handlers/portable.rs:405 |
| `set_playlist_mirror_options` | SAME | same name |  |  |  | T/lib.rs:2035; S/handlers/portable.rs:416 |
| `resume_playlist_mirror` | SAME | same name |  |  |  | T/lib.rs:9975; S/handlers/portable.rs:552 |
| `get_playlist_preferences` | SAME | same name |  |  |  | T/lib.rs:1948; S/handlers/extras.rs:100 |
| `set_playlist_shortcut` | SAME | same name |  |  |  | T/lib.rs:1952; S/handlers/extras.rs:104 |
| `set_playlist_shortcut_binding` | SAME | same name |  |  |  | T/lib.rs:2010; S/handlers/extras.rs:123 |
| `set_favorites_playlist` | SAME | same name |  |  |  | T/lib.rs:1965; S/handlers/extras.rs:136 |
| `scan_local_playlists` | MISSING | same name | A/S |  | Tool hides paths and answers ids; interface expects paths. | T/lib.rs:1840; S/handlers/portable.rs:332 |
| `sync_playlists` | MISSING (P) | same name | A/M |  | App asks Replace / Keep both / Cancel for changed DJ files (T/lib.rs:1892); tool forces without asking. Wiring: a DJ file another app changed comes back as djConflict; call again with djChoice "replace" or "keepBoth". | T/lib.rs:1892; S/handlers/portable.rs:471 |
| `playlist_watcher_running` | MISSING |  | A/M | LWM | Playlist folder watcher (T/playlist_watch.rs) runs only in the app, with event playlist-sync. | T/lib.rs:1874 |
| `import_local_playlist` | MISSING (P) | same name | A/S |  | Tool takes a playlist id, app takes a path (also needs asset grant in window). Wiring: the window passes `path` (other callers pass playlistId), then grants asset access itself. | T/lib.rs:1929; S/handlers/portable.rs:354 |
| `redownload_legacy_chapters` | SAME | same name |  |  |  | T/lib.rs:7351; S/handlers/library_maintenance.rs:44 |

### Remote playlists, accounts and sign-in (38)

| Command | Status | Daemon | Group/size | OS | Note | Evidence |
|---|---|---|---|---|---|---|
| `set_remote_playlist_write_sync_enabled` | SAME | same name |  |  |  | T/lib.rs:9068; S/handlers/portable.rs:614 |
| `remote_playlist_connection_status` | SAME | same name |  |  |  | T/lib.rs:9081; S/handlers/ui_gaps.rs:886 |
| `connect_remote_playlist_provider` | SAME | same name |  |  |  | T/lib.rs:9093; S/handlers/ui_gaps.rs:805 |
| `disconnect_remote_playlist_provider` | SAME | same name |  |  |  | T/lib.rs:9105; S/handlers/ui_gaps.rs:820 |
| `list_remote_playlists` | SAME | same name |  |  |  | T/lib.rs:9117; S/handlers/remote.rs:100 |
| `browse_remote_playlist` | SAME | `get_remote_playlist` |  |  | Renamed tool (see daemon column). | T/lib.rs:9128; S/handlers/remote.rs:455 |
| `browse_youtube_channel_videos` | SAME | same name |  |  |  | T/lib.rs:9139; S/handlers/remote.rs:387 |
| `browse_remote_artist` | SAME | `get_remote_artist` |  |  | Renamed tool (see daemon column). | T/lib.rs:9149; S/handlers/remote.rs:350 |
| `browse_remote_artist_tracks` | SAME | same name |  |  |  | T/lib.rs:9164; S/handlers/remote.rs:367 |
| `browse_remote_album_tracks` | SAME | `get_remote_album_tracks` |  |  | Renamed tool (see daemon column). | T/lib.rs:9188; S/handlers/remote.rs:444 |
| `browse_spotify_track` | SAME | same name |  |  |  | T/lib.rs:9179; S/handlers/navigation.rs:283 |
| `prepare_spotify_recording_crosswalk` | UNUSED | same name |  |  | No caller in the interface. | T/lib.rs:9202; S/handlers/remote.rs:284 |
| `search_remote_playlists` | SAME | same name |  |  |  | T/lib.rs:9279; S/handlers/remote.rs:124 |
| `cancel_remote_read` | MISSING |  | A/S |  | No tool; web answers null. | T/lib.rs:9296 |
| `repair_spotify_durations_public` | SAME | same name |  |  |  | T/lib.rs:9300; S/handlers/remote.rs:149 |
| `cancel_public_spotify_duration_repair` | SAME | same name |  |  |  | T/lib.rs:9309; S/handlers/remote.rs:157 |
| `public_spotify_duration_repair_running` | SAME | same name |  |  |  | T/lib.rs:9319; S/handlers/remote.rs:161 |
| `list_remote_playlist_bindings` | SAME (P) | same name |  |  |  | T/lib.rs:9329; S/handlers/portable.rs:592 |
| `import_remote_playlists` | SAME | same name |  |  |  | T/lib.rs:9342; S/handlers/remote.rs:549 |
| `get_remote_playlist_import_job` | SAME | same name |  |  |  | T/lib.rs:9355; S/handlers/remote.rs:633 |
| `cancel_remote_playlist_import` | SAME | same name |  |  |  | T/lib.rs:9367; S/handlers/remote.rs:643 |
| `refresh_remote_playlist_binding` | SAME | `refresh_remote_playlist` |  |  | Renamed tool (see daemon column). | T/lib.rs:9379; S/handlers/remote.rs:565 |
| `get_remote_playlist_sync_preview` | SAME | `get_playlist_sync_preview` |  |  | Renamed tool (see daemon column). | T/lib.rs:9391; S/handlers/remote.rs:590 |
| `search_remote_playlist_writeback_candidates` | SAME | same name |  |  |  | T/lib.rs:9404; S/handlers/remote.rs:576 |
| `apply_remote_playlist_sync_preview` | SAME | `apply_playlist_sync_preview` |  |  | Renamed tool (see daemon column). | T/lib.rs:9417; S/handlers/remote.rs:612 |
| `get_managed_provider_session_status` | ADAPTED | same name |  |  | App also drops prepared sources when the account changes (observe_managed_playback_session, T/lib.rs:4598); that watcher must live in the daemon. | T/lib.rs:4589; S/handlers/provider_host.rs:138 |
| `start_managed_provider_login` | MISSING | same name | C/L | LWM | Daemon opens no login window on desktop (D/service.rs:24,141): window signs in (native WebView) and hands the session over (import_provider_session). | T/lib.rs:4603 |
| `start_managed_provider_background` | SAME | same name |  |  | Same service function. | T/lib.rs:4620; S/handlers/provider_host.rs:139 |
| `stop_managed_provider_session` | SAME | same name |  |  | Same service function. | T/lib.rs:4629; S/handlers/provider_host.rs:142 |
| `confirm_managed_provider_account` | MISSING | same name | C/S |  | Follows the login. | T/lib.rs:4654 |
| `create_verification_playlist` | UNUSED | same name |  |  | No caller in the interface. | T/lib.rs:4643; S/handlers/provider_host.rs:93 |
| `create_youtube_handoff_pairing_code` | MISSING |  | C/M |  | Handoff from the browser extension lives in the app session (T/managed_provider_session.rs). | T/lib.rs:4684 |
| `get_connections` | SAME (P) | same name |  |  |  | T/lib.rs:1595; S/handlers/webui.rs:1144 |
| `save_connections` | SAME | same name |  |  |  | T/lib.rs:1599; S/handlers/connections.rs:229 |
| `test_connections` | SAME | same name |  |  |  | T/lib.rs:2363; S/handlers/connections.rs:233 |
| `get_monochrome_verification` | MISSING |  | C/L | LWM | Daemon has NO Monochrome playback (set_app_service only in the app, T/lib.rs:10400; relay T/monochrome_relay.rs uses the WebView transport). | T/monochrome_check.rs:103 |
| `open_monochrome_verification` | MISSING |  | C/M | LWM | Check window stays in the window; session must reach the player. | T/monochrome_check.rs:117 |
| `submit_monochrome_verification` | MISSING |  | C/S |  | Called by the script injected into the check window (T/monochrome_check.rs:31). | T/monochrome_check.rs:151 |

### Imports, browser companion and enrichment (36)

| Command | Status | Daemon | Group/size | OS | Note | Evidence |
|---|---|---|---|---|---|---|
| `consume_import_drop` | UI ONLY |  |  |  | Drag and drop stays in window (registry, classify). Playlist text is read there; a backup goes to inspect_backup(path). | T/lib.rs:1112 |
| `register_browser_host` | MISSING |  | C/M | LWM | Companion bridge (T/browser_bridge.rs) listens in the app only. | T/lib.rs:587 |
| `unregister_browser_host` | MISSING |  | C/S | LWM | As above. | T/lib.rs:591 |
| `get_browser_status` | MISSING |  | C/S |  | No tool; bridge must move. | T/lib.rs:4509 |
| `request_browser_import` | MISSING | same name | C/S |  | Tool exists, daemon ctx.browser is None (D/lib.rs:941). | T/lib.rs:4692; S/handlers/provider_host.rs:43 |
| `import_collection_url` | UNUSED |  |  |  | No caller in the interface. | T/lib.rs:4703 |
| `preview_collection_import` | SAME | same name |  |  |  | T/lib.rs:4717; S/handlers/imports.rs:33 |
| `apply_collection_import` | SAME | same name |  |  |  | T/lib.rs:4729; S/handlers/imports.rs:59 |
| `retry_import_failures` | SAME | same name |  |  |  | T/lib.rs:4753; S/handlers/imports.rs:74 |
| `enrich_import_track` | SAME | same name |  |  |  | T/lib.rs:4765; S/handlers/imports.rs:81 |
| `list_enrichment_suggestions` | SAME | same name |  |  | Same service function. | T/lib.rs:4777; S/handlers/catalog_enrichment.rs:93 |
| `accept_enrichment_suggestion` | SAME | same name |  |  |  | T/lib.rs:4806; S/handlers/catalog_enrichment.rs:101 |
| `dismiss_enrichment_suggestion` | SAME | same name |  |  |  | T/lib.rs:4818; S/handlers/catalog_enrichment.rs:106 |
| `undo_enrichment` | SAME | same name |  |  |  | T/lib.rs:4830 |
| `enrich_youtube_track` | SAME | same name |  |  | Same service function. | T/lib.rs:4842; S/handlers/catalog_enrichment.rs:159 |
| `list_browser_imports` | SAME | same name |  |  |  | T/lib.rs:4889; S/handlers/library.rs:31 |
| `load_browser_import` | SAME (P) | same name |  |  |  | T/lib.rs:4893; S/handlers/ui_gaps.rs:842 |
| `import_browser_snapshot` | UNUSED |  |  |  | No caller in the interface. | T/lib.rs:4897 |
| `import_tracks` | UNUSED |  |  |  | No caller in the interface. | T/lib.rs:7517 |
| `preview_import_tracks` | SAME (P) | same name |  |  |  | T/lib.rs:7526; S/handlers/ui_gaps.rs:830 |
| `pick_import_audio_sources` | UI ONLY |  |  |  | Folder/file dialog; the window only passes the path on. | T/lib.rs:7539 |
| `preview_local_audio_import` | MISSING |  | A/M |  | No tool; needs file seals. | T/lib.rs:7605 |
| `apply_local_audio_import` | MISSING |  | A/S |  | No tool; seals re-checked. Wiring: after the call the window grants the webview access to the imported files itself; the player cannot. | T/lib.rs:7641 |
| `import_local_file` | MISSING |  | A/M |  | No tool; service local_import::import_file exists. Wiring: after the call the window grants the webview access to the imported files itself; the player cannot. | T/lib.rs:9769 |
| `import_onetagger_discogs` | SAME | same name |  |  |  | T/lib.rs:1614; S/handlers/connections.rs:239 |
| `take_launch_spotify_link` | UI ONLY |  |  | LWM | Single instance and launch link stay with the window; with no window, the launcher must start one. | T/lib.rs:540 |
| `get_playlist_enrichment_status` | MISSING | same name | A/M |  | Tool exists but daemon has no enrichment host (D/lib.rs:942) and never starts the job. | T/lib.rs:8255; S/handlers/enrichment.rs:27 |
| `set_playlist_enrichment_enabled` | MISSING | same name | A/S |  | As above. | T/lib.rs:8266; S/handlers/enrichment.rs:34 |
| `get_autotag_jobs` | ADAPTED | `get_autotag_status` |  |  | App returns ALL rows (pages of 100, T/lib.rs:7709); web mapping returns the first 100 only. | T/lib.rs:4108; S/handlers/provider_host.rs:170 |
| `get_autotag_settings` | SAME | same name |  |  |  | T/lib.rs:4112; S/handlers/ui_gaps.rs:380 |
| `save_autotag_settings` | SAME | same name |  |  |  | T/lib.rs:4116; S/handlers/ui_gaps.rs:381 |
| `retry_autotag` | SAME | same name |  |  |  | T/lib.rs:4129; S/handlers/provider_host.rs:178 |
| `repair_download_source_tags` | SAME | same name |  |  |  | T/lib.rs:4138; S/handlers/provider_host.rs:181 |
| `review_autotag_candidate` | SAME | same name |  |  |  | T/lib.rs:4150; S/handlers/provider_host.rs:185 |
| `apply_autotag_review` | SAME (P) | same name |  |  |  | T/lib.rs:4164; S/handlers/provider_host.rs:188 |
| `apply_recognition_review` | SAME (P) | `review_recognition` |  |  | Renamed tool (see daemon column). | T/lib.rs:4178; S/handlers/analysis.rs:859 |

### Search, artists, releases, charts and radio (71)

| Command | Status | Daemon | Group/size | OS | Note | Evidence |
|---|---|---|---|---|---|---|
| `list_search_sources` | SAME | same name |  |  |  | T/lib.rs:4029; S/handlers/webui.rs:1278 |
| `youtube_upload_dates` | SAME | same name |  |  | Same service function. | T/lib.rs:3996; S/handlers/discovery.rs:22 |
| `search_source` | SAME (P) | same name |  |  |  | T/lib.rs:4004; S/handlers/webui.rs:1286 |
| `poll_search_source` | SAME (P) | same name |  |  |  | T/lib.rs:4037; S/handlers/webui.rs:1322 |
| `search_tracks` | ADAPTED (P) | same name |  |  | App passes every provider and shows page warnings as provider-warning. Web mapping drops chart providers and the warnings (P:search_tracks). | T/lib.rs:7662; S/handlers/discovery.rs:103 |
| `search_artists` | ADAPTED | same name |  |  | Web mapping drops pageSize; the window should send it (tool schema needs it). | T/lib.rs:2407; S/handlers/artists.rs:229 |
| `search_albums` | SAME | same name |  |  |  | T/lib.rs:2424; S/handlers/webui.rs:1255 |
| `catalog_artist_crosswalk` | SAME | same name |  |  |  | T/lib.rs:2620; S/handlers/navigation.rs:435 |
| `catalog_artist_corroborate` | ADAPTED | same name |  |  | Tool takes seed.artist only; app can cancel by requestId. | T/lib.rs:2604; S/handlers/navigation.rs:435 |
| `get_artist_overrides` | SAME | same name |  |  |  | T/lib.rs:2576; S/handlers/library_edit.rs:363 |
| `set_artist_override` | SAME | same name |  |  |  | T/lib.rs:2589; S/handlers/library_edit.rs:368 |
| `catalog_artist_suggestions` | SAME | same name |  |  |  | T/lib.rs:2561; S/handlers/navigation.rs:428 |
| `catalog_search_identity_links` | SAME | same name |  |  |  | T/lib.rs:2660; S/handlers/navigation.rs:478 |
| `catalog_search_release_links` | SAME | same name |  |  |  | T/lib.rs:2674; S/handlers/navigation.rs:493 |
| `resolve_youtube_link` | ADAPTED | same name |  |  | Web mapping sends id plus visible names, not the whole track (listingRef). The window must keep sending what the app sends, or the daemon must have the row. | T/lib.rs:2634; S/handlers/ui_gaps.rs:238 |
| `catalog_search_verified_playback_links` | SAME | same name |  |  | Same service function. | T/lib.rs:2647; S/handlers/ui_gaps.rs:255 |
| `inspect_youtube_source` | SAME | same name |  |  | Same service function. | T/lib.rs:4100; S/handlers/ui_gaps.rs:265 |
| `enrich_search_result` | ADAPTED | same name |  |  | Web mapping sends id plus visible names, not the whole track (listingRef). The window must keep sending what the app sends, or the daemon must have the row. | T/lib.rs:4104; S/handlers/ui_gaps.rs:293 |
| `prepare_search_result_sources` | SAME | same name |  |  |  | T/lib.rs:8281; S/handlers/ui_gaps.rs:299 |
| `load_youtube_video_description` | SAME | same name |  |  |  | T/lib.rs:8317; S/handlers/ui_gaps.rs:271 |
| `resolve_track_album` | ADAPTED | same name |  |  | Web mapping sends id plus visible names, not the whole track (listingRef). The window must keep sending what the app sends, or the daemon must have the row. | T/lib.rs:2439; S/handlers/navigation.rs:245 |
| `get_cached_track_album` | ADAPTED | same name |  |  | Web mapping sends id plus visible names, not the whole track (listingRef). The window must keep sending what the app sends, or the daemon must have the row. | T/lib.rs:2454; S/handlers/navigation.rs:232 |
| `remember_track_album_choice` | ADAPTED | same name |  |  | Web mapping sends id plus visible names, not the whole track (listingRef). The window must keep sending what the app sends, or the daemon must have the row. | T/lib.rs:2467; S/handlers/navigation.rs:256 |
| `verify_spotify_album_membership` | ADAPTED | same name |  |  | Web mapping sends id plus visible names, not the whole track (listingRef). The window must keep sending what the app sends, or the daemon must have the row. | T/lib.rs:2482; S/handlers/navigation.rs:274 |
| `get_artist_artwork` | SAME | same name |  |  |  | T/lib.rs:2525; S/handlers/webui.rs:1197 |
| `get_lastfm_top_track_artwork` | ADAPTED | same name |  |  | Web mapping sends id plus visible names, not the whole track (listingRef). The window must keep sending what the app sends, or the daemon must have the row. | T/lib.rs:2537; S/handlers/navigation.rs:303 |
| `cached_spotify_artist_ref` | SAME | same name |  |  |  | T/lib.rs:2549; S/handlers/navigation.rs:412 |
| `resolve_bandcamp_artist_alias` | SAME | same name |  |  |  | T/lib.rs:2688; S/handlers/navigation.rs:513 |
| `get_artist_profile` | SAME (P) | same name |  |  |  | T/lib.rs:2731; S/handlers/artists.rs:197 |
| `resolve_artist_biography_entities` | SAME | same name |  |  |  | T/lib.rs:2745; S/handlers/navigation.rs:519 |
| `resolve_artist_biography_links` | SAME | same name |  |  |  | T/lib.rs:2758; S/handlers/navigation.rs:533 |
| `get_artist_releases` | SAME | same name |  |  |  | T/lib.rs:2772; S/handlers/webui.rs:1162 |
| `get_artist_discography` | SAME | same name |  |  |  | T/lib.rs:2785; S/handlers/artists.rs:113 |
| `get_release_editions` | ADAPTED | same name |  |  | Web mapping trims the release object to the registry keys. | T/lib.rs:2799; S/handlers/artists.rs:130 |
| `get_release_tracks` | ADAPTED (P) | same name |  |  | Release trimmed, result is {tracks}; the app can cancel by requestId, the tool cannot. | T/lib.rs:2813; S/handlers/artists.rs:142 |
| `get_artist_tracks` | SAME (P) | same name |  |  |  | T/lib.rs:3071; S/handlers/artists.rs:162 |
| `get_artist_top_tracks` | SAME | same name |  |  |  | T/lib.rs:3057; S/handlers/webui.rs:1173 |
| `get_artist_collaborations` | SAME | same name |  |  |  | T/lib.rs:3085; S/handlers/artists.rs:188 |
| `get_musicbrainz_recording_credits` | SAME | same name |  |  |  | T/lib.rs:3098; S/handlers/ui_gaps.rs:597 |
| `resolve_classical_work_composer` | SAME | same name |  |  |  | T/lib.rs:3110; S/handlers/navigation.rs:326 |
| `resolve_recording_metadata` | ADAPTED | same name |  |  | Web mapping sends id plus visible names, not the whole track (listingRef). The window must keep sending what the app sends, or the daemon must have the row. | T/lib.rs:3124; S/handlers/navigation.rs:339 |
| `get_chart` | SAME | same name |  |  | Same service function. | T/lib.rs:4918; S/handlers/ui_gaps.rs:547 |
| `list_snapshots` | SAME | same name |  |  |  | T/lib.rs:4927; S/handlers/ui_gaps.rs:556 |
| `load_snapshot` | SAME | same name |  |  |  | T/lib.rs:4952; S/handlers/ui_gaps.rs:566 |
| `get_chart_memberships` | SAME (P) | same name |  |  |  | T/lib.rs:4940; S/handlers/extras.rs:53 |
| `get_radio_stations` | ADAPTED | `list_radio_stations` |  |  | Renamed tool (see daemon column). | T/lib.rs:882; S/handlers/radio.rs:29 |
| `rename_radio_station` | SAME | same name |  |  |  | T/lib.rs:976; S/handlers/radio.rs:187 |
| `resolve_radio_station_artwork` | SAME | same name |  |  |  | T/lib.rs:989; S/handlers/navigation.rs:314 |
| `resolve_radio_station_artwork_large` | SAME | same name |  |  |  | T/lib.rs:1001; S/handlers/navigation.rs:320 |
| `get_station_details` | SAME | same name |  |  |  | T/lib.rs:1014; S/handlers/radio.rs:89 |
| `poll_radio_station` | SAME | same name |  |  |  | T/lib.rs:1026; S/handlers/ui_gaps.rs:472 |
| `identify_radio_station` | SAME | same name |  |  |  | T/lib.rs:1039; S/handlers/ui_gaps.rs:522 |
| `search_radio_stations` | SAME | same name |  |  |  | T/lib.rs:886; S/handlers/radio.rs:66 |
| `add_radio_station` | SAME | same name |  |  |  | T/lib.rs:901; S/handlers/radio.rs:143 |
| `add_custom_radio_station` | SAME | same name |  |  |  | T/lib.rs:913; S/handlers/radio.rs:156 |
| `edit_radio_station_url` | SAME | same name |  |  |  | T/lib.rs:926; S/handlers/radio.rs:167 |
| `get_radio_playlist_option` | SAME | same name |  |  |  | T/lib.rs:943; S/handlers/radio.rs:99 |
| `set_radio_playlist_option` | SAME | same name |  |  |  | T/lib.rs:955; S/handlers/radio.rs:112 |
| `list_radio_playlist_targets` | SAME | same name |  |  |  | T/lib.rs:939; S/handlers/radio.rs:107 |
| `remove_radio_station` | SAME | same name |  |  |  | T/lib.rs:964; S/handlers/radio.rs:178 |
| `get_radio_song_track` | SAME (P) | same name |  |  |  | T/lib.rs:2048; S/handlers/extras.rs:62 |
| `get_radio_history_setting` | SAME | same name |  |  |  | T/lib.rs:2061; S/handlers/ui_gaps.rs:447 |
| `set_radio_history_setting` | SAME | same name |  |  |  | T/lib.rs:2065; S/handlers/ui_gaps.rs:458 |
| `resolve_radio_song` | SAME | same name |  |  | Same service function. | T/lib.rs:4074; S/handlers/ui_gaps.rs:793 |
| `migrate_radio_songs` | SAME | same name |  |  | Same service function. | T/lib.rs:4051; S/handlers/ui_gaps.rs:665 |
| `get_song_radio` | SAME (P) | same name |  |  | Same service function. | T/lib.rs:8945; S/handlers/misc.rs:64 |
| `lookup_recording_artwork` | SAME | same name |  |  |  | T/lib.rs:2511; S/handlers/navigation.rs:291 |
| `cache_artwork` | ADAPTED |  |  |  | Keep the cache in the window, or use the daemon artwork route (web returns the URL itself). | T/lib.rs:2210 |
| `cache_asset_artwork` | ADAPTED |  |  |  | App writes a window-side cache file; daemon serves asset artwork by key. Window needs an authenticated artwork URL. | T/lib.rs:2256 |
| `read_cached_artwork_display` | UI ONLY |  |  |  | The window itself / its artwork cache. | T/artwork_display.rs:72 |
| `lookup_media_context` | SAME | same name |  |  |  | T/lib.rs:8714; S/handlers/navigation.rs:360 |

### Downloads, Soulseek and media servers (42)

| Command | Status | Daemon | Group/size | OS | Note | Evidence |
|---|---|---|---|---|---|---|
| `search_audio_tracks` | UNUSED |  |  |  | No caller in the interface. | T/lib.rs:7851 |
| `save_audio_match` | UNUSED |  |  |  | No caller in the interface. | T/lib.rs:2148 |
| `find_candidates` | ADAPTED | `search_audio_sources` |  |  | With requestGeneration the app takes another, cancellable search (find_preview_candidates, T/lib.rs:7769); the tool has no such branch. | T/lib.rs:7760; S/handlers/downloads.rs:189 |
| `find_soulseek_album_candidates` | SAME | same name |  |  |  | T/lib.rs:7800; S/handlers/ui_gaps.rs:735 |
| `browse_soulseek_directory` | SAME | same name |  |  |  | T/lib.rs:7785; S/handlers/downloads.rs:282 |
| `prepare_download_match_identity` | SAME | same name |  |  |  | T/lib.rs:7814; S/handlers/library_maintenance.rs:25 |
| `find_download_candidates` | ADAPTED | same name |  |  | Result unwrapped (items[].candidate / candidate). | T/lib.rs:7830 |
| `inspect_candidate` | ADAPTED | `inspect_audio_source` |  |  | Result unwrapped (items[].candidate / candidate). | T/lib.rs:8331; S/handlers/downloads.rs:252 |
| `assess_download_candidate` | SAME | `assess_download_source` |  |  | Renamed tool assess_download_source. | T/lib.rs:8345; S/handlers/downloads.rs:270 |
| `enqueue_download` | SAME | same name |  |  |  | T/lib.rs:8353 |
| `list_download_watches` | SAME | same name |  |  |  | T/lib.rs:8388; S/handlers/watches.rs:37 |
| `queue_download_watch` | SAME | same name |  |  |  | T/lib.rs:8398; S/handlers/watches.rs:47 |
| `control_download_watch` | SAME | same name |  |  |  | T/lib.rs:8411; S/handlers/watches.rs:124 |
| `cancel_download` | SAME | same name |  |  |  | T/lib.rs:8374; S/handlers/downloads.rs:504 |
| `remove_download_job` | ADAPTED | same name |  |  | Daemon also settles watches and removes unavailable jobs; result {removed}. | T/lib.rs:8367; S/handlers/downloads.rs:459 |
| `retry_download` | ADAPTED | same name |  |  | App returns the job, tool {job: safe_job}; web calls it exact, which is wrong. | T/lib.rs:8384; S/handlers/downloads.rs:437 |
| `list_jobs` | MISSING |  | A/S |  | download_jobs has another shape and pages; web returns []. Downloads list would be empty. | T/lib.rs:8425 |
| `start_slskd_search` | ADAPTED | same name |  |  | searchId renamed to id. | T/lib.rs:2368; S/handlers/downloads.rs:319 |
| `get_slskd_search` | SAME | same name |  |  |  | T/lib.rs:2382; S/handlers/downloads.rs:322 |
| `cancel_slskd_search` | SAME | same name |  |  |  | T/lib.rs:2394; S/handlers/downloads.rs:327 |
| `get_managed_slskd_download_settings` | SAME | same name |  |  |  | T/lib.rs:2338; S/handlers/slskd_admin.rs:329 |
| `save_managed_slskd_download_settings` | SAME | same name |  |  |  | T/lib.rs:2350; S/handlers/slskd_admin.rs:343 |
| `get_slskd_shares` | SAME | same name |  |  |  | T/lib.rs:2305; S/handlers/slskd_admin.rs:287 |
| `rescan_slskd_shares` | SAME | same name |  |  |  | T/lib.rs:2309; S/handlers/slskd_admin.rs:291 |
| `add_managed_slskd_share` | SAME | same name |  |  |  | T/lib.rs:2313; S/handlers/slskd_admin.rs:301 |
| `remove_managed_slskd_share` | SAME | same name |  |  |  | T/lib.rs:2325; S/handlers/slskd_admin.rs:301 |
| `get_subsonic_status` | SAME | same name |  |  |  | T/lib.rs:596; S/handlers/server_library.rs:145 |
| `connect_subsonic` | SAME | same name |  |  |  | T/lib.rs:601; S/handlers/server_library.rs:156 |
| `disconnect_subsonic` | SAME | same name |  |  |  | T/lib.rs:616; S/handlers/server_library.rs:187 |
| `set_subsonic_preferences` | SAME | same name |  |  |  | T/lib.rs:621; S/handlers/server_library.rs:191 |
| `browse_subsonic` | SAME | same name |  |  |  | T/lib.rs:635; S/handlers/server_library.rs:140 |
| `get_subsonic_track_artwork` | SAME | same name |  |  |  | T/lib.rs:651; S/handlers/server_library.rs:213 |
| `refresh_subsonic` | SAME | same name |  |  |  | T/lib.rs:665; S/handlers/server_library.rs:141 |
| `seed_subsonic` | MISSING |  | A/S |  | Reads a Strawberry database: window picks file, daemon imports. | T/lib.rs:754 |
| `get_jellyfin_status` | SAME | same name |  |  |  | T/lib.rs:670; S/handlers/server_library.rs:145 |
| `connect_jellyfin` | SAME | same name |  |  |  | T/lib.rs:675; S/handlers/server_library.rs:156 |
| `disconnect_jellyfin` | SAME | same name |  |  |  | T/lib.rs:700; S/handlers/server_library.rs:187 |
| `refresh_jellyfin` | SAME | same name |  |  |  | T/lib.rs:705; S/handlers/server_library.rs:141 |
| `set_jellyfin_preferences` | SAME | same name |  |  |  | T/lib.rs:710; S/handlers/server_library.rs:191 |
| `browse_jellyfin` | SAME | same name |  |  |  | T/lib.rs:724; S/handlers/server_library.rs:140 |
| `get_jellyfin_track_artwork` | SAME | same name |  |  |  | T/lib.rs:740; S/handlers/server_library.rs:213 |
| `list_server_downloads` | SAME | same name |  |  |  | T/lib.rs:9634; S/handlers/downloads.rs:334 |

### Files, folders, analysis and lyrics (77)

| Command | Status | Daemon | Group/size | OS | Note | Evidence |
|---|---|---|---|---|---|---|
| `list_track_files` | SAME (P) | same name |  |  |  | T/lib.rs:8966; S/handlers/settings.rs:453 |
| `list_track_info_files` | SAME (P) | same name |  |  |  | T/lib.rs:8996; S/handlers/webui.rs:909 |
| `locate_missing_track_file` | ADAPTED | same name |  |  | App also emits library-updated (daemon: automation-library-changed) and, for locate, grants the file to the window (asset scope). | T/lib.rs:9009; S/handlers/library_files.rs:463 |
| `remove_missing_track_file_record` | ADAPTED | same name |  |  | App also emits library-updated (daemon: automation-library-changed) and, for locate, grants the file to the window (asset scope). | T/lib.rs:9033; S/handlers/library_files.rs:513 |
| `set_preferred_track_file` | ADAPTED (P) | same name |  |  | App also emits library-updated (daemon: automation-library-changed) and, for locate, grants the file to the window (asset scope). | T/lib.rs:9052; S/handlers/remote.rs:539 |
| `check_library_files` | SAME (P) | same name |  |  |  | T/lib.rs:343; S/handlers/library_files.rs:454 |
| `preview_relocate_assets` | SAME | same name |  |  |  | T/lib.rs:378; S/handlers/library_files.rs:681 |
| `relocate_assets` | ADAPTED (P) | same name |  |  | App also grants the new paths to the window (asset scope). Daemon emits the two events itself. | T/lib.rs:392; S/handlers/library_files.rs:690 |
| `undo_relocate_assets` | ADAPTED (P) | same name |  |  | App also grants the new paths to the window (asset scope). Daemon emits the two events itself. | T/lib.rs:421; S/handlers/library_files.rs:734 |
| `get_relocate_assets_undo` | SAME (P) | same name |  |  |  | T/lib.rs:444; S/handlers/library_files.rs:751 |
| `repair_soulseek_metadata` | SAME | same name |  |  |  | T/lib.rs:449; S/handlers/library_maintenance.rs:56 |
| `preview_organize_downloads` | SAME | same name |  |  | Same service function. | T/media_organize.rs:20; S/handlers/organize.rs:102 |
| `start_organize_downloads` | ADAPTED | same name |  |  | App also grants destinations to the window (asset scope). | T/media_organize.rs:36; S/handlers/organize.rs:129 |
| `get_organize_downloads` | SAME | same name |  |  | Same service function. | T/media_organize.rs:84; S/handlers/organize.rs:177 |
| `cancel_organize_downloads` | SAME | same name |  |  | Same service function. | T/media_organize.rs:97; S/handlers/organize.rs:186 |
| `list_assets` | SAME (P) | same name |  |  |  | T/lib.rs:9430; S/handlers/webui.rs:810 |
| `get_asset_by_id` | SAME (P) | same name |  |  |  | T/lib.rs:9434; S/handlers/webui.rs:815 |
| `list_assets_for_paths` | MISSING |  | A/S |  | No tool. | T/lib.rs:9446 |
| `list_asset_presence_for_paths` | MISSING |  | A/S |  | No tool. | T/lib.rs:9471 |
| `list_assets_by_ids` | SAME (P) | same name |  |  |  | T/lib.rs:9482; S/handlers/webui.rs:811 |
| `list_artist_local_assets_page` | SAME | same name |  |  |  | T/lib.rs:9514; S/handlers/ui_gaps.rs:174 |
| `list_track_files_for_recordings` | SAME (P) | same name |  |  |  | T/lib.rs:9546; S/handlers/webui.rs:936 |
| `count_assets` | SAME | same name |  |  |  | T/lib.rs:9558; S/handlers/webui.rs:819 |
| `get_analysis_status_for_assets` | MISSING |  | A/S |  | No tool; web returns []. | T/lib.rs:9562 |
| `export_mp3` | SAME (P) | same name |  |  | Same service function. | T/lib.rs:9792; S/handlers/library_maintenance.rs:82 |
| `open_in_file_manager` | UI ONLY |  |  | LWM | Same machine. App checks the path is registered: use get_asset/settings. | T/lib.rs:10007 |
| `pick_directory` | UI ONLY |  |  |  | Folder/file dialog; the window only passes the path on. | T/lib.rs:348 |
| `choose_music_directory` | UI ONLY |  |  |  | Dialog + write probe, then update_settings musicDirectory (allowed on a host without UI bridge) + asset scope. | T/lib.rs:455 |
| `list_directory_browser_roots` | ADAPTED | `list_directory_roots` |  |  | Daemon omits host path for network callers; result under items. | T/lib.rs:1653; S/handlers/library_files.rs:818 |
| `list_directory_browser_children` | SAME (P) | `list_directory_children` |  |  | Renamed tool. | T/lib.rs:1663; S/handlers/library_files.rs:898 |
| `choose_directory_browser_root` | UI ONLY |  |  |  | Folder/file dialog; the window only passes the path on. | T/lib.rs:1676 |
| `add_directory_browser_root` | ADAPTED | `add_directory_root` |  |  | Result under root; path omitted for network callers. | T/lib.rs:1697; S/handlers/library_files.rs:840 |
| `remove_directory_browser_root` | SAME | `remove_directory_root` |  |  | Renamed tool. | T/lib.rs:1710; S/handlers/library_files.rs:874 |
| `browse_directory_browser` | ADAPTED (P) | `browse_directory` |  |  | App also grants each listed file to the window (asset scope). | T/lib.rs:1757; S/handlers/library_files.rs:913 |
| `start_directory_browser_sort_availability` | SAME (P) | `start_directory_sort_availability` |  |  | Renamed tool. | T/lib.rs:1720; S/handlers/library_files.rs:1003 |
| `get_directory_browser_sort_availability` | SAME (P) | `get_directory_sort_availability` |  |  | Renamed tool. | T/lib.rs:1733; S/handlers/library_files.rs:1024 |
| `cancel_directory_browser_sort_availability` | SAME (P) | `cancel_directory_sort_availability` |  |  | Renamed tool. | T/lib.rs:1745; S/handlers/library_files.rs:1033 |
| `start_directory_browser_scan` | SAME | `start_directory_scan` |  |  | Renamed tool. | T/lib.rs:1803; S/handlers/library_files.rs:958 |
| `get_directory_browser_scan` | SAME | `get_directory_scan` |  |  | Renamed tool. | T/lib.rs:1815; S/handlers/library_files.rs:982 |
| `cancel_directory_browser_scan` | SAME | `cancel_directory_scan` |  |  | Renamed tool. | T/lib.rs:1827; S/handlers/library_files.rs:992 |
| `analyze_local_assets` | UNUSED |  |  |  | No caller in the interface. | T/lib.rs:3133 |
| `get_analysis_status` | ADAPTED | `analysis_status` |  |  | App returns ALL rows (pages of 100, T/lib.rs:7709); web mapping returns the first 100 only. | T/lib.rs:3141; S/handlers/downloads.rs:519 |
| `start_selected_asset_analysis` | ADAPTED | `start_selected_analysis` |  |  | One tool with kind asset/stream. | T/lib.rs:3146; S/handlers/analysis.rs:601 |
| `get_selected_asset_analysis` | ADAPTED | `get_selected_analysis` |  |  | One tool with kind asset/stream. | T/lib.rs:3160; S/handlers/analysis.rs:645 |
| `cancel_selected_asset_analysis` | ADAPTED | `cancel_selected_analysis` |  |  | One tool with kind asset/stream. | T/lib.rs:3173; S/handlers/analysis.rs:654 |
| `apply_selected_asset_analysis` | ADAPTED (P) | `apply_selected_analysis` |  |  | One tool with kind asset/stream. | T/lib.rs:3184; S/handlers/analysis.rs:664 |
| `start_selected_stream_analysis` | ADAPTED | `start_selected_analysis` |  |  | One tool with kind asset/stream. | T/lib.rs:3200; S/handlers/analysis.rs:601 |
| `start_stream_media_analysis` | ADAPTED | same name |  |  | Daemon has no local_guard: uses the stricter source check and may refuse the playing YouTube handoff (S/handlers/analysis.rs:485-533). | T/lib.rs:3214; S/handlers/analysis.rs:510 |
| `get_cached_stream_media_analysis` | ADAPTED | same name |  |  | Daemon has no local_guard: uses the stricter source check and may refuse the playing YouTube handoff (S/handlers/analysis.rs:485-533). | T/lib.rs:3235; S/handlers/analysis.rs:483 |
| `get_selected_stream_analysis` | ADAPTED | `get_selected_analysis` |  |  | One tool with kind asset/stream. | T/lib.rs:3253; S/handlers/analysis.rs:645 |
| `cancel_selected_stream_analysis` | ADAPTED | `cancel_selected_analysis` |  |  | One tool with kind asset/stream. | T/lib.rs:3266; S/handlers/analysis.rs:654 |
| `apply_selected_stream_analysis` | ADAPTED (P) | `apply_selected_analysis` |  |  | One tool with kind asset/stream. | T/lib.rs:3277; S/handlers/analysis.rs:664 |
| `get_cached_stream_analysis` | SAME | same name |  |  |  | T/lib.rs:8864; S/handlers/analysis.rs:469 |
| `read_analysis_cache_record` | SAME | same name |  |  |  | T/lib.rs:9741; S/handlers/ui_gaps.rs:570 |
| `write_analysis_cache_record` | SAME | same name |  |  |  | T/lib.rs:9754; S/handlers/ui_gaps.rs:580 |
| `start_loudness_analysis` | ADAPTED | same name |  |  | Renamed tool / jobId unwrapped. | T/lib.rs:9612; S/handlers/analysis.rs:355 |
| `get_loudness_analysis_status` | SAME | same name |  |  |  | T/lib.rs:9621; S/handlers/analysis.rs:414 |
| `cancel_loudness_analysis` | SAME | same name |  |  |  | T/lib.rs:9676; S/handlers/analysis.rs:453 |
| `get_album_loudness` | UNUSED | same name |  |  | No caller in the interface. | T/lib.rs:9650; S/handlers/analysis.rs:423 |
| `measure_album_loudness` | UNUSED | same name |  |  | No caller in the interface. | T/lib.rs:9663; S/handlers/analysis.rs:439 |
| `start_local_waveform_analysis` | SAME | `start_waveform_analysis` |  |  | Renamed tool / jobId unwrapped. | T/lib.rs:9688; S/handlers/analysis.rs:554 |
| `get_local_waveform_analysis_status` | SAME | `get_waveform_analysis` |  |  | Renamed tool / jobId unwrapped. | T/lib.rs:9697; S/handlers/analysis.rs:574 |
| `cancel_local_waveform_analysis` | SAME | `cancel_waveform_analysis` |  |  | Renamed tool / jobId unwrapped. | T/lib.rs:9709; S/handlers/analysis.rs:596 |
| `get_local_waveform_analysis` | ADAPTED | `get_waveform_analysis` |  |  | {cached:false} becomes null. | T/lib.rs:9721; S/handlers/analysis.rs:574 |
| `identify_playing_track` | SAME | same name |  |  |  | T/lib.rs:6262; S/handlers/ui.rs:34 |
| `cancel_playing_track_identification` | SAME | same name |  |  |  | T/lib.rs:6295; S/handlers/ui.rs:43 |
| `get_playing_track_detections` | ADAPTED | `get_track_detections` |  |  | Renamed tool; generation and seekSerial must be sent. | T/lib.rs:6983; S/handlers/analysis.rs:809 |
| `get_saved_track_detections` | ADAPTED | `get_track_detections` |  |  | Same tool get_track_detections; web sends listingRef. | T/lib.rs:7001; S/handlers/analysis.rs:809 |
| `set_playing_track_detection_enabled` | ADAPTED | `set_track_detection_enabled` |  |  | Renamed tool; generation and seekSerial must be sent. | T/lib.rs:7173; S/handlers/analysis.rs:826 |
| `detect_playing_track_segment` | SAME | same name |  |  |  | T/lib.rs:7190; S/handlers/analysis.rs:723 |
| `get_current_track_lyrics` | ADAPTED | `get_lyrics` |  |  | Daemon has no local_guard: drops the window's file path and detected-song claim (S/handlers/lyrics.rs:48-75). Detected-song lyrics need the guard moved into the daemon. | T/lib.rs:8542; S/handlers/lyrics.rs:227 |
| `get_current_youtube_transcript` | ADAPTED | `get_youtube_transcript` |  |  | App calls get_youtube_transcript and turns available:false into null; web calls load_youtube_transcript instead. | T/lib.rs:8524; S/handlers/lyrics.rs:369 |
| `search_current_track_lyric_candidates` | ADAPTED | `search_lyric_candidates` |  |  | Daemon has no local_guard: drops the window's file path and detected-song claim (S/handlers/lyrics.rs:48-75). Detected-song lyrics need the guard moved into the daemon. | T/lib.rs:8554; S/handlers/lyrics.rs:250 |
| `select_current_track_lyric_candidate` | ADAPTED | `select_lyric_candidate` |  |  | Daemon has no local_guard: drops the window's file path and detected-song claim (S/handlers/lyrics.rs:48-75). Detected-song lyrics need the guard moved into the daemon. | T/lib.rs:8566; S/handlers/lyrics.rs:256 |
| `save_current_track_lyrics_to_file` | MISSING |  | A/M |  | No dialog at all (web table is wrong): embeds lyrics in the audio file. export_lyrics mode embed refuses visibleTrack (S/handlers/lyrics.rs:431). | T/lib.rs:8619 |
| `export_current_track_lyrics_text` | UI ONLY |  |  |  | Save dialog in window; text already on screen. App also authorises a detected-song claim. | T/lib.rs:8581 |
| `translate_current_track_lyrics` | ADAPTED | `translate_lyrics` |  |  | Daemon has no local_guard: drops the window's file path and detected-song claim (S/handlers/lyrics.rs:48-75). Detected-song lyrics need the guard moved into the daemon. | T/lib.rs:8690; S/handlers/lyrics.rs:291 |

### Settings, backups, updates and reset (40)

| Command | Status | Daemon | Group/size | OS | Note | Evidence |
|---|---|---|---|---|---|---|
| `export_backup_settings` | MISSING |  | B/S |  | Dialog in window; no tool to export settings to a path. | T/lib.rs:1446 |
| `preview_backup_restore` | SAME (P) | same name |  |  |  | T/lib.rs:1368; S/handlers/backups.rs:164 |
| `submit_backup_checkpoint` | MISSING |  | B/M |  | Restore asks the window for its state (event backup-checkpoint-request); no way back to the daemon. | T/lib.rs:1187 |
| `inspect_backup_settings` | MISSING |  | B/S |  | Dialog in window; no tool. | T/lib.rs:1481 |
| `apply_backup_settings` | MISSING |  | B/S |  | No tool. | T/lib.rs:1508 |
| `inspect_backup` | UI ONLY (P) | same name |  |  | Dialog, then tool inspect_backup(path). | T/lib.rs:1085; S/handlers/backups.rs:192 |
| `create_backup` | ADAPTED (P) | same name |  |  | Save dialog in window, then tool with path. Overwriting a chosen file is allowed for the LocalApp caller only (S/handlers/backups.rs:225). | T/lib.rs:1148; S/handlers/backups.rs:164 |
| `estimate_backup` | SAME (P) | same name |  |  |  | T/lib.rs:1195; S/handlers/backups.rs:179 |
| `get_backup_job` | SAME (P) | same name |  |  |  | T/lib.rs:1208; S/handlers/backups.rs:171 |
| `get_active_backup_job` | SAME (P) | `get_backup_job` |  |  | Renamed tool (see daemon column). | T/lib.rs:1219; S/handlers/backups.rs:171 |
| `cancel_backup_job` | SAME | same name |  |  |  | T/lib.rs:1224; S/handlers/backups.rs:252 |
| `restore_backup` | MISSING (P) | same name | B/M |  | Same: refused except embedded credential; daemon restore skips the window checkpoint (headless hooks) and restarts the daemon, window must reconnect. | T/lib.rs:1256; S/handlers/backups.rs:316 |
| `get_restore_work_policy` | MISSING |  | B/S |  | No tool; daemon also never pauses automatic work after a restore (pause_all_after_restore). | T/lib.rs:1320 |
| `review_restored_automatic_work` | MISSING |  | B/M |  | No tool; resumes analysis, autotag, sources, enrichment. | T/lib.rs:1337 |
| `choose_backup_restore_root` | UI ONLY |  |  |  | Dialog, then tool register_backup_restore_root. | T/lib.rs:1382 |
| `get_backup_schedule` | SAME | same name |  |  |  | T/lib.rs:1410; S/handlers/backups.rs:188 |
| `set_backup_schedule` | SAME | same name |  |  |  | T/lib.rs:1415; S/handlers/backups.rs:165 |
| `choose_backup_schedule_destination` | UI ONLY |  |  |  | Folder/file dialog; the window only passes the path on. | T/lib.rs:1428 |
| `get_backup_frontend_preferences` | MISSING |  | B/S |  | No tool (restored window preferences). | T/lib.rs:1519 |
| `ack_backup_frontend_preferences` | MISSING |  | B/S |  | No tool. | T/lib.rs:1533 |
| `get_backup_playback_restore` | MISSING |  | B/S |  | No tool (restored queue). | T/lib.rs:1549 |
| `ack_backup_playback_restore` | MISSING |  | B/S |  | No tool. | T/lib.rs:1561 |
| `get_release_setup` | MISSING | same name | B/S |  | Daemon lacks musicDirectory, mcpCommand, browser, toolPaths, usesManagedYtDlp (T/lib.rs:292-334). | T/lib.rs:275; S/handlers/ui_gaps.rs:409 |
| `complete_release_setup` | SAME | same name |  |  | Same service function. | T/lib.rs:335; S/handlers/ui_gaps.rs:413 |
| `set_radio_recognition` | SAME | same name |  |  | Same service function. | T/lib.rs:339; S/handlers/ui_gaps.rs:422 |
| `get_settings` | SAME (P) | same name |  |  |  | T/lib.rs:8833; S/handlers/webui.rs:1119 |
| `save_settings` | MISSING |  | B/M |  | update_settings refuses playlistDirectories unless headless, djXmlTargetMusicRoot and all tool paths (S/shared.rs:1493), which the owner may set. Web sends only changed keys. | T/lib.rs:8878 |
| `reset_application_settings` | MISSING | same name | B/S |  | Tool exists, two-step, refused to network callers (D/remote.rs:48): the window credential must be allowed. | T/lib.rs:8915; S/handlers/destructive.rs:109 |
| `factory_reset` | MISSING | same name | B/M | LWM | Refused to every network caller incl. embedded; the daemon never runs factory_reset::prepare_startup, so a staged reset would not be applied. | T/lib.rs:1273; S/handlers/destructive.rs:159 |
| `get_factory_reset_status` | MISSING |  | B/S |  | No tool; window start reads it (src/main.ts:207). | T/lib.rs:1308 |
| `ack_factory_reset` | MISSING |  | B/S |  | No tool. | T/lib.rs:1313 |
| `check_dependencies` | ADAPTED | same name |  |  | Tool returns {items}; web mapping returns [] (must not be reused). | T/lib.rs:8962; S/handlers/watches.rs:173 |
| `burrata_update_status` | ADAPTED | `get_app_status` |  |  | get_app_status.burrataUpdate. | T/lib.rs:789 |
| `burrata_update` | SAME | same name |  |  |  | T/lib.rs:794; S/handlers/settings.rs:333 |
| `youtube_support_status` | SAME | `get_youtube_support_status` |  |  | Renamed tool (see daemon column). | T/lib.rs:808; S/handlers/diagnostics.rs:64 |
| `youtube_support_set_auto_update` | ADAPTED (P) | `set_youtube_support_auto_update` |  |  | App also emits youtube-support-state, which the interface listens for; daemon emits youtube-support-changed only. | T/lib.rs:833; S/handlers/youtube_support.rs:74 |
| `youtube_support_check` | ADAPTED | `check_youtube_support_update` |  |  | App also emits youtube-support-state, which the interface listens for; daemon emits youtube-support-changed only. | T/lib.rs:812; S/handlers/diagnostics.rs:71 |
| `youtube_support_update` | ADAPTED (P) | `update_youtube_support` |  |  | App also emits youtube-support-state, which the interface listens for; daemon emits youtube-support-changed only. | T/lib.rs:848; S/handlers/diagnostics.rs:89 |
| `youtube_support_rollback` | SAME (P) | `rollback_youtube_support` |  |  | Renamed tool (see daemon column). | T/lib.rs:865; S/handlers/youtube_support.rs:60 |
| `youtube_support_diagnose` | SAME (P) | `diagnose_youtube_support` |  |  | Renamed tool (see daemon column). | T/lib.rs:869; S/handlers/youtube_support.rs:49 |

### Window, sharing, remote mode and automation (40)

| Command | Status | Daemon | Group/size | OS | Note | Evidence |
|---|---|---|---|---|---|---|
| `call_shared_tool` | ADAPTED |  |  |  | Becomes /v1/call. Audit scope "window", assistant switches not applied (S/policy.rs:168-215). | T/automation.rs:12230 |
| `remote_parse_pairing` | UI ONLY |  |  |  | Client of ANOTHER server; stays in the window as today. | T/remote_mode.rs:490 |
| `remote_probe_fingerprint` | UI ONLY |  |  |  | Client of ANOTHER server; stays in the window as today. | T/remote_mode.rs:498 |
| `remote_download` | UI ONLY |  |  |  | Client of ANOTHER server; stays in the window as today. | T/remote_mode.rs:420 |
| `discover_pairing_host` | SAME | same name |  |  | Same service function. | T/remote_mode.rs:517; S/handlers/ui_gaps.rs:431 |
| `remote_pair` | UI ONLY |  |  |  | Client of ANOTHER server; stays in the window as today. | T/remote_mode.rs:588 |
| `remote_status` | UI ONLY |  |  |  | Client of ANOTHER server; stays in the window as today. | T/remote_mode.rs:602 |
| `remote_set_enabled` | UI ONLY |  |  |  | As today, but "stop local playback" must be a call to the daemon (T/remote_mode.rs:612). | T/remote_mode.rs:607 |
| `remote_forget` | UI ONLY |  |  |  | Client of ANOTHER server; stays in the window as today. | T/remote_mode.rs:621 |
| `remote_http` | UI ONLY |  |  |  | Client of ANOTHER server; stays in the window as today. | T/remote_mode.rs:627 |
| `remote_events_open` | UI ONLY |  |  |  | Client of ANOTHER server; stays in the window as today. | T/remote_mode.rs:646 |
| `remote_events_close` | UI ONLY |  |  |  | Client of ANOTHER server; stays in the window as today. | T/remote_mode.rs:680 |
| `remote_audio_load` | UI ONLY |  |  |  | Remote mode plays in this process: the window must keep a native player (built only in remote mode) or hand it to the daemon. Decision needed. | T/remote_mode.rs:696 |
| `remote_audio_preload` | UI ONLY |  |  |  | Remote mode plays in this process: the window must keep a native player (built only in remote mode) or hand it to the daemon. Decision needed. | T/remote_mode.rs:708 |
| `remote_audio_control` | UI ONLY |  |  |  | Remote mode plays in this process: the window must keep a native player (built only in remote mode) or hand it to the daemon. Decision needed. | T/remote_mode.rs:719 |
| `remote_proxy_base` | UI ONLY |  |  |  | Client of ANOTHER server; stays in the window as today. | T/remote_mode.rs:688 |
| `get_network_share` | SAME | same name |  |  |  | T/network_share.rs:804 |
| `set_network_share` | ADAPTED | same name |  |  | A player behind a window runs the app's own sharing (D/app_share.rs): same saved file, same answers, party included. It is the only listener on the network; the window has none. | T/network_share.rs:816 |
| `create_share_invite` | SAME | same name |  |  |  | T/network_share.rs:829 |
| `party_start` | ADAPTED | same name |  |  | Same party tools; app wraps them in {arguments} (src/lib/party.ts:193). | T/network_share.rs:842 |
| `party_end` | ADAPTED | same name |  |  | Same party tools; app wraps them in {arguments} (src/lib/party.ts:193). | T/network_share.rs:853 |
| `get_party` | ADAPTED | same name |  |  | Same party tools; app wraps them in {arguments} (src/lib/party.ts:193). | T/network_share.rs:864 |
| `set_party_settings` | ADAPTED | same name |  |  | Same party tools; app wraps them in {arguments} (src/lib/party.ts:193). | T/network_share.rs:875 |
| `party_block_guest` | ADAPTED | same name |  |  | Same party tools; app wraps them in {arguments} (src/lib/party.ts:193). | T/network_share.rs:886 |
| `party_remove_queue_item` | UNUSED | same name |  |  | No caller in the interface. | T/network_share.rs:897 |
| `get_automation_status` | MISSING |  | D/S |  | No tool (server state + UI switch). Wiring: only running, permissions, playback and startupTimings; the app's other status fields are not there. | T/lib.rs:4192 |
| `set_automation_permissions` | MISSING |  | D/S |  | No tool sets the switches. Wiring: the window alone may call it. | T/lib.rs:4201 |
| `automation_playback_state` | UI ONLY |  |  |  | Only for the old WebView engine (native_enabled() is always true, E/playback.rs:3689); no-op in the split. | T/lib.rs:4339 |
| `automation_playback_complete` | MISSING |  | D/S |  | Reply of the UI bridge (same channel as set_automation_frontend_ready). Wiring: ignored by the player (old WebView engine). | T/lib.rs:4496 |
| `automation_queued_playback_update` | MISSING |  | D/S |  | Reply of the UI bridge (same channel as set_automation_frontend_ready). Wiring: ignored by the player (old WebView engine). | T/lib.rs:4484 |
| `automation_identify_complete` | UI ONLY |  |  |  | Only for the old WebView engine (native_enabled() is always true, E/playback.rs:3689); no-op in the split. | T/lib.rs:4472 |
| `set_automation_frontend_ready` | MISSING |  | D/L |  | UI bridge: daemon has no ui_bridge (D/lib.rs:949), so UI tools are unsupported. One channel daemon<->window replaces all these; also startup timings. Wiring: send it again after the event stream reconnects; the player forgets it when the last window goes. Requests arrive as events on /v1/window/events with the app's names. | T/lib.rs:4368 |
| `automation_layout_complete` | MISSING |  | D/S |  | Reply of the UI bridge (same channel as set_automation_frontend_ready). Wiring: the layout report lacks nativeArtwork and artworkResource, which only a native window can add. capture_main_ui and resize_app_window are not answered by the player yet. | T/lib.rs:4392 |
| `automation_search_ui_complete` | MISSING |  | D/S |  | Reply of the UI bridge (same channel as set_automation_frontend_ready). | T/lib.rs:4439 |
| `automation_search_controls_complete` | MISSING |  | D/S |  | Reply of the UI bridge (same channel as set_automation_frontend_ready). | T/lib.rs:4461 |
| `automation_player_panel_complete` | MISSING |  | D/S |  | Reply of the UI bridge (same channel as set_automation_frontend_ready). | T/lib.rs:4403 |
| `automation_ui_navigation_complete` | MISSING |  | D/S |  | Reply of the UI bridge (same channel as set_automation_frontend_ready). | T/lib.rs:4415 |
| `closed_window_report` | UI ONLY |  |  |  | What the closed window's page says (playing, busy), for the window's close handling. It must keep working when the player is a separate process. In the split window it hides, and ends alone when the page may go (player_window/lifecycle.rs); the player stops the sound of a window that vanished with the setting off (D/window_life.rs). Leaving, it hands the page's preferences to the player (memory only) for backups made while there is no window; a player no window ever reached backs up without them, as a server does. Scheduled backups of the app's library run in the player from the first window on (the page hands its preferences over when ready); pruning keeps the newest archive that holds preferences. | T/background_window.rs:222 |
| `set_now_playing_fullscreen` | UI ONLY |  |  |  | The window itself / its artwork cache. | T/lib.rs:3046 |
| `open_external_url` | UI ONLY |  |  | LWM | xdg-open / open / rundll32. | T/lib.rs:10018 |

## Events to the window

| Event | Emitted by | Daemon counterpart |
|---|---|---|
| native-playback-state, -position | E/playback.rs:5934, :8786 | Yes, cleaned (D/playback.rs:45): needs owner rights |
| stream-analysis-updated, playback-source-notice | E/playback.rs:3618, :8178 | Yes (engine) |
| download-progress, download-operation, download-watches-changed, server-download-status | providers, S/download_ops.rs:1372, S/connectors/pipeline.rs:868 | Yes |
| backup-progress | E/backup_manager.rs:1716 | Yes |
| asset-facts-updated, sort-availability-updated | providers/media_organize.rs:747, S/hosts.rs:475 | Yes |
| radio-stations-changed, settings-changed, acquisition-preferences-changed, playback-history-changed, output-delay-changed, speakers-changed, youtube-support-changed, youtube-support-update-progress | S/handlers | Yes |
| autotag-status, analysis-progress, automation-library-changed, browser-imported | E, S, S/handlers/imports.rs:71 | Yes |
| library-updated | E/analysis.rs:289 and many app commands | Partly: app commands emit it themselves; daemon handlers send automation-library-changed |
| youtube-support-state | T/lib.rs (commands, update scheduler :10786) | **No**: rename to -changed or emit both |
| provider-warning | T/lib.rs `search_tracks` | **No** |
| library-entities-refreshed | T/lib.rs:10719 (background rebuild) | **No** (no rebuild worker) |
| playlist-sync | T/playlist_watch.rs:351 | **No** |
| browser-status, browser-import-status | T/browser_bridge.rs:551, :1100 | **No** |
| backup-checkpoint-request | E/backup_manager.rs:605 | **No** (daemon restore is headless) |
| monochrome-check-needed, -verification-changed | T/monochrome_check.rs:89, :175 | **No** |
| import-file-drop, open-spotify-link | T/lib.rs:10152, :10083 | Window's own; stays |
| remote-sse, remote-audio | T/remote_mode.rs | Window's own (remote mode) |
| automation-* (search, navigation, layout, panel, queue, queued playback, identify, downloads, ui-control) | T/automation.rs | **No** (UI bridge, group D) |

## Work done without any command (would be lost too)

| Duty of today's app | Where | Daemon | Group |
|---|---|---|---|
| Linux media keys (MPRIS); macOS Now Playing and Windows media controls | T/mpris.rs, T/system_media.rs (Windows needs a window handle, macOS the main run loop) | Missing | D (L) |
| Monochrome playback service | T/lib.rs:10390-10405 | Missing | C |
| Playlist folder watcher; playlist enrichment; YouTube enrichment runner; re-preparing saved sources; artist/album list rebuild | T/lib.rs:10637, :10772, :10652-10720 | Missing (lists are rebuilt on request instead) | A |
| Factory reset at start; pause automatic work after a restore | T/lib.rs:10183-10340 | Missing | B |
| Browser companion bridge and host registration refresh | T/browser_bridge.rs, T/install_integration.rs | Missing | C |
| Assistant endpoint (discovery file, token) | T/automation.rs | Daemon has its own; tools that drive the window need the bridge | D |

Tools without an app command that the window calls through `call_shared_tool` and that need a host the daemon lacks: `link_server` / `unlink_server` / `get_server_link_status` for library and download servers (src/DevicesAndSharing.svelte:453; D/service.rs answers "desktop app" only) - group C, M. `download_loaded_catalog_release_album`, `download_loaded_local_playlist`, `export_mixxx_playlist` (automation only, no interface caller; S/handlers/misc.rs:112-135) - group D, S.

The player also needs `speakers` and playback on in its start settings, or it has no playback engine at all (D/lib.rs:655).

## Building the MISSING ones: four groups

Do first, one agent, in this order:

1. **Owner window credential** (the table "Owner rights"). Files: D/remote.rs, remote_http.rs, service.rs, playback.rs, S/events_http.rs, bookmarks.rs, ui_gaps.rs, support.rs.
2. **Empty seams** so the groups do not collide: new `S/handlers/{local_files,restored,companion,window}.rs` registered in `handlers/mod.rs`, and the host fields in `S/ctx.rs` and `D/lib.rs`.

| Group | Commands | Owns |
|---|---|---|
| A. Local files, downloads list, background library work, diagnostics | 21: 7 medium | `handlers/local_files.rs`, lyrics.rs, portable.rs, T/playlist_watch.rs, playlist_enrichment.rs |
| B. Settings, backups, restore, reset, upgrade | 21: 6 medium | `handlers/restored.rs`, backups.rs, destructive.rs, settings.rs, D/backups.rs |
| C. Sign-in, Monochrome, browser companion, linked servers | 10 + link_server: 2 large (login, Monochrome status) | `handlers/companion.rs`, provider_host.rs, T/browser_bridge.rs, managed_provider_session.rs, monochrome_*.rs |
| D. Window bridge (agents driving the interface) and system media controls | 10: one channel (large) + small replies; media keys large | `handlers/window.rs`, ui.rs, T/automation.rs, mpris.rs, system_media.rs |

Shared files that every group appends to: `commands.json`, the golden fixture (renew once at each merge), `D/lib.rs` wiring and T/lib.rs command bodies (change only the body of your own command). New window-only tools must not be offered to paired devices or assistants: one list, like `EMBEDDED_LOCAL_TOOLS`. The ADAPTED rows belong to step 3 (the window's command table), except those that name a daemon defect (owner rights, local_guard, account watcher, share switch), which go with item 1 or the owning group.

## Automatic comparison (same request to app handlers and daemon)

1. **Library**: a Rust helper builds a made-up profile (tracks with tiny generated audio files, playlists, history, notes, bookmarks, stations, a local folder). No network, no keys, null audio output, its own HOME and XDG folders. Copy it twice.
2. **App side**: the app's own context, `AutomationService::service_ctx_local()`, calling `handlers::call`, which is exactly what `service_tool` does. Tauri's mock app cannot host `TauriAppContext` and `TauriWindowHost` (they name the real runtime); test doubles for the two traits behind them are enough, with no production change. **Player side**: `burrata_daemon` on the second copy, `POST /v1/window/call` with the window's value.
3. **Cases** (first ten in `src-tauri/src/player_comparison_tests.rs`; move to one data file when they grow), per command: window arguments, tool, tool arguments, and for writes the read that shows the effect. The existing `src/lib/http-commands-parity.fixtures.ts` is a starting point for arguments.
4. **Normalise** both answers: replace each profile root with `$LIB`; drop `*At`, `at`, `elapsed*`, `revision`, `queueRevision`, `generation`, `seq`, `version`, `buildId`; number generated ids (`jobId`, `requestId`, UUIDs) by first appearance. Keep array order. Compare the rest exactly, including which keys exist (so a stripped path fails).
5. **Events**: record the names each side emits per write case and compare the sets.
6. **Guard**: every SAME and ADAPTED row needs a case or a written reason ("needs network", "needs a sign-in"); the test reads this file and `--check` runs with it. A mock window command test covers the ADAPTED commands whose body does more than one call.

Limit: commands whose app body does not go through a service function cannot be compared until their group moves it there; moving is therefore part of each group's definition of done. Network, sign-in and system items need real-system checks (Windows and macOS runners).

## Group C: what stays in the window, and what it needs from the player

Sign-in and confirm windows, YouTube pairing, the Monochrome check and the browser
companion stay native in the window process (they need a person and a window; the
companion and Monochrome only work while it is open; with it closed the companion
says "Open Burrata"). That process then has no store, playback, settings or
keyring of its own. Only the player writes the keyring. Lines are under
`src-tauri/src/` at `a9bd1b8c1`. In single-program mode the same calls go through
one small trait with the in-process implementation.

| Access today | Where | In the separate player |
| --- | --- | --- |
| Sign-in: keyring write (Spotify cookie per account, YouTube session) and read-back | managed_provider_session.rs:485-540 | Window captures, calls `import_provider_session` (existing), keeps nothing; player verifies and writes |
| Keyring read for playback, legacy key migration, sync export/import | managed_provider_session.rs:421-470, 586-680 | Player only (keeper, device sync); not in the window |
| Keyring delete on sign-out and reset | managed_provider_session.rs:3290-3305 | Player (`stop_managed_provider_session`, factory reset) |
| `managed-provider-session/session.json` (accounts, opt-ins) | managed_provider_session.rs:3307-3342, record_account 3237 | Player writes (same file since a9bd1b8c1); window reads status by tool |
| Playback caches invalidated on account change (acquisition, previews, native sources) | lib.rs:4518-4537, 4569-4589; managed_provider_session.rs:3229 | Inside the player after import/stop; window does nothing |
| Confirm account, restore remote playlist connection | lib.rs:4657-4684 | `confirm_managed_provider_account` (existing, player) after the import |
| YouTube handoff code and session from the extension | managed_provider_session.rs:541, 687; browser_bridge.rs:950-987 | Window keeps code and check; the accepted session goes to `import_provider_session` |
| Monochrome check: proof and session held in memory, events | monochrome_check.rs:103-175; lib.rs:10450-10465 | The player plays Monochrome and asks the open window for the proof or session each time (D/window_monochrome.rs, player_window/monochrome.rs); with no window, silently the next source |
| Companion: import preview and apply | browser_bridge.rs:654, 717 | Player commands (window tools over collection_imports) |
| Companion: chart import | browser_bridge.rs:726 | Player command |
| Companion: list target playlists | browser_bridge.rs:753 | `list_collections` |
| Companion: add one track to a playlist (write lock, editable copy, favorites) | browser_bridge.rs:828-850 | One player command doing all four steps |
| Companion: import status events, main window | browser_bridge.rs:551, 580, 656, 731, 839, 923-940, 1100 | Window's own events; the player announces library changes itself |
| Companion: provider operations for remote playlists (the player asks, the extension answers) | browser_bridge.rs:359, 607; lib.rs:10589 | Not available in the player: native sign-in transport only |
| `request_browser_import`, `get_browser_status` | lib.rs:4509, 4695 | Window native (the bridge is there) |
| Browser host registration (manifest files) | lib.rs:589-596 | Window native, no player data |
| Library and download server link: files in the profile, token in keyring, reads settings, stops playback | remote_mode.rs:82, 143, 291, 353, 530, 616 | Move to service code as player commands (no window needed) |

Companion commands in the player: `preview_browser_snapshot` and
`apply_collection_import` (existing), `import_browser_snapshot` and
`add_browser_track_to_playlist` (window only). The bridge calls them through
`CompanionLibrary` (the store itself in single-program mode; the window supplies
its own).

| Functions lost in split mode | State |
| --- | --- |
| Monochrome and the browser companion need an open window | Agreed |
| Remote playlist operations through the extension | Player asks the window (`companion.providerOperation`, claude-69-split-c-remote); the window must answer it |
| Library and download server linking, linked downloads | Moved to service code (claude-69-split-c-remote) |

Left for whoever wires the window:

- On `window-app-request` of kind `companion.providerOperation`, call
  `provider_operation(provider, operation, args)` on the app's
  `ManagedProviderSession` and answer with `window_reply`.
- Give the browser bridge a `CompanionLibrary` that calls the four tools.
- Hand a finished sign-in to `import_provider_session` and keep nothing: the
  player alone writes the keyring.
- Without a window the companion's native host answers "Open Burrata".

## The window so far (claude-69-thin-window)

`src-tauri/src/player_window/`, only with `BURRATA_SEPARATE_PLAYER=1`. It attaches to the library's
player or starts one (`player_command` is the one place that names the program) and answers every
page command in one of these ways; `player_split_functions.py --check` fails on a row that none
answers:

| How | Where |
| --- | --- |
| Passed on unchanged, and `call_shared_tool` | forwarded.rs (written by the script) |
| Reshaped as the app's own command does it | adapted.rs |
| Dialogs, dropped files, file manager, mpv, browser host, remote switch | native.rs |
| Sign-in windows, browser extension, YouTube handoff | companion.rs, sign_in.rs |
| The app's own commands that need no library | mod.rs `SHARED` |
| Not yet: `set_network_share` | script `PENDING` |

Pictures: the page gets the same cache file paths as from the app and reads them through the
app's asset protocol, which the window opens for the library's `artwork` folder alone. No address
carries the window value.

It also answers the player's `window-app-request` (companion operations, picture, size) and reports
with `window_companion` whether an extension is connected.

### Functions lost or different in split mode

| Difference | State |
| --- | --- |
| Monochrome lossless is not played yet: the player has to ask an open window for the audio, and take the next source silently without one or after a short wait | **To do** after step 4, before the default switches |
| Sign-in operations that only the app's webview session could do are not asked of the window; it asks the extension | Open: the player's own clients have not been compared operation by operation |
| Monochrome check and browser extension need an open window | Agreed |
| `search_artists` ignores `pageSize`; a candidate search cannot be cancelled by generation | Small |
| Webview playback capture and identification reports are accepted and unused | Native playback only |
| Closing the window ends the player when idle rules allow; tray, media keys, artwork, network sharing | Steps 2, 4, 5 |
| Media keys: Linux in the player (with or without a window; Quit there ends both, Raise opens the window). Windows and macOS: in the window, so not there once "keep playing" has closed the window process | To do for keep playing; no tray exists |

## Before shipped programs drop their symbols

Agreed 2 Jan 2027: `strip = "symbols"` with the unstripped programs kept as a build artifact. The
slow-query log's `callers=` (`burrata-store` `list_tracks`) reads function names from a backtrace,
which will then be empty: give each caller a short static name first.
