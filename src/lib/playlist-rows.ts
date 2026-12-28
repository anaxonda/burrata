import { storedPlaylistOrdinals } from "./source-position";
import type { Track } from "./types";

/** A row of the open list. `entryId` names one playlist entry for good; `ordinal` only as long as the list stays the same. */
export type OccurrenceRow = { key: string; track: Track; ordinal: number | null; entryId: string | null };

export function occurrenceRows(tracks: Track[], playlist: boolean, displayIsStored: boolean): OccurrenceRow[] {
  // Ordinals are the n-th copy in STORED playlist order (what the server resolves), never the sorted/filtered display order.
  const stored = playlist ? storedPlaylistOrdinals(tracks, displayIsStored) : tracks.map(() => null);
  const uses = new Map<string, number>(), counts = new Map<string, number>();
  if (playlist) for (const { playlistEntryId: id } of tracks) if (id) uses.set(id, (uses.get(id) ?? 0) + 1);
  return tracks.map((track, index) => {
    const shown = counts.get(track.id) ?? 0;
    counts.set(track.id, shown + 1);
    const ordinal = stored[index] ?? null, id = track.playlistEntryId;
    const entryId = playlist && id && uses.get(id) === 1 ? id : null;
    return { key: entryId ? `entry:${entryId}` : JSON.stringify([track.id, ordinal ?? `d${shown}`]), track, ordinal, entryId };
  });
}

/** The selected keys that still mean the same entries. Without entry ids a key may now name another copy: such a selection is dropped. */
export function keptSelection(selected: string[], before: OccurrenceRow[], after: OccurrenceRow[]): string[] {
  const same = before.length === after.length && before.every((row, index) => row.key === after[index]!.key);
  if (same) return selected;
  const present = new Set(after.filter(row => row.entryId).map(row => row.key));
  const kept = selected.filter(key => present.has(key));
  return kept.length === selected.length ? selected : kept;
}

/** How the server finds a row's entry, or null when that is not certain. */
export function entryToRemove(row: OccurrenceRow | undefined): { trackId: string; entryId?: string; ordinal?: number } | null {
  if (row?.entryId) return { trackId: row.track.id, entryId: row.entryId };
  return row && row.ordinal !== null ? { trackId: row.track.id, ordinal: row.ordinal } : null;
}
