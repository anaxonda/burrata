// "Popular albums" of By place: what was first released in a chosen period, ranked by listeners today (get_period_popularity).
import type { ArtistReleaseRef } from "./artist-types";

export type PopularType = "album" | "ep" | "single" | "all";
export interface PopularFilters {
  fromYear: number; toYear: number; /** "" is worldwide. */ countryCode: string; genre: string; type: PopularType; compilations: boolean;
}
export interface PopularAlbum {
  rank: number; releaseGroupMbid: string; title: string; artist: string; artistMbid?: string | null; firstReleased: string; type: string; listeners: number;
}
export interface PopularPage { items: PopularAlbum[]; nextOffset?: number | null; asOf: string; leftOut: number; incomplete: boolean }
export interface PopularState {
  filters: PopularFilters;
  /** The list shown, with the filters that made it: it stays while another is looked up. */
  result?: PopularPage & { filters: PopularFilters };
}

export const POPULAR_PAGE = 50;
export const POPULAR_ROWS = 500;
export const FIRST_YEAR = 1850;
export const POPULAR_DECADES = [2020, 2010, 2000, 1990, 1980, 1970, 1960, 1950] as const;
export const POPULAR_TYPES: { id: PopularType; label: string }[] = [
  { id: "album", label: "Albums" }, { id: "ep", label: "EPs" }, { id: "single", label: "Singles" }, { id: "all", label: "All" },
];

/** No period reaches past this year, neither in the fields nor in what is asked for. */
export const thisYear = () => new Date().getFullYear();

export function defaultPopularFilters(countryCode = ""): PopularFilters {
  return { fromYear: 2020, toYear: 2029, countryCode, genre: "", type: "album", compilations: false };
}

/** The years of a period chip: a decade's first year, or "earlier" for everything before 1950. */
export function periodYears(id: string): Pick<PopularFilters, "fromYear" | "toYear"> {
  return id === "earlier" ? { fromYear: FIRST_YEAR, toYear: 1949 } : { fromYear: Number(id), toYear: Number(id) + 9 };
}

export function periodId({ fromYear, toYear }: PopularFilters): string {
  if (fromYear === FIRST_YEAR && toYear === 1949) return "earlier";
  return (toYear === fromYear + 9 || toYear === thisYear() && fromYear + 9 > toYear) && (POPULAR_DECADES as readonly number[]).includes(fromYear) ? String(fromYear) : "";
}

export function periodLabel(filters: PopularFilters): string {
  const id = periodId(filters);
  if (id === "earlier") return "Before 1950";
  if (id) return `${id}s`;
  return filters.fromYear === filters.toYear ? String(filters.fromYear) : `${filters.fromYear}–${filters.toYear}`;
}

export const popularKey = (filters: PopularFilters) => JSON.stringify(filters);

export function popularArgs(filters: PopularFilters, offset: number): Record<string, unknown> {
  return {
    fromYear: filters.fromYear, toYear: Math.min(filters.toYear, thisYear()), type: filters.type, includeCompilations: filters.compilations,
    ...(filters.countryCode ? { countryCode: filters.countryCode } : {}), ...(filters.genre ? { genre: filters.genre } : {}),
    offset, limit: POPULAR_PAGE,
  };
}

/** Pages can overlap: each release group is listed once. */
export function mergePopular(previous: readonly PopularAlbum[], next: readonly PopularAlbum[]): PopularAlbum[] {
  const rows = new Map(previous.map(item => [item.releaseGroupMbid, item]));
  for (const item of next) if (!rows.has(item.releaseGroupMbid)) rows.set(item.releaseGroupMbid, item);
  return [...rows.values()].slice(0, POPULAR_ROWS);
}

/** The same release-group reference the other album rows open, play and save. */
export function popularRelease(item: PopularAlbum): ArtistReleaseRef {
  const id = item.releaseGroupMbid, sourceUrl = `https://musicbrainz.org/release-group/${id}`;
  return {
    release: { provider: "musicbrainz", id }, releaseGroupId: id, sourceUrl, title: item.title, releaseDate: item.firstReleased,
    year: Number(item.firstReleased.slice(0, 4)) || null, primaryType: item.type, tracks: [],
    credits: [{ name: item.artist, role: "", joinPhrase: "", sourceUrl: item.artistMbid ? `https://musicbrainz.org/artist/${item.artistMbid}` : sourceUrl,
      artist: item.artistMbid ? { provider: "musicbrainz", id: item.artistMbid } : null }],
  };
}
