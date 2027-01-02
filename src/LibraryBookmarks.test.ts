// @vitest-environment jsdom
// @ts-expect-error Use Svelte's browser runtime.
import { mount, unmount, tick } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
import LibraryBookmarks from "./LibraryBookmarks.svelte";
// @ts-expect-error Use Svelte browser runtime for lifecycle hooks.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
let instance: ReturnType<typeof mount> | undefined;
afterEach(async () => { if (instance) await unmount(instance); instance = undefined; document.body.innerHTML = ""; vi.unstubAllGlobals(); });
const settle = async () => { for (let i = 0; i < 4; i++) { await new Promise(resolve => setTimeout(resolve, 0)); await tick(); } };

it("lists bookmarks grouped by track, filters through the backend and plays from a position", async () => {
  const track = { id: "t1", title: "Long Mix", artist: "A, B, C & D", provider: "youtube", providerId: "x" };
  const items = [
    { id: "b2", sourceKey: "k", recordingId: "t1", track, positionSeconds: 125, name: "Peak", note: "Best part", createdAt: "", updatedAt: "" },
    { id: "b1", sourceKey: "k", recordingId: "t1", track, positionSeconds: 5, name: "Intro", note: "", createdAt: "", updatedAt: "" },
  ];
  const call = vi.fn(async () => ({ items, total: 2 }));
  const onQuery = vi.fn(), onPlayBookmark = vi.fn();
  instance = mount(LibraryBookmarks, { target: document.body, props: { call, query: "peak", onQuery, onPlayBookmark } });
  await settle();
  expect(call).toHaveBeenCalledWith("list_all_track_bookmarks", { query: "peak", limit: 500, offset: 0 });
  expect(document.querySelectorAll(".bookmark-group")).toHaveLength(1);
  expect(document.querySelector(".bookmark-group header span")?.textContent).toBe("A, B +2 more");
  expect(document.querySelector(".bookmark-group header small")?.textContent).toBe("2 bookmarks");
  const rows = [...document.querySelectorAll<HTMLButtonElement>(".bookmark-row .phone-row-main")];
  expect(rows.map(row => row.closest(".bookmark-row")!.querySelector(".phone-row-meta")?.textContent)).toEqual(["0:05", "2:05"]);
  expect(rows[1]!.textContent).toContain("Best part");
  rows[1]!.click();
  expect(onPlayBookmark).toHaveBeenCalledWith(items[0]);
  const filter = document.querySelector<HTMLInputElement>('[aria-label="Filter bookmarks"]')!;
  filter.value = "intro"; filter.dispatchEvent(new Event("input", { bubbles: true }));
  expect(onQuery).toHaveBeenCalledWith("intro");
});

it("shows compact one-line rows, filters by source, sorts, switches to a flat list and expands a note", async () => {
  const stored = new Map<string, string>();
  vi.stubGlobal("localStorage", { getItem: (key: string) => stored.get(key) ?? null, setItem: (key: string, value: string) => stored.set(key, value), removeItem: (key: string) => stored.delete(key) });
  const song = { id: "s1", title: "Zebra Song", artist: "Solo", provider: "spotify", providerId: "s" };
  const video = { id: "v1", title: "Alpha Video", artist: "Band", provider: "youtube", providerId: "v" };
  const items = [
    { id: "a", sourceKey: "v", recordingId: "v1", track: video, positionSeconds: 30, name: "Chorus", note: "Line one\nLine two", createdAt: "2026-01-01", updatedAt: "2026-01-01" },
    { id: "b", sourceKey: "s", recordingId: "s1", track: song, positionSeconds: 90, name: "Solo", note: "", createdAt: "2026-03-01", updatedAt: "2026-03-01" },
    { id: "c", sourceKey: "s", recordingId: "s1", track: song, positionSeconds: 10, name: "Start", note: "", createdAt: "2026-02-01", updatedAt: "2026-02-01" },
  ];
  const onPlayBookmark = vi.fn();
  instance = mount(LibraryBookmarks, { target: document.body, props: { call: vi.fn(async () => ({ items, total: 3 })), onQuery: vi.fn(), onPlayBookmark } });
  await settle();
  // Grouped by track, most recent first; positions ascend within a track.
  expect([...document.querySelectorAll(".bookmark-group header strong")].map(node => node.textContent)).toEqual(["Zebra Song", "Alpha Video"]);
  expect([...document.querySelectorAll(".bookmark-row .phone-row-title")].map(node => node.textContent)).toEqual(["Start", "Solo", "Chorus"]);
  const click = async (selector: string, label: string) => {
    [...document.querySelectorAll<HTMLButtonElement>(selector)].find(button => button.textContent === label)!.click(); await settle();
  };
  // Group: None is the flat list (the By track layout is the default).
  [...document.querySelectorAll<HTMLButtonElement>('[aria-label="Group by"] button')].find(button => button.textContent === "None")!.click();
  await settle();
  expect(document.querySelector(".bookmark-group")).toBeNull();
  const names = () => [...document.querySelectorAll(".bookmark-row .phone-row-title")].map(node => node.textContent);
  expect(names()).toEqual(["Solo", "Start", "Chorus"]);
  expect(document.querySelector(".bookmark-row .phone-row-subtext")?.textContent).toBe("Zebra Song — Solo");
  await click('[aria-label="Sort by"] [role="radio"]', "Position");
  expect(names()).toEqual(["Start", "Chorus", "Solo"]);
  await click('[aria-label="Sort by"] [role="radio"]', "Track title");
  expect(names()).toEqual(["Chorus", "Start", "Solo"]);
  expect(JSON.parse(stored.get("burrata.list-filter.bookmarks")!)).toMatchObject({ sort: "title", group: "none" });
  // The note shows as a one-line excerpt with the full text on hover or expanded.
  const chorus = document.querySelector(".bookmark-item")!;
  expect(chorus.getAttribute("title")).toBe("Line one\nLine two");
  chorus.querySelector<HTMLButtonElement>(".note-toggle")!.click();
  await settle();
  expect(chorus.querySelector(".bookmark-note-full")?.textContent).toBe("Line one\nLine two");
  // Every row keeps the toggle's width (a spacer when there is no note), so times line up; the toggle is an icon, not a ▾ glyph.
  expect(chorus.querySelector(".note-toggle")?.textContent?.trim()).toBe("");
  expect(chorus.querySelector(".note-toggle svg")).not.toBeNull();
  expect(document.querySelectorAll(".bookmark-item").length).toBe(document.querySelectorAll(".note-toggle, .note-toggle-slot").length);
  await click(".fp-chip", "YouTube");
  expect(names()).toEqual(["Chorus"]);
  document.querySelector<HTMLButtonElement>(".bookmark-row .phone-row-main")!.click();
  expect(onPlayBookmark).toHaveBeenCalledWith(items[0]);
});

