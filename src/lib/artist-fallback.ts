import type { ArtistSearchResult } from "./artist-types";
import { normalizeArtistLookup } from "./album-navigation";

/** MusicBrainz search score at or above which an exact-name hit counts as confident. */
export const STRONG_ARTIST_SCORE = 95;

/** The only strong exact-name MusicBrainz artist match, or null when none or several qualify. */
export function soleExactArtistMatch(results: readonly ArtistSearchResult[] | null | undefined, name: string): ArtistSearchResult | null {
  const wanted = normalizeArtistLookup(name);
  if (!wanted) return null;
  const strong = (results ?? []).filter(result => result.artist.provider === "musicbrainz"
    && normalizeArtistLookup(result.name) === wanted
    && typeof result.score === "number" && result.score >= STRONG_ARTIST_SCORE);
  return strong.length === 1 ? strong[0] : null;
}

/**
 * Whether to show the quiet "Spotify link unavailable · Retry" note. Only when a Spotify ref was
 * expected, the lookup definitively failed after its final attempt (not pending, not "no such
 * artist"), and no Spotify link has resolved on the page.
 */
export function showSpotifyLinkNote(state: { expected: boolean; pending: boolean; failedTransiently: boolean; linkResolved: boolean }): boolean {
  return state.expected && !state.pending && state.failedTransiently && !state.linkResolved;
}
