import type { Track } from "./types";
import { formatSeekTime, seekPreviewTime } from "./seek-preview";

/** Mirrors storage::bookmarks::TrackBookmark. */
export type TrackBookmark = {
  id: string;
  recordingId: string | null;
  sourceKey: string;
  track: Track;
  positionSeconds: number;
  name: string;
  note: string;
  conflictTexts?: string[];
  createdAt: string;
  updatedAt: string;
};

export type TrackBookmarkPage = { items: TrackBookmark[]; total: number };

export type SeekBookmarkMarker = Pick<TrackBookmark, "id" | "positionSeconds" | "name" | "note" | "conflictTexts">;

export type SeekBookmarkRequest =
  | { kind: "add"; positionSeconds: number; anchor: { x: number; y: number } }
  | { kind: "bookmark"; bookmark: SeekBookmarkMarker; anchor: { x: number; y: number } }
  | { kind: "cluster"; bookmarks: SeekBookmarkMarker[]; anchor: { x: number; y: number } };

export const defaultBookmarkName = (seconds: number) => `Bookmark ${formatSeekTime(seconds)}`;

/**
 * Timeline position for a context-menu event on a seek control. Keyboard
 * context menus (no pointer coordinates) use the current playback position.
 */
export function contextMenuSeekPosition(event: MouseEvent, element: Element, duration: number, fallback: number): number {
  const keyboard = event.clientX === 0 && event.clientY === 0;
  const { left, width } = element.getBoundingClientRect();
  const position = keyboard ? null : seekPreviewTime(event.clientX, left, width, duration);
  const value = position ?? fallback;
  return Math.max(0, Math.min(Number.isFinite(duration) && duration > 0 ? duration : value, Number.isFinite(value) ? value : 0));
}

/** Markers that fit the current timeline, in position order. */
export function visibleBookmarkMarkers(bookmarks: readonly SeekBookmarkMarker[], duration: number): SeekBookmarkMarker[] {
  if (!Number.isFinite(duration) || duration <= 0) return [];
  return bookmarks
    .filter(bookmark => Number.isFinite(bookmark.positionSeconds) && bookmark.positionSeconds >= 0 && bookmark.positionSeconds <= duration + 0.5)
    .sort((left, right) => left.positionSeconds - right.positionSeconds);
}

export function bookmarkMarkerTitle(bookmark: SeekBookmarkMarker): string {
  const note = bookmark.note.trim();
  return `${bookmark.name} · ${formatSeekTime(bookmark.positionSeconds)}${note ? `\n${note}` : ""}\nClick to seek. Right-click to rename, edit the note or delete.`;
}

export type BookmarkTrackGroup = { key: string; track: Track; bookmarks: TrackBookmark[] };

/** Group bookmarks by playable source, preserving the backend's order. */
export function groupBookmarksByTrack(bookmarks: readonly TrackBookmark[]): BookmarkTrackGroup[] {
  const groups = new Map<string, BookmarkTrackGroup>();
  for (const bookmark of bookmarks) {
    const group = groups.get(bookmark.sourceKey);
    if (group) group.bookmarks.push(bookmark);
    else groups.set(bookmark.sourceKey, { key: bookmark.sourceKey, track: bookmark.track, bookmarks: [bookmark] });
  }
  for (const group of groups.values()) group.bookmarks.sort((left, right) => left.positionSeconds - right.positionSeconds);
  return [...groups.values()];
}

export type BookmarkCluster = { positionSeconds: number; bookmarks: SeekBookmarkMarker[] };
/**
 * Marks closer than `minGapPx` on screen cannot be told apart by a finger: they merge into one group that
 * opens a list. Without a measured width (or with a zero gap) every mark stays on its own.
 */
export function clusterBookmarkMarkers(markers: readonly SeekBookmarkMarker[], duration: number, widthPx: number, minGapPx: number): BookmarkCluster[] {
  const clusters: BookmarkCluster[] = [];
  const pixels = (seconds: number) => (widthPx > 0 && duration > 0 ? seconds / duration * widthPx : 0);
  for (const marker of markers) {
    const last = clusters[clusters.length - 1];
    if (last && minGapPx > 0 && widthPx > 0 && pixels(marker.positionSeconds - last.bookmarks[last.bookmarks.length - 1].positionSeconds) < minGapPx) last.bookmarks.push(marker);
    else clusters.push({ positionSeconds: marker.positionSeconds, bookmarks: [marker] });
  }
  return clusters;
}
