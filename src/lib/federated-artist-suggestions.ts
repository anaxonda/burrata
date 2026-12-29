import { artistCatalogKey } from "./artist-catalog";
import type { ArtistRef, ArtistSearchResult } from "./artist-types";
import { publicSuggestionProvider } from "./guest-search";
import type { GuestSwitches } from "./my-permissions";

type SuggestionRef = ArtistRef | { provider: "deezer"; id: string };
type SuggestionProvider = SuggestionRef["provider"];

export interface FederatedArtistSuggestion extends Omit<ArtistSearchResult, "artist"> {
  artist: SuggestionRef;
  /** Only explicit, verified Tier 1 relations may appear here. */
  verifiedLinks?: readonly ArtistRef[];
}

export type ArtistSuggestionLookup = (term: string, signal: AbortSignal) => Promise<readonly FederatedArtistSuggestion[]>;

export interface ArtistSuggestionSource {
  provider: SuggestionProvider;
  /** Include the active account identity for account-bound sources. */
  scope: string | null;
  lookup: ArtistSuggestionLookup;
}

const providerLimit = 5;
const providerDeadlineMs = 1_500;
const ttlMs = 24 * 60 * 60 * 1_000;
const maxCacheEntries = 128;

function mergeArtistRefs(rows: readonly FederatedArtistSuggestion[]): SuggestionRef[] | null {
  const refs = new Map<SuggestionProvider, SuggestionRef>();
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
        result[index] = { ...existing, verifiedLinks: refs.filter((ref): ref is ArtistRef => ref.provider !== "deezer" && artistCatalogKey(ref) !== primary) };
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
    try {
      void lookup(term, request.signal).then(rows => finish(rows), () => finish());
    } catch { finish(); }
  });
}

export function createArtistSuggestionSearch() {
  let retryMusicBrainzAt = 0;
  let musicBrainzBusy = false;
  // A cancelled remote read can outlive the UI deadline. Hold its slot until it settles.
  function musicBrainzLookup(lookup: ArtistSuggestionLookup): ArtistSuggestionLookup {
    return async (term, signal) => {
      musicBrainzBusy = true;
      try { return await lookup(term, signal); }
      finally { musicBrainzBusy = false; }
    };
  }
  const cache = new Map<string, { expiresAt: number; rows: readonly FederatedArtistSuggestion[] }>();
  return async (
    term: string,
    sources: readonly ArtistSuggestionSource[],
    signal: AbortSignal,
    publish: (provider: SuggestionProvider, rows: readonly FederatedArtistSuggestion[]) => void,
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
      const musicBrainz = source.provider === "musicbrainz";
      if (musicBrainz && (musicBrainzBusy || Date.now() < retryMusicBrainzAt)) return;
      const response = await withinDeadline(musicBrainz ? musicBrainzLookup(source.lookup) : source.lookup, query, signal);
      if (!response && musicBrainz) retryMusicBrainzAt = Date.now() + 15_000;
      if (signal.aborted || !response) return;
      const rows = response.filter(row => row.artist.provider === source.provider).slice(0, providerLimit);
      if (source.scope === null) return publish(source.provider, rows);
      if (cache.size >= maxCacheEntries) {
        const oldest = cache.keys().next().value;
        if (oldest !== undefined) cache.delete(oldest);
      }
      cache.set(key, { expiresAt: Date.now() + ttlMs, rows });
      publish(source.provider, rows);
    }));
  };
}

// Guests cannot read the host's account identity or cancel remote reads. Leave
// account results uncached and let the shared deadline discard late replies.
export function createGuestArtistSuggestions(
  call: <T>(command: string, args: Record<string, unknown>, signal: AbortSignal) => Promise<T>,
  sources: () => readonly { id: string; enabled?: boolean }[],
  permissions: () => GuestSwitches | "party" | null | undefined,
) {
  const run = createArtistSuggestionSearch();
  return async (query: string, signal: AbortSignal, publish: (rows: readonly FederatedArtistSuggestion[]) => void) => {
    const perms = permissions();
    if (!perms) return;
    const providers: SuggestionProvider[] = perms === "party" || perms.searchOnline
      ? sources().filter(source => source.enabled !== false).map(source => source.id).filter(publicSuggestionProvider)
      : [];
    if (perms !== "party" && perms.spotify && perms.spotify !== "off") providers.push("spotify");
    // Use the guest transport's limited slots for the other catalogs first.
    providers.sort((a, b) => Number(a === "musicbrainz") - Number(b === "musicbrainz"));
    await run(query, providers.map(provider => ({
      provider, scope: provider === "spotify" ? null : "public",
      lookup: (term, signal) => call<FederatedArtistSuggestion[]>("catalog_artist_suggestions", { provider, query: term }, signal),
    })), signal, (_, rows) => publish(rows));
  };
}
