import type { PopularState } from "./popular-albums";
import type { ArtistRef } from "./artist-types";
import type { RegionalChartState } from "./regional-song-chart-types";

export const PLACE_PAGE = 25;
export const PLACE_ROWS = 100;
export const PLACE_QUERY_LIMIT = 100;
export const PLACE_GENRE_LIMIT = 80;
export const MAX_COUNTRIES = 5;

export interface ArtistArea {
  mbid: string;
  name: string;
  type?: string | null;
  disambiguation?: string | null;
  parent?: string | null;
  countryCode?: string | null;
  subdivisionCode?: string | null;
}

export interface ArtistPlace {
  artist: ArtistRef & { provider: "musicbrainz" };
  name: string;
  artistType?: string | null;
  disambiguation?: string | null;
  beginArea?: ArtistArea | null;
  associatedArea?: ArtistArea | null;
  associatedCountryCode?: string | null;
  genres?: string[];
  beginDate?: string | null;
  endDate?: string | null;
  matchedBegin: boolean;
  matchedAssociated: boolean;
}

export type PlaceRelationship = "any" | "begin" | "associated";
export type PlaceSource = "all" | "library";
export type PlaceSort = "name" | "popular";

export interface PlacePage<T> {
  items: T[];
  nextOffset: number | null;
  /** When MusicBrainz refused and this is an earlier answer. */
  savedAt?: string | null;
}
export interface CatalogArtistPlacePage extends PlacePage<ArtistPlace> {
  area: ArtistArea;
}
export interface LibraryArtistPlacePage extends PlacePage<ArtistPlace> {
  members: { mbid: string; plays?: number | null }[];
}
export interface PlacePopularity {
  mbid: string;
  listeners: number | null;
  listens: number | null;
}
export interface LoadedPlaces<T> {
  items: T[];
  nextOffset?: number | null;
  failed?: boolean;
  busy?: boolean;
  savedAt?: string;
}
export interface ArtistPlacesEntry {
  draft?: string;
  genre?: string;
  area?: ArtistArea;
  source?: PlaceSource;
}
export interface PlaceBrowse {
  area: ArtistArea;
  catalog: LoadedPlaces<ArtistPlace>;
  library: LoadedPlaces<ArtistPlace>;
  members: Record<string, number | null>;
  pendingMembership: string[];
  membershipFailed: boolean;
}
export interface ArtistPlacesState {
  mode?: "artists" | "charts" | "popular";
  popular?: PopularState;
  chart?: RegionalChartState;
  draft: string;
  query: string;
  choices: LoadedPlaces<ArtistArea>;
  places: PlaceBrowse[];
  choosing: boolean;
  source: PlaceSource;
  relationship: PlaceRelationship;
  sort: PlaceSort;
  genre: string;
  genreDraft: string;
  popularity: Record<string, number | null>;
  popularityFailed: boolean;
  scroll: number;
  evicted?: boolean;
}

export function emptyPlacePage<T>(): LoadedPlaces<T> {
  return { items: [] };
}

export function emptyPlaceBrowse(area: ArtistArea): PlaceBrowse {
  return {
    area, catalog: emptyPlacePage(), library: emptyPlacePage(), members: {},
    pendingMembership: [], membershipFailed: false,
  };
}

export function isCountry(area: ArtistArea): boolean {
  return area.type?.toLowerCase() === "country";
}

export function initialArtistPlaces(entry: ArtistPlacesEntry = {}, allowLibrary = false): ArtistPlacesState {
  const genre = Array.from(entry.genre?.trim() ?? "").slice(0, PLACE_GENRE_LIMIT).join("");
  return {
    draft: Array.from(entry.draft ?? "").slice(0, PLACE_QUERY_LIMIT).join(""),
    query: "", choices: emptyPlacePage(), places: entry.area ? [emptyPlaceBrowse(entry.area)] : [], choosing: false, source: allowLibrary ? entry.source ?? "all" : "all",
    relationship: "any", sort: "name", genre, genreDraft: genre,
    popularity: {}, popularityFailed: false, scroll: 0,
  };
}

export function stripArtistPlaces(state: ArtistPlacesState): ArtistPlacesState {
  return {
    ...state, choices: emptyPlacePage(), places: state.places.map(place => emptyPlaceBrowse(place.area)),
    popularity: {}, popularityFailed: false, evicted: Boolean(state.query || state.places.length),
    popular: state.popular ? { filters: state.popular.filters } : undefined,
    chart: state.chart ? { ...state.chart, result: null, failed: false, evicted: Boolean(state.chart.result || state.chart.evicted) } : undefined,
  };
}

export function loadedArtistPlaceRows(state: ArtistPlacesState): number {
  return state.places.reduce((total, place) => total + place.catalog.items.length + place.library.items.length, 0);
}

