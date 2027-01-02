import type { MenuIconName } from "./menu-icon";

/**
 * The one list of track actions. The per-track menu (TrackMenu) and the multi-select bar (SelectionBar) both
 * draw their ids, wording and order from here, so a change to a label or to the order shows up in both.
 */
export type TrackActionId = "play" | "next" | "queue" | "playlist" | "like" | "download" | "zip" | "selectAll" | "invert" | "remove" | "bookmark" | "note" | "share" | "merge";

/** One file with all songs, for the browser's own device. */
export const ZIP_LABEL = "Download as zip";

export type TrackActionSpec = { id: TrackActionId; label: string; icon: MenuIconName; shortLabel: string };

/** Order is the display order in both surfaces. */
export const TRACK_ACTIONS: readonly TrackActionSpec[] = [
  { id: "play", label: "Play", shortLabel: "Play", icon: "play" },
  { id: "next", label: "Play next", shortLabel: "Next", icon: "next" },
  { id: "queue", label: "Add to queue", shortLabel: "Queue", icon: "queue" },
  { id: "playlist", label: "Add to playlist…", shortLabel: "Playlist", icon: "playlist-add" },
  { id: "like", label: "Add to Liked Songs", shortLabel: "Like", icon: "heart" },
  { id: "download", label: "Download…", shortLabel: "Download", icon: "download" },
  { id: "zip", label: ZIP_LABEL, shortLabel: "Zip", icon: "device" },
  { id: "selectAll", label: "Select all", shortLabel: "All", icon: "list-check" },
  { id: "invert", label: "Invert selection", shortLabel: "Invert", icon: "invert" },
  { id: "remove", label: "Remove", shortLabel: "Remove", icon: "trash" },
  { id: "bookmark", label: "Bookmark", shortLabel: "Bookmark", icon: "bookmark" },
  { id: "note", label: "Add note…", shortLabel: "Note", icon: "note" },
  /** Soulseek sharing; the wording ("Share on Soulseek" / "Stop sharing") is supplied per selection. */
  { id: "merge", label: "Merge recordings…", shortLabel: "Merge", icon: "swap" },
  { id: "share", label: "Share on Soulseek", shortLabel: "Share", icon: "share" },
];

/** Shown directly on the bar; the rest live under the overflow menu. */
export const PRIMARY_ACTIONS: readonly TrackActionId[] = ["play", "next", "queue", "playlist", "like", "download"];
export const OVERFLOW_ACTIONS: readonly TrackActionId[] = ["zip", "selectAll", "invert", "remove","bookmark", "note", "merge", "share"];

export function trackActionLabel(id: TrackActionId): string {
  return TRACK_ACTIONS.find(action => action.id === id)!.label;
}

// ---------------------------------------------------------------------------------------------------------------
// One action table per item type. Every menu (row "...", right-click, phone sheet, selection overflow) is built
// from these tables by buildActionGroups(); callers only say which handlers exist. Same entry = same id, wording,
// icon and position in every context. Context-only entries carry `contexts` and are included only for that context.
// ---------------------------------------------------------------------------------------------------------------

export type ItemType = "track" | "album" | "artist" | "playlist" | "station" | "file" | "download";
export type ActionGroupId = "play" | "queue" | "library" | "goto" | "info" | "download" | "remove";

export const ACTION_GROUPS: readonly { id: ActionGroupId; title: string }[] = [
  { id: "play", title: "Play" },
  { id: "queue", title: "Queue" },
  { id: "library", title: "Library and playlists" },
  { id: "goto", title: "Go to" },
  { id: "info", title: "Info and notes" },
  { id: "download", title: "Download and share" },
  { id: "remove", title: "Remove" },
];

export type ActionDef = {
  id: string; label: string; icon: MenuIconName; group: ActionGroupId;
  /** Red, last. */
  destructive?: boolean;
  /** Irreversible: the sheet asks first (in-sheet step, not a native dialog). Text is the question. */
  confirm?: string;
  /** Shown disabled with `reason` when no handler exists, instead of being hidden. */
  showDisabled?: string;
  /** Only offered in these contexts (per-context override). */
  contexts?: readonly string[];
  /** Emphasised first entry. */
  primary?: boolean;
};

const d = (id: string, label: string, icon: MenuIconName, group: ActionGroupId, extra: Partial<ActionDef> = {}): ActionDef => ({ id, label, icon, group, ...extra });

