import type { ArtistSearchResult } from "./artist-types";
import { canonicalMusicBrainzId, type WorkBrowserSnapshot } from "./composed-works";

export type ComposerChoice = { mbid: string; name: string; description: string };

export type WorksDiscoveryState = {
  draft: string;
  submitted: string;
  results: ComposerChoice[] | null;
  error: boolean;
  composer: ComposerChoice | null;
  browser: WorkBrowserSnapshot | null;
  scroll: number;
  evicted?: boolean;
};

export const MAX_WORKS_QUERY = 120;

export function worksDraft(value: string) {
  return Array.from(value).slice(0, MAX_WORKS_QUERY).join("");
}

export function initialWorksDiscovery(draft: string): WorksDiscoveryState {
  return { draft: worksDraft(draft), submitted: "", results: null, error: false, composer: null, browser: null, scroll: 0 };
}

export function stripWorksResults(state: WorksDiscoveryState): WorksDiscoveryState {
  return { ...state, results: null, browser: null, scroll: 0,
    evicted: Boolean(state.results || state.browser || state.evicted) };
}

export function workDiscoverySnapshotRows(state: WorksDiscoveryState): number {
  const browser = state.browser;
  return (state.results?.length ?? 0) + (browser?.works.length ?? 0) +
    (browser?.recordings.length ?? 0) + (browser?.detail?.parts.length ?? 0) + (browser?.history.length ?? 0);
}

export function publicComposerChoices(rows: readonly ArtistSearchResult[]): ComposerChoice[] {
  const seen = new Set<string>();
  return rows.slice(0, 5).flatMap(row => {
    const mbid = row.artist.provider === "musicbrainz" ? canonicalMusicBrainzId(row.artist.id) : null;
    if (!mbid || seen.has(mbid) || !row.name.trim()) return [];
    seen.add(mbid);
    return [{ mbid, name: row.name, description: [row.disambiguation, row.country, row.beginDate].filter(Boolean).join(" · ") }];
  });
}
