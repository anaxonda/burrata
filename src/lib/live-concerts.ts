import { transport } from "./api";
import type { Track } from "./types";
import type { ConcertYoutubeState } from "./concert-youtube";

export type LiveArtist = { id: string; name: string; slug: string; musicbrainzId: string | null; url: string;
  /** Set for an artist or event found only inside a collection. */ recordings?: number };
export type LiveCollection = { id: string; name: string; showCount: number; artistCount: number };
export type LiveCollectionShow = LiveShow & { artist: LiveArtist };
export type CollectionList = { shows: LiveCollectionShow[]; total: number; years: LiveYear[]; venues: LiveVenue[]; nextOffset: number | null };
export type LiveVenue = { id: string | null; name: string; location: string | null; showCount: number | null };
export type LiveShow = { id: string; date: string; venue: LiveVenue | null; sourceCount: number | null; url: string };
/** `track` is the ordinary playable track; a song the tape has no audio for has none. */
export type LiveTrack = { id: string; title: string; durationSeconds: number | null; track?: Track; titleSource?: { name: string; url: string } };
export type LiveSource = { id: string; name: string; url: string; tracks: LiveTrack[] };
export type LiveSong = { id: string; title: string; performanceCount: number | null; shows: LiveShow[] };
type LiveYear = { year: number; showCount: number };
export type LiveShowRef = Pick<LiveShow, "id" | "date">;

export type LiveConcertsEntry = {
  mode?: "concerts" | "venues";
  query?: string;
  artist?: { name: string; musicbrainzId?: string };
  /** One concert chosen elsewhere (the artist page). */
  open?: { artist: LiveArtist; show: LiveShow };
  song?: string;
  collection?: { id: string; name: string };
};

type ArtistResults = { artists: LiveArtist[]; truncated: boolean; nextOffset?: number | null };
type ShowResults = { shows: LiveShow[]; years: LiveYear[]; truncated: boolean; nextCursor: string | null; nextOffset: number | null };
type VenueResults = { venues: LiveVenue[]; truncated: boolean; nextOffset: number | null };
type SongResults = { songs: LiveSong[]; coverage: "catalog" | "viewedShows" | "unavailable"; truncated: boolean; nextOffset?: number | null };
/** One request still to make for more concerts: a venue's next page, a year, or the next songs. */
export type ShowQuery = { venueId?: string; year?: number; cursor?: string; offset?: number };
export type ShowList = { shows: LiveShow[]; next: ShowQuery[]; truncated: boolean };
type ShowDetails = {
  show: LiveShow; sources: LiveSource[]; truncated: boolean;
  /** Song names are missing and a setlist.fm key is saved: ask again with `setlist`. */
  setlistAvailable?: boolean;
  setlist?: { url?: string; error?: string };
};

type LiveTools = {
  list_live_collections: { args: Record<string, never>; result: { collections: LiveCollection[] } };
  list_live_collection_shows: { args: { collectionId: string; query?: string; venues?: string[]; yearFrom?: number; yearTo?: number; limit?: number; offset?: number }; result: CollectionList };
  search_live_artists: { args: { query: string; limit?: number; offset?: number }; result: ArtistResults };
  list_live_shows: { args: { artistId: string; year?: number; date?: string; venueId?: string; limit?: number; cursor?: string; offset?: number }; result: ShowResults };
  list_live_venues: { args: { artistId: string; query?: string; limit?: number; offset?: number }; result: VenueResults };
  get_live_show: { args: { artistId: string; date: string; showId: string; setlist?: boolean }; result: ShowDetails };
  search_live_songs: { args: { artistId: string; query: string; limit?: number; offset?: number; viewedShows?: LiveShowRef[] }; result: SongResults };
};

export const MAX_LIVE_QUERY_LENGTH = 120;

export function liveQueryFits(value: string): boolean {
  return Array.from(value.trim()).length <= MAX_LIVE_QUERY_LENGTH;
}

export type LiveConcertTool = keyof LiveTools;
export type LiveConcertCall = <Tool extends LiveConcertTool>(
  tool: Tool,
  args: LiveTools[Tool]["args"],
  signal: AbortSignal,
) => Promise<LiveTools[Tool]["result"] & { provider: "relisten" }>;

export const liveConcertCall: LiveConcertCall = (tool, args, signal) => {
  const host = transport() as ReturnType<typeof transport> & {
    callTool?: <Result>(tool: string, args: Record<string, unknown>, keepalive: boolean, signal: AbortSignal) => Promise<Result>;
  };
  if (signal.aborted) return Promise.reject(signal.reason);
  // The HTTP transport can cancel the read. Tauri IPC has no abort channel for
  // these bounded tools. The view ignores a cancelled call's eventual response.
  return host.callTool ? host.callTool(tool, args, false, signal) : host.call(tool, args);
};

