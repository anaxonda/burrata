/**
 * Web player parity (backlog item 74): the UI commands that gained a web
 * mapping after step U1b, kept apart from `http-commands.ts` so the two
 * tables merge cleanly. `http-commands.ts` spreads them into `COMMAND_TOOLS`.
 *
 * Every entry was checked against the Tauri command's signature
 * (`src-tauri/src/`), the tool's schema (`commands.json`) and the service
 * handler's result. `http-commands.test.ts` checks the request each command
 * sends against the tool's input schema. Commands that are neither mapped
 * nor answered locally are listed in `DESKTOP_ONLY_COMMANDS`; a test fails
 * for any UI command that is in neither place.
 */
import type { ToolMapping } from "./http-commands";

type Args = Record<string, unknown>;

const exact = (tool: string): ToolMapping => ({ tool, shape: "exact" });
const applySelection = (selection: unknown) => {
  const { fields, policies } = (selection ?? {}) as { fields?: Iterable<string>; policies?: Record<string, string> };
  return { fields: [...(fields ?? [])], policies: policies ?? {} };
};
const same = (name: string): [string, ToolMapping] => [name, exact(name)];
const adapted = (tool: string, args?: (a: Args) => Args, result?: (r: unknown) => unknown): ToolMapping => ({
  tool,
  shape: "adapted",
  ...(args ? { args } : {}),
  ...(result ? { result } : {}),
});
/** The arguments are the UI's own; only the result is unwrapped to what the UI reads. */
const resultOnly = (tool: string, result: (r: unknown) => unknown): ToolMapping => ({ tool, shape: "result", result });
const field = (name: string) => (result: unknown) => (result as Record<string, unknown> | null)?.[name];
const pickKeys = (value: unknown, keys: readonly string[]): Args => {
  const source = (value ?? {}) as Args;
  return Object.fromEntries(keys.filter((key) => key in source).map((key) => [key, source[key]]));
};
const trackIds = (tracks: unknown): string[] => ((tracks ?? []) as { id: string }[]).map((track) => track.id);
const idOf = (track: unknown): string | undefined => (track as { id?: string } | undefined)?.id;

/** The track sources `search_tracks` accepts (the app also names chart providers, which only the desktop searches). */
const SEARCHABLE_TRACK_SOURCES = ["library", "musicbrainz", "youtube", "soundcloud", "bandcamp", "soulseek", "monochrome", "beatport", "traxsource"];

/**
 * A listing the server may not have stored (a radio song): its id plus the visible names, so the server resolves a
 * stored listing by id and otherwise looks the album up by artist, title and album.
 */
const LISTING_NAME_KEYS = ["provider", "title", "artist", "album", "version", "durationSeconds", "isrc", "sourceUrl"] as const;
const listingRef = (track: unknown): Args => ({ trackId: idOf(track), track: pickKeys(track, LISTING_NAME_KEYS) });

/** The tool's page size limit (`MAX_PAGE`). */
const MAX_PAGE = 100;

function playingSource(a: Record<string, unknown>): { generation?: number; seekSerial?: number } {
  return Number.isInteger(a.generation) && Number.isInteger(a.seekSerial)
    ? { generation: a.generation as number, seekSerial: a.seekSerial as number }
    : {};
}

/** The lyrics tools take the shown track as `visibleTrack`; the app's extra fields (file path, detection claim) are not sent. */
const VISIBLE_TRACK_KEYS = ["provider", "trackId", "trackName", "artistName", "albumName", "durationSeconds", "playbackRange", "radio"] as const;
const visibleTrack = (a: Args): Args => ({ visibleTrack: a.visibleTrack ? pickKeys(a.visibleTrack, VISIBLE_TRACK_KEYS) : undefined });

