/**
 * UI command -> daemon registry tool table for the HTTP transport (step U1).
 *
 * The desktop UI speaks ~325 Tauri command names; the daemon's `/v1/call`
 * speaks registry tools (`crates/burrata-service/data/commands.json`). Only
 * commands listed here are sent over HTTP. Everything else is "unsupported on
 * the web": the transport rejects it with `UNSUPPORTED_ON_WEB` and
 * `supports()` returns false so the UI can hide the feature.
 *
 * Step U1b audit: a command is mapped only when its UI request shape is
 * accepted by the tool's input schema (`http-commands.test.ts` checks this
 * against `commands.json`) and its result is the shape the UI reads.
 * - `exact`: the tool takes the UI's arguments and returns the UI's result.
 * - `adapted`: an `args`/`result` adapter converts one side; the reason is
 *   in the comment next to the entry.
 * Commands without a trustworthy mapping are unsupported on the web (the
 * transport answers `UNSUPPORTED_ON_WEB` and `supports()` is false). Top-level
 * `null` arguments are dropped before sending (a Tauri `Option` and an absent
 * JSON property mean the same).
 */
import { PARITY_COMMAND_TOOLS, PARITY_EMPTY_RESULTS, PARITY_LOCAL_COMMANDS } from "./http-commands-parity";

export interface ToolMapping {
  tool: string;
  /** Rewrite UI arguments into the tool's arguments (default: verbatim). */
  args?: (args: Record<string, unknown>) => Record<string, unknown>;
  /** Rewrite the tool's result into the shape the UI reads (default: verbatim). */
  result?: (result: unknown) => unknown;
  shape: "exact" | "adapted";
}

/** Commands the web client answers itself (never sent to the server). */
export const WEB_LOCAL_COMMANDS: readonly string[] = ["open_external_url", ...PARITY_LOCAL_COMMANDS];

/**
 * Background refreshes the shell fires at startup that mean nothing in a
 * browser; they answer an honest empty result instead of an error toast.
 */
export const WEB_EMPTY_RESULTS: Readonly<Record<string, unknown>> = Object.freeze({
  get_diagnostics: [],
  // Desktop-only panels the shell loads on startup/Settings: a server has no local folder roots or tool checks
  // to show, and an error banner for them only confuses (seen in the remote-mode real-UI run).
  check_dependencies: [],
  get_analysis_status_for_assets: [],
  sync_playlists: { synchronized: 0, warnings: [] },
  // The server's downloads are listed by the server downloads panel (with their import status), not as local jobs.
  list_jobs: [],
  ...PARITY_EMPTY_RESULTS,
});

/** UI commands that are also registry tools with the UI's own shapes. */
export const EXACT_TOOLS = [
  "count_assets",
  "create_collection",
  "delete_collection",
  "get_artist_artwork",
  "get_artist_collaborations",
  "get_artist_discography",
  "get_artist_profile",
  "get_artist_releases",
  "get_artist_top_tracks",
  "get_artist_tracks",
  "get_asset_by_id",
  "get_connections",
  "get_library_entity",
  "get_live_playback_estimates",
  "create_share_invite",
  "revoke_paired_device",
  "get_loudness_settings",
  "get_network_share",
  "get_playback_snapshot",
  "get_playlist_artwork",
  "get_playlist_hierarchy",
  "get_settings",
  "get_sidebar_layout",
  "get_station_details",
  "get_track_details",
  "get_track_library_summary",
  "get_tracks",
  "list_assets",
  "list_assets_by_ids",
  "list_collections",
  "list_favorite_track_ids",
  "list_genres",
  "list_library_albums_for_track",
  "list_library_entity_tracks",
  "list_search_sources",
  "list_track_files_for_recordings",
  "list_track_info_files",
  "notes_markers",
  "list_tracks",
  "playback_command",
  "poll_search_source",
  "remove_from_collection",
  "rename_collection",
  "save_sidebar_layout",
  "search_albums",
  "search_source",
  "set_favorite",
] as const;

const exact = (tool: string): ToolMapping => ({ tool, shape: "exact" });
const pick = (value: unknown, keys: readonly string[]): Record<string, unknown> => {
  const source = (value ?? {}) as Record<string, unknown>;
  return Object.fromEntries(keys.filter((key) => key in source).map((key) => [key, source[key]]));
};
const field = (name: string) => (result: unknown) => (result as Record<string, unknown>)[name];

/** The release reference the registry accepts (it rejects the extra fields the app keeps). */
const RELEASE_KEYS = [
  "release", "title", "year", "releaseDate", "country", "label", "catalogNumber", "format",
  "primaryType", "trackCount", "tracks", "sourceUrl", "credits",
] as const;

