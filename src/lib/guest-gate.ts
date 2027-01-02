import { guestArtistProviders, publicSuggestionProvider } from "./guest-search";
import type { GuestSwitches } from "./my-permissions";

/**
 * Mirrors the daemon's rule for a guest with switches (guest_access.rs `gate`, which denies by default), so a
 * guest page never sends a call the host is certain to refuse: each one cost a request from the guest's budget.
 * The server stays the authority. It may refuse more (a playlist or track that is not shared); this only
 * answers for what it would refuse anyway. A test compares every list here with the Rust source.
 */
export const GUEST_TOOL_LISTS = {
  BASELINE: ["get_settings", "get_my_permissions"],
  SEARCH_TOOLS: ["list_search_sources", "search_source", "catalog_artist_suggestions"],
  CATALOG_PAGE_TOOLS: [
    "get_release_tracks", "get_release_editions", "get_discogs_master_versions", "get_remote_album_tracks", "get_remote_track", "get_remote_artist",
    "get_artist_profile", "get_artist_discography", "get_artist_releases", "get_artist_top_tracks", "get_artist_tracks",
    "get_artist_artwork", "get_artist_ai_text", "get_artist_collaborations", "browse_remote_artist_tracks", "lookup_recording_artwork",
  ],
  SPOTIFY_ACCOUNT_TOOLS: ["browse_remote_artist_tracks", "get_remote_album_tracks", "get_remote_artist", "get_remote_track"],
  CATALOG_MORE_TOOLS: [
    "catalog_artist_crosswalk", "resolve_classical_work_composer", "catalog_search_identity_links", "catalog_search_release_links",
    "resolve_bandcamp_artist_alias", "browse_youtube_channel_videos", "get_station_details",
    "search_radio_stations", "resolve_youtube_display_artist", "load_youtube_video_description",
    "get_song_radio", "search_albums", "search_artists",
    "search_tracks", "youtube_upload_dates",
  ],
  LIVE_CONCERT_TOOLS: ["search_live_artists", "list_live_shows", "list_live_venues", "get_live_show", "search_live_songs", "list_live_collections", "list_live_collection_shows"],
  COMPOSED_WORK_TOOLS: ["list_composer_works", "get_catalog_work", "list_work_recordings"],
  REGIONAL_CHART_TOOLS: ["get_regional_song_chart", "get_period_popularity"],
  ARTIST_PLACE_TOOLS: ["search_artist_areas", "list_artists_by_area", "get_artist_popularity"],
  QUEUE_TOOLS: ["queue_tracks", "play_tracks_queued"],
  FULL_PLAYBACK_TOOLS: ["playback_command", "pause_playback", "set_pause_after", "resume_playback", "seek_playback", "play_tracks", "play_search_result", "play_chapter", "restore_queue"],
  PLAYBACK_READ_TOOLS: ["playback_state", "get_playback_snapshot"],
  PLAYLIST_EDIT_TOOLS: ["add_tracks_to_playlist", "append_playlist_entries", "move_playlist_entry", "remove_playlist_entries"],
  EXPORT_TOOLS: ["preview_portable_playlist_export", "render_portable_playlist_export"],
  ACCOUNT_PLAYLIST_TOOLS: ["list_remote_playlists", "get_remote_playlist", "search_remote_playlists"],
  SERVER_DOWNLOAD_TOOLS: ["download_on_server"],
  OPEN_TOOLS: ["get_capabilities", "get_sidebar_layout", "list_dictionaries", "lookup_dictionary_word"],
} as const satisfies Record<string, readonly string[]>;

