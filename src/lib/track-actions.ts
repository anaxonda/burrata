/**
 * The one list of track actions. The per-track menu (TrackMenu) and the multi-select bar (SelectionBar) both
 * draw their ids, wording and order from here, so a change to a label or to the order shows up in both.
 */
export type TrackActionId = "play" | "next" | "queue" | "playlist" | "like" | "download" | "selectAll" | "invert" | "remove" | "bookmark" | "note" | "share";

export type TrackActionSpec = { id: TrackActionId; label: string; icon: "play" | "queue" | "plus" | "heart" | "download" | "select" | "remove" | "bookmark" | "info" | "external"; shortLabel: string };

/** Order is the display order in both surfaces. */
export const TRACK_ACTIONS: readonly TrackActionSpec[] = [
  { id: "play", label: "Play", shortLabel: "Play", icon: "play" },
  { id: "next", label: "Play next", shortLabel: "Next", icon: "play" },
  { id: "queue", label: "Add to queue", shortLabel: "Queue", icon: "queue" },
  { id: "playlist", label: "Add to playlist…", shortLabel: "Playlist", icon: "plus" },
  { id: "like", label: "Like", shortLabel: "Like", icon: "heart" },
  { id: "download", label: "Download…", shortLabel: "Download", icon: "download" },
  { id: "selectAll", label: "Select all", shortLabel: "All", icon: "select" },
  { id: "invert", label: "Invert selection", shortLabel: "Invert", icon: "select" },
  { id: "remove", label: "Remove", shortLabel: "Remove", icon: "remove" },
  { id: "bookmark", label: "Bookmark", shortLabel: "Bookmark", icon: "bookmark" },
  { id: "note", label: "Add note…", shortLabel: "Note", icon: "info" },
  /** Soulseek sharing; the wording ("Share on Soulseek" / "Stop sharing") is supplied per selection. */
  { id: "share", label: "Share on Soulseek", shortLabel: "Share", icon: "external" },
];

/** Shown directly on the bar; the rest live under the overflow menu. */
export const PRIMARY_ACTIONS: readonly TrackActionId[] = ["play", "next", "queue", "playlist", "like", "download"];
export const OVERFLOW_ACTIONS: readonly TrackActionId[] = ["selectAll", "invert", "remove", "bookmark", "note", "share"];

export function trackActionLabel(id: TrackActionId): string {
  return TRACK_ACTIONS.find(action => action.id === id)!.label;
}
