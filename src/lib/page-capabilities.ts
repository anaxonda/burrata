/**
 * What a library page offers its reader, in one object. The normal pages ask this instead of asking
 * who is reading: what is not granted is absent. The owner and paired devices get everything; a
 * guest gets what its switches allow (the server enforces them; this only hides what it refuses).
 * A party guest's page will use the same object.
 */
import type { SectionId } from "./nav-sections";
import type { MyPermissions } from "./my-permissions";

export interface PageCapabilities {
  /** The host's own app or a paired device: every tool the app has. */
  hostTools: boolean;
  /** The library views offered; null means all of them. */
  views: readonly SectionId[] | null;
  /** Track and album/artist sorts offered; null means all. */
  trackSorts: readonly string[] | null;
  entitySorts: readonly string[] | null;
  /** Some music of the host's (saved or a media server) is listed. */
  library: boolean;
  /** A History and Liked Songs of this reader's own (a party guest has none). */
  personal: boolean;
  /** Playlists of the host's this reader can open. */
  hostPlaylists: boolean;
  /** Playlists kept in this browser. */
  browserPlaylists: boolean;
  /** Export a host playlist as a file. */
  exportPlaylists: boolean;
  /** Copy a browser playlist to the host. */
  saveToHost: boolean;
  /** Whether tracks may be added to, or moved within, this host playlist. */
  editsPlaylist(id: string): boolean;
  /** Beat views and BPM, which need the song's audio analysed. */
  beats: boolean;
}

/** The public orders the server accepts from a guest. */
export const GUEST_TRACK_SORTS = ["rank", "sourceOrder", "title", "artist", "album", "durationSeconds", "releaseDate"] as const;
export const GUEST_ENTITY_SORTS = ["name", "artist", "year", "tracks", "source"] as const;

const EVERYTHING: PageCapabilities = {
  hostTools: true, views: null, trackSorts: null, entitySorts: null, library: true, hostPlaylists: true,
  browserPlaylists: false, exportPlaylists: true, saveToHost: false, editsPlaylist: () => true,
  beats: true, personal: true,
};

export function pageCapabilities(guest: boolean, me: MyPermissions | null | undefined): PageCapabilities {
  if (!guest) return EVERYTHING;
  // Unknown permissions grant nothing until they load.
  const switches = me?.kind === "guest" ? me.permissions : null;
  // The old single switch means the same as on the server: saved music, or the chosen playlists.
  const legacy = switches?.library;
  const access = switches?.libraryAccess ?? (legacy && { savedLibrary: legacy.mode === "all", jellyfin: false, subsonic: false, playlists: legacy });
  const library = Boolean(access?.savedLibrary || access?.jellyfin || access?.subsonic);
  const hostPlaylists = Boolean(access?.playlists && access.playlists.mode !== "none");
  const browserPlaylists = Boolean(switches?.browserPlaylists);
  const edit = switches?.editPlaylists;
  // Their own history and likes, once there is something they can listen to.
  const personal = library || hostPlaylists || browserPlaylists || Boolean(switches?.searchOnline)
    || (switches?.spotify ?? "off") !== "off" || (switches?.youtube ?? "off") !== "off";
  return {
    hostTools: false,
    views: [
      ...(library ? ["tracks", "artists", "albums"] as const : []),
      // The Playlists page holds Liked Songs.
      ...(personal ? ["playlists", "history"] as const : []),
      // Stations of the public directory.
      ...(switches?.searchOnline || (switches?.radioStations && switches.radioStations.mode !== "none") ? ["radio"] as const : []),
    ],
    trackSorts: GUEST_TRACK_SORTS,
    entitySorts: GUEST_ENTITY_SORTS,
    library,
    personal,
    hostPlaylists,
    browserPlaylists,
    exportPlaylists: Boolean(switches?.exportPlaylists),
    saveToHost: Boolean(switches?.savePlaylistsOnServer),
    editsPlaylist: (id) => edit?.mode === "all" || (edit?.mode === "selected" && Boolean(edit.playlists?.includes(id))),
    beats: switches?.beats === true,
  };
}

/**
 * A party guest's buttons, from the host's party settings (`get_party_state`). The same object as
 * above, with the party's controls added: what is not granted is absent. The server enforces all of it.
 */
export interface PartyCapabilities extends PageCapabilities {
  /** Pause and resume for everyone. */
  pause: boolean;
  /** "direct" skips, "vote" counts a vote. */
  skip: "off" | "vote" | "direct";
  playNext: boolean;
}

export function partyCapabilities(
  settings: { beats?: boolean; pauseControl?: string; allowPlayNext?: boolean; shareLibrary?: boolean } | null | undefined,
  skipMode: "off" | "vote" | "direct" | null | undefined,
): PartyCapabilities {
  return {
    hostTools: false, views: [], trackSorts: GUEST_TRACK_SORTS, entitySorts: GUEST_ENTITY_SORTS,
    library: settings?.shareLibrary === true,
    hostPlaylists: false, browserPlaylists: false, exportPlaylists: false, saveToHost: false, editsPlaylist: () => false, personal: false,
    pause: settings?.pauseControl === "everyone",
    skip: skipMode ?? "off",
    playNext: settings?.allowPlayNext === true,
    beats: settings?.beats === true,
  };
}
