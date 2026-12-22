import type { GuestSwitches } from "./my-permissions";

/**
 * Mirrors the daemon's explicit library gate (guest_access.rs `explicit_library_gate`) so a guest page never
 * sends a read the host is certain to refuse. The server stays the authority; this only avoids the round trip
 * and the error.
 */
/**
 * Calls the page makes that the server refuses every guest, whatever the host shares (mirrors remote.rs
 * and guest_access.rs; a test checks it). Sending them wasted the guest's request budget on each load.
 */
export const GUEST_NEVER: ReadonlySet<string> = new Set([
  "catalog_artist_crosswalk", "check_library_files", "count_assets", "enrich_search_result", "get_artist_overrides", "get_connections", "get_library_entity",
  "get_loudness_settings", "get_managed_provider_session_status", "get_notes", "get_output_delay",
  "get_playback_waveform", "get_playlist_hierarchy", "get_playlist_preferences", "get_radio_history_setting",
  "get_relocate_assets_undo", "get_soulseek_share", "get_track_detections", "list_artist_local_assets_page", "list_browser_imports",
  "list_favorite_track_ids", "list_notes", "list_radio_stations", "list_remote_playlist_bindings",
  "list_track_bookmarks", "list_track_files_for_recordings", "local_ownership", "match_artist_playback_sources",
  "migrate_radio_songs", "notes_markers", "remote_playlist_connection_status", "repair_soulseek_metadata", "set_waveform_demand",
]);

export function refusedLocally(tool: string, args: Record<string, unknown>, perms: GuestSwitches | null | undefined): boolean {
  // No switches: a party guest, whose allow-list differs.
  if (!perms) return false;
  if (GUEST_NEVER.has(tool)) return true;
  const access = perms.libraryAccess;
  const none = { mode: "none" as const, playlists: [] as string[] };
  const playlists = access ? (access.playlists ?? none) : (perms.library ?? none);
  const covers = (id: string) => playlists.mode === "all" || (playlists.mode === "selected" && Boolean(playlists.playlists?.includes(id)));
  const sharesSaved = access ? access.savedLibrary === true : perms.library?.mode === "all";
  if (tool === "list_playlists" || tool === "list_collections") return playlists.mode === "none";
  if (tool === "list_tracks_page" || tool === "ui_list_tracks_page") {
    const privateFilter = args.hasNote === true || (args.addedFrom != null) || args.sortField === "plays" || args.sortField === "views";
    if (privateFilter) return true;
    const collectionId = typeof args.collectionId === "string" ? args.collectionId : "";
    if (args.view === "library") return !(sharesSaved && args.collectionId == null);
    if (args.view === "collection" || args.view === "collections") return !(collectionId !== "" && covers(collectionId));
    return true;
  }
  return false;
}
