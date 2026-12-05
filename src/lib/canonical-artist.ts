import type { ArtistRef } from "./artist-types";

const key = (artist: ArtistRef) => `${artist.provider}:${artist.id}`;

export type CanonicalArtist = { artist: ArtistRef; linked: ArtistRef[] };

/**
 * Resolve an opened artist identity to its canonical page identity.
 *
 * `proven` must only contain identities that the backend already proved linked
 * (MusicBrainz URL relations / verified crosswalk cache), never name matches.
 * When exactly one distinct MusicBrainz identity is proven, that ID is the page
 * key and the entry identity joins the linked set. Zero or several MusicBrainz
 * candidates keep the entry identity, so same-name artists are never merged.
 */
export function canonicalArtist(entry: ArtistRef, proven: readonly ArtistRef[]): CanonicalArtist {
  const musicbrainz = entry.provider === "musicbrainz"
    ? [entry]
    : [...new Map(proven.filter(ref => ref.provider === "musicbrainz").map(ref => [key(ref), ref])).values()];
  const canonical = musicbrainz.length === 1 ? musicbrainz[0]! : entry;
  const linked = new Map<string, ArtistRef>();
  for (const ref of [entry, ...proven]) if (key(ref) !== key(canonical)) linked.set(key(ref), ref);
  return { artist: canonical, linked: [...linked.values()] };
}

/** Same canonical page: identical identity, or the identity is in the proven linked set. */
export function sameArtistPage(page: ArtistRef | null | undefined, linkedToPage: readonly ArtistRef[], target: ArtistRef): boolean {
  return Boolean(page) && (key(page!) === key(target) || linkedToPage.some(ref => key(ref) === key(target)));
}

type ArtistRouteLike = { view: string; artistRef: ArtistRef | null; artistProviderOnly?: boolean; artistSection?: string };

/**
 * Drop the newest back entry when it is the same artist page (and section) as
 * the canonical page that just replaced the current route, so hopping between
 * linked identities does not stack duplicate history entries.
 */
export function dropDuplicateArtistRoute<T extends ArtistRouteLike>(back: readonly T[], canonical: ArtistRef, section: string): T[] {
  const last = back[back.length - 1];
  if (last && last.view === "artist" && !last.artistProviderOnly && last.artistRef
    && key(last.artistRef) === key(canonical) && (last.artistSection ?? "overview") === section) return back.slice(0, -1);
  return [...back];
}
