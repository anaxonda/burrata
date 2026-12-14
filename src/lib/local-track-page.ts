import type { TrackSortAvailability } from "./track-sort-availability";
export const LOCAL_TRACK_PAGE_SIZE = 200;
/** The first page is small so rows appear quickly on a slow WebView; later pages use the full size. */
export const LOCAL_TRACK_FIRST_PAGE_SIZE = 50;

export interface LocalTrackPage<T> {
  tracks: T[];
  total: number;
  sortPending?: boolean;
  sortAvailability?: TrackSortAvailability | null;
  sortAvailabilityPending?: boolean;
}

export type LocalTrackPageResult<T> =
  | { kind: "stale" }
  | { kind: "invalid" }
  | { kind: "sortPending"; page: LocalTrackPage<T> }
  | { kind: "ready"; page: LocalTrackPage<T> };

/** Dispatches the full library page and rejects replies from an older query generation. */
export async function requestLocalTrackPage<T>(
  dispatch: (args: Record<string, unknown>) => Promise<LocalTrackPage<T> | null>,
  options: Record<string, unknown>,
  offset: number,
  isCurrent: () => boolean,
): Promise<LocalTrackPageResult<T>> {
  const page = await dispatch({ ...options, limit: offset === 0 ? LOCAL_TRACK_FIRST_PAGE_SIZE : LOCAL_TRACK_PAGE_SIZE, offset });
  if (!isCurrent()) return { kind: "stale" };
  if (!page || !Array.isArray(page.tracks)) return { kind: "invalid" };
  if (page.sortPending === true) return { kind: "sortPending", page };
  return { kind: "ready", page };
}

export type AppliedLocalTrackPage<T> =
  | { kind: "sortPending"; tracks: T[]; total: number; loadMoreDisabled: true }
  | { kind: "ready"; tracks: T[]; total: number; loadMoreDisabled: false };

/** A pending sort response intentionally leaves the prior rows and total in place. */
export function applyLocalTrackPage<T>(
  currentTracks: T[],
  currentTotal: number,
  page: LocalTrackPage<T> | null,
  append: boolean,
): AppliedLocalTrackPage<T> {
  if (page?.sortPending === true) {
    return { kind: "sortPending", tracks: currentTracks, total: currentTotal, loadMoreDisabled: true };
  }
  if (!page || !Array.isArray(page.tracks)) {
    return { kind: "ready", tracks: currentTracks, total: currentTotal, loadMoreDisabled: false };
  }
  return {
    kind: "ready",
    tracks: append ? [...currentTracks, ...page.tracks] : page.tracks,
    total: page.total,
    loadMoreDisabled: false,
  };
}

/**
 * A text query on the plain Library view goes through the shared `search_library` tool: ranked, paged, and
 * the same tool the MCP and CLI use, on every platform. Any other sort or filter keeps the exact paged list.
 */
export function usesLibrarySearch(args: Record<string, unknown>): boolean {
  const text = typeof args.query === "string" ? args.query.trim() : "";
  const plain = (value: unknown, ...neutral: unknown[]) => value === undefined || value === null || value === "" || neutral.includes(value);
  return args.view === "library" && text !== "" && args.collectionId == null
    && plain(args.sortField, "sourceOrder") && plain(args.direction, "asc")
    && plain(args.minDurationSeconds) && plain(args.maxDurationSeconds)
    && plain(args.availability, "all") && plain(args.provider, "all")
    && plain(args.addedFrom) && args.hasNote !== true;
}

export async function dispatchLocalTrackPage<T>(
  call: <R>(command: string, args: Record<string, unknown>) => Promise<R>,
  args: Record<string, unknown>,
): Promise<LocalTrackPage<T>> {
  if (!usesLibrarySearch(args)) return call<LocalTrackPage<T>>("list_tracks_page", args);
  const page = await call<{ items: T[]; total: number }>("search_library", { query: String(args.query).trim(), limit: Math.min(100, Number(args.limit) || 100), offset: args.offset });
  return { tracks: page.items, total: page.total, sortAvailabilityPending: false, sortAvailability: null };
}