/** Tools that need the guest to name the track itself, and the argument that names it. */
export const NAMED_TRACK_TOOLS: Readonly<Record<string, string>> = {
  resolve_track_album: "track", get_cached_track_album: "track", get_lyrics: "visibleTrack", search_lyric_candidates: "visibleTrack",
  select_lyric_candidate: "visibleTrack",
};
export const NO_ARTIST_ALBUM = "This song has no artist, so its album can't be looked up.";
export const NO_ARTIST_LYRICS = "This song has no artist, so its lyrics can't be looked up.";
/** Mirrors guest_access.rs `missing_artist`: why a guest's lookup of a song named by title only is not sent. */
export function missingArtist(tool: string, args: Record<string, unknown>): string | null {
  const key = Object.prototype.hasOwnProperty.call(NAMED_TRACK_TOOLS, tool) ? NAMED_TRACK_TOOLS[tool]! : "";
  const track = args[key] as Record<string, unknown> | null | undefined;
  const names = (...keys: string[]) => keys.some((name) => typeof track?.[name] === "string" && (track[name] as string).trim() !== "");
  if (!key || !names("title", "trackName") || names("artist", "artistName")) return null;
  return key === "track" ? NO_ARTIST_ALBUM : NO_ARTIST_LYRICS;
}
/** The library reads an explicit library share answers (guest_access.rs `explicit_library_gate`). */
export const SHARED_LIBRARY_TOOLS: readonly string[] = [
  "list_playlists", "list_collections", "get_playlist", "get_playlist_artwork", "get_track", "get_tracks", "list_tracks_page", "ui_list_tracks_page", "ui_list_library_entities", "list_library_entity_tracks", "get_library_entity"];
/** Every library read (party.rs `LIBRARY_READ_TOOLS`): a guest of an older host with the whole library gets them all. */
export const LIBRARY_READ_TOOLS: readonly string[] = [
  "count_assets", "get_asset_by_id", "get_library_entity", "get_playlist", "get_playlist_artwork",
  "get_playlist_enrichment_status", "get_playlist_hierarchy", "get_playlist_preferences", "get_track",
  "get_track_library_summary", "get_tracks", "library_stats", "list_assets", "list_assets_by_ids", "list_collections",
  "list_deleted_collections", "list_favorite_track_ids", "list_library_albums_for_track", "list_library_entities",
  "list_library_entity_tracks", "list_playlists", "list_tracks", "list_tracks_page", "query_tracks", "resolve_youtube_link", "search_library",
  "ui_list_library_entities", "ui_list_tracks_page",
];

export function refusedLocally(tool: string, args: Record<string, unknown>, perms: GuestSwitches | null | undefined): boolean {
  // No switches: a party guest, whose allow-list differs.
  return Boolean(perms) && !mayCall(tool, args, perms!);
}

/** Mirrors the server's `refuse_private_page_arguments`: what a guest may give a track list. */
const PAGE_ARGUMENTS = ["collectionId", "limit", "offset", "query", "direction", "minDurationSeconds", "maxDurationSeconds", "releaseFrom", "releaseTo"];
const PAGE_VALUES: Record<string, (value: unknown) => boolean> = {
  view: (value) => value === "library" || value === "collection" || value === "collections",
  sortField: (value) => ["sourceOrder", "title", "artist", "album", "duration", "durationSeconds", "releaseDate", "rank"].includes(value as string),
  availability: (value) => value === "all",
  provider: (value) => typeof value === "string" && (["", "all", "none", "personal"].includes(value) || value.split(",").every((part) => ["saved", "__saved__", "jellyfin", "subsonic"].includes(part))),
  hasNote: (value) => value === false,
  addedFrom: () => false,
};
function publicPageArguments(args: Record<string, unknown>): boolean {
  return Object.entries(args).every(([key, value]) =>
    PAGE_ARGUMENTS.includes(key) || value === undefined || (Object.prototype.hasOwnProperty.call(PAGE_VALUES, key) && (value === null || PAGE_VALUES[key]!(value))));
}

