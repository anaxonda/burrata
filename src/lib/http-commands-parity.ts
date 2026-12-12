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
const same = (name: string): [string, ToolMapping] => [name, exact(name)];
const adapted = (tool: string, args?: (a: Args) => Args, result?: (r: unknown) => unknown): ToolMapping => ({
  tool,
  shape: "adapted",
  ...(args ? { args } : {}),
  ...(result ? { result } : {}),
});
const field = (name: string) => (result: unknown) => (result as Record<string, unknown> | null)?.[name];
const pickKeys = (value: unknown, keys: readonly string[]): Args => {
  const source = (value ?? {}) as Args;
  return Object.fromEntries(keys.filter((key) => key in source).map((key) => [key, source[key]]));
};
const trackIds = (tracks: unknown): string[] => ((tracks ?? []) as { id: string }[]).map((track) => track.id);
const idOf = (track: unknown): string | undefined => (track as { id?: string } | undefined)?.id;

/** The track sources `search_tracks` accepts (the app also names chart providers, which only the desktop searches). */
const SEARCHABLE_TRACK_SOURCES = ["library", "musicbrainz", "youtube", "soundcloud", "bandcamp", "soulseek", "monochrome"];

/**
 * A listing the server may not have stored (a radio song): its id plus the visible names, so the server resolves a
 * stored listing by id and otherwise looks the album up by artist, title and album.
 */
const LISTING_NAME_KEYS = ["provider", "title", "artist", "album", "version", "durationSeconds", "isrc", "sourceUrl"] as const;
const listingRef = (track: unknown): Args => ({ trackId: idOf(track), track: pickKeys(track, LISTING_NAME_KEYS) });

/** The tool's page size limit (`MAX_PAGE`). */
const MAX_PAGE = 100;

/** The lyrics tools take the shown track as `visibleTrack`; the app's extra fields (file path, detection claim) are not sent. */
const VISIBLE_TRACK_KEYS = ["provider", "trackId", "trackName", "artistName", "albumName", "durationSeconds", "playbackRange", "radio"] as const;
const visibleTrack = (a: Args): Args => ({ visibleTrack: a.visibleTrack ? pickKeys(a.visibleTrack, VISIBLE_TRACK_KEYS) : undefined });

/** UI commands that are also registry tools taking and returning the UI's shapes. */
export const PARITY_EXACT_TOOLS = [
  "match_artist_playback_sources",
  "list_artist_local_assets_page",
  "list_release_owned_tracks",
  "catalog_search_verified_playback_links",
  "inspect_youtube_source",
  "load_youtube_video_description",
  "save_library_artist",
  "remove_library_entity_save",
  "get_autotag_settings",
  "save_autotag_settings",
  "migrate_radio_songs",
  "remote_playlist_connection_status",
  "retry_autotag",
  "enrich_import_track",
  "set_import_playback_mode",
  "preview_local_folder_import",
  "apply_local_folder_import",
  "browse_spotify_track",
  "cached_spotify_artist_ref",
  "catalog_artist_crosswalk",
  "catalog_artist_suggestions",
  "catalog_search_identity_links",
  "catalog_search_release_links",
  "lookup_recording_artwork",
  "resolve_artist_biography_entities",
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
  "get_managed_slskd_download_settings",
  "get_playback_diagnostics_status",
  "get_playlist_enrichment_status",
  "get_playlist_mirror_options",
  "get_playlist_preferences",
  "get_radio_playlist_option",
  "get_radio_song_track",
  "get_relocate_assets_undo",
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
  "export_current_track_lyrics_text",
  // The settings form sends the whole object; the transport sends the server only the keys that changed.
  "save_settings",
];

