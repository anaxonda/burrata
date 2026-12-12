export const sections = {
  playlists: "Playlists", artists: "Artists", albums: "Albums", tracks: "Tracks",
  radio: "Radio stations", downloaded: "Downloaded", notes: "Notes", bookmarks: "Bookmarks",
  history: "History", folders: "Folders",
};
export type Section = keyof typeof sections;
export const sectionIds = Object.keys(sections) as Section[];
export const defaults = [
  { id: "library", label: "Library" }, { id: "search", label: "Search" }, { id: "settings", label: "Settings" },
];
/** A library album or artist page opened from the Library; kept with the tab so it can be reopened without a lookup. */
export type PinnedEntity = {
  id: string; kind: "artist" | "album"; name: string; artist: string;
  provider?: string | null; providerId?: string | null; sourceUrl?: string | null; artworkUrl?: string | null;
  releaseDate?: string | null; totalTracks?: number | null; explicitlySaved: boolean; trackCount: number; albumCount: number;
};
/** `art` is an optional thumbnail shown in place of the icon (playlist, station, album, artist). */
export type PhoneTab = { id: string; label: string; art?: string; entity?: PinnedEntity };
export const MAX_TABS = 5;
export const PIN_LIMIT_MESSAGE = "Five tabs pinned. Remove one in Settings → Tab bar.";
export type PinKind = "playlist" | "station" | "queue" | "artist" | "album" | "section";
export function pinKind(id: string): PinKind {
  if (id === "queue") return "queue";
  if (id.startsWith("playlist:")) return "playlist";
  if (id.startsWith("station:")) return "station";
  if (id.startsWith("artist:")) return "artist";
  if (id.startsWith("album:")) return "album";
  return "section";
}
export const fixed = (id: string) => defaults.some(tab => tab.id === id);
export const tabKey = "burrata.phone.tabs";
export const sectionKey = "burrata.phone.library";

export function readTabs(): PhoneTab[] {
  try {
    const saved = JSON.parse(localStorage.getItem(tabKey) ?? "null");
    if (!Array.isArray(saved) || saved.length > 5) return defaults;
    const seen = new Set<string>();
    const tabs = saved.map(({ id, label, art, entity }) => {
      if (typeof id !== "string") throw Error();
      // "More" was replaced by Settings: carry an old tab list over.
      const key = id === "more" ? "settings" : id;
      if (seen.has(key)) throw Error();
      seen.add(key);
      const base = defaults.find(tab => tab.id === key);
      if (base) return base;
      if (typeof label !== "string" || !label.trim() ||
          !(sectionIds.includes(id as Section) || id === "queue" || /^(playlist|station|artist|album):.+/.test(id))) throw Error();
      const tab: PhoneTab = { id, label };
      if (typeof art === "string" && /^https?:\/\//i.test(art) && art.length < 1000) tab.art = art;
      if (id.startsWith("album:") || id.startsWith("artist:library:")) {
        if (!entity || typeof entity !== "object" || typeof entity.id !== "string" || typeof entity.name !== "string") throw Error();
        tab.entity = entity;
      }
      return tab;
    });
    // A saved list that predates a fixed tab gets it back at the end, within the five-tab limit.
    const missing = defaults.filter(tab => !seen.has(tab.id));
    if (tabs.length + missing.length <= MAX_TABS) return [...tabs, ...missing];
  } catch { /* Invalid or unavailable device storage. */ }
  return defaults;
}

export function readSection(): Section {
  try {
    const id = localStorage.getItem(sectionKey) as Section;
    if (sectionIds.includes(id)) return id;
  } catch { /* Use the default. */ }
  return "playlists";
}

export function savePreference(key: string, value: string) {
  try { localStorage.setItem(key, value); } catch { /* Session only. */ }
}

export function editTabs(tabs: PhoneTab[], index: number, delta: -1 | 0 | 1) {
  if (!tabs[index] || !tabs[index + delta] || (!delta && fixed(tabs[index].id))) return tabs;
  const next = [...tabs];
  const [tab] = next.splice(index, 1);
  if (delta) next.splice(index + delta, 0, tab);
  return next;
}

export const isPinned = (tabs: PhoneTab[], id: string) => tabs.some(tab => tab.id === id);

/** Pin a page. Pins go before Settings so it stays last. Returns the new tabs, or why nothing changed. */
export function pinTab(tabs: PhoneTab[], page: PhoneTab): { tabs: PhoneTab[]; error?: "limit" | "pinned" } {
  if (isPinned(tabs, page.id)) return { tabs, error: "pinned" };
  if (tabs.length >= MAX_TABS) return { tabs, error: "limit" };
  const next = [...tabs];
  const settings = next.findIndex(tab => tab.id === "settings");
  next.splice(settings < 0 ? next.length : settings, 0, page);
  return { tabs: next };
}

export function unpinTab(tabs: PhoneTab[], id: string): PhoneTab[] {
  return fixed(id) ? tabs : tabs.filter(tab => tab.id !== id);
}

/** Move the tab at `from` so it lands at `to` (drag to reorder). */
export function moveTab(tabs: PhoneTab[], from: number, to: number): PhoneTab[] {
  if (from === to || !tabs[from] || to < 0 || to >= tabs.length) return tabs;
  const next = [...tabs];
  const [tab] = next.splice(from, 1);
  next.splice(to, 0, tab!);
  return next;
}

/** Row index a dragged row would land on, from the rows' vertical centres and the pointer's y. */
export function dropIndex(centres: number[], pointerY: number): number {
  let index = 0;
  for (const centre of centres) if (pointerY > centre) index++;
  return Math.min(index, centres.length - 1);
}