export function artistPlacesSnapshotRows(state: ArtistPlacesState): number {
  return state.choices.items.length + loadedArtistPlaceRows(state) + (state.chart?.result?.entries.length ?? 0) + (state.popular?.result?.items.length ?? 0);
}

export function placePage<T>(previous: LoadedPlaces<T>, page: PlacePage<T>, id: (item: T) => string, offset: number): LoadedPlaces<T> {
  const items = new Map(previous.items.map(item => [id(item), item]));
  for (const item of page.items) {
    if (items.size === PLACE_ROWS) break;
    items.set(id(item), item);
  }
  const savedAt = page.savedAt ?? previous.savedAt;
  return {
    ...(savedAt ? { savedAt } : {}),
    items: [...items.values()],
    nextOffset: items.size < PLACE_ROWS && Number.isSafeInteger(page.nextOffset)
      && page.nextOffset! > offset && page.nextOffset! <= 1000 ? page.nextOffset : null,
  };
}

export const MUSICBRAINZ_BUSY = "MusicBrainz is busy. Try again in a moment.";

export function isBusyError(error: unknown): boolean {
  return String((error as { message?: unknown } | null)?.message ?? error).includes(MUSICBRAINZ_BUSY);
}

export function savedAgo(savedAt: string, now = Date.now()): string {
  const minutes = Math.max(0, Math.floor((now - Date.parse(savedAt)) / 60_000));
  const [count, unit] = minutes < 60 ? [minutes, "minute"]
    : minutes < 1440 ? [Math.floor(minutes / 60), "hour"] : [Math.floor(minutes / 1440), "day"];
  return count ? `Saved ${count} ${unit}${count === 1 ? "" : "s"} ago` : "Saved just now";
}

export function areaQualifier(area: ArtistArea): string {
  return [...new Set([area.type, area.parent, area.subdivisionCode, area.countryCode, area.disambiguation].filter(Boolean))].join(" · ");
}

export function placeEvidence(item: ArtistPlace, area: ArtistArea) {
  const exactBegin = item.matchedBegin && item.beginArea?.mbid === area.mbid;
  const exactAssociation = item.matchedAssociated && item.associatedArea?.mbid === area.mbid;
  const countryAssociation = item.matchedAssociated && isCountry(area)
    && Boolean(area.countryCode && area.countryCode.toUpperCase() === item.associatedCountryCode?.toUpperCase());
  return { exactBegin, exactAssociation, countryAssociation };
}

export function confirmsArtistPlace(item: ArtistPlace, area: ArtistArea, relationship: PlaceRelationship) {
  const { exactBegin, exactAssociation, countryAssociation } = placeEvidence(item, area);
  return (relationship !== "associated" && exactBegin)
    || (relationship !== "begin" && (exactAssociation || countryAssociation));
}

export function beginPlaceLabel(type?: string | null): string {
  if (type?.toLowerCase() === "person") return "Born in";
  if (type?.toLowerCase() === "group") return "Formed in";
  return "Began in";
}

export interface ArtistPlaceRow {
  item: ArtistPlace;
  matches: { area: ArtistArea; evidence: ReturnType<typeof placeEvidence> }[];
  genres: string[];
  member: boolean;
  plays: number | null;
}

export function artistPlaceRows(state: ArtistPlacesState, allowLibrary: boolean): ArtistPlaceRow[] {
  const rows = new Map<string, ArtistPlaceRow>();
  for (const place of state.places) {
    const local = allowLibrary ? new Set(place.library.items.map(item => item.artist.id)) : new Set<string>();
    const isMember = (id: string) => allowLibrary && (local.has(id) || Object.prototype.hasOwnProperty.call(place.members, id));
    const visible = new Map<string, ArtistPlace>();
    for (const item of place.catalog.items) {
      if (state.source === "all" || isMember(item.artist.id)) visible.set(item.artist.id, item);
    }
    if (allowLibrary) {
      for (const item of place.library.items) if (!visible.has(item.artist.id)) visible.set(item.artist.id, item);
    }

    for (const [id, item] of visible) {
      const evidence = placeEvidence(item, place.area);
      const member = isMember(id);
      const current = rows.get(id);
      if (current) {
        current.matches.push({ area: place.area, evidence });
        current.genres = [...new Set([...current.genres, ...(item.genres ?? [])])];
        current.member ||= member;
        if (member) current.plays ??= place.members[id] ?? null;
      } else {
        rows.set(id, { item, matches: [{ area: place.area, evidence }], genres: item.genres ?? [],
          member, plays: member ? place.members[id] ?? null : null });
      }
    }
  }
  return [...rows.values()].sort((a, b) => {
    const aListeners = state.popularity[a.item.artist.id] ?? -1;
    const bListeners = state.popularity[b.item.artist.id] ?? -1;
    return (state.sort === "popular" ? bListeners - aListeners : 0)
      || a.item.name.localeCompare(b.item.name) || a.item.artist.id.localeCompare(b.item.artist.id);
  });
}
