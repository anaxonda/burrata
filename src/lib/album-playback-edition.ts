import type { Track } from "./types";
import { sameTrackIdentity } from "./track-identity";
import { recordingIdFromTrack, isrcFromTrack } from "./recording-information";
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

export interface PlayingEditionView {
  /** Identifiers that name this edition (release id, source URL, browse id). */
  ids: readonly string[];
  tracks: readonly Track[];
}

function provenanceReleaseIds(track: Track): string[] {
  const provenance = track.provenance as { releaseId?: unknown; albumBrowseId?: unknown } | null;
  return [provenance?.releaseId, provenance?.albumBrowseId].filter((id): id is string => typeof id === "string" && id.length > 0);
}

function foldedPrimaryArtist(track: Track): string {
  return foldedTitle((track.artist ?? "").split(/\s*(?:,|&|;|\/|\bfeat\.?|\bft\.?|\bwith\b)\s*/i)[0] ?? "");
}

function rowPosition(track: Track): number | undefined {
  const provenance = track.provenance as { position?: unknown; positionScope?: unknown } | null;
  if (typeof track.trackNumber === "number") return track.trackNumber;
  return provenance?.positionScope === "album" && typeof provenance.position === "number" ? provenance.position : undefined;
}

function audioId(track: Track) {
  const mapped = (track.provenance as { albumAudioVideoId?: unknown } | null)?.albumAudioVideoId;
  if (typeof mapped === "string" && mapped.trim()) return mapped;
  return track.provider === "youtube" || track.provider === "youtube-music" ? track.providerId : null;
}

function recordingEvidence(track: Track) {
  return {
    recording: recordingIdFromTrack(track)?.toLowerCase(),
    isrc: isrcFromTrack(track) ?? track.isrc?.trim().toUpperCase(),
    audio: audioId(track),
  };
}

function compatiblePosition(left: Track, right: Track) {
  const a = rowPosition(left), b = rowPosition(right);
  return (a == null || b == null || a === b)
    && (left.discNumber == null || right.discNumber == null || left.discNumber === right.discNumber);
}

function metadataMatch(left: Track, right: Track) {
  const title = foldedTitle(left.title), artist = foldedPrimaryArtist(left);
  if (!title || title !== foldedTitle(right.title) || !artist || artist !== foldedPrimaryArtist(right)) return false;
  if (foldedTitle(left.version ?? "") !== foldedTitle(right.version ?? "")) return false;
  if (left.album && right.album && foldedTitle(left.album) !== foldedTitle(right.album)) return false;
  if (hasAlbumTrackDuration(left) && hasAlbumTrackDuration(right)
    && Math.abs(left.durationSeconds! - right.durationSeconds!) > 5) return false;
  return compatiblePosition(left, right) && Boolean((left.album && right.album)
    || (rowPosition(left) && rowPosition(right)) || (hasAlbumTrackDuration(left) && hasAlbumTrackDuration(right)));
}

/** Resolve once in the unfiltered list. Equal evidence for multiple occurrences
 * is ambiguous unless the playing disc and position distinguish one. */
export function currentAlbumIndex(
  playing: Track | null | undefined,
  rows: readonly Track[],
  editions: readonly PlayingEditionView[] = [],
): number {
  if (!playing) return -1;
  const ids = provenanceReleaseIds(playing);
  const mapped = new Set<number>();
  for (const edition of editions) {
    if (!ids.length || edition.tracks === rows) continue;
    if (!edition.ids.some(id => ids.includes(id))
      && !edition.tracks.some(track => provenanceReleaseIds(track).some(id => ids.includes(id)))) continue;
    const source = edition.tracks.findIndex(track => sameTrackIdentity(track, playing) && compatiblePosition(track, playing));
    if (source < 0 || edition.tracks.some((track, index) => index !== source
      && sameTrackIdentity(track, playing) && compatiblePosition(track, playing))) continue;
    const index = matchingAlbumTrackIndex(edition.tracks, source, rows);
    if (index >= 0) mapped.add(index);
  }
  const active = recordingEvidence(playing);
  let best = 0, winner = -1;
  for (const [index, row] of rows.entries()) {
    let score = 0;
    if (sameTrackIdentity(row, playing)) score = 5;
    else {
      if (row.playbackRange || playing.playbackRange || row.provider === "chapter" || playing.provider === "chapter") continue;
      const other = recordingEvidence(row);
      if (active.recording && other.recording && active.recording !== other.recording) continue;
      if (active.isrc && other.isrc && active.isrc !== other.isrc) continue;
      if ((active.recording && active.recording === other.recording) || (active.audio && active.audio === other.audio)
        || (row.provider === playing.provider && row.providerId && row.providerId === playing.providerId)) score = 4;
      else if (active.isrc && active.isrc === other.isrc) score = 3;
      else if (mapped.has(index)) score = 2;
      else if (row.provider !== playing.provider && metadataMatch(row, playing)) score = 1;
    }
    if (!score) continue;
    score = score * 2 + Number(compatiblePosition(row, playing));
    if (score > best) { best = score; winner = index; }
    else if (score === best) winner = -1;
  }
  return winner;
}