const TRACK: readonly ActionDef[] = [
  d("play", "Play", "play", "play", { primary: true }),
  d("radio", "Start song radio", "radio", "play"),
  d("next", "Play next", "next", "queue"),
  d("queue", "Add to queue", "queue", "queue"),
  d("like", "Add to Liked Songs", "heart", "library"),
  d("playlist", "Add to playlist…", "playlist-add", "library"),
  d("artist", "Go to artist", "user", "goto"),
  d("album", "Go to album", "album", "goto", { showDisabled: "Album link unavailable for this track." }),
  d("searchYouTube", "Search on YouTube", "video", "goto"),
  d("details", "Track information", "info", "info"),
  d("note", "Add note…", "note", "info"),
  d("bookmarks", "Bookmarks", "bookmark", "info"),
  d("description", "Video description", "info", "info"),
  d("credits", "Recording credits", "list-check", "info"),
  d("chapters", "Check for chapters", "list-check", "info"),
  d("moreInfo", "Search for more info", "search", "info"),
  d("download", "Download…", "download", "download", { showDisabled: "Download is not available here." }),
  d("deviceDownload", "Download to this device", "device", "download"),
  d("share", "Share on Soulseek", "share", "download"),
  d("copyYouTube", "Copy YouTube link", "copy", "download"),
  d("source", "Open source", "external", "download"),
  d("mpv", "Open in mpv", "window", "download"),
  d("locate", "Locate file…", "reveal", "download"),
  d("select", "Select", "select", "info"),
  d("removeFromPlaylist", "Remove from playlist", "trash", "remove", { destructive: true, contexts: ["playlist"] }),
  d("removeFromQueue", "Remove from queue", "trash", "remove", { destructive: true, contexts: ["queue"] }),
  d("removeFromHistory", "Remove from history", "trash", "remove", { destructive: true, contexts: ["history"] }),
  d("removeRecordings", "Remove all occurrences of this recording", "trash", "remove", { destructive: true, contexts: ["collection"] }),
  d("removeRecord", "Remove missing file record", "trash", "remove", { destructive: true, confirm: "Remove the record of this missing file? No file is deleted. A track with no other source leaves the library." }),
];

const ALBUM: readonly ActionDef[] = [
  d("play", "Play", "play", "play", { primary: true }),
  d("shuffle", "Shuffle", "shuffle", "play"),
  d("next", "Play next", "next", "queue"),
  d("queue", "Add to queue", "queue", "queue"),
  d("playlist", "Add to playlist…", "playlist-add", "library"),
  d("save", "Save to Library", "plus", "library"),
  d("artist", "Go to artist", "user", "goto"),
  d("browse", "Browse catalog", "search", "goto"),
  d("open", "Open album", "album", "goto"),
  d("details", "Album information", "info", "info"),
  d("checkOwnership", "Check ownership", "search", "info"),
  d("select", "Select tracks", "select", "info"),
  d("source", "Open album source", "external", "info"),
  d("download", "Download album", "download", "download", { showDisabled: "Download is not available here." }),
  d("zip", ZIP_LABEL, "device", "download"),
  d("soulseek", "Search on Soulseek", "search", "download"),
  d("searchYouTube", "Search on YouTube", "video", "download"),
  d("removeFromLibrary", "Remove from Library", "trash", "remove", { destructive: true, contexts: ["library"] }),
];

const ARTIST: readonly ActionDef[] = [
  d("play", "Play", "play", "play", { primary: true }),
  d("shuffle", "Shuffle", "shuffle", "play"),
  d("radio", "Start artist radio", "radio", "play"),
  d("next", "Play next", "next", "queue"),
  d("playlist", "Add to playlist…", "playlist-add", "library"),
  d("queue", "Add to queue", "queue", "queue"),
  d("save", "Save to Library", "plus", "library"),
  d("browse", "Browse catalog", "search", "goto"),
  d("open", "Open artist", "user", "goto"),
  d("merged", "Show merged artist", "user", "goto"),
  d("details", "Artist information", "info", "info"),
  d("source", "Open on source", "external", "info"),
  d("download", "Download discography…", "download", "download"),
  d("removeSave", "Remove from Library", "trash", "remove", { destructive: true }),
];

