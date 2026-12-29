import { storedPlaylistOrdinals } from "./source-position";
import type { Track } from "./types";

/** A row of the open list. `entryId` names one playlist entry for good; `ordinal` only as long as the list stays the same. */
export type OccurrenceRow = { key: string; track: Track; ordinal: number | null; entryId: string | null };

/** Offset pages can overlap when another device inserts an entry above them. */
export function consistentPlaylistRows(tracks: Track[]): boolean {
  const ids = tracks.map(track => track.playlistEntryId).filter(Boolean);
  return !ids.length || new Set(ids).size === tracks.length;
}

export function occurrenceRows(tracks: Track[], playlist: boolean, displayIsStored: boolean): OccurrenceRow[] {
  // Ordinals are the n-th copy in STORED playlist order (what the server resolves), never the sorted/filtered display order.
  const stored = playlist ? storedPlaylistOrdinals(tracks, displayIsStored) : tracks.map(() => null);
  const uses = new Map<string, number>(), counts = new Map<string, number>();
  if (playlist) for (const { playlistEntryId: id } of tracks) if (id) uses.set(id, (uses.get(id) ?? 0) + 1);
  return tracks.map((track, index) => {
    const shown = counts.get(track.id) ?? 0;
    counts.set(track.id, shown + 1);
    const id = track.playlistEntryId;
    const ordinal = uses.size && (!id || uses.get(id) !== 1) ? null : stored[index] ?? null;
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

/** Only the request that creates a copy can translate the original ids. */
export async function removeEntryBatches(
  targetId: string, rows: OccurrenceRow[],
  remove: (entries: NonNullable<ReturnType<typeof entryToRemove>>[]) => Promise<{ playlistId: string; removed: unknown[] }>,
) {
  let removed = 0;
  for (let at = 0; at < rows.length; at += 500) {
    const entries = rows.slice(at, at + 500).map(row => entryToRemove(row)!);
    const result = await remove(entries);
    removed += result.removed.length;
    if (result.playlistId !== targetId) return { currentId: result.playlistId, removed, stopped: at + 500 < rows.length };
  }
  return { currentId: targetId, removed, stopped: false };
}

export async function restoreEntryBatches(ids: string[], restore: (batch: string[]) => Promise<unknown>) {
  // Undo retries use the same array. Drop only batches the server confirmed.
  let at = 0;
  try {
    for (; at < ids.length; at += 5000) await restore(ids.slice(at, at + 5000));
  } catch (error) {
    ids.splice(0, at);
    throw error;
  }
}