/** UI commands that are also registry tools taking and returning the UI's shapes. */
export const PARITY_EXACT_TOOLS = [
  "get_jellyfin_status",
  "connect_jellyfin",
  "disconnect_jellyfin",
  "set_jellyfin_preferences",
  "get_subsonic_status",
  "connect_subsonic",
  "disconnect_subsonic",
  "set_subsonic_preferences",
  "browse_jellyfin",
  "browse_subsonic",
  "refresh_jellyfin",
  "refresh_subsonic",
  "youtube_upload_dates",
  "match_artist_playback_sources",
  "list_artist_local_assets_page",
  "discover_pairing_host",
  "list_release_owned_tracks",
  "catalog_search_verified_playback_links",
  "inspect_youtube_source",
  "load_youtube_video_description",
  "save_library_artist",
  "remove_library_entity_save",
  "get_autotag_settings",
  "save_autotag_settings",
  "migrate_radio_songs",
  "get_chart",
  "identify_playing_track",
  "cancel_playing_track_identification",
  "set_loudness_settings",
  "choose_play_anyway_source",
  "get_release_setup",
  "set_radio_recognition",
  "get_radio_history_setting",
  "set_radio_history_setting",
  "poll_radio_station",
  "local_ownership",
  "filter_owned_for_download",
  "list_snapshots",
  "load_snapshot",
  "read_analysis_cache_record",
  "write_analysis_cache_record",
  "get_musicbrainz_recording_credits",
  "list_track_prefix",
  "remote_playlist_connection_status",
  "retry_autotag",
  "enrich_import_track",
  "set_import_playback_mode",
  "browse_spotify_track",
  "cached_spotify_artist_ref",
  "catalog_artist_crosswalk",
  "catalog_artist_suggestions",
  "catalog_search_identity_links",
  "catalog_search_release_links",
  "lookup_recording_artwork",
  "resolve_artist_biography_entities",
  "resolve_artist_biography_links",
  "resolve_bandcamp_artist_alias",
  "resolve_classical_work_composer",
  "resolve_radio_station_artwork",
  "resolve_radio_station_artwork_large",
  "accept_enrichment_suggestion",
  "add_managed_slskd_share",
  "browse_soulseek_directory",
  "browse_youtube_channel_videos",
  "dismiss_enrichment_suggestion",
  "enrich_youtube_track",
  "repair_spotify_durations_public",
  "undo_enrichment",
  "cancel_backup_job",
  "cancel_loudness_analysis",
  "cancel_remote_playlist_import",
  "cancel_slskd_search",
  "check_library_files",
  "clear_playback_diagnostics",
  "control_download_watch",
  "estimate_backup",
  "export_mp3",
  "get_artist_overrides",
  "get_library_track_membership",
  "get_loudness_analysis_status",
  "get_managed_provider_session_status",
  "start_managed_provider_login",
  "confirm_managed_provider_account",
  "start_managed_provider_background",
  "stop_managed_provider_session",
  "get_managed_slskd_download_settings",
  "get_playback_diagnostics_status",
  "get_playlist_enrichment_status",
  "get_playlist_mirror_options",
  "get_playlist_preferences",
  "get_radio_playlist_option",
  "get_radio_song_track",
  "get_remote_playlist_import_job",
  "get_slskd_search",
  "get_slskd_shares",
  "get_history_mirror_options",
  "import_remote_playlists",
  "list_browser_imports",
  "list_radio_playlist_targets",
  "list_track_files",
  "locate_missing_track_file",
  "notes_album_summaries",
  "place_imported_playlist_items",
  "preview_collection_import",
  "preview_history_playlist_export",
  "preview_portable_playlist_export",
  "preview_relocate_assets",
  "relocate_assets",
  "remove_managed_slskd_share",
  "remove_missing_track_file_record",
  "repair_download_source_tags",
  "repair_soulseek_metadata",
  "rescan_slskd_shares",
  "restore_collection",
  "resume_playlist_mirror",
  "retry_import_failures",
  "save_managed_slskd_download_settings",
  "save_playlist_hierarchy",
  "search_remote_playlist_writeback_candidates",
  "set_artist_override",
  "set_favorites_playlist",
  "set_history_mirror_options",
  "set_playback_diagnostics_enabled",
  "set_playlist_enrichment_enabled",
  "set_playlist_mirror_options",
  "set_playlist_shortcut",
  "set_playlist_shortcut_binding",
  "set_preferred_track_file",
  "set_radio_playlist_option",
  "set_remote_playlist_write_sync_enabled",
  "test_connections",
  "undo_relocate_assets",
  "update_track_bookmark",
] as const;

