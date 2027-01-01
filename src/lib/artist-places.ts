import type { ArtistRef } from "./artist-types";

export const PLACE_PAGE = 25;
export const PLACE_ROWS = 100;
export const PLACE_QUERY_LIMIT = 100;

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
  matchedBegin: boolean;
  matchedAssociated: boolean;
}

export type PlaceRelationship = "any" | "begin" | "associated";
export type PlaceSource = "all" | "library";
export type PlaceSort = "name" | "popular";

export interface PlacePage<T> {
  items: T[];
  nextOffset: number | null;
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
}
export interface ArtistPlacesEntry {
  draft?: string;
  source?: PlaceSource;
}
export interface ArtistPlacesState {
  draft: string;
  query: string;
  choices: LoadedPlaces<ArtistArea>;
  area: ArtistArea | null;
  source: PlaceSource;
  relationship: PlaceRelationship;
  sort: PlaceSort;
  catalog: LoadedPlaces<ArtistPlace>;
  library: LoadedPlaces<ArtistPlace>;
  members: Record<string, number | null>;
  pendingMembership: string[];
  membershipFailed: boolean;
  popularity: Record<string, number | null>;
  popularityFailed: boolean;
  scroll: number;
  evicted?: boolean;
}

export function emptyPlacePage<T>(): LoadedPlaces<T> {
  return { items: [] };
}

export function initialArtistPlaces(entry: ArtistPlacesEntry = {}, allowLibrary = false): ArtistPlacesState {
  return {
    draft: Array.from(entry.draft ?? "").slice(0, PLACE_QUERY_LIMIT).join(""),
    query: "", choices: emptyPlacePage(), area: null, source: allowLibrary ? entry.source ?? "all" : "all",
    relationship: "any", sort: "name", catalog: emptyPlacePage(), library: emptyPlacePage(),
    members: {}, pendingMembership: [], membershipFailed: false,
    popularity: {}, popularityFailed: false, scroll: 0,
  };
}

export function stripArtistPlaces(state: ArtistPlacesState): ArtistPlacesState {
  return {
    ...state, choices: emptyPlacePage(), catalog: emptyPlacePage(), library: emptyPlacePage(),
    members: {}, pendingMembership: [], membershipFailed: false,
    popularity: {}, popularityFailed: false,
    evicted: Boolean(state.query || state.area),
  };
}

export function artistPlacesSnapshotRows(state: ArtistPlacesState): number {
  return state.choices.items.length + state.catalog.items.length + state.library.items.length;
}

export function placePage<T>(previous: LoadedPlaces<T>, page: PlacePage<T>, id: (item: T) => string, offset: number): LoadedPlaces<T> {
  const items = new Map(previous.items.map(item => [id(item), item]));
  for (const item of page.items) {
    if (items.size === PLACE_ROWS) break;
    items.set(id(item), item);
  }
  return {
    items: [...items.values()],
    nextOffset: items.size < PLACE_ROWS && Number.isSafeInteger(page.nextOffset)
      && page.nextOffset! > offset && page.nextOffset! <= 1000 ? page.nextOffset : null,
  };
}

export function areaQualifier(area: ArtistArea): string {
  return [...new Set([area.type, area.parent, area.subdivisionCode, area.countryCode, area.disambiguation].filter(Boolean))].join(" · ");
}

export function placeEvidence(item: ArtistPlace, area: ArtistArea) {
  const exactBegin = item.matchedBegin && item.beginArea?.mbid === area.mbid;
  const exactAssociation = item.matchedAssociated && item.associatedArea?.mbid === area.mbid;
  const countryAssociation = item.matchedAssociated && area.type?.toLowerCase() === "country"
    && Boolean(area.countryCode && area.countryCode === item.associatedCountryCode);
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

export function artistPlaceRows(state: ArtistPlacesState, allowLibrary: boolean): ArtistPlace[] {
  const rows = new Map<string, ArtistPlace>();
  if (state.source === "all") {
    for (const item of state.catalog.items) rows.set(item.artist.id, item);
  }
  if (allowLibrary) {
    for (const item of state.library.items) {
      if (!rows.has(item.artist.id)) rows.set(item.artist.id, item);
    }
    if (state.source === "library") {
      for (const item of state.catalog.items) {
        if (!rows.has(item.artist.id) && Object.prototype.hasOwnProperty.call(state.members, item.artist.id)) rows.set(item.artist.id, item);
      }
    }
  }
  return [...rows.values()].sort((a, b) => {
    const aListeners = state.popularity[a.artist.id] ?? -1;
    const bListeners = state.popularity[b.artist.id] ?? -1;
    return (state.sort === "popular" ? bListeners - aListeners : 0)
      || a.name.localeCompare(b.name) || a.artist.id.localeCompare(b.artist.id);
  });
}
