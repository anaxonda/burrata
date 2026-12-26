import type { BiographyEntities } from "./artist-biography";
import { wikipediaUrl } from "./artist-sources";
import type { ArtistProfile } from "./artist-types";

type BiographyProfile = Pick<ArtistProfile, "biography" | "biographySource" | "biographyEntities" | "artist" | "sourceCoverage">;

/** True when the text has Discogs ID references ([a1], [r2], [m=3], [l4]) with no known name. */
export function hasUnresolvedDiscogsRefs(text: string, entities?: BiographyEntities | null): boolean {
  for (const match of text.matchAll(/\[([arml]|[rm]=)(\d+)\]/gi)) {
    if (!entities?.[`${match[1][0].toLowerCase()}${match[2]}`]) return true;
  }
  return false;
}

/** The Discogs artist id to resolve names for, or null when nothing is left to resolve. */
export function biographyResolutionId(profile: BiographyProfile | null | undefined): string | null {
  if (!profile?.biography || profile.biographySource?.trim().toLowerCase() !== "discogs") return null;
  if (!hasUnresolvedDiscogsRefs(profile.biography, profile.biographyEntities)) return null;
  if (profile.artist?.artist?.provider === "discogs") return profile.artist.artist.id;
  const url = profile.sourceCoverage?.find(coverage => coverage.provider === "discogs")?.sourceUrl;
  return url?.match(/^https:\/\/www\.discogs\.com\/artist\/(\d+)$/)?.[1] ?? null;
}

/** Merge newly resolved names over the names that shipped with the profile. */
export function mergeBiographyEntities(base?: BiographyEntities | null, extra?: BiographyEntities | null): BiographyEntities {
  return { ...(base ?? {}), ...(extra ?? {}) };
}

/**
 * Resolve missing names in the background. Resolves to null when the lookup
 * failed or `isCurrent` turned false (the user moved to another artist).
 */
export async function resolveBiographyEntities(
  discogsArtistId: string,
  lookup: (discogsArtistId: string) => Promise<BiographyEntities>,
  isCurrent: () => boolean,
): Promise<BiographyEntities | null> {
  try {
    const names = await lookup(discogsArtistId);
    return isCurrent() ? names : null;
  } catch {
    return null;
  }
}

/** The English article the shown Wikipedia biography was taken from, or null. */
export function biographyArticleUrl(profile: Pick<ArtistProfile, "biography" | "biographySource" | "biographies" | "links"> | null | undefined): string | null {
  if (!profile?.biography || profile.biographySource?.trim().toLowerCase() !== "wikipedia") return null;
  const url = wikipediaUrl(profile);
  return url?.startsWith("https://en.wikipedia.org/wiki/") ? url : null;
}
