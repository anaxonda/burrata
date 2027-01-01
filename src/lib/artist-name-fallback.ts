import type { ArtistProvider, ArtistRef, ArtistSearchResult } from "./artist-types";
import { normalizeArtistLookup } from "./album-navigation";

/**
 * Name-only artist pages (a radio song that never resolved to a catalog id): find the catalog artist by verified exact name.
 * A provider's candidate is accepted when it is the only exact normalised name match, or, among several homonyms, when
 * exactly one of them carries the song title. Nothing is guessed: no accepted candidate means the page stays name-only.
 */
export const NAME_FALLBACK_PROVIDERS: readonly ArtistProvider[] = ["musicbrainz", "youtube-music", "monochrome", "discogs"];

export interface NameFallbackDeps {
  providers?: readonly ArtistProvider[];
  requireCorroboration?: boolean;
  /** Use the official roster for homonyms, independent of typing suggestions. */
  musicbrainz: (name: string) => Promise<readonly ArtistSearchResult[]>;
  /** Catalog artist search for one provider (exact-name filtering happens here, not in the lookup). */
  suggest: (provider: ArtistProvider, name: string, signal: AbortSignal) => Promise<readonly ArtistSearchResult[]>;
  /** Titles of the artist's top songs/albums, used only to tell homonyms apart. */
  titles: (artist: ArtistRef, signal: AbortSignal) => Promise<readonly string[]>;
}

export type NameFallbackResult =
  | { status: "resolved"; artist: ArtistRef; linked: ArtistRef[]; name: string }
  | { status: "ambiguous" | "none" };

const norm = (value: string) => normalizeArtistLookup(value);

export async function resolveNameOnlyArtist(name: string, songTitle: string | null | undefined, deps: NameFallbackDeps, signal: AbortSignal): Promise<NameFallbackResult> {
  const wanted = norm(name);
  if (!wanted) return { status: "none" };
  const title = songTitle ? norm(songTitle) : "";
  const providers = deps.providers ?? NAME_FALLBACK_PROVIDERS;
  const accepted = await Promise.all(providers.map(async provider => {
    const lookup = provider === "musicbrainz" ? deps.musicbrainz(name) : deps.suggest(provider, name, signal);
    const rows = await lookup.catch(() => [] as readonly ArtistSearchResult[]);
    const exact = new Map<string, ArtistSearchResult>();
    for (const row of rows) if (row.artist.provider === provider && norm(row.name) === wanted) exact.set(row.artist.id, row);
    const candidates = [...exact.values()];
    if (!candidates.length) return null;
    const carries = async (row: ArtistSearchResult) => Boolean(title) && (await deps.titles(row.artist, signal).catch(() => [])).some(item => norm(item) === title);
    if (candidates.length === 1) return { provider, row: candidates[0]!, corroborated: await carries(candidates[0]!) };
    const matching: ArtistSearchResult[] = [];
    for (const row of candidates) if (await carries(row)) matching.push(row);
    return matching.length === 1 ? { provider, row: matching[0]!, corroborated: true } : { provider, ambiguous: true as const };
  }));
  if (signal.aborted) return { status: "none" };
  const found = accepted.filter((item): item is { provider: ArtistProvider; row: ArtistSearchResult; corroborated: boolean } => Boolean(item && "row" in item && item.row));
  if (!found.length) return { status: accepted.some(item => item && "ambiguous" in item) ? "ambiguous" : "none" };
  // Several providers each offering a lone, unverified name match could be different people: trust only the corroborated ones.
  const trusted = (found.length === 1 && !deps.requireCorroboration ? found : found.filter(item => item.corroborated)).sort((a, b) => Number(b.corroborated) - Number(a.corroborated));
  if (!trusted.length) return { status: "ambiguous" };
  const [primary, ...rest] = trusted;
  return { status: "resolved", artist: primary!.row.artist, linked: rest.map(item => item.row.artist), name: primary!.row.name };
}
