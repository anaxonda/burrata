import type { Track } from "./types";

/** Playlist order remains separate from the provider's chart ranking. */
export function playlistPosition(track: Track): number | null {
  if (!track.provenance || typeof track.provenance !== "object") return null;
  const value = (track.provenance as Record<string, unknown>).playlistPosition;
  return typeof value === "number" && Number.isInteger(value) && value > 0
    ? value
    : null;
}
export function sourcePosition(track: Track): number | null {
  return track.rank ?? playlistPosition(track);
}

/**
 * The n-th-copy ordinal of each row in STORED playlist order (what `remove_playlist_entries` resolves),
 * independent of the order the rows are displayed in. A row is resolvable only when every earlier stored
 * position is loaded (a filtered or still-paging view cannot tell); otherwise its ordinal is null.
 * Rows without stored positions fall back to display order only when `displayIsStoredOrder` says that is safe.
 */
export function storedPlaylistOrdinals(tracks: Track[], displayIsStoredOrder: boolean): (number | null)[] {
  const positions = tracks.map(playlistPosition);
  if (positions.every(position => position === null)) {
    if (!displayIsStoredOrder) return tracks.map(() => null);
    const counts = new Map<string, number>();
    return tracks.map(track => { const n = counts.get(track.id) ?? 0; counts.set(track.id, n + 1); return n; });
  }
  const sorted = positions.filter((p): p is number => p !== null).sort((a, b) => a - b);
  const byId = new Map<string, number[]>();
  tracks.forEach((track, index) => { const p = positions[index]; if (p !== null) byId.set(track.id, [...(byId.get(track.id) ?? []), p]); });
  return tracks.map((track, index) => {
    const p = positions[index];
    // Positions 1..p must all be loaded, otherwise an unloaded earlier copy could shift the ordinal.
    if (p === null || sorted.length < p || sorted[p - 1] !== p) return null;
    return (byId.get(track.id) ?? []).filter(other => other < p).length;
  });
}

/** New details for a row. Which playlist entry the row is never comes from another copy of the song. */
export function withDetails(row: Track, details: Partial<Track>): Track {
  const merged = { ...row, ...details, playlistEntryId: row.playlistEntryId };
  const position = playlistPosition(row);
  if (position !== null && merged.provenance && typeof merged.provenance === "object") merged.provenance = { ...merged.provenance as Record<string, unknown>, playlistPosition: position };
  return merged;
}