it("uses human labels for origin providers such as import and lastfm in Added from", async () => {
  const importedTrack = { id: "i1", title: "Imported Cut", artist: "A", provider: "import", providerId: "i" };
  const lastfmTrack = { id: "l1", title: "Scrobbled Cut", artist: "B", provider: "lastfm", providerId: "l" };
  const items = [
    { id: "b1", sourceKey: "i", recordingId: "i1", track: importedTrack, positionSeconds: 10, name: "Drop", note: "", createdAt: "", updatedAt: "" },
    { id: "b2", sourceKey: "l", recordingId: "l1", track: lastfmTrack, positionSeconds: 20, name: "Break", note: "", createdAt: "", updatedAt: "" },
  ];
  instance = mount(LibraryBookmarks, { target: document.body, props: { call: vi.fn(async () => ({ items, total: 2 })), onQuery: vi.fn(), onPlayBookmark: vi.fn() } });
  await settle();
  const options = [...document.querySelectorAll<HTMLButtonElement>(".fp-chip")].map(opt => opt.textContent);
  expect(options).toContain("Browser import");
  expect(options).toContain("Last.fm");
  expect(options).not.toContain("import");
  expect(options).not.toContain("lastfm");
});

it("shows no count and no empty state when bookmarks cannot be loaded", async () => {
  const call = vi.fn(async () => { throw new Error("Server not reachable."); });
  instance = mount(LibraryBookmarks, { target: document.body, props: { call, query: "", onQuery: vi.fn(), onPlayBookmark: vi.fn() } });
  await settle();
  expect(document.querySelector('[role="alert"]')?.textContent).toContain("Server not reachable.");
  expect(document.body.textContent).not.toContain("0 of 0");
  expect(document.body.textContent).not.toContain("No bookmarks yet");
});

it("loads the next bookmarks when the end of the list comes into view", async () => {
  const seen: Element[] = [];
  vi.stubGlobal("IntersectionObserver", class {
    constructor(private readonly found: (entries: { isIntersecting: boolean }[]) => void) {}
    observe(node: Element) { seen.push(node); queueMicrotask(() => this.found([{ isIntersecting: true }])); }
    disconnect() {}
  });
  const track = { id: "t1", title: "Long Mix", artist: "Artist", provider: "youtube", providerId: "x" };
  const row = (id: string) => ({ id, sourceKey: "k", recordingId: "t1", track, positionSeconds: 5, name: id, note: "", createdAt: "", updatedAt: "" });
  const call = vi.fn(async (_command: string, args?: Record<string, unknown>) => ({ items: [row(args?.offset ? "b2" : "b1")], total: 2 }));
  instance = mount(LibraryBookmarks, { target: document.body, props: { call: call as never, query: "", onQuery: vi.fn(), onPlayBookmark: vi.fn() } });
  await settle(); await settle();
  expect(seen.length).toBeGreaterThan(0);
  expect(call).toHaveBeenCalledWith("list_all_track_bookmarks", { query: null, limit: 500, offset: 1 });
  expect(document.querySelectorAll(".bookmark-row")).toHaveLength(2);
});
