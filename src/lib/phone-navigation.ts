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
export type PhoneTab = { id: string; label: string };
export const fixed = (id: string) => defaults.some(tab => tab.id === id);
export const tabKey = "burrata.phone.tabs";
export const sectionKey = "burrata.phone.library";

export function readTabs(): PhoneTab[] {
  try {
    const saved = JSON.parse(localStorage.getItem(tabKey) ?? "null");
    if (!Array.isArray(saved) || saved.length > 5) return defaults;
    const seen = new Set<string>();
    const tabs = saved.map(({ id, label }) => {
      if (typeof id !== "string") throw Error();
      const key = id === "more" ? "settings" : id;
      if (seen.has(key)) throw Error();
      seen.add(key);
      const base = defaults.find(tab => tab.id === (id === "more" ? "settings" : id));
      if (base) return base;
      if (typeof label !== "string" || !label.trim() ||
          !(sectionIds.includes(id as Section) || id === "queue" || /^(playlist|station):.+/.test(id))) throw Error();
      return { id, label };
    });
    if (defaults.every(tab => seen.has(tab.id))) return tabs;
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
