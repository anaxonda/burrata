import type { ArtistCredit, ArtistRef, ArtistReleaseRef } from "./artist-types";
import type { Track } from "./types";
import { completeLibraryAlbumTrackCount } from "./library";
import { accentFoldMatchingText, canonicalMatchingText, compareArtistNames, compareRecordingTitles, type MatchingTextAgreement } from "./matching-text";
import { normalizeRecordingIsrc } from "./recording-information";

type Credit = Pick<ArtistCredit, "name" | "artist" | "role" | "joinPhrase">;

const primaryRoles = new Set(["artist", "artist credit", "main artist"]);
const guestRoles = new Set(["featured", "featured artist", "featuring", "guest"]);
const artistProviders = new Set(["musicbrainz", "discogs", "monochrome", "spotify", "youtube-music"]);
const guestJoin = /^(?:feat(?:uring)?|ft)\.?$/;
const mbid = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i;

function agrees(result: MatchingTextAgreement): boolean {
  return result === "canonical" || result === "accent-folded";
}

function object(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" ? value as Record<string, unknown> : {};
}

function creditRole(value: string): string {
  const role = canonicalMatchingText(value);
  if (primaryRoles.has(role)) return "artist";
  if (guestRoles.has(role)) return "guest";
  return role;
}

function rolesForCredits(credits: readonly Credit[]): string[] {
  return credits.map((credit, index) => {
    const role = creditRole(credit.role);
    const previousJoin = canonicalMatchingText(credits[index - 1]?.joinPhrase);
    return role === "artist" && guestJoin.test(previousJoin) ? "guest" : role;
  });
}

function danglingJoin(credits: readonly Credit[]): boolean {
  return !!canonicalMatchingText(credits[credits.length - 1]?.joinPhrase);
}

function compareCredit(a: Credit, b: Credit): boolean {
  if (!canonicalMatchingText(a.name) || !canonicalMatchingText(b.name)) return false;
  if (a.artist && b.artist && a.artist.provider === b.artist.provider) {
    return a.artist.provider === "musicbrainz"
      ? a.artist.id.toLowerCase() === b.artist.id.toLowerCase()
      : a.artist.id === b.artist.id;
  }
  return agrees(compareArtistNames(a.name, b.name));
}

function sameCredits(left: readonly Credit[], right: readonly Credit[]): boolean {
  if (!left.length || left.length !== right.length || danglingJoin(left) || danglingJoin(right)) return false;
  const leftRoles = rolesForCredits(left), rightRoles = rolesForCredits(right);
  const matched = new Set<number>();
  for (const [index, credit] of left.entries()) {
    const matches = right.flatMap((other, otherIndex) =>
      leftRoles[index] === rightRoles[otherIndex] && compareCredit(credit, other) ? [otherIndex] : [],
    );
    if (matches.length !== 1 || matched.has(matches[0])) return false;
    matched.add(matches[0]);
  }
  return true;
}

function conflictingMbids(a: unknown, b: unknown): boolean {
  return typeof a === "string" && typeof b === "string" && mbid.test(a) && mbid.test(b) && a.toLowerCase() !== b.toLowerCase();
}

const releaseBuckets = new WeakMap<ArtistReleaseRef, string>();
export function releaseEditionBucket(release: ArtistReleaseRef): string {
  const cached = releaseBuckets.get(release);
  if (cached) return cached;
  const bucket = `${canonicalMatchingText(release.primaryType)}\0${accentFoldMatchingText(canonicalMatchingText(release.title))}`;
  releaseBuckets.set(release, bucket);
  return bucket;
}

/** A candidate gate only. It does not establish identity. */
export function possibleReleaseEdition(a: ArtistReleaseRef, b: ArtistReleaseRef): boolean {
  const type = canonicalMatchingText(a.primaryType);
  if ((a.release.provider === b.release.provider
      && (a.release.id === b.release.id || a.release.provider === "musicbrainz"))
    || !agrees(compareRecordingTitles(a.title, b.title))
    || !["album", "single", "ep"].includes(type) || type !== canonicalMatchingText(b.primaryType)
    || conflictingMbids(a.releaseGroupId, b.releaseGroupId)
    || (a.trackCount != null && b.trackCount != null && a.trackCount !== b.trackCount)
    || (a.trackCount != null && a.trackCount < 2) || (b.trackCount != null && b.trackCount < 2)
    || [...rolesForCredits(a.credits), ...rolesForCredits(b.credits)].some(role => role !== "artist")) return false;
  return sameCredits(a.credits, b.credits);
}