const PLAYLIST: readonly ActionDef[] = [
  d("play", "Play", "play", "play", { primary: true }),
  d("shuffle", "Shuffle", "shuffle", "play"),
  d("next", "Play next", "next", "queue"),
  d("queue", "Add to queue", "queue", "queue"),
  d("copy", "Make editable copy", "copy", "library"),
  d("saveHost", "Save to host", "plus", "library"),
  d("rename", "Rename", "edit", "library"),
  d("move", "Move to folder…", "folder", "library"),
  d("open", "Open playlist", "folder-open", "goto"),
  d("details", "Playlist information", "info", "info"),
  d("source", "Open original", "external", "info"),
  d("download", "Download playlist", "download", "download"),
  d("downloadServer", "Download playlist on server", "download", "download"),
  d("zip", ZIP_LABEL, "device", "download"),
  d("file", "Playlist file…", "export", "download"),
  d("export", "Save as file…", "export", "download", { contexts: ["file"] }),
  d("mirror", "Keep a copy up to date…", "swap", "download", { contexts: ["file"] }),
  d("restoreSongs", "Restore removed songs", "refresh", "remove", { contexts: ["captured"] }),
  d("refresh", "Refresh playlist", "refresh", "remove", { contexts: ["remote"] }),
  d("delete", "Delete playlist", "trash", "remove", { destructive: true }),
];

const STATION: readonly ActionDef[] = [
  d("play", "Play", "play", "play", { primary: true }),
  d("identify", "Identify current song", "radio", "play"),
  d("queue", "Add to queue", "queue", "queue"),
  d("favorite", "Save station", "plus", "library"),
  d("playlist", "Add to playlist…", "playlist-add", "library"),
  d("open", "Open radio station", "folder-open", "goto"),
  d("details", "Station information", "info", "info"),
  d("source", "Open station website", "external", "info"),
  d("editUrl", "Edit stream URL", "edit", "info"),
  d("rename", "Rename", "edit", "info"),
  d("remove", "Remove station", "trash", "remove", { destructive: true }),
];

const FILE: readonly ActionDef[] = [
  d("play", "Play", "play", "play", { primary: true }),
  d("next", "Play next", "next", "queue"),
  d("queue", "Add to queue", "queue", "queue"),
  d("playlist", "Add to playlist…", "playlist-add", "library"),
  d("album", "Go to album", "album", "goto", { showDisabled: "No album for this file." }),
  d("reveal", "Reveal in folder", "reveal", "goto"),
  d("details", "Track information", "info", "info"),
  d("locate", "Locate file…", "search", "download"),
  d("redownload", "Re-download…", "download", "download"),
  d("removeRecord", "Remove missing file record", "trash", "remove", { destructive: true, confirm: "Remove the record of this missing file? The track entry is deleted from the library." }),
];

const DOWNLOAD: readonly ActionDef[] = [
  d("retry", "Retry", "retry", "play"),
  d("findSource", "Find source", "search", "play"),
  d("open", "Open track", "play", "goto"),
  d("reveal", "Show in folder", "reveal", "goto"),
  d("removeRecord", "Remove record", "trash", "remove", { destructive: true }),
];

export const ACTION_TABLE: Readonly<Record<ItemType, readonly ActionDef[]>> = { track: TRACK, album: ALBUM, artist: ARTIST, playlist: PLAYLIST, station: STATION, file: FILE, download: DOWNLOAD };

/** A handler is a function, or an object with per-call wording, state and reason. Absent = not offered. */
export type ActionHandlerSpec = { run?: () => void | Promise<void>; label?: string; icon?: MenuIconName; disabled?: boolean; reason?: string; confirm?: string; filled?: boolean; busy?: boolean; /** Toggle state: rendered as aria-pressed. */ pressed?: boolean; /** The handler closes the menu itself (or keeps it open on failure). */ keepOpen?: boolean; /** Extra class on the rendered entry (stable automation hooks). */ className?: string; ariaLabel?: string };
export type ActionHandler = ActionHandlerSpec | (() => void | Promise<void>);
export type ActionHandlers = Record<string, ActionHandler | undefined>;

export type ActionEntry = { id: string; label: string; icon: MenuIconName; destructive: boolean; primary: boolean; disabled: boolean; reason?: string; confirm?: string; filled?: boolean; pressed?: boolean; keepOpen?: boolean; className?: string; ariaLabel?: string; /** Small round picture (artist rows). */ image?: string; /** Secondary text (role, followers). */ detail?: string; run: () => void | Promise<void> };
export type ActionGroup = { id: ActionGroupId; title: string; entries: ActionEntry[] };