export const COMMAND_TOOLS: Readonly<Record<string, ToolMapping>> = Object.freeze({
  ...Object.fromEntries(EXACT_TOOLS.map((name) => [name, exact(name)])),
  // Paged track list: the UI's filters and result fields live in `ui_list_tracks_page`;
  // `list_tracks_page` is the automation-shaped variant.
  list_tracks_page: exact("ui_list_tracks_page"),
  // Folder roots the server has registered (the sidebar's Folders list and the folder browser). The tool returns
  // {items:[{id,name}]} with no host path, so the UI's `path` stays empty.
  list_directory_browser_roots: { tool: "list_directory_roots", shape: "adapted", result: (r) => ((r as { items?: { id: string; name: string }[] })?.items ?? []).map((root) => ({ ...root, path: "" })) },
  list_directory_browser_children: exact("list_directory_children"),
  // The server never returns host paths: a file is identified by its root-relative path, which the list keys on.
  browse_directory_browser: { tool: "browse_directory", shape: "adapted", result: (r) => {
    const page = r as { files?: { relativePath?: string; path?: string }[] } | null;
    return page && Array.isArray(page.files) ? { ...page, files: page.files.map((file) => ({ ...file, path: file.path ?? file.relativePath ?? "" })) } : r;
  } },
  list_library_entities: exact("ui_list_library_entities"),
  // The notes tools take the arguments object itself; the UI wraps it as {args}.
  notes_get: { tool: "get_notes", shape: "adapted", args: (a) => (a.args ?? {}) as Record<string, unknown> },
  notes_list: { tool: "list_notes", shape: "adapted", args: (a) => (a.args ?? {}) as Record<string, unknown> },
  notes_set: { tool: "set_note", shape: "adapted", args: (a) => (a.args ?? {}) as Record<string, unknown> },
  notes_delete: { tool: "delete_note", shape: "adapted", args: (a) => (a.args ?? {}) as Record<string, unknown> },
  // The tool names the playlist `playlistId` and answers with an object.
  move_playlist_entry: {
    tool: "move_playlist_entry",
    shape: "adapted",
    args: (a) => ({ playlistId: a.collectionId, from: a.from, to: a.to }),
    result: field("playlistId"),
  },
  // The tool has no page size (it uses its own default of 25).
  search_artists: { tool: "search_artists", shape: "adapted", args: (a) => pick(a, ["query", "page"]) },
  // The app's release objects carry extra fields (artwork URLs, identity links).
  get_release_editions: {
    tool: "get_release_editions",
    shape: "adapted",
    args: (a) => ({ ...a, release: pick(a.release, RELEASE_KEYS) }),
  },
  // Same release trimming; the tool wraps the tracks in `{tracks, total}` and the UI reads the array.
  get_release_tracks: {
    tool: "get_release_tracks",
    shape: "adapted",
    args: (a) => ({ ...a, release: pick(a.release, RELEASE_KEYS) }),
    result: field("tracks"),
  },
  // The UI nests the filters under `options`, asks for 200 rows and an availability filter; the tool is flat, caps at 100 and refuses availability.
  search_playback_history: {
    tool: "search_playback_history",
    shape: "adapted",
    args: (a) => {
      const options = { ...((a.options ?? {}) as Record<string, unknown>) };
      // The tool's schema lists `availability` but its handler rejects it; the history page filters downloaded rows itself.
      delete options.availability;
      if (typeof options.limit === "number") options.limit = Math.min(options.limit, 100);
      return options;
    },
  },
  // Candidate search for a download. The server searches for a saved track by id and ranks the candidates;
  // the UI reads the candidates (`find_candidates` names the providers, `find_download_candidates` one).
  find_candidates: {
    tool: "find_download_candidates",
    shape: "adapted",
    args: (a) => ({ trackId: (a.track as { id?: string } | undefined)?.id, providers: a.providerIds }),
    result: (result) => ((result as { items?: { candidate: unknown }[] }).items ?? []).map((row) => row.candidate),
  },
  find_download_candidates: {
    tool: "find_download_candidates",
    shape: "adapted",
    args: (a) => ({ trackId: (a.track as { id?: string } | undefined)?.id, providers: [a.providerId] }),
    result: (result) => ((result as { items?: { candidate: unknown }[] }).items ?? []).map((row) => row.candidate),
  },
  inspect_candidate: {
    tool: "inspect_audio_source",
    shape: "adapted",
    args: (a) => ({ trackId: (a.track as { id?: string } | undefined)?.id, candidate: a.candidate }),
    // The tool wraps the inspected source in `{candidate}`; the picker reads the candidate itself.
    result: (result) => (result as { candidate?: unknown } | null)?.candidate ?? result,
  },
  poll_radio_station: { tool: "poll_radio_station", shape: "exact" },
  identify_radio_station: {
    tool: "identify_radio_station",
    shape: "adapted",
    args: (a) => ({ stationId: a.stationId }),
  },
  cancel_download: { tool: "cancel_download", shape: "exact" },
  retry_download: { tool: "retry_download", shape: "exact" },
  remove_download_job: { tool: "remove_download_job", shape: "exact" },
  // The tools wrap the stations in `{stations}`; the UI reads the array.
  get_radio_stations: { tool: "list_radio_stations", shape: "adapted", result: field("stations") },
  search_radio_stations: { tool: "search_radio_stations", shape: "adapted", result: field("stations") },
  // Web player parity (item 74): kept in its own module.
  ...PARITY_COMMAND_TOOLS,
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
  return toolFor(command) !== undefined || WEB_LOCAL_COMMANDS.includes(command) || Object.prototype.hasOwnProperty.call(WEB_EMPTY_RESULTS, command);
}

/** Core-subset commands that still lack a registry tool. */
export function missingCoreCommands(): string[] {
  return CORE_COMMANDS.filter((command) => !supportsOnWeb(command));
}
