import { releaseYear } from "./release-year";
import type { ArtistRef, ArtistReleaseRef } from "./artist-types";

/** The exact MusicBrainz release group an album belongs to, or null when the album carries no group identity. */
export function releaseGroupRef(release: ArtistReleaseRef): ArtistReleaseRef | null {
  if (release.release.provider !== "musicbrainz") return null;
  if (/\/release-group\//.test(release.sourceUrl)) return release;
  const id = release.releaseGroupId;
  if (!id || !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(id)) return null;
  return { ...release, release: { provider: "musicbrainz", id }, sourceUrl: `https://musicbrainz.org/release-group/${id}`, tracks: [] };
}

/** The MusicBrainz artist the edition request is made for: the first credited MusicBrainz artist. */
export function editionArtist(release: ArtistReleaseRef): ArtistRef | null {
  return release.credits.map(credit => credit.artist).find((artist): artist is ArtistRef => artist?.provider === "musicbrainz") ?? null;
}

const editionYear = (edition: ArtistReleaseRef) => Number(releaseYear(edition.releaseDate)) || edition.year || 9999;

/** Editions of the group except the one being shown, oldest first. */
export function otherEditions(current: ArtistReleaseRef, editions: readonly ArtistReleaseRef[]): ArtistReleaseRef[] {
  const seen = new Set<string>();
  return editions.filter(edition => {
    if (edition.release.provider === current.release.provider && edition.release.id === current.release.id) return false;
    if (/\/release-group\//.test(edition.sourceUrl) || seen.has(edition.release.id)) return false;
    seen.add(edition.release.id);
    return true;
  }).sort((a, b) => editionYear(a) - editionYear(b));
}

/** "2009 · CD · Parlophone · GB": year, format, then source detail. */
export function editionLabel(edition: ArtistReleaseRef): string {
  return [releaseYear(edition.releaseDate) || edition.year, edition.format, edition.label, edition.country, edition.trackCount ? `${edition.trackCount} tracks` : null]
    .filter(part => part !== null && part !== undefined && part !== "").join(" · ") || edition.title;
}
