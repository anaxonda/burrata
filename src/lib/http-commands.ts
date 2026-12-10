/**
 * UI command -> daemon registry tool table for the HTTP transport (step U1).
 *
 * The desktop UI speaks ~325 Tauri command names; the daemon's `/v1/call`
 * speaks registry tools (`crates/burrata-service/data/commands.json`). Only
 * commands listed here are sent over HTTP. Everything else is "unsupported on
 * the web": the transport rejects it with `UNSUPPORTED_ON_WEB` and
 * `supports()` returns false so the UI can hide the feature.
 *
 * Most entries are same-name pass-throughs (arguments and result forwarded
 * verbatim); `shape: "provisional"` marks entries whose Tauri and registry
 * result shapes were not compared field by field yet.
 */
export interface ToolMapping {
  tool: string;
  /** Rewrite UI arguments into the tool's arguments (default: verbatim). */
  args?: (args: Record<string, unknown>) => Record<string, unknown>;
  shape?: "exact" | "provisional";
}

/** UI commands whose name is also a registry tool (shape not yet audited). */
export const SAME_NAME_TOOLS = [
  "add_custom_radio_station",
  "add_radio_station",
  "apply_autotag_review",
  "apply_collection_import",
  "browse_remote_artist_tracks",
  "cancel_download",
  "cancel_playing_track_identification",
  "cancel_public_spotify_duration_repair",
  "cancel_remote_playlist_import",
  "cancel_slskd_search",
  "choose_play_anyway_source",
  "clear_playback_diagnostics",
  "create_track_bookmark",
  "edit_radio_station_url",
  "enrich_import_track",
  "get_artist_collaborations",
  "get_artist_discography",
  "get_artist_profile",
  "get_artist_tracks",
  "get_managed_provider_session_status",
  "get_playback_diagnostics_status",
  "get_playlist_enrichment_status",
  "get_radio_playlist_option",
  "get_release_editions",
  "get_remote_playlist_import_job",
  "get_slskd_search",
  "get_song_radio",
  "get_station_details",
  "identify_playing_track",
  "import_remote_playlists",
  "list_browser_imports",
  "list_radio_playlist_targets",
  "list_track_files",
  "list_tracks_page",
  "move_playlist_entry",
  "preview_collection_import",
  "public_spotify_duration_repair_running",
  "remove_radio_station",
  "rename_radio_station",
  "repair_download_source_tags",
  "repair_spotify_durations_public",
  "request_browser_import",
  "retry_autotag",
  "retry_download",
  "retry_import_failures",
  "review_autotag_candidate",
  "search_artists",
  "search_playback_history",
  "search_radio_stations",
  "search_tracks",
  "set_import_playback_mode",
  "set_playback_diagnostics_enabled",
  "set_playlist_enrichment_enabled",
  "set_preferred_track_file",
  "set_radio_playlist_option",
  "start_slskd_search",
] as const;

/** Renamed commands (same meaning, different name). */
const ALIASES: Record<string, string> = {
  youtube_support_status: "get_youtube_support_status",
  get_radio_stations: "list_radio_stations",
};

export const COMMAND_TOOLS: Readonly<Record<string, ToolMapping>> = Object.freeze({
  ...Object.fromEntries(SAME_NAME_TOOLS.map((name) => [name, { tool: name, shape: "provisional" } as ToolMapping])),
  ...Object.fromEntries(
    Object.entries(ALIASES).map(([ui, tool]) => [ui, { tool, shape: "provisional" } as ToolMapping]),
  ),
});

/**
 * The web UI v1 core subset: player, library, search, playlists, queue and
 * the settings reads they need. Import, backup, restore, analysis, Soulseek
 * management and OS integration stay desktop-only.
 */
export const CORE_COMMANDS: readonly string[] = [
  // playback + queue
  "get_playback_snapshot", "playback_command", "get_live_playback_estimates",
  // library
  "list_tracks", "list_tracks_page", "get_tracks", "get_track_details", "list_assets",
  "list_assets_by_ids", "get_asset_by_id", "count_assets", "list_genres",
  "list_favorite_track_ids", "set_favorite", "get_library_entity", "list_library_entity_tracks",
  "get_track_library_summary", "list_library_albums_for_track", "get_cached_track_album",
  "list_track_files", "list_track_info_files",
  // playlists / collections
  "list_collections", "create_collection", "rename_collection", "delete_collection",
  "remove_from_collection", "move_playlist_entry", "get_playlist_artwork", "get_playlist_hierarchy",
  "get_sidebar_layout", "save_sidebar_layout",
  // search
  "search_source", "poll_search_source", "list_search_sources", "search_tracks", "search_artists",
  "search_albums", "enrich_search_result", "prepare_search_result_sources",
  // artists
  "get_artist_profile", "get_artist_discography", "get_artist_tracks", "get_artist_collaborations",
  "get_artist_releases", "get_artist_top_tracks", "get_artist_artwork", "get_release_editions",
  // history + notes + radio
  "search_playback_history", "notes_get", "notes_list", "notes_set", "notes_delete",
  "get_radio_stations", "search_radio_stations", "get_station_details", "poll_radio_station",
  // settings reads
  "get_settings", "get_loudness_settings", "get_connections",
  // misc the shell needs
  "open_external_url", "cache_artwork", "get_diagnostics",
];

export function toolFor(command: string): ToolMapping | undefined {
  return Object.prototype.hasOwnProperty.call(COMMAND_TOOLS, command) ? COMMAND_TOOLS[command] : undefined;
}

export function supportsOnWeb(command: string): boolean {
  return toolFor(command) !== undefined;
}

/** Core-subset commands that still lack a registry tool. */
export function missingCoreCommands(): string[] {
  return CORE_COMMANDS.filter((command) => !supportsOnWeb(command));
}
