import type { ArtistReleaseRef } from "./artist-types";
import type { Track } from "./types";
import { completeLibraryAlbumTrackCount } from "./library";

const text = (value: string | null | undefined) => (value ?? "").normalize("NFC").trim().replace(/\s+/g, " ").toLocaleLowerCase();

/** A candidate gate only. It does not establish identity. */
export function possibleReleaseEdition(a: ArtistReleaseRef, b: ArtistReleaseRef): boolean {
  const type = text(a.primaryType);
  if (a.release.provider === b.release.provider || !text(a.title) || text(a.title) !== text(b.title)
    || !["album", "single", "ep"].includes(type) || type !== text(b.primaryType)
    || (a.trackCount != null && b.trackCount != null && a.trackCount !== b.trackCount)
    || (a.trackCount != null && a.trackCount < 2) || (b.trackCount != null && b.trackCount < 2)) return false;
  // Require one unambiguous primary artist on both releases. Joint credits
  // cannot be reduced to a shared participant, even on linked artist pages.
  if (a.credits.length !== 1 || b.credits.length !== 1) return false;
  const left = a.credits[0], right = b.credits[0];
  return !!text(left.name) && text(left.name) === text(right.name)
    && !left.joinPhrase?.trim() && !right.joinPhrase?.trim()
    && ["artist", "artist credit"].includes(text(left.role)) && ["artist", "artist credit"].includes(text(right.role));
}

/** Complete, ordered track lists corroborate an edition, never title alone. */
export function sameReleaseEdition(a: ArtistReleaseRef, left: readonly Track[], b: ArtistReleaseRef, right: readonly Track[]): boolean {
  if (!possibleReleaseEdition(a, b) || left.length < 2 || left.length !== right.length
    || completeLibraryAlbumTrackCount([...left], a.trackCount) !== left.length
    || completeLibraryAlbumTrackCount([...right], b.trackCount) !== right.length) return false;
  return left.every((track, index) => {
    const other = right[index];
    const duration = track.durationSeconds, otherDuration = other.durationSeconds;
    return !!text(track.artist) && text(track.artist) === text(other.artist)
      && !!text(track.title) && text(track.title) === text(other.title)
      && text(track.version) === text(other.version)
      && (track.discNumber ?? 1) === (other.discNumber ?? 1)
      && (track.trackNumber ?? index + 1) === (other.trackNumber ?? index + 1)
      && typeof duration === "number" && Number.isFinite(duration) && duration > 0
      && typeof otherDuration === "number" && Number.isFinite(otherDuration) && otherDuration > 0
      && Math.abs(duration - otherDuration) <= 2;
  });
}