/** Commands the web client answers itself in the browser (never sent to the server). */
export const PARITY_LOCAL_COMMANDS: readonly string[] = [
  // A web page has no artwork folder: the artwork URL itself is the key `assetUrl` loads.
  "cache_artwork",
  // Rendering a document as a browser download instead of a save dialog (see `HttpTransport.call`).
  "export_portable_playlist",
  "export_playback_diagnostics",
  "export_current_track_lyrics_text",
  // The settings form sends the whole object; the transport sends the server only the keys that changed.
  "save_settings",
];

/** Background calls that mean nothing in a browser and answer an honest empty result. */
export const PARITY_EMPTY_RESULTS: Readonly<Record<string, unknown>> = Object.freeze({
  // Provider reads cancel through the browser's own fetch abort; the app's read-cancel command has nothing to cancel.
  cancel_remote_read: null,
  // The transport answers this itself with an `asset:<id>:<hash>` key the daemon serves (null here only marks it web-supported).
  cache_asset_artwork: null,
  // The server resolves a browser play's source itself; there is no generation to cancel.
  cancel_playback_resolution: null,
});

export const PARITY_COMMAND_TOOLS: Readonly<Record<string, ToolMapping>> = Object.freeze({
  ...Object.fromEntries(PARITY_EXACT_TOOLS.map(same)),

  // Send listing identities only. The server hydrates provenance and artist evidence.
  get_cached_track_album: adapted("get_cached_track_album", (a) => listingRef(a.track)),
  get_lastfm_top_track_artwork: adapted("get_lastfm_top_track_artwork", (a) => ({ ...listingRef(a.track) })),
  remember_track_album_choice: adapted("remember_track_album_choice", (a) => ({ ...listingRef(a.track), ...pickKeys(a, ["release"]) })),
  resolve_recording_metadata: adapted("resolve_recording_metadata", (a) => ({ ...listingRef(a.track), ...pickKeys(a, ["releaseRef", "recordingRef"]) })),
  resolve_track_album: adapted("resolve_track_album", (a) => ({ ...listingRef(a.track), ...pickKeys(a, ["requestId", "spotifyOnly"]) })),
  verify_spotify_album_membership: adapted("verify_spotify_album_membership", (a) => ({ ...listingRef(a.track), ...pickKeys(a, ["albumId", "requestId"]) })),
  catalog_artist_corroborate: adapted("catalog_artist_corroborate", (a) => ({ ...pickKeys(a, ["provider", "requestId"]), seed: pickKeys(a.seed, ["artist"]) })),
  lookup_media_context: adapted("lookup_media_context", (a) => ({ request: a.request, confirmed: true })),

  // --- search and save: the tool searches the sources the app lists and answers `{items,...}`; the app reads the tracks ---
  search_tracks: adapted("search_tracks", (a) => ({ query: a.query, uploaded: a.uploaded, providers: ((a.providerIds ?? []) as string[]).filter((id) => SEARCHABLE_TRACK_SOURCES.includes(id)) }), field("items")),
  // The server saves the tracks its search cached; the app sends the rows it shows.
  save_library_tracks: exact("save_library_tracks"),

  // A radio song resolves to its catalog recording; the server uses a stored id or the visible names.
  // The daemon wraps the optional summary ({undo}); the app expects the summary or null.
  get_relocate_assets_undo: adapted("get_relocate_assets_undo", undefined, field("undo")),
  complete_release_setup: adapted("complete_release_setup", (a) => ({ radioRecognition: a.radioRecognition })),
  identify_radio_station: adapted("identify_radio_station", (a) => ({ stationId: a.stationId })),
  get_current_youtube_transcript: adapted("load_youtube_transcript", (a) => ({ videoId: a.videoId })),
  list_local_album_matches: exact("list_local_album_matches"),
  set_local_album_match: exact("set_local_album_match"),
  enrich_chapters: exact("enrich_chapters"),
  register_chapter_track: exact("register_chapter_track"),
  detect_playing_track_segment: adapted("detect_playing_track_segment", (a) => ({ trackId: a.trackId, generation: a.generation, seekSerial: a.seekSerial, captureId: a.captureId, ...(a.position === undefined ? {} : { position: a.position }) })),
  get_cached_stream_analysis: exact("get_cached_stream_analysis"),
  get_cached_stream_media_analysis: exact("get_cached_stream_media_analysis"),
  start_stream_media_analysis: exact("start_stream_media_analysis"),
  find_soulseek_album_candidates: exact("find_soulseek_album_candidates"),
  merge_recordings: exact("merge_recordings"),
  get_playback_waveform: exact("get_playback_waveform"),
  apply_selected_asset_analysis: adapted("apply_selected_analysis", (a) => ({ kind: "asset", jobId: a.jobId, id: a.assetId, ...applySelection(a.selection) })),
  apply_selected_stream_analysis: adapted("apply_selected_analysis", (a) => ({ kind: "stream", jobId: a.jobId, id: a.trackId, ...applySelection(a.selection) })),
  record_playback: exact("record_playback"),
  record_radio_song_playback: exact("record_radio_song_playback"),
  resolve_radio_song: adapted("resolve_radio_song", (a) => listingRef(a.track)),

  // --- search results and library saves: the server holds the rows its searches cached, so the app sends ids ---
  enrich_search_result: adapted("enrich_search_result", (a) => listingRef(a.track)),
  prepare_search_result_sources: adapted("prepare_search_result_sources", (a) => ({ trackIds: trackIds(a.tracks) }), field("scheduled")),
  set_disposition: adapted("set_disposition", (a) => ({ ...listingRef(a.track), value: a.value })),
  save_library_album: exact("save_library_album"),

  // Detections saved for a recording the app shows (the tool takes the saved track id).
  get_saved_track_detections: adapted("get_track_detections", (a) => listingRef(a.track)),

  // --- autotag and analysis reads: the tools page their lists at 100 and wrap them in `{items}` ---
  get_autotag_jobs: adapted("get_autotag_status", () => ({ limit: MAX_PAGE }), field("items")),
  get_analysis_status: adapted("analysis_status", () => ({ limit: MAX_PAGE }), field("items")),
  review_autotag_candidate: resultOnly("review_autotag_candidate", field("job")),
  apply_autotag_review: exact("apply_autotag_review"),
  apply_recognition_review: exact("review_recognition"),

  // --- imports, playlist sync and download assessment ---
  request_browser_import: resultOnly("request_browser_import", field("requestId")),
  preview_portable_playlist_import: exact("preview_portable_playlist_import"),
  apply_portable_playlist_import: exact("apply_portable_playlist_import"),
  get_remote_playlist_sync_preview: exact("get_playlist_sync_preview"),
  apply_remote_playlist_sync_preview: exact("apply_playlist_sync_preview"),
  refresh_remote_playlist_binding: exact("refresh_remote_playlist"),
  assess_download_candidate: exact("assess_download_source"),
  // --- bookmarks (the tools take the UI's own track object and page like the UI) ---
  create_track_bookmark: exact("create_track_bookmark"),
  delete_track_bookmark: resultOnly("delete_track_bookmark", field("deleted")),
  list_track_bookmarks: resultOnly("list_track_bookmarks", field("items")),
  list_all_track_bookmarks: exact("list_track_bookmarks"),

  // --- radio: the tools wrap the station list in `{stations}`; the UI reads the array ---
  add_custom_radio_station: resultOnly("add_custom_radio_station", field("stations")),
  add_radio_station: resultOnly("add_radio_station", field("stations")),
  edit_radio_station_url: resultOnly("edit_radio_station_url", field("stations")),
  remove_radio_station: resultOnly("remove_radio_station", field("stations")),
  rename_radio_station: resultOnly("rename_radio_station", field("stations")),

  // --- radio recommendations (the tools take a saved track's id, not the whole track) ---
  get_song_radio: adapted("get_song_radio", (a) => ({ ...listingRef(a.track), candidate: a.candidate, limit: a.limit })),
  get_chart_memberships: resultOnly("get_chart_memberships", field("memberships")),
  resolve_youtube_link: adapted("resolve_youtube_link", (a) => listingRef(a.track)),
  resolve_portable_playback_candidate: adapted("resolve_portable_playback_candidate", (a) => listingRef(a.track), field("candidate")),
  prepare_download_match_identity: exact("prepare_download_match_identity"),

  // --- Soulseek, downloads and watches ---
  save_connections: exact("save_connections"),
  start_slskd_search: resultOnly("start_slskd_search", (r) => ({ id: (r as { searchId?: string }).searchId })),
  list_download_watches: resultOnly("list_download_watches", field("items")),
  queue_download_watch: resultOnly("queue_download_watch", field("watch")),

  // --- playlists and imports ---
  // `add_to_collection` skips tracks already in the playlist (as `add_tracks_to_playlist` does); `append_playlist_entries` allows repeats.
  add_to_collection: exact("add_to_collection"),
  append_playlist_entries: exact("append_playlist_entries"),
  // The provider browse commands carry a `requestId` for cancelling a read; the tools take none.
  list_remote_playlists: exact("list_remote_playlists"),
  search_remote_playlists: exact("search_remote_playlists"),
  browse_remote_album_tracks: exact("get_remote_album_tracks"),
  browse_remote_playlist: exact("get_remote_playlist"),
  browse_remote_artist: exact("get_remote_artist"),
  public_spotify_duration_repair_running: resultOnly("public_spotify_duration_repair_running", field("running")),
  cancel_public_spotify_duration_repair: resultOnly("cancel_public_spotify_duration_repair", field("cancelled")),
  remove_missing_downloads: resultOnly("remove_missing_downloads", field("removed")),
  get_active_backup_job: resultOnly("get_backup_job", field("job")),
  list_deleted_collections: resultOnly("list_deleted_collections", field("items")),
  list_remote_playlist_bindings: resultOnly("list_remote_playlist_bindings", field("bindings")),
  browse_remote_artist_tracks: exact("browse_remote_artist_tracks"),
  render_portable_playlist_export: resultOnly("render_portable_playlist_export", field("text")),
  render_history_playlist_export: resultOnly("render_history_playlist_export", field("text")),
  list_enrichment_suggestions: exact("list_enrichment_suggestions"),

  // --- loudness, waveform and selected analysis ---
  get_album_loudness: exact("get_album_loudness"),
  list_server_downloads: exact("list_server_downloads"),
  measure_album_loudness: exact("measure_album_loudness"),
  start_loudness_analysis: adapted("start_loudness_analysis", (a) => pickKeys(a, ["assetIds", "interTrackGapsSeconds"]), field("jobId")),
  start_local_waveform_analysis: adapted("start_waveform_analysis", (a) => pickKeys(a, ["assetId", "expectedHash", "binCount"]), field("jobId")),
  // The tool answers `{cached:false}` where the app answers null.
  get_local_waveform_analysis: adapted("get_waveform_analysis", (a) => pickKeys(a, ["assetId", "expectedHash", "binCount"]), (r) => ((r as { cached?: boolean } | null)?.cached === false ? null : r)),
  get_local_waveform_analysis_status: adapted("get_waveform_analysis", (a) => pickKeys(a, ["jobId"])),
  cancel_local_waveform_analysis: adapted("cancel_waveform_analysis", (a) => pickKeys(a, ["jobId"])),
  // The playing source's generation and seek serial name the audio the host engine plays: without them the host
  // keys the setting by the saved track while detection keys by that audio, and detection stays "turned off".
  get_playing_track_detections: adapted("get_track_detections", (a) => ({ trackId: a.trackId, ...playingSource(a) })),
  set_playing_track_detection_enabled: adapted("set_track_detection_enabled", (a) => ({ trackId: a.trackId, enabled: a.enabled, ...playingSource(a) })),
  start_selected_stream_analysis: adapted("start_selected_analysis", (a) => ({ kind: "stream", ids: a.trackIds, fields: [...((a.fields as Iterable<string>) ?? [])] })),
  get_selected_stream_analysis: adapted("get_selected_analysis", (a) => ({ kind: "stream", jobId: a.jobId })),
  cancel_selected_stream_analysis: adapted("cancel_selected_analysis", (a) => ({ kind: "stream", jobId: a.jobId })),
  start_selected_asset_analysis: adapted("start_selected_analysis", (a) => ({ kind: "asset", ids: a.assetIds, fields: [...((a.fields as Iterable<string>) ?? [])] })),
  get_selected_asset_analysis: adapted("get_selected_analysis", (a) => ({ kind: "asset", jobId: a.jobId })),
  cancel_selected_asset_analysis: adapted("cancel_selected_analysis", (a) => ({ kind: "asset", jobId: a.jobId })),

  // --- backups (owner): the folder picker and restore stay on the desktop ---
  // The app's own `{options}` form; the server saves to its default backup folder (the picker is desktop-only).
  // The server downloads to the server; a host that auto-waits for Soulseek answers a watch, not a job.
  get_jellyfin_track_artwork: resultOnly("get_jellyfin_track_artwork", field("artwork")),
  get_subsonic_track_artwork: resultOnly("get_subsonic_track_artwork", field("artwork")),
  enqueue_download: resultOnly("enqueue_download", field("job")),
  apply_collection_import: exact("apply_collection_import"),
  update_track: resultOnly("update_track", field("track")),
  create_backup: exact("create_backup"),
  get_backup_schedule: exact("get_backup_schedule"),
  set_backup_schedule: exact("set_backup_schedule"),
  // The tool takes the selection flat (mode, componentIds, pathMappings); the app's command nests it under `options`.
  preview_backup_restore: adapted("preview_backup_restore", (a) => ({ previewId: a.previewId, ...((a.options as Record<string, unknown> | undefined) ?? {}) })),
  get_backup_job: resultOnly("get_backup_job", field("job")),

  burrata_update_status: adapted("get_app_status", () => ({ detail: "summary" }), field("burrataUpdate")),
  burrata_update: exact("burrata_update"),

  // --- YouTube support (owner) ---
  youtube_support_status: exact("get_youtube_support_status"),
  youtube_support_check: exact("check_youtube_support_update"),
  youtube_support_update: exact("update_youtube_support"),
  youtube_support_rollback: exact("rollback_youtube_support"),
  youtube_support_set_auto_update: exact("set_youtube_support_auto_update"),
  youtube_support_diagnose: exact("diagnose_youtube_support"),

  // --- music folders: the owner registers, scans and imports by root id (host paths never come back) ---
  // The server does not echo host paths back; the row carries an empty one.
  add_directory_browser_root: resultOnly("add_directory_root", (r) => ({ ...((r as { root?: object })?.root ?? {}), path: "" })),
  remove_directory_browser_root: exact("remove_directory_root"),
  start_directory_browser_scan: exact("start_directory_scan"),
  get_directory_browser_scan: exact("get_directory_scan"),
  cancel_directory_browser_scan: exact("cancel_directory_scan"),
  start_directory_browser_sort_availability: exact("start_directory_sort_availability"),
  get_directory_browser_sort_availability: exact("get_directory_sort_availability"),
  cancel_directory_browser_sort_availability: exact("cancel_directory_sort_availability"),
  ...Object.fromEntries([
    "connect_remote_playlist_provider", "disconnect_remote_playlist_provider", "preview_import_tracks",
    "load_browser_import", "check_downloads_page", "preview_unsorted_library_entries",
    "remove_unsorted_library_entries", "import_onetagger_discogs", "redownload_legacy_chapters",
    "preview_organize_downloads", "start_organize_downloads", "get_organize_downloads", "cancel_organize_downloads",
  ].map(same)),

  // --- lyrics: device playback supplies visibleTrack; omission follows daemon playback ---
  get_current_track_lyrics: adapted("get_lyrics", a => ({ ...visibleTrack(a), ...(a.search ? { search: a.search } : {}) })),
  search_current_track_lyric_candidates: adapted("search_lyric_candidates", visibleTrack),
  select_current_track_lyric_candidate: adapted("select_lyric_candidate", (a) => ({ ...visibleTrack(a), scopeId: a.scopeId, candidateId: a.candidateId, text: a.text })),
  translate_current_track_lyrics: adapted("translate_lyrics", (a) => ({
    ...visibleTrack(a),
    sourceHash: a.sourceHash,
    lines: a.lines,
    lineStart: a.lineStart,
    lineEnd: a.lineEnd,
    useFallback: a.useFallback,
    sourceLanguage: a.sourceLanguage,
    targetLanguage: a.targetLanguage,
  })),
});

