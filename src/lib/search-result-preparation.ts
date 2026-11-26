import type { Track } from "./types";

/** Mirrors search_result_preparation::MAX_PREPARED_RESULTS in the backend. */
export const MAX_PREPARED_SEARCH_RESULTS = 5;

const MUSICBRAINZ_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/**
 * The top visible MusicBrainz recordings to pre-resolve, in display order.
 * The backend re-checks eligibility and the background-preparation setting.
 */
export function searchResultsToPrepare(rows: { track?: Track | null }[]): Track[] {
  const seen = new Set<string>();
  const out: Track[] = [];
  for (const row of rows) {
    const track = row.track;
    if (!track || track.provider !== "musicbrainz" || !MUSICBRAINZ_ID.test(track.providerId ?? "")) continue;
    if (track.localPath || seen.has(track.id)) continue;
    seen.add(track.id);
    out.push(track);
    if (out.length >= MAX_PREPARED_SEARCH_RESULTS) break;
  }
  return out;
}
