import type { Track } from "./types";

export class IncompleteAlbumTracklistError extends Error {}

/** Provider completeness proof shared by edition comparison and library copy. */
export function completeCatalogTracklistCount(tracks: readonly Track[], reportedCount?: number | null): number | null {
  if (!tracks.length) return null;
  const snapshots = tracks.map(track => {
    const provenance = track.provenance && typeof track.provenance === 'object' ? track.provenance as Record<string, unknown> : {};
    return provenance.libraryAlbumSnapshot as { complete?: boolean; total?: number } | null | undefined;
  });
  if (snapshots.some(Boolean)) {
    return snapshots.every(snapshot => snapshot?.complete === true && snapshot.total === tracks.length) ? tracks.length : null;
  }
  return Number.isInteger(reportedCount) && reportedCount === tracks.length ? tracks.length : null;
}