/**
 * UI commands with no web equivalent, by reason (see docs/web-player-parity.md).
 * The control that calls one is hidden or disabled in web mode.
 */
export const DESKTOP_ONLY_BY_REASON: Readonly<Record<string, readonly string[]>> = Object.freeze({
  "native file or folder dialogs": [
    "apply_local_audio_import", "choose_backup_restore_root", "choose_backup_schedule_destination",
    "choose_directory_browser_root", "choose_music_directory", "export_backup_settings",
    "import_local_file", "import_local_playlist", "inspect_backup",
    "inspect_backup_settings", "pick_directory", "pick_import_audio_sources", "preview_local_audio_import",
    "read_cached_artwork_display", "save_current_track_lyrics_to_file", "scan_local_playlists",
  ],
  "operating system integration": [
    "consume_import_drop", "create_youtube_handoff_pairing_code", "get_mpv_status", "migrate_native_playback",
    "open_in_file_manager", "open_in_mpv", "register_browser_host", "seed_subsonic", "set_now_playing_fullscreen",
    "take_launch_spotify_link", "unregister_browser_host", "player_failure_choice",
    "get_monochrome_verification", "open_monochrome_verification",
  ],
  "test and automation hooks of the desktop app": [
    "automation_identify_complete", "automation_layout_complete", "automation_playback_complete",
    "automation_playback_state", "automation_player_panel_complete", "automation_queued_playback_update",
    "automation_search_controls_complete", "automation_search_ui_complete", "automation_ui_navigation_complete",
    "get_automation_status", "set_automation_frontend_ready", "set_automation_permissions",
  ],
  "desktop remote mode plumbing (a browser is already a remote client)": [
    "call_shared_tool",
    "remote_audio_control", "remote_audio_load", "remote_audio_preload", "remote_events_close", "remote_events_open",
    "remote_download", "remote_forget", "remote_http", "remote_pair", "remote_parse_pairing", "remote_probe_fingerprint",
    "remote_proxy_base", "remote_set_enabled", "remote_status",
  ],
  "destructive or local-only (the server refuses them from the network)": [
    "ack_backup_frontend_preferences", "ack_backup_playback_restore", "ack_factory_reset", "apply_backup_settings",
    "clear_playback_history", "remove_playback_history_entry", "factory_reset", "get_backup_frontend_preferences", "get_backup_playback_restore",
    "get_factory_reset_status", "get_restore_work_policy", "preview_restored_playlist_sync",
    "reset_application_settings", "restore_backup", "resume_reviewed_restored_playlist_sync",
    "review_restored_automatic_work", "set_network_share", "submit_backup_checkpoint", "closed_window_report",
  ],
  "uses file paths of the machine running Burrata (a web client never holds them)": [
    "list_assets_for_paths", "list_asset_presence_for_paths",
  ],
  "watches the machine running Burrata (browser companion, playlist folder watcher); the UI asks only when supported": [
    "get_browser_status", "playlist_watcher_running",
  ],
  "called through partyTool(), which reaches the tools directly on the web": [
    "get_party", "party_block_guest", "party_end", "party_start", "set_party_settings",
  ],
});

export const DESKTOP_ONLY_COMMANDS: readonly string[] = Object.freeze(Object.values(DESKTOP_ONLY_BY_REASON).flat());
