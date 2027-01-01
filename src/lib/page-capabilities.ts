/**
 * What a library page offers its reader, in one object. The normal pages ask this instead of asking
 * who is reading: what is not granted is absent. The owner and paired devices get everything; a
 * guest gets what its switches allow (the server enforces them; this only hides what it refuses).
 * Derive this from the live session and latest server state on each page.
 */
import type { PartyGuestState, SkipMode } from "./party";
import { GUEST_SEARCH_SOURCES } from "./guest-search";
import type { SectionId } from "./nav-sections";
import type { MyPermissions } from "./my-permissions";

export interface AppCapabilities {
  profile: "owner" | "listening" | "party" | "delegated";
  sources: readonly string[];
  catalogPages: boolean;
  lyrics: boolean;
  wordLookup: boolean;
  pause: boolean;
  skip: SkipMode;
  playNext: boolean;
  add: boolean;
  removeOwn: boolean;
  manageParty: boolean;
  speaker: boolean;
  startParty: boolean;
  /** The host's own app or a paired device: every tool the app has. */
  hostTools: boolean;
  /** The library views offered; null means all of them. */
  views: readonly SectionId[] | null;
  /** Track and album/artist sorts offered; null means all. */
  trackSorts: readonly string[] | null;
  entitySorts: readonly string[] | null;
  /** Some music of the host's (saved or a media server) is listed. */
  library: boolean;
  /** A History and Liked Songs of this reader's own. */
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

export type PageCapabilities = AppCapabilities;
const publicSources = GUEST_SEARCH_SOURCES.map(source => source.id);
const EVERYTHING: AppCapabilities = {
  profile: "owner", sources: publicSources, catalogPages: true, lyrics: true, wordLookup: true,
  pause: true, skip: "direct", playNext: true, add: true, removeOwn: true, manageParty: true, speaker: false, startParty: true,
  hostTools: true, views: null, trackSorts: null, entitySorts: null, library: true, hostPlaylists: true,
  browserPlaylists: false, exportPlaylists: true, saveToHost: false, editsPlaylist: () => true,
  beats: true, personal: true,
};

export function pageCapabilities(guest: boolean | "party", me: MyPermissions | null | undefined, state?: PartyGuestState | null): AppCapabilities {
  if (guest === "party" || me?.kind === "party") {
    // Older servers expose only the original controls. Never combine grants with
    // the listening session of a guest who started this party.
    const live = state?.active === true ? state : null;
    const grant = live?.capabilities?.version === 1 ? live.capabilities : undefined;
    const legacy = live && !live.capabilities ? live.settings : undefined;
    const lists = grant?.playlists ?? legacy?.sharing?.playlists;
    const hostPlaylists = lists === "all" || (typeof lists === "number" && lists > 0);
    const library = grant?.savedLibrary === true || legacy?.sharing?.savedMusic === true
      || (!legacy?.sharing && legacy?.shareLibrary === true);
    const manageParty = grant?.manageParty === true;
    const skip = grant?.skip ?? (legacy && live?.skip?.mode);
    return {
      profile: manageParty ? "delegated" : "party", hostTools: false, manageParty,
      sources: grant ? publicSources.filter(id => grant.sources?.includes(id)) : legacy ? publicSources : [],
      library, hostPlaylists, personal: !!grant, browserPlaylists: !!grant,
      views: [...(library ? ["tracks", "artists", "albums"] as const : []),
        ...(grant ? ["playlists", "history"] as const : [])],
      trackSorts: GUEST_TRACK_SORTS, entitySorts: GUEST_ENTITY_SORTS,
      exportPlaylists: false, saveToHost: false, editsPlaylist: () => false,
      beats: (grant ?? legacy)?.beats === true, catalogPages: grant?.catalogPages === true,
      lyrics: grant?.lyrics === true, wordLookup: false, startParty: false,
      pause: grant?.pause === true || legacy?.pauseControl === "everyone",
      skip: skip === "direct" || skip === "vote" ? skip : "off",
      playNext: grant?.playNext === true || legacy?.allowPlayNext === true,
      add: grant?.add === true || (!!legacy && live?.you?.canAdd === true),
      removeOwn: grant?.removeOwn === true, speaker: grant?.speaker === true,
    };
  }
  if (guest === false && me?.kind !== "guest") return EVERYTHING;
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
  const search = switches?.searchOnline === true;
  // Listening guests control their browser. The playback switch governs the host's speakers.
  const radio = switches?.radioStations?.mode === "all" || switches?.radioStations?.mode === "selected";
  const local = library || hostPlaylists || search || radio || switches?.spotify === "search"
    || switches?.spotify === "playlists" || switches?.youtube === "playlists";
  return {
    profile: "listening", sources: search ? publicSources : [], catalogPages: search, lyrics: search, wordLookup: search,
    pause: local, skip: local ? "direct" : "off", playNext: local, add: local, removeOwn: local,
    manageParty: false, speaker: false, startParty: switches?.canStartParty === true && me?.partyAvailable === true,
    hostTools: false,
    views: [
      ...(library ? ["tracks", "artists", "albums"] as const : []),
      // The Playlists page also holds the guest’s radio favorites.
      ...(personal || radio ? ["playlists"] as const : []),
      ...(personal ? ["history"] as const : []),
      // Stations of the public directory.
      ...(search || radio ? ["radio"] as const : []),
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
