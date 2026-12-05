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
