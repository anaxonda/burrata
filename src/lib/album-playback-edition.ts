import type { Track } from "./types";
import { foldedTitle } from "./shared-discography";

const providerOrder = ["youtube-music", "spotify", "deezer", "bandcamp", "monochrome"];
export function albumPlaybackProviderRank(provider: string, preferred: readonly string[]): number {
  if (provider === "musicbrainz" || provider === "discogs") return preferred.length + providerOrder.length + 1;
  const requested = preferred.findIndex(source => (source === "youtube" ? "youtube-music" : source) === provider);
  if (requested >= 0) return requested;
  const rank = providerOrder.indexOf(provider);
  return preferred.length + (rank >= 0 ? rank : providerOrder.length);
}

export function hasAlbumTrackDuration(track: Track): boolean {
  return typeof track.durationSeconds === "number" && Number.isFinite(track.durationSeconds) && track.durationSeconds > 0;
}

function singleMedium(tracks: readonly Track[]): boolean {
  return tracks.every(track => track.discNumber == null || track.discNumber === 1);
}

function occurrenceKey(track: Track, oneMedium: boolean): string | undefined {
  const title = foldedTitle(track.title);
  const provenance = track.provenance as { position?: unknown; positionScope?: unknown } | null;
  const position = provenance?.positionScope === "album" && typeof provenance.position === "number"
    ? provenance.position : undefined;
  const discNumber = track.discNumber ?? (oneMedium ? 1 : undefined);
  const trackNumber = track.trackNumber ?? position;
  if (!title || discNumber == null || trackNumber == null
    || !Number.isInteger(discNumber) || !Number.isInteger(trackNumber) || discNumber < 1 || trackNumber < 1) return undefined;
  return JSON.stringify([discNumber, trackNumber, title]);
}

function indexOccurrences(tracks: readonly Track[]): Map<string, number> {
  const oneMedium = singleMedium(tracks);
  const positions = new Map<string, number>();
  for (const [index, track] of tracks.entries()) {
    const key = occurrenceKey(track, oneMedium);
    if (key) positions.set(key, positions.has(key) ? -1 : index);
  }
  return positions;
}

export function matchingAlbumTrackIndex(source: readonly Track[], index: number, target: readonly Track[]): number {
  const track = source[index];
  if (!track) return -1;
  const key = occurrenceKey(track, singleMedium(source));
  if (!key || indexOccurrences(source).get(key) !== index) return -1;
  return indexOccurrences(target).get(key) ?? -1;
}

export function fillAlbumTrackDurations(tracks: Track[], siblings: readonly Track[][]): Track[] {
  const oneMedium = singleMedium(tracks);
  const ownPositions = indexOccurrences(tracks);
  const siblingPositions = siblings.map(indexOccurrences);
  return tracks.map((track, index) => {
    const key = occurrenceKey(track, oneMedium);
    if (!key || hasAlbumTrackDuration(track) || ownPositions.get(key) !== index) return track;
    const durations = new Set<number>();
    for (const [sibling, positions] of siblingPositions.entries()) {
      const other = siblings[sibling][positions.get(key) ?? -1];
      if (other && hasAlbumTrackDuration(other)) durations.add(other.durationSeconds!);
    }
    return durations.size === 1 ? { ...track, durationSeconds: [...durations][0] } : track;
  });
}

/** Directly playable sibling sources (Bandcamp track pages) that the resolver
 * may try after the normal path fails. Monochrome is not carried: its tracks
 * have no direct-playback route in the resolver yet. */
export const EDITION_FALLBACK_PROVIDERS: readonly string[] = ["bandcamp"];
const MAX_EDITION_FALLBACKS = 3;

function isDirectFallback(track: Track): boolean {
  return EDITION_FALLBACK_PROVIDERS.includes(track.provider) && /\/track\//.test(track.sourceUrl);
}

/** Attach each sibling edition's playable track to the matching queued track as
 * `provenance.editionFallbacks`, matched by position + folded title. */
export function attachEditionFallbacks(
  tracks: readonly Track[],
  siblings: readonly { provider: string; tracks: readonly Track[] }[],
): Track[] {
  const candidates = siblings.filter(sibling => EDITION_FALLBACK_PROVIDERS.includes(sibling.provider));
  if (!candidates.length) return [...tracks];
  return tracks.map((track, index) => {
    if (isDirectFallback(track)) return track;
    const fallbacks: Track[] = [];
    for (const sibling of candidates) {
      const matched = matchingAlbumTrackIndex(tracks, index, sibling.tracks);
      const other = matched >= 0 ? sibling.tracks[matched] : undefined;
      if (other && isDirectFallback(other) && other.id !== track.id && !fallbacks.some(item => item.id === other.id)) {
        fallbacks.push(other);
      }
    }
    if (!fallbacks.length) return track;
    const base = track.provenance && typeof track.provenance === "object" ? track.provenance as Record<string, unknown> : {};
    return { ...track, provenance: { ...base, editionFallbacks: fallbacks.slice(0, MAX_EDITION_FALLBACKS) } };
  });
}