function catalogRequestAllowed(tool: string, args: Record<string, unknown>, publicSearch: boolean, spotifySearch: boolean): boolean {
  if ((GUEST_TOOL_LISTS.SPOTIFY_ACCOUNT_TOOLS as readonly string[]).includes(tool)) {
    return spotifySearch && (tool !== "get_remote_track" || args.provider === "spotify");
  }
  const object = (value: unknown) => value && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown> : undefined;
  const providerOf = (selector: unknown) => object(selector)?.provider;
  const selectorAllowed = (selector: unknown, allowSpotify = false) => {
    const provider = providerOf(selector);
    return provider === "spotify" ? allowSpotify && spotifySearch
      : typeof provider === "string" && ["musicbrainz", "discogs", "youtube-music", "bandcamp", "monochrome"].includes(provider) && publicSearch;
  };
  switch (tool) {
    case "get_artist_artwork":
      return selectorAllowed(args.artist, true) && (args.origin == null || selectorAllowed(args.origin, true));
    case "catalog_artist_crosswalk":
      return selectorAllowed(args.artist, true);
    case "get_artist_profile": case "get_artist_discography": case "get_artist_releases":
    case "get_artist_top_tracks": case "get_artist_tracks": case "get_artist_collaborations":
      return selectorAllowed(args.artist);
    case "get_release_tracks": case "get_release_editions": {
      const release = object(args.release);
      return selectorAllowed(release?.release)
        && (!release || !Object.prototype.hasOwnProperty.call(release, "provider") || release.provider === providerOf(release.release))
        && ((tool === "get_release_tracks" && args.artist === undefined) || selectorAllowed(args.artist));
    }
    default: return publicSearch;
  }
}

