import type { ArtistSearchResult } from "./artist-types";
import { classicalTextMatches, type ClassicalLibrarySnapshot } from "./classical-library";
import { canonicalMusicBrainzId, type WorkBrowserSnapshot } from "./composed-works";

export type WorksSource = "library" | "musicbrainz";
export type ComposerChoice = { mbid: string; name: string; description: string };
export type SavedWorkChoice = {
  composerKey: string;
  workKey: string;
  composer: string;
  title: string;
  catalogue: string | null;
  recordings: number;
};

export type WorksResults =
  | { source: "library"; items: SavedWorkChoice[]; more: boolean; partialLibrary: boolean }
  | { source: "musicbrainz"; items: ComposerChoice[] };

export type WorksDiscoveryState = {
  draft: string;
  source: WorksSource;
  submitted: string;
  results: WorksResults | null;
  visible: number;
  error: boolean;
  composer: ComposerChoice | null;
  browser: WorkBrowserSnapshot | null;
  scroll: number;
  evicted?: boolean;
};

export const MAX_WORKS_QUERY = 120;
export const WORKS_DISPLAY_PAGE = 24;

export function worksDraft(value: string) {
  return Array.from(value).slice(0, MAX_WORKS_QUERY).join("");
}

export function initialWorksDiscovery(draft: string, libraryAllowed: boolean): WorksDiscoveryState {
  return {
    draft: worksDraft(draft), source: libraryAllowed ? "library" : "musicbrainz", submitted: "",
    results: null, visible: WORKS_DISPLAY_PAGE, error: false, composer: null, browser: null, scroll: 0,
  };
}

export function stripWorksResults(state: WorksDiscoveryState): WorksDiscoveryState {
  return { ...state, results: null, browser: null, visible: WORKS_DISPLAY_PAGE, scroll: 0,
    evicted: Boolean(state.results || state.browser || state.evicted) };
}

export function workDiscoverySnapshotRows(state: WorksDiscoveryState): number {
  const browser = state.browser;
  return (state.results?.items.length ?? 0) + (browser?.works.length ?? 0) +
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

export function savedWorkChoices(snapshot: ClassicalLibrarySnapshot, query: string): WorksResults {
  const items: SavedWorkChoice[] = [];
  const maxRows = 240;
  for (const composer of snapshot.index.composers) {
    for (const work of composer.works) {
      if (!classicalTextMatches(query, composer.name, ...composer.aliases, work.title, work.catalogue,
        work.form, work.musicalKey, ...work.movements.map(movement => movement.title))) continue;
      if (items.length === maxRows) return { source: "library", items, more: true, partialLibrary: snapshot.truncated };
      items.push({ composerKey: composer.key, workKey: work.key, composer: composer.name, title: work.title,
        catalogue: work.catalogue, recordings: work.recordings.length });
    }
  }
  return { source: "library", items, more: false, partialLibrary: snapshot.truncated };
}
