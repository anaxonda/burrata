import { artistCatalogKey } from "./artist-catalog";
import type { ArtistProvider, ArtistRef, ArtistSearchResult } from "./artist-types";

export interface FederatedArtistSuggestion extends ArtistSearchResult {
  /** Only explicit, verified Tier 1 relations may appear here. */
  verifiedLinks?: readonly ArtistRef[];
}

export type ArtistSuggestionLookup = (term: string, signal: AbortSignal) => Promise<readonly FederatedArtistSuggestion[]>;

export interface ArtistSuggestionSource {
  provider: ArtistProvider;
  /** Include the active account identity for account-bound sources. */
  scope: string;
  lookup: ArtistSuggestionLookup;
}

const providerLimit = 5;
const providerDeadlineMs = 1_500;
const ttlMs = 24 * 60 * 60 * 1_000;
const maxCacheEntries = 128;

function mergeArtistRefs(rows: readonly FederatedArtistSuggestion[]): ArtistRef[] | null {
  const refs = new Map<ArtistProvider, ArtistRef>();
  for (const row of rows) {
    for (const ref of [row.artist, ...(row.verifiedLinks ?? [])]) {
      const previous = refs.get(ref.provider);
      if (previous && previous.id !== ref.id) return null;
      refs.set(ref.provider, ref);
    }
  }
  return [...refs.values()];
}

/** Keep the primary ref and position of every already visible row. */
export function mergeArtistSuggestions(
  current: readonly FederatedArtistSuggestion[],
  incoming: readonly FederatedArtistSuggestion[],
): FederatedArtistSuggestion[] {
  const result = [...current];
  for (const row of incoming) {
    const rowKey = artistCatalogKey(row.artist);
    const rowRefs = mergeArtistRefs([row]);
    if (!rowRefs) continue;
    const rowKeys = new Set(rowRefs.map(artistCatalogKey));
    const matches = result.flatMap((existing, index) => {
      const keys = [existing.artist, ...(existing.verifiedLinks ?? [])].map(artistCatalogKey);
      return keys.some(key => rowKeys.has(key)) ? [index] : [];
    });
    const exact = result.findIndex(existing => artistCatalogKey(existing.artist) === rowKey);
    if (!matches.length) {
      result.push(row);
    } else if (matches.length === 1) {
      const index = matches[0]!;
      const existing = result[index]!;
      const refs = mergeArtistRefs([existing, row]);
      if (refs) {
        const primary = artistCatalogKey(existing.artist);
        result[index] = { ...existing, verifiedLinks: refs.filter(ref => artistCatalogKey(ref) !== primary) };
      } else if (exact < 0) {
        // A conflict is still a separate suggestion, without the conflicting relation.
        result.push({ ...row, verifiedLinks: [] });
      }
    } else if (exact < 0) {
      // Connecting multiple visible rows would move selection or hide a namesake.
      result.push({ ...row, verifiedLinks: [] });
    }
  }
  return result;
}

function withinDeadline(
  lookup: ArtistSuggestionLookup,
  term: string,
  navigation: AbortSignal,
): Promise<readonly FederatedArtistSuggestion[] | undefined> {
  if (navigation.aborted) return Promise.resolve(undefined);
  return new Promise(resolve => {
    const request = new AbortController();
    let finished = false;
    const finish = (rows?: readonly FederatedArtistSuggestion[]) => {
      if (finished) return;
      finished = true;
      clearTimeout(timer);
      navigation.removeEventListener("abort", cancel);
      resolve(rows);
    };
    const cancel = () => {
      finish();
      request.abort();
    };
    const timer = setTimeout(cancel, providerDeadlineMs);
    navigation.addEventListener("abort", cancel, { once: true });
    void Promise.resolve().then(() => {
      if (!request.signal.aborted) return lookup(term, request.signal);
    }).then(rows => finish(rows), () => finish());
  });
}

export function createArtistSuggestionSearch() {
  const cache = new Map<string, { expiresAt: number; rows: readonly FederatedArtistSuggestion[] }>();
  return async (
    term: string,
    sources: readonly ArtistSuggestionSource[],
    signal: AbortSignal,
    publish: (provider: ArtistProvider, rows: readonly FederatedArtistSuggestion[]) => void,
  ) => {
    const query = term.trim();
    if (!query || signal.aborted) return;
    await Promise.all(sources.map(async source => {
      const key = JSON.stringify([source.provider, source.scope, query.toLowerCase()]);
      const cached = cache.get(key);
      if (cached && cached.expiresAt > Date.now()) {
        publish(source.provider, cached.rows);
        return;
      }
      cache.delete(key);
      const response = await withinDeadline(source.lookup, query, signal);
      if (!response || signal.aborted) return;
      const rows = response.filter(row => row.artist.provider === source.provider).slice(0, providerLimit);
      if (cache.size >= maxCacheEntries) {
        const oldest = cache.keys().next().value;
        if (oldest !== undefined) cache.delete(oldest);
      }
      cache.set(key, { expiresAt: Date.now() + ttlMs, rows });
      publish(source.provider, rows);
    }));
  };
}
