// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";
import { defaults, dropIndex, fixed, isPinned, MAX_TABS, moveTab, optionalTabs, readTabs, savePreference, setTabEnabled, tabKey } from "./phone-navigation";

const store = new Map<string, string>();
Object.defineProperty(globalThis, "localStorage", { configurable: true, value: { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => void store.set(k, v), removeItem: (k: string) => void store.delete(k) } });
afterEach(() => store.clear());
const ids = (tabs: { id: string }[]) => tabs.map(tab => tab.id);

describe("tab bar choices", () => {
  it("offers the optional tabs and keeps Library, Search and the settings tab fixed", () => {
    expect(ids(optionalTabs)).toEqual(["queue", "playlists", "artists", "albums", "works", "radio", "history", "downloaded", "folders", "bookmarks", "notes"]);
    expect(["library", "search", "more", "settings"].every(fixed)).toBe(true);
    expect(setTabEnabled(defaults, "library", false)).toBe(defaults);
  });
  it("offers Composers as an optional tab labelled Composers", () => {
    expect(optionalTabs.find(tab => tab.id === "works")?.label).toBe("Composers");
    expect(ids(setTabEnabled(defaults, "works", true))).toEqual(["library", "search", "works", "settings"]);
  });
  it("adds before the fixed tab and removes again", () => {
    const withQueue = setTabEnabled(defaults, "queue", true);
    expect(ids(withQueue)).toEqual(["library", "search", "queue", "settings"]);
    expect(isPinned(withQueue, "queue")).toBe(true);
    expect(setTabEnabled(withQueue, "queue", true)).toBe(withQueue);
    expect(ids(setTabEnabled(withQueue, "queue", false))).toEqual(ids(defaults));
  });
  it("refuses a sixth tab", () => {
    const full = setTabEnabled(setTabEnabled(defaults, "queue", true), "history", true);
    expect(full).toHaveLength(MAX_TABS);
    expect(setTabEnabled(full, "notes", true)).toBe(full);
  });
  it("persists order and choices per device", () => {
    const tabs = moveTab(setTabEnabled(setTabEnabled(defaults, "queue", true), "history", true), 3, 2);
    savePreference(tabKey, JSON.stringify(tabs));
    expect(ids(readTabs())).toEqual(["library", "search", "history", "queue", "settings"]);
  });
  it("migrates old pins: list-type pins stay, playlist, station, artist and album pins go", () => {
    savePreference(tabKey, JSON.stringify([
      { id: "library", label: "Library" }, { id: "search", label: "Search" },
      { id: "playlist:abc", label: "Road trip" }, { id: "queue", label: "Queue" },
      { id: "station:main", label: "Main" }, { id: "album:x", label: "A", entity: {} }, { id: "more", label: "More" },
    ]));
    expect(ids(readTabs())).toEqual(["library", "search", "queue", "settings"]);
    savePreference(tabKey, JSON.stringify([{ id: "library" }, { id: "playlists", label: "Playlists" }]));
    expect(readTabs()).toBe(defaults);
  });
  it("finds the row a dragged tab lands on", () => {
    expect(moveTab(defaults, 1, 1)).toBe(defaults);
    expect(dropIndex([10, 30, 50], 5)).toBe(0);
    expect(dropIndex([10, 30, 50], 35)).toBe(2);
    expect(dropIndex([10, 30, 50], 500)).toBe(2);
  });
});
