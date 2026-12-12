// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";
import { defaults, dropIndex, isPinned, moveTab, MAX_TABS, PIN_LIMIT_MESSAGE, pinKind, pinTab, readTabs, savePreference, tabKey, unpinTab, type PhoneTab } from "./phone-navigation";

const store = new Map<string, string>();
Object.defineProperty(globalThis, "localStorage", { configurable: true, value: { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => void store.set(k, v), removeItem: (k: string) => void store.delete(k) } });
afterEach(() => store.clear());

const entity = { id: "album:ref:spotify:1", kind: "album" as const, name: "Love & Hate", artist: "Michael Kiwanuka", explicitlySaved: true, trackCount: 10, albumCount: 0 };
// One target of every pinnable kind.
const targets: [string, PhoneTab][] = [
  ["playlist", { id: "playlist:abc", label: "Road trip", art: "https://img.example/p.jpg" }],
  ["Playlists list", { id: "playlists", label: "Playlists" }],
  ["Radio stations list", { id: "radio", label: "Radio stations" }],
  ["station", { id: "station:main", label: "Main Mix", art: "https://img.example/s.png" }],
  ["Queue", { id: "queue", label: "Queue" }],
  ["History", { id: "history", label: "History" }],
  ["Downloaded", { id: "downloaded", label: "Downloaded" }],
  ["Folders", { id: "folders", label: "Folders" }],
  ["Bookmarks", { id: "bookmarks", label: "Bookmarks" }],
  ["Notes", { id: "notes", label: "Notes" }],
  ["artist", { id: "artist:musicbrainz:abc", label: "Michael Kiwanuka" }],
  ["library artist", { id: "artist:library:artist:ref:spotify:1", label: "Artist", entity: { ...entity, id: "artist:ref:spotify:1", kind: "artist" as const } }],
  ["album", { id: "album:album:ref:spotify:1", label: "Love & Hate", art: "https://img.example/a.jpg", entity }],
];

describe("pinning to the tab bar", () => {
  it.each(targets)("pins and unpins %s, keeping Settings last", (_name, page) => {
    const pinned = pinTab(defaults, page);
    expect(pinned.error).toBeUndefined();
    expect(pinned.tabs.map(tab => tab.id)).toEqual(["library", "search", page.id, "settings"]);
    expect(isPinned(pinned.tabs, page.id)).toBe(true);
    expect(pinTab(pinned.tabs, page).error).toBe("pinned");
    expect(unpinTab(pinned.tabs, page.id)).toEqual(defaults);
  });
  it.each(targets)("persists %s per device and restores it, including thumbnail and entity", (_name, page) => {
    savePreference(tabKey, JSON.stringify(pinTab(defaults, page).tabs));
    expect(readTabs().find(tab => tab.id === page.id)).toEqual(page);
  });
  it("refuses a sixth tab and tells the user how to make room", () => {
    const full = pinTab(pinTab(defaults, targets[0]![1]).tabs, targets[1]![1]).tabs;
    expect(full).toHaveLength(MAX_TABS);
    const refused = pinTab(full, targets[2]![1]);
    expect(refused.error).toBe("limit");
    expect(refused.tabs).toBe(full);
    expect(PIN_LIMIT_MESSAGE).toBe("Five tabs pinned. Remove one in Settings → Tab bar.");
  });
  it("never unpins the fixed tabs and ignores unsafe thumbnails and stored junk", () => {
    expect(unpinTab(defaults, "library")).toEqual(defaults);
    savePreference(tabKey, JSON.stringify([...defaults, { id: "playlist:x", label: "X", art: "javascript:alert(1)" }]));
    expect(readTabs().find(tab => tab.id === "playlist:x")?.art).toBeUndefined();
    savePreference(tabKey, JSON.stringify([...defaults, { id: "album:x", label: "No entity" }]));
    expect(readTabs()).toEqual(defaults);
  });
  it("classifies pins for icons and reorders by drag", () => {
    expect(["playlist:1", "station:1", "queue", "artist:a:b", "album:z", "history"].map(pinKind)).toEqual(["playlist", "station", "queue", "artist", "album", "section"]);
    const tabs = pinTab(pinTab(defaults, targets[0]![1]).tabs, targets[3]![1]).tabs; // library search playlist station settings
    expect(moveTab(tabs, 3, 2).map(tab => tab.id)).toEqual(["library", "search", "station:main", "playlist:abc", "settings"]);
    expect(moveTab(tabs, 1, 1)).toBe(tabs);
    expect(dropIndex([10, 30, 50], 5)).toBe(0);
    expect(dropIndex([10, 30, 50], 35)).toBe(2);
    expect(dropIndex([10, 30, 50], 500)).toBe(2);
  });
});