export type LivePage =
  | { kind: "artists"; query: string; results: ArtistResults | null }
  | { kind: "collection"; collection: { id: string; name: string }; query: string; venues: string[]; from: string; to: string; results: CollectionList | null }
  /** `venues`, `from`, `to` and `song` are asked of Relisten; `find` narrows what has arrived. */
  | { kind: "shows"; artist: LiveArtist; venues: LiveVenue[]; from: string; to: string; song: string; find: string; oldest?: boolean; years: LiveYear[]; results: ShowList | null }
  | { kind: "venues"; artist: LiveArtist; query: string; results: VenueResults | null }
  | { kind: "songs"; artist: LiveArtist; query: string; results: SongResults | null }
  | { kind: "show"; artist: LiveArtist; show: LiveShow; song?: string; youtube?: ConcertYoutubeState; sameDay?: number; details: ShowDetails | null; sourceId: string | null };

type PositionedPage = { page: LivePage; scroll: number };
type ViewedShow = LiveShowRef & { artistId: string };

/** What the app lets this person do with a concert's songs; the same handlers as any track list. */
export type ConcertTrackActions = {
  onPlay?: (track: Track, tracks: Track[], index: number) => void | Promise<void>;
  onQueueTracks?: (tracks: Track[], mode: "next" | "append") => void | Promise<void>;
  onFavorite?: (track: Track) => void | Promise<void>;
  onPlaylist?: (track: Track) => void | Promise<void>;
  onAddSelectedToPlaylist?: (tracks: Track[]) => void | Promise<void>;
  onArtist?: (track: Track) => void | Promise<void>;
  onInfo?: (track: Track) => void | Promise<void>;
  onContext?: (track: Track, event: MouseEvent) => void;
  onDownload?: (track: Track) => void | Promise<void>;
  /** The whole concert, as for an album. */
  onSaveAlbum?: (tracks: Track[]) => void | Promise<void>;
  onDownloadAlbum?: (tracks: Track[]) => unknown;
  onZipAlbum?: (tracks: Track[], name: string) => void | Promise<void>;
  playingTrack?: Track | null;
  bufferingTrack?: Track | null;
  paused?: boolean;
};

/** In-memory navigation state. Keep it scoped to the active profile and grant. */
export type LiveConcertsState = {
  current: PositionedPage;
  history: PositionedPage[];
  future: PositionedPage[];
  viewed: ViewedShow[];
};

export function liveArtistDraft(state: LiveConcertsState | undefined, entry: LiveConcertsEntry): string {
  const page = state?.current.page;
  if (!page) return entry.artist?.name ?? entry.query ?? "";
  return page.kind === "artists" ? page.query : page.kind === "collection" ? "" : page.artist.name;
}

/** Keep the exact selected entity and search controls when the bounded cache drops provider rows. */
export function stripLiveConcertResults(state: LiveConcertsState): LiveConcertsState {
  const { page } = state.current;
  const retained: LivePage = page.kind === "show"
    ? { ...page, details: null, youtube: undefined }
    : page.kind === "shows" ? { ...page, years: [], results: null } : { ...page, results: null };
  return { ...state, current: { page: retained, scroll: 0 }, history: [], future: [], viewed: [] };
}

export function liveConcertSnapshotRows(state: LiveConcertsState): number {
  return [state.current, ...state.history, ...state.future].reduce((total, { page }) => {
    switch (page.kind) {
      case "artists": return total + (page.results?.artists.length ?? 0);
      case "collection": return total + (page.results ? page.results.shows.length + page.results.years.length + page.results.venues.length : 0);
      case "shows": return total + page.years.length + (page.results?.shows.length ?? 0);
      case "venues": return total + (page.results?.venues.length ?? 0);
      case "songs": return total + (page.results?.songs.reduce((count, song) => count + 1 + song.shows.length, 0) ?? 0);
      case "show": return total + (page.details?.sources.reduce((count, source) => count + 1 + source.tracks.length, 0) ?? 0)
        + (page.youtube?.results.reduce((count, result) => count + 1 + result.marks.length, 0) ?? 0);
    }
  }, 0);
}

