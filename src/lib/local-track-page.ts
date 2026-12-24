import type { TrackSortAvailability } from "./track-sort-availability";
export const LOCAL_TRACK_PAGE_SIZE = 200;
/** A phone row record is about 5 KB of JSON: a smaller page opens a long list sooner and more rows load as it scrolls. */
export const PHONE_TRACK_PAGE_SIZE = 60;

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
  pageSize = LOCAL_TRACK_PAGE_SIZE,
): Promise<LocalTrackPageResult<T>> {
  const page = await dispatch({ ...options, limit: pageSize, offset });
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

/** A playlist's whole stored order, page by page: guests have no command that returns it at once. */
export async function readPlaylistPages<T>(
  dispatch: (args: Record<string, unknown>) => Promise<LocalTrackPage<T> | null>,
  collectionId: string,
  max = 10_000,
): Promise<T[]> {
  const options = { view: "collections", collectionId, sortField: "sourceOrder", direction: "asc" };
  const tracks: T[] = [];
  while (tracks.length < max) {
    const page = await requestLocalTrackPage(dispatch, options, tracks.length, () => true);
    if (page.kind !== "ready") throw new Error("The saved playlist could not be read.");
    tracks.push(...page.page.tracks);
    if (!page.page.tracks.length || tracks.length >= page.page.total) break;
  }
  return tracks.slice(0, max);
}