/** Background calls that mean nothing in a browser and answer an honest empty result. */
export const PARITY_EMPTY_RESULTS: Readonly<Record<string, unknown>> = Object.freeze({
  // Provider reads cancel through the browser's own fetch abort; the app's read-cancel command has nothing to cancel.
  cancel_remote_read: null,
  // A browser has no embedded-artwork cache; the track's artwork URL is used.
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
  search_tracks: adapted("search_tracks", (a) => ({ query: a.query, providers: ((a.providerIds ?? []) as string[]).filter((id) => SEARCHABLE_TRACK_SOURCES.includes(id)) }), field("items")),
  // The server saves the tracks its search cached; the app sends the rows it shows.
  save_library_tracks: adapted("save_library_tracks", (a) => ({ trackIds: trackIds(a.tracks) })),

  // A radio song resolves to its catalog recording; the server uses a stored id or the visible names.
  resolve_radio_song: adapted("resolve_radio_song", (a) => listingRef(a.track)),

  // --- search results and library saves: the server holds the rows its searches cached, so the app sends ids ---
  enrich_search_result: adapted("enrich_search_result", (a) => listingRef(a.track)),
  prepare_search_result_sources: adapted("prepare_search_result_sources", (a) => ({ trackIds: trackIds(a.tracks) }), field("scheduled")),
  set_disposition: adapted("set_disposition", (a) => ({ ...listingRef(a.track), value: a.value })),
  save_library_album: adapted("save_library_album", (a) => ({ entry: a.entry, trackIds: trackIds(a.tracks), expectedCount: a.expectedCount })),

  // Detections saved for a recording the app shows (the tool takes the saved track id).
  get_saved_track_detections: adapted("get_track_detections", (a) => listingRef(a.track)),

  // --- autotag and analysis reads: the tools page their lists at 100 and wrap them in `{items}` ---
  get_autotag_jobs: adapted("get_autotag_status", () => ({ limit: MAX_PAGE }), field("items")),
  get_analysis_status: adapted("analysis_status", () => ({ limit: MAX_PAGE }), field("items")),
  review_autotag_candidate: adapted("review_autotag_candidate", (a) => pickKeys(a, ["assetId", "providerId"]), field("job")),
  apply_autotag_review: adapted("apply_autotag_review", (a) => ({ assetId: a.assetId, fieldKeys: a.fieldKeys ?? [] })),
  apply_recognition_review: adapted("review_recognition", (a) => ({ assetId: a.assetId, fieldKeys: a.fieldKeys ?? [] })),

  // --- imports, playlist sync and download assessment ---
  request_browser_import: adapted("request_browser_import", undefined, field("requestId")),
  preview_portable_playlist_import: adapted("preview_portable_playlist_import", (a) => pickKeys(a, ["text", "options"])),
  apply_portable_playlist_import: adapted("apply_portable_playlist_import", (a) => pickKeys(a, ["text", "previewId", "expectedSourceHash", "destinationName", "destinationFolderPath", "providerSelections"])),
  get_remote_playlist_sync_preview: adapted("get_playlist_sync_preview", (a) => pickKeys(a, ["bindingId", "reviewedMatches"])),
  apply_remote_playlist_sync_preview: adapted("apply_playlist_sync_preview", (a) => pickKeys(a, ["previewId", "changes"])),
  refresh_remote_playlist_binding: adapted("refresh_remote_playlist", (a) => pickKeys(a, ["bindingId"])),
  assess_download_candidate: adapted("assess_download_source", (a) => ({ trackId: idOf(a.track), candidate: a.candidate })),
  // --- bookmarks (the tools list a saved track by id and page at 100) ---
  create_track_bookmark: adapted("create_track_bookmark", (a) => ({ trackId: idOf(a.track), positionSeconds: a.positionSeconds, name: a.name })),
  delete_track_bookmark: adapted("delete_track_bookmark", undefined, field("deleted")),
  list_track_bookmarks: adapted("list_track_bookmarks", (a) => ({ trackId: idOf(a.track), limit: MAX_PAGE }), field("items")),
  list_all_track_bookmarks: adapted(
    "list_track_bookmarks",
    (a) => ({ query: a.query, limit: Math.min(Number(a.limit ?? 25), MAX_PAGE), offset: a.offset }),
    (r) => ({ items: (r as { items?: unknown[] }).items ?? [], total: (r as { total?: number }).total ?? 0 }),
  ),

  // --- radio: the tools wrap the station list in `{stations}`; the UI reads the array ---
  add_custom_radio_station: adapted("add_custom_radio_station", undefined, field("stations")),
  add_radio_station: adapted("add_radio_station", undefined, field("stations")),
  edit_radio_station_url: adapted("edit_radio_station_url", undefined, field("stations")),
  remove_radio_station: adapted("remove_radio_station", undefined, field("stations")),
  rename_radio_station: adapted("rename_radio_station", undefined, field("stations")),

  // --- radio recommendations (the tools take a saved track's id, not the whole track) ---
  get_song_radio: adapted("get_song_radio", (a) => ({ ...listingRef(a.track), candidate: a.candidate, limit: a.limit })),
  get_chart_memberships: adapted("get_chart_memberships", undefined, field("memberships")),
  resolve_portable_playback_candidate: adapted("resolve_portable_playback_candidate", (a) => listingRef(a.track), field("candidate")),
  prepare_download_match_identity: adapted("prepare_download_match_identity", (a) => ({ trackId: idOf(a.track) })),

  // --- Soulseek, downloads and watches ---
  save_connections: adapted("save_connections", (a) => (a.update ?? {}) as Args),
  start_slskd_search: adapted("start_slskd_search", undefined, (r) => ({ id: (r as { searchId?: string }).searchId })),
  list_download_watches: adapted("list_download_watches", undefined, field("items")),
  queue_download_watch: adapted("queue_download_watch", (a) => {
    const request = (a.request ?? {}) as Args;
    return {
      trackId: idOf(request.track),
      outputProfile: request.outputProfile,
      requiresLossless: request.requiresLossless,
      playlistContext: request.playlistContext,
    };
  }),

  // --- playlists and imports ---
  // `add_to_collection` skips tracks already in the playlist (as `add_tracks_to_playlist` does); `append_playlist_entries` allows repeats.
  add_to_collection: adapted("add_tracks_to_playlist", (a) => ({ playlistId: a.collectionId, trackIds: trackIds(a.tracks) })),
  append_playlist_entries: adapted("append_playlist_entries", (a) => ({ playlistId: a.collectionId, trackIds: trackIds(a.tracks) })),
  // The provider browse commands carry a `requestId` for cancelling a read; the tools take none.
  list_remote_playlists: adapted("list_remote_playlists", (a) => pickKeys(a, ["provider", "ownerId", "cursor"])),
  browse_remote_album_tracks: adapted("get_remote_album_tracks", (a) => pickKeys(a, ["albumId", "cursor"])),
  browse_remote_playlist: adapted("get_remote_playlist", (a) => pickKeys(a, ["provider", "playlistId", "cursor"])),
  browse_remote_artist: adapted("get_remote_artist", (a) => pickKeys(a, ["artistId", "cursor"])),
  public_spotify_duration_repair_running: adapted("public_spotify_duration_repair_running", undefined, field("running")),
  cancel_public_spotify_duration_repair: adapted("cancel_public_spotify_duration_repair", undefined, field("cancelled")),
  remove_missing_downloads: adapted("remove_missing_downloads", undefined, field("removed")),
  get_active_backup_job: adapted("get_backup_job", () => ({}), field("job")),
  list_deleted_collections: adapted("list_deleted_collections", undefined, field("items")),
  list_remote_playlist_bindings: adapted("list_remote_playlist_bindings", undefined, field("bindings")),
  browse_remote_artist_tracks: adapted("browse_remote_artist_tracks", (a) => pickKeys(a, ["artistId", "cursor"])),
  render_portable_playlist_export: adapted("render_portable_playlist_export", undefined, field("text")),
  render_history_playlist_export: adapted("render_history_playlist_export", undefined, field("text")),
  list_enrichment_suggestions: adapted("list_enrichment_suggestions", (a) => ({ state: a.status, trackId: a.trackId, limit: a.limit, offset: a.offset })),

  // --- loudness, waveform and selected analysis ---
  start_loudness_analysis: adapted("start_loudness_analysis", (a) => pickKeys(a, ["assetIds", "interTrackGapsSeconds"]), field("jobId")),
  start_local_waveform_analysis: adapted("start_waveform_analysis", (a) => pickKeys(a, ["assetId", "expectedHash", "binCount"]), field("jobId")),
  // The tool answers `{cached:false}` where the app answers null.
  get_local_waveform_analysis: adapted("get_waveform_analysis", (a) => pickKeys(a, ["assetId", "expectedHash", "binCount"]), (r) => ((r as { cached?: boolean } | null)?.cached === false ? null : r)),
  get_local_waveform_analysis_status: adapted("get_waveform_analysis", (a) => pickKeys(a, ["jobId"])),
  cancel_local_waveform_analysis: adapted("cancel_waveform_analysis", (a) => pickKeys(a, ["jobId"])),
  start_selected_asset_analysis: adapted("start_selected_analysis", (a) => ({ kind: "asset", ids: a.assetIds, fields: [...((a.fields as Iterable<string>) ?? [])] })),
  get_selected_asset_analysis: adapted("get_selected_analysis", (a) => ({ kind: "asset", jobId: a.jobId })),
  cancel_selected_asset_analysis: adapted("cancel_selected_analysis", (a) => ({ kind: "asset", jobId: a.jobId })),

  // --- backups (owner): the folder picker and restore stay on the desktop ---
  create_backup: adapted("create_backup", (a) => ({ includeMedia: (a.options as { includeMedia?: boolean } | undefined)?.includeMedia })),
  get_backup_job: adapted("get_backup_job", undefined, field("job")),

  // --- YouTube support (owner) ---
  youtube_support_status: adapted("get_youtube_support_status", () => ({})),
  youtube_support_check: adapted("check_youtube_support_update", (a) => pickKeys(a, ["channel"])),
  youtube_support_update: adapted("update_youtube_support", (a) => pickKeys(a, ["channel"])),
  youtube_support_rollback: adapted("rollback_youtube_support", () => ({})),
  youtube_support_set_auto_update: adapted("set_youtube_support_auto_update", (a) => pickKeys(a, ["enabled"])),
  youtube_support_diagnose: adapted("diagnose_youtube_support", (a) => pickKeys(a, ["url"])),

  // --- music folders: the owner registers, scans and imports by root id (host paths never come back) ---
  add_directory_browser_root: adapted("add_directory_root", (a) => pickKeys(a, ["path"]), (r) => ({ ...((r as { root?: object })?.root ?? {}), path: "" })),
  remove_directory_browser_root: adapted("remove_directory_root", (a) => pickKeys(a, ["rootId"])),
  start_directory_browser_scan: adapted("start_directory_scan", (a) => pickKeys(a, ["rootId"])),
  get_directory_browser_scan: adapted("get_directory_scan", (a) => pickKeys(a, ["jobId"])),
  cancel_directory_browser_scan: adapted("cancel_directory_scan", (a) => pickKeys(a, ["jobId"])),

  // --- lyrics: device playback supplies visibleTrack; omission follows daemon playback ---
  get_current_track_lyrics: adapted("get_lyrics", visibleTrack),
  search_current_track_lyric_candidates: adapted("search_lyric_candidates", visibleTrack),
  select_current_track_lyric_candidate: adapted("select_lyric_candidate", (a) => ({ ...visibleTrack(a), scopeId: a.scopeId, candidateId: a.candidateId })),
  translate_current_track_lyrics: adapted("translate_lyrics", (a) => ({
    ...visibleTrack(a),
    sourceHash: a.sourceHash,
    lineStart: a.lineStart,
    lineEnd: a.lineEnd,
    useFallback: a.useFallback,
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
    "export_playback_diagnostics", "import_local_file", "import_local_playlist", "inspect_backup",
    "inspect_backup_settings", "pick_directory", "pick_import_audio_sources", "preview_local_audio_import",
    "read_cached_artwork_display", "save_current_track_lyrics_to_file", "scan_local_playlists",
  ],
  "operating system integration": [
    "consume_import_drop", "create_youtube_handoff_pairing_code", "get_mpv_status", "migrate_native_playback",
    "open_in_file_manager", "open_in_mpv", "register_browser_host", "seed_subsonic", "set_now_playing_fullscreen",
    "take_launch_spotify_link", "unregister_browser_host",
  ],
  "test and automation hooks of the desktop app": [
    "automation_identify_complete", "automation_layout_complete", "automation_playback_complete",
    "automation_playback_state", "automation_player_panel_complete", "automation_queued_playback_update",
    "automation_search_controls_complete", "automation_search_ui_complete", "automation_ui_navigation_complete",
    "get_automation_status", "set_automation_frontend_ready", "set_automation_permissions",
  ],
  "desktop remote mode plumbing (a browser is already a remote client)": [
    "remote_audio_control", "remote_audio_load", "remote_audio_preload", "remote_events_close", "remote_events_open",
    "remote_forget", "remote_http", "remote_pair", "remote_parse_pairing", "remote_probe_fingerprint",
    "remote_proxy_base", "remote_set_enabled", "remote_status",
  ],
  "destructive or local-only (the server refuses them from the network)": [
    "ack_backup_frontend_preferences", "ack_backup_playback_restore", "ack_factory_reset", "apply_backup_settings",
    "clear_playback_history", "factory_reset", "get_backup_frontend_preferences", "get_backup_playback_restore",
    "get_factory_reset_status", "get_restore_work_policy", "preview_restored_playlist_sync",
    "reset_application_settings", "restore_backup", "resume_reviewed_restored_playlist_sync",
    "review_restored_automatic_work", "set_network_share", "submit_backup_checkpoint",
  ],
  "desktop playback, capture and live recognition": [
    "cancel_playing_track_identification", "cancel_selected_stream_analysis", "choose_play_anyway_source",
    "confirm_managed_provider_account", "detect_playing_track_segment", "enrich_chapters", "get_browser_status",
    "get_cached_stream_analysis", "get_cached_stream_media_analysis", "get_current_youtube_transcript",
    "get_musicbrainz_recording_credits", "get_playing_track_detections", "get_radio_history_setting", "get_selected_stream_analysis", "identify_playing_track", "identify_radio_station",
    "poll_radio_station", "redownload_legacy_chapters", "register_chapter_track", "set_loudness_settings",
    "set_playing_track_detection_enabled", "set_radio_history_setting", "set_radio_recognition",
    "start_managed_provider_background", "start_managed_provider_login", "start_selected_stream_analysis",
    "start_stream_media_analysis", "stop_managed_provider_session",
  ],
  "local library and folder management (host paths)": [
    "cancel_directory_browser_sort_availability",
    "cancel_organize_downloads", "check_downloads_page", "complete_release_setup", "get_chart",
    "get_directory_browser_sort_availability", "get_organize_downloads",
    "get_release_setup", "list_asset_presence_for_paths", "list_assets_for_paths",
    "list_local_album_matches", "list_snapshots", "list_track_prefix",
    "load_browser_import", "load_snapshot", "local_ownership", "playlist_watcher_running",
    "preview_organize_downloads", "preview_unsorted_library_entries", "read_analysis_cache_record",
    "remove_unsorted_library_entries", "set_local_album_match",
    "start_directory_browser_sort_availability", "start_organize_downloads",
    "write_analysis_cache_record",
  ],
  "not done: a registry tool exists but its request or result shape differs from the app command": [ "apply_collection_import",
    "apply_selected_asset_analysis", "apply_selected_stream_analysis", "enqueue_download", "get_backup_schedule", "preview_backup_restore", "set_backup_schedule",
    "update_track",
  ],
  "not done: no registry tool yet": [ "connect_remote_playlist_provider",
    "disconnect_remote_playlist_provider", "filter_owned_for_download",
    "find_soulseek_album_candidates",
    "get_playback_waveform",
    "import_onetagger_discogs", "merge_recordings",
    "preview_import_tracks", "search_remote_playlists",
  ],
  "called through partyTool(), which reaches the tools directly on the web": [
    "get_party", "party_block_guest", "party_end", "party_start", "set_party_settings",
  ],
});

export const DESKTOP_ONLY_COMMANDS: readonly string[] = Object.freeze(Object.values(DESKTOP_ONLY_BY_REASON).flat());
