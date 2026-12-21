import { NAV_SECTIONS, SECTION_IDS, type SectionId } from "./nav-sections";

/** Section labels by id, from the shared navigation model (lib/nav-sections.ts). */
export const sections = Object.fromEntries(NAV_SECTIONS.map(section => [section.id, section.label])) as Record<SectionId, string>;
export type Section = SectionId;
export const sectionIds: Section[] = SECTION_IDS;
export const defaults = [
  { id: "library", label: "Library" }, { id: "search", label: "Search" }, { id: "settings", label: "Settings" },
];
/** Bottom-bar tab. Library, Search and the Settings/More tab are fixed; the rest are chosen in Settings → Tab bar. */
export type PhoneTab = { id: string; label: string };
export const MAX_TABS = 5;
export const TAB_LIMIT_NOTE = "Five tabs is the limit. Turn one off to add another.";
/** Optional list-type tabs, in the order Settings offers them. */
export const optionalTabs: PhoneTab[] = [
  { id: "queue", label: "Queue" },
  ...NAV_SECTIONS.filter(section => section.id !== "tracks").map(({ id, label }) => ({ id, label })),
];
/** The fixed settings tab is "more" in this layout; "settings" is accepted too. */
export const fixed = (id: string) => id === "library" || id === "search" || id === "more" || id === "settings";
export const tabKey = "burrata.phone.tabs";
export const sectionKey = "burrata.phone.library";

/**
 * Saved tabs. Tolerant: the fixed Settings tab may be "more" or "settings". Old item pins (a playlist, station, artist
 * or album) are dropped; list-type pins (Queue, Playlists, ...) are kept.
 */
export function readTabs(): PhoneTab[] {
  try {
    const saved = JSON.parse(localStorage.getItem(tabKey) ?? "null");
    if (!Array.isArray(saved)) return defaults;
    const seen = new Set<string>();
    const tabs: PhoneTab[] = [];
    for (const item of saved) {
      // "More" was replaced by Settings: carry an old tab list over.
      const id = item?.id === "more" ? "settings" : item?.id;
      if (typeof id !== "string" || seen.has(id)) continue;
      const base = defaults.find(tab => tab.id === id) ?? (id === "settings" ? { id, label: "Settings" } : optionalTabs.find(tab => tab.id === id));
      if (!base) continue;
      seen.add(id);
      tabs.push(base);
    }
    if (!seen.has("library") || !seen.has("search") || !seen.has("settings")) return defaults;
    return tabs.slice(0, MAX_TABS);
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

export const isPinned = (tabs: PhoneTab[], id: string) => tabs.some(tab => tab.id === id);
export const tabsFull = (tabs: PhoneTab[]) => tabs.length >= MAX_TABS;

/** Turn an optional tab on or off. New tabs go before the fixed last tab. Fixed tabs never change; a full bar refuses additions. */
export function setTabEnabled(tabs: PhoneTab[], id: string, on: boolean): PhoneTab[] {
  if (fixed(id)) return tabs;
  const has = isPinned(tabs, id);
  if (!on) return has ? tabs.filter(tab => tab.id !== id) : tabs;
  const tab = optionalTabs.find(item => item.id === id);
  if (has || !tab || tabsFull(tabs)) return tabs;
  const next = [...tabs];
  const last = next.length - 1;
  next.splice(last >= 0 && (next[last]!.id === "more" || next[last]!.id === "settings") ? last : next.length, 0, tab);
  return next;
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

/** The section phone startup restores. An older install may have saved "downloaded"; that now opens Download activity, which has no Library home, so start on the default instead. */
export function startupSection(): Section {
  const saved = readSection();
  return saved === "downloaded" ? "playlists" : saved;
}
