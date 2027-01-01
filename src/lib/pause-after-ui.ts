import { isStationPlaybackTrack } from "./radio-song-identity";
import type { NativePlaybackSnapshot, Track } from "./types";

type PauseAfterSnapshot = Pick<NativePlaybackSnapshot, "status" | "entryId" | "track"> & {
  pauseAfterEntryId?: string | null;
};

export function pauseAfterControls(snapshot: PauseAfterSnapshot | null, party: boolean) {
  if (party || !snapshot || snapshot.pauseAfterEntryId === undefined) {
    return { enabled: false, marker: null, current: null };
  }
  const current = snapshot.track && !isStationPlaybackTrack(snapshot.track)
    && snapshot.status !== "idle" && snapshot.status !== "ended" && snapshot.status !== "failed"
    ? snapshot.entryId ?? null : null;
  return { enabled: true, marker: snapshot.pauseAfterEntryId, current };
}

/** Match the occurrence on the visible queue page. An ID from another page or
 * a duplicate listing is never inferred from track metadata. */
export function visiblePauseAfterEntry(entryIds: string[] | undefined, rowCount: number, index: number): string | null {
  return entryIds?.length === rowCount ? entryIds[index] || null : null;
}

export function canMarkQueueRow(track: Track, index: number, currentIndex: number, canMarkCurrent: boolean): boolean {
  return !isStationPlaybackTrack(track) && index >= currentIndex && (index !== currentIndex || canMarkCurrent);
}

export function isPauseAfterContextKey(event: Pick<KeyboardEvent, "key" | "shiftKey">): boolean {
  return event.key === "ContextMenu" || (event.shiftKey && event.key === "F10");
}