/** A source grant can change while the concert page is in Back or Forward history. */
export function withoutConcertYoutube(state: LiveConcertsState): LiveConcertsState {
  function clear(position: PositionedPage): PositionedPage {
    const { page } = position;
    return page.kind === "show" && page.youtube ? { ...position, page: { ...page, youtube: undefined } } : position;
  }
  const current = clear(state.current), history = state.history.map(clear), future = state.future.map(clear);
  if (current === state.current && history.every((item, i) => item === state.history[i]) && future.every((item, i) => item === state.future[i])) return state;
  return { ...state, current, history, future };
}

export function initialLiveConcertsState(entry: LiveConcertsEntry): LiveConcertsState {
  return {
    current: {
      page: entry.open ? { kind: "show", ...entry.open, details: null, sourceId: null } : entry.collection ? collectionPage(entry.collection) : { kind: "artists", query: (entry.artist?.name ?? entry.query ?? "").trim(), results: null },
      scroll: 0,
    },
    history: [], future: [], viewed: [],
  };
}

export function collectionPage(collection: { id: string; name: string }): Extract<LivePage, { kind: "collection" }> {
  return { kind: "collection", collection, query: "", venues: [], from: "", to: "", results: null };
}

/** The collections a typed name points to, for a result row in Search. Needs three letters. */
export function matchingCollections(query: string, collections: LiveCollection[]): { id: string; name: string; recordings: number }[] {
  const wanted = query.trim().toLocaleLowerCase();
  if (wanted.length < 3) return [];
  return collections.filter(row => row.name.toLocaleLowerCase().includes(wanted)).map(row => ({ id: row.id, name: row.name, recordings: row.showCount }));
}

export function verifiedLiveArtist(artists: LiveArtist[], expected?: string): LiveArtist | null {
  if (!expected || !/^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(expected)) return null;
  const matches = artists.filter(artist => artist.musicbrainzId?.toLowerCase() === expected.toLowerCase());
  return matches.length === 1 ? matches[0]! : null;
}

export function rememberViewedShow(viewed: ViewedShow[], artistId: string, show: LiveShowRef): ViewedShow[] {
  return [
    { artistId, id: show.id, date: show.date },
    ...viewed.filter(row => row.artistId !== artistId || row.id !== show.id || row.date !== show.date),
  ].slice(0, 4);
}

export function viewedShowsForArtist(viewed: ViewedShow[], artistId: string): LiveShowRef[] {
  return viewed.filter(row => row.artistId === artistId).map(({ id, date }) => ({ id, date }));
}

export function setlistLink(value: string | undefined): string | null {
  return value && /^https:\/\/www\.setlist\.fm\/[A-Za-z0-9\-._~%\/+]+$/.test(value) ? value : null;
}

/** "14 June 2026", as the reader writes dates; anything else is left as it came. */
export function concertDate(value: string): string {
  const time = /^\d{4}-\d{2}-\d{2}$/.test(value) ? new Date(`${value}T00:00:00Z`) : null;
  return time && !Number.isNaN(time.getTime()) ? time.toLocaleDateString(undefined, { day: "numeric", month: "long", year: "numeric", timeZone: "UTC" }) : value;
}

/** The date of a list row: the month short, so that it reads first thing. */
export function shortConcertDate(value: string): string {
  const time = /^\d{4}-\d{2}-\d{2}$/.test(value) ? new Date(`${value}T00:00:00Z`) : null;
  return time && !Number.isNaN(time.getTime()) ? time.toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric", timeZone: "UTC" }) : value;
}

/** Accept only the expected canonical, public Relisten page for this row. */
export function relistenLink(value: string, slug: string, date?: string, sourceId?: string): string | null {
  if (!/^[a-z0-9]+(?:[-_][a-z0-9]+)*$/.test(slug)) return null;
  const dateMatch = date?.match(/^(\d{4})-(\d{2})-(\d{2})$/);
  if (date && !dateMatch) return null;
  const source = sourceId?.replace(/^source_/, "");
  if (sourceId && (!date || !source || !/^[a-z0-9]{26}$/.test(source))) return null;
  const path = dateMatch ? `/${slug}/${dateMatch[1]}/${dateMatch[2]}/${dateMatch[3]}` : `/${slug}`;
  const expected = `https://relisten.net${path}${source ? `?source=${source}` : ""}`;
  return value === expected ? expected : null;
}

export function liveDuration(seconds: number | null): string | null {
  if (seconds === null || !Number.isFinite(seconds) || seconds < 0) return null;
  const whole = Math.round(seconds);
  const minutes = Math.floor(whole / 60);
  const remainder = String(whole % 60).padStart(2, "0");
  return `${minutes}:${remainder}`;
}