function typedArtist(value: unknown): ArtistRef | null {
  const { provider, id } = object(value);
  return typeof provider === "string" && artistProviders.has(provider) && typeof id === "string" && id.trim()
    ? { provider: provider as ArtistRef["provider"], id }
    : null;
}

function trackCredits(track: Track): Credit[] | null {
  const provenance = object(track.provenance);
  const raw = provenance.artistCredits ?? object(provenance.catalog).artists;
  if (!Array.isArray(raw) || !raw.length) return null;
  return raw.map(value => {
    const row = object(value);
    return {
      name: typeof row.name === "string" ? row.name : "",
      artist: typedArtist(row.artist ?? row),
      role: typeof row.role === "string" && row.role.trim() ? row.role : "artist",
      joinPhrase: typeof row.joinPhrase === "string" ? row.joinPhrase : null,
    };
  });
}

function flatCreditMatches(artist: string, credits: readonly Credit[]): boolean {
  if (credits.some(credit => !canonicalMatchingText(credit.name)) || danglingJoin(credits)) return false;
  // Only interpret join phrases when the other provider supplies every credit.
  const display = credits.map((credit, index) =>
    credit.name + (index < credits.length - 1 ? credit.joinPhrase || ", " : ""),
  ).join("");
  const roles = rolesForCredits(credits);
  if (roles.some((role, index) => role !== "artist"
    && (role !== "guest" || !guestJoin.test(canonicalMatchingText(credits[index - 1]?.joinPhrase))))) return false;
  if (agrees(compareArtistNames(artist, display))) return true;
  return roles.every(role => role === "artist") && [", ", " & ", " and "].some(join =>
    agrees(compareArtistNames(artist, credits.map(credit => credit.name).join(join))),
  );
}

function sameTrackArtists(a: Track, b: Track): boolean {
  const left = trackCredits(a), right = trackCredits(b);
  if (left && right) return sameCredits(left, right);
  if (left) return flatCreditMatches(b.artist, left);
  if (right) return flatCreditMatches(a.artist, right);
  return agrees(compareArtistNames(a.artist, b.artist));
}

function trackRecordingIds(track: Track): string[] {
  const provenance = object(track.provenance);
  return [
    track.provider === "musicbrainz" ? track.providerId : null,
    provenance.recordingId,
    object(provenance.catalog).recordingId,
    object(provenance.remoteCatalog).recordingId,
  ].filter((id): id is string => typeof id === "string" && mbid.test(id));
}

function compatibleRecordings(a: Track, b: Track): boolean {
  const isrcA = normalizeRecordingIsrc(a.isrc), isrcB = normalizeRecordingIsrc(b.isrc);
  if (isrcA && isrcB && isrcA !== isrcB) return false;
  const ids = new Set([...trackRecordingIds(a), ...trackRecordingIds(b)].map(id => id.toLowerCase()));
  return ids.size <= 1;
}

/** Complete, ordered track lists corroborate an edition. */
export function sameReleaseEdition(a: ArtistReleaseRef, left: readonly Track[], b: ArtistReleaseRef, right: readonly Track[]): boolean {
  if (!possibleReleaseEdition(a, b) || left.length < 2 || left.length !== right.length
    || (a.trackCount != null && a.trackCount !== left.length)
    || (b.trackCount != null && b.trackCount !== right.length)
    || completeLibraryAlbumTrackCount([...left], a.trackCount) !== left.length
    || completeLibraryAlbumTrackCount([...right], b.trackCount) !== right.length) return false;
  return left.every((track, index) => {
    const other = right[index];
    const duration = track.durationSeconds, otherDuration = other.durationSeconds;
    return compatibleRecordings(track, other)
      && sameTrackArtists(track, other)
      && agrees(compareRecordingTitles(track.title, other.title))
      && canonicalMatchingText(track.version) === canonicalMatchingText(other.version)
      && (track.discNumber ?? 1) === (other.discNumber ?? 1)
      && (track.trackNumber ?? index + 1) === (other.trackNumber ?? index + 1)
      && typeof duration === "number" && Number.isFinite(duration) && duration > 0
      && typeof otherDuration === "number" && Number.isFinite(otherDuration) && otherDuration > 0
      && Math.abs(duration - otherDuration) <= 2;
  });
}