function mayCall(tool: string, args: Record<string, unknown>, perms: GuestSwitches): boolean {
  const listed = (name: keyof typeof GUEST_TOOL_LISTS) => (GUEST_TOOL_LISTS[name] as readonly string[]).includes(tool);
  // Old-style switches, as the server maps them.
  const access = perms.libraryAccess ?? { savedLibrary: perms.library?.mode === "all", jellyfin: false, subsonic: false, playlists: perms.library };
  const none = { mode: "none" as const, playlists: [] as string[] };
  const playlists = access.playlists ?? none;
  const covers = (id: unknown) => typeof id === "string" && id !== "" && (playlists.mode === "all" || (playlists.mode === "selected" && Boolean(playlists.playlists?.includes(id))));
  const sharesSaved = access.savedLibrary === true;
  const sharesLibrary = sharesSaved || access.jellyfin === true || access.subsonic === true;
  const spotify = perms.spotify ?? "off";
  const spotifySearch = spotify === "search" || spotify === "playlists";

  if (listed("BASELINE") || listed("OPEN_TOOLS")) return true;
  const radio = perms.radioStations;
  if (tool === "list_radio_stations") return !!radio && radio.mode !== "none";
  if (tool === "get_station_details" || tool === "resolve_radio_station_artwork") {
    const id = String(args.stationId ?? "");
    if (id.startsWith("shared:")) return radio?.mode === "all" || (radio?.mode === "selected" && radio.stations.includes(id.slice(7)));
    return perms.searchOnline && (id.startsWith("rb:") || (tool === "get_station_details" && ["main","mellow","rock","global","the-north"].includes(id)));
  }
  if (tool === "resolve_youtube_link") return perms.searchOnline || sharesLibrary || playlists.mode !== "none";
  if (tool === "get_stream_beats") return perms.beats === true;
  if (tool === "browse_jellyfin") return access.jellyfin === true && Boolean(perms.libraryAccess);
  if (tool === "browse_subsonic") return access.subsonic === true && Boolean(perms.libraryAccess);
  // A cover also follows a song shared through saved music or a playlist; the server checks the exact song.
  if (tool === "get_jellyfin_track_artwork" || tool === "get_subsonic_track_artwork") {
    const server = tool === "get_jellyfin_track_artwork" ? access.jellyfin : access.subsonic;
    return Boolean(perms.libraryAccess) && (server === true || sharesSaved || playlists.mode === "all" || (playlists.mode === "selected" && Boolean(playlists.playlists?.length)));
  }
  if (tool === "party_start" || tool === "party_control") return Boolean(perms.canStartParty);
  // One public YouTube playlist needs only Search online; the server then reads it with no account.
  if (tool === "get_remote_playlist" && args.provider === "youtube" && perms.searchOnline) return true;
  // Spotify Search can open one playlist only after server-side public verification.
  if (listed("ACCOUNT_PLAYLIST_TOOLS")) return args.provider === "spotify"
    ? spotify === "playlists" || (spotifySearch && (tool === "search_remote_playlists" || tool === "get_remote_playlist"))
    : args.provider === "youtube" && (perms.youtube ?? "off") !== "off";
  if (tool === "catalog_artist_crosswalk") {
    const provider = (args.artist as { provider?: string } | undefined)?.provider;
    return perms.searchOnline && guestArtistProviders(perms).some(granted => granted === provider);
  }
  if (tool === "catalog_artist_suggestions") return args.provider === "spotify" ? spotify !== "off" : publicSuggestionProvider(args.provider) && perms.searchOnline;
  if (LIBRARY_READ_TOOLS.includes(tool)) {
    if (!SHARED_LIBRARY_TOOLS.includes(tool)) return false;
    if (tool === "list_playlists" || tool === "list_collections") return playlists.mode !== "none";
    if (tool === "get_playlist") return covers(args.playlistId ?? args.collectionId);
    if (tool === "list_tracks_page" || tool === "ui_list_tracks_page") {
      if (!publicPageArguments(args)) return false;
      if (args.view === "library") return sharesLibrary && args.collectionId == null;
      return (args.view === "collection" || args.view === "collections") && covers(args.collectionId);
    }
    if (["ui_list_library_entities", "list_library_entity_tracks", "get_library_entity"].includes(tool)) return sharesLibrary;
    if (tool === "get_track" || tool === "get_tracks") return perms.searchOnline || sharesSaved || playlists.mode !== "none";
    return true;
  }
  if (tool === "lookup_word_online") return perms.searchOnline;
  if (listed("SEARCH_TOOLS")) return perms.searchOnline || spotifySearch;
  if (listed("PLAYBACK_READ_TOOLS")) return perms.playback !== "none";
  if (listed("QUEUE_TOOLS") || listed("FULL_PLAYBACK_TOOLS")) return false;
  if (tool === "create_playlist") return perms.savePlaylistsOnServer;
  // A save adds its one batch to the playlist it has just reserved, which no edit grant covers yet.
  if (tool === "remove_playlist_entries") {
    const edit = perms.editPlaylists;
    return perms.removeSongs === true && covers(args.playlistId) && !("trackIds" in args) && (args.undoGuestRemoval === true ? !("entries" in args) : Array.isArray(args.entries) && args.entries.length > 0 && args.entries.length <= 500) && typeof args.playlistId === "string"
      && (edit?.mode === "all" || edit?.mode === "selected" && edit.playlists?.includes(args.playlistId) === true);
  }
  if (listed("PLAYLIST_EDIT_TOOLS")) return perms.editPlaylists?.mode !== "none" || (tool === "add_tracks_to_playlist" && perms.savePlaylistsOnServer);
  if (listed("EXPORT_TOOLS")) return perms.exportPlaylists;
  if (listed("SERVER_DOWNLOAD_TOOLS")) return perms.downloadOnServer;
  if (tool === "select_lyric_candidate" && (args.text != null || args.candidateId === "paste" || args.candidateId === "online")) return false;
  if (Object.prototype.hasOwnProperty.call(NAMED_TRACK_TOOLS, tool)) return perms.searchOnline && Boolean(args[NAMED_TRACK_TOOLS[tool]!]);
  if (listed("LIVE_CONCERT_TOOLS") || listed("COMPOSED_WORK_TOOLS") || listed("ARTIST_PLACE_TOOLS") || listed("REGIONAL_CHART_TOOLS")) return perms.searchOnline;
  if (listed("CATALOG_PAGE_TOOLS") || listed("CATALOG_MORE_TOOLS")) {
    return catalogRequestAllowed(tool, args, perms.searchOnline, spotifySearch);
  }
  return false;
}