/**
 * Build the grouped menu for an item. Present handler = entry; missing handler = hidden, except entries marked
 * showDisabled (shown disabled with their reason). Context-only entries appear only for a matching context.
 * `hideDisabled` drops the always-shown entries too (guest or queue-only menus).
 */
export function buildActionGroups(type: ItemType, handlers: ActionHandlers, options: { contexts?: readonly string[]; hideDisabled?: boolean; omit?: readonly string[] } = {}): ActionGroup[] {
  const contexts = options.contexts ?? [];
  const groups = new Map<ActionGroupId, ActionEntry[]>();
  for (const def of ACTION_TABLE[type]) {
    if (def.contexts && !def.contexts.some(context => contexts.includes(context))) continue;
    if (options.omit?.includes(def.id)) continue;
    const raw = handlers[def.id];
    const spec: ActionHandlerSpec | undefined = typeof raw === "function" ? { run: raw } : raw;
    let entry: ActionEntry | undefined;
    if (spec && (spec.run || spec.disabled)) {
      entry = { id: def.id, label: spec.label ?? def.label, icon: spec.icon ?? def.icon, destructive: Boolean(def.destructive), primary: Boolean(def.primary), disabled: Boolean(spec.disabled || !spec.run), reason: spec.reason, confirm: spec.confirm ?? def.confirm, filled: spec.filled, pressed: spec.pressed, keepOpen: spec.keepOpen, className: spec.className, ariaLabel: spec.ariaLabel, run: spec.run ?? (() => {}) };
    } else if (def.showDisabled && !options.hideDisabled) {
      entry = { id: def.id, label: def.label, icon: def.icon, destructive: false, primary: false, disabled: true, reason: spec?.reason ?? def.showDisabled, run: () => {} };
    }
    if (!entry) continue;
    groups.set(def.group, [...(groups.get(def.group) ?? []), entry]);
  }
  return ACTION_GROUPS.flatMap(group => groups.has(group.id) ? [{ ...group, entries: groups.get(group.id)! }] : []);
}

/** Selection overflow/multi-menu grouping: Select, Info, Share, Remove. Same ids, labels and icons as the bar and the row menu. */
const SELECTION_GROUP: Partial<Record<TrackActionId, ActionGroupId>> = {
  play: "play", next: "queue", queue: "queue", playlist: "library", like: "library", download: "download", zip: "download",
  selectAll: "info", invert: "info", note: "info", bookmark: "info", merge: "library", share: "download", remove: "remove",
};
/** Build the grouped list of selection actions for the shared ActionSheet. `ids` limits and orders the entries. */
export function selectionActionGroups(
  ids: readonly TrackActionId[],
  actions: Partial<Record<TrackActionId, () => void | Promise<void>>>,
  options: { removeLabel?: string; labels?: Partial<Record<TrackActionId, string>>; needsSelection?: boolean; classes?: Partial<Record<TrackActionId, string>> } = {},
): ActionGroup[] {
  const groups = new Map<ActionGroupId, ActionEntry[]>();
  for (const id of ids) {
    const run = actions[id];
    if (!run) continue;
    const spec = TRACK_ACTIONS.find(action => action.id === id)!;
    const group = SELECTION_GROUP[id] ?? "info";
    const label = id === "remove" ? options.removeLabel ?? spec.label : options.labels?.[id] ?? spec.label;
    const disabled = Boolean(options.needsSelection) && id !== "selectAll" && id !== "invert";
    groups.set(group, [...(groups.get(group) ?? []), { id, label, icon: spec.icon, destructive: id === "remove", primary: false, disabled, className: options.classes?.[id], run }]);
  }
  return ACTION_GROUPS.flatMap(group => groups.has(group.id) ? [{ ...group, entries: groups.get(group.id)! }] : []);
}

/** A page's own entries lead its ••• menu, whichever group they would sort into. */
export function leadWith(groups: ActionGroup[], entries: ActionEntry[]): ActionGroup[] {
  if (!entries.length) return groups;
  const ids = new Set(entries.map(entry => entry.id));
  const rest = groups.map(group => ({ ...group, entries: group.entries.filter(entry => !ids.has(entry.id)) })).filter(group => group.entries.length);
  const [first, ...others] = rest;
  return first ? [{ ...first, entries: [...entries, ...first.entries] }, ...others] : [{ id: "goto", title: "Go to", entries }];
}
