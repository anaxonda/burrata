import { isGuestCollection } from "./guest-collections";
import { playlistPosition, storedPlaylistOrdinals } from "./source-position";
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
  remove: (entries: NonNullable<ReturnType<typeof entryToRemove>>[], previousToken?: string) => Promise<{ playlistId: string; removed: unknown[]; undoToken?: string }>,
) {
  // Guest removal receipts use positions in the current list. Delete from
  // the end so earlier positions remain valid across batch boundaries.
  if (isGuestCollection(targetId)) rows = [...rows].sort((a,b) => (playlistPosition(b.track) ?? 0) - (playlistPosition(a.track) ?? 0));
  const removedTracks: Track[] = [];
  const entryIds: string[] = [];
  const undoTokens: string[] = [];
  let canUndo = true;
  let currentId = targetId, stopped = false;
  for (let at = 0; at < rows.length; at += 500) {
    const batch = rows.slice(at, at + 500);
    let result;
    try {
      result = await remove(batch.map(row => entryToRemove(row)!), undoTokens[undoTokens.length - 1]);
    } catch (failure) {
      if (removedTracks.length && (failure as { code?: string } | null)?.code === "CANCELLED") break;
      throw failure;
    }
    if (result.undoToken) undoTokens.push(result.undoToken);
    else if (result.removed.length && !isGuestCollection(targetId)) canUndo = false;
    // The server reports the entries it found. Guest playlists return zero-based positions.
    for (const value of result.removed) {
      const entry = value as { requestIndex?: number; occurrenceId?: string; trackId: string; entryId?: string; ordinal?: number };
      const row = typeof value === "number"
        ? batch.find(item => playlistPosition(item.track) === value + 1)
        : entry.requestIndex !== undefined ? batch[entry.requestIndex]
        : batch.find(item => item.track.id === entry.trackId && (entry.entryId ? item.entryId === entry.entryId : item.ordinal === entry.ordinal));
      if (row) {
        removedTracks.push(row.track);
        if (entry.occurrenceId) entryIds.push(entry.occurrenceId);
      }
    }
    currentId = result.playlistId;
    if (currentId !== targetId) { stopped = at + 500 < rows.length; break; }
  }
  removedTracks.sort((a, b) => (playlistPosition(a) ?? Infinity) - (playlistPosition(b) ?? Infinity));
  return { currentId, removed: removedTracks.length, stopped, removedTracks, entryIds, undoTokens: canUndo ? undoTokens : null };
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
