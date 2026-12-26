// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
vi.mock("./lib/phone.svelte", async (original) => ({ ...(await original<typeof import("./lib/phone.svelte")>()), isPhone: () => true }));
import TrackList from "./TrackList.svelte";
import { installBackStack, handleHostBack, resetBackStackForTests } from "./lib/back-stack";

const tracks = [
  { id: "t1", provider: "fixture", providerId: "1", title: "Pale Blue Eyes", artist: "The Velvet Underground", album: "VU", durationSeconds: 200 },
  { id: "t2", provider: "fixture", providerId: "2", title: "Candy Says", artist: "The Velvet Underground", album: "VU", durationSeconds: 200 },
];
globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
let cleanup: (() => void) | undefined;
afterEach(() => { cleanup?.(); cleanup = undefined; document.body.innerHTML = ""; });
function render(props: Record<string, unknown>) {
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(TrackList, { target, props: { tracks, presentation: "playlist", ...props } as never });
  cleanup = () => unmount(instance);
  return target;
}

describe("phone track rows are a single play target", () => {
  it("the artist and album names are plain text, never links that open another page", async () => {
    const onArtist = vi.fn(), onAlbum = vi.fn();
    const target = render({ onPlay: vi.fn(), onArtist, onAlbum });
    await tick();
    expect(target.querySelector(".artist-link, .album-link")).toBeNull();
    expect(target.textContent).toContain("The Velvet Underground");
    // The second line is artist and length; the album is in the row's menu.
    expect(target.querySelector("li .track-subtitle")?.textContent?.replace(/\s+/g, " ").trim()).toBe("The Velvet Underground · 3:20");
    expect(onArtist).not.toHaveBeenCalled();
    expect(onAlbum).not.toHaveBeenCalled();
  });

  it("a tap anywhere on the row (not only the title) starts that track on the first tap", async () => {
    const onPlay = vi.fn();
    const target = render({ onPlay, onAlbum: vi.fn() });
    await tick();
    const row = target.querySelector<HTMLElement>("li[data-track-index='0']")!;
    row.querySelector<HTMLElement>(".track-subtitle")!.click();
    expect(onPlay).toHaveBeenCalledTimes(1);
    expect(onPlay.mock.calls[0]![0]).toEqual(tracks[0]);
    // Controls inside the row keep their own action: the actions button does not also play.
    row.querySelector<HTMLElement>("button.row-more, button.more-trigger")?.click();
    expect(onPlay).toHaveBeenCalledTimes(1);
  });
});

describe("phone multi-select", () => {
  function longPress(row: HTMLElement) {
    const down = new Event("pointerdown", { bubbles: true }) as Event & Record<string, unknown>;
    Object.assign(down, { pointerType: "touch", pointerId: 1, clientX: 10, clientY: 10 });
    row.dispatchEvent(down);
    vi.advanceTimersByTime(700);
    const up = new Event("pointerup", { bubbles: true }) as Event & Record<string, unknown>;
    Object.assign(up, { pointerType: "touch", pointerId: 1, clientX: 10, clientY: 10 });
    row.dispatchEvent(up);
    vi.advanceTimersByTime(500); // the click that follows a long press is swallowed for a moment
  }
  it("long press selects the row, taps toggle others, the bar runs queue and play, and the X exits", async () => {
    vi.useFakeTimers();
    try {
      const onPlay = vi.fn(), onQueue = vi.fn(), onSelectionAction = vi.fn();
      const target = render({ onPlay, onQueue, onNext: vi.fn(), onSelectionAction });
      await tick();
      expect(target.querySelector(".selection-bar")).toBeNull();
      longPress(target.querySelector<HTMLElement>("li[data-track-index='0']")!);
      await tick();
      expect(target.querySelector(".selection-bar")?.textContent).toContain("1 selected");
      // A tap on the other row toggles it instead of playing it.
      target.querySelector<HTMLElement>("li[data-track-index='1'] .track-subtitle")!.click();
      await tick();
      expect(target.querySelector(".selection-bar")?.textContent).toContain("2 selected");
      expect(onPlay).not.toHaveBeenCalled();
      const button = (label: string) => [...target.querySelectorAll<HTMLButtonElement>(".selection-bar button")].find(item => item.getAttribute("aria-label") === label)!;
      button("Add to queue").click();
      await vi.advanceTimersByTimeAsync(0);
      expect(onQueue).toHaveBeenCalledTimes(2);
      expect(target.querySelector(".selection-bar")).toBeNull();
      longPress(target.querySelector<HTMLElement>("li[data-track-index='1']")!);
      await tick();
      button("Add to playlist…").click();
      await vi.advanceTimersByTimeAsync(0);
      expect(onSelectionAction).toHaveBeenCalledWith("playlist", [tracks[1]]);
      longPress(target.querySelector<HTMLElement>("li[data-track-index='0']")!);
      await tick();
      target.querySelector<HTMLButtonElement>(".cancel-selection")!.click();
      await tick();
      expect(target.querySelector(".selection-bar")).toBeNull();
    } finally { vi.useRealTimers(); }
  });
});

describe("split long press (default on)", () => {
  function pressAt(row: HTMLElement, x: number) {
    row.getBoundingClientRect = () => ({ left: 0, top: 0, width: 300, height: 56, right: 300, bottom: 56, x: 0, y: 0, toJSON() {} }) as DOMRect;
    const down = new Event("pointerdown", { bubbles: true }) as Event & Record<string, unknown>;
    Object.assign(down, { pointerType: "touch", pointerId: 1, clientX: x, clientY: 10 });
    row.dispatchEvent(down);
    vi.advanceTimersByTime(700);
    const up = new Event("pointerup", { bubbles: true }) as Event & Record<string, unknown>;
    Object.assign(up, { pointerType: "touch", pointerId: 1, clientX: x, clientY: 10 });
    row.dispatchEvent(up);
    vi.advanceTimersByTime(500);
  }
  it("is on unless the user explicitly turned it off", async () => {
    const store = new Map<string, string>();
    vi.stubGlobal("localStorage", { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => void store.set(k, v), removeItem: (k: string) => void store.delete(k) });
    const { rowGesturePrefs } = await import("./lib/row-gesture-prefs.svelte");
    localStorage.removeItem("burrata.row-gestures.v1"); rowGesturePrefs.reload();
    expect(rowGesturePrefs.splitLongPress).toBe(true);
    localStorage.setItem("burrata.row-gestures.v1", JSON.stringify({ swipeRight: "next", splitLongPress: false }));
    rowGesturePrefs.reload();
    expect(rowGesturePrefs.splitLongPress).toBe(false);
    localStorage.removeItem("burrata.row-gestures.v1"); rowGesturePrefs.reload();
    vi.unstubAllGlobals();
  });
  it("in a parent-controlled list (playlist page) the left selects and the right third opens the menu", async () => {
    vi.useFakeTimers();
    try {
      const onRowSelect = vi.fn(), onContext = vi.fn();
      const target = render({ onPlay: vi.fn(), onQueue: vi.fn(), onRowSelect, onContext, selectionMode: false });
      await tick();
      pressAt(target.querySelector<HTMLElement>("li[data-track-index='0']")!, 40);
      expect(onRowSelect).toHaveBeenCalledTimes(1);
      expect(onRowSelect.mock.calls[0]![1].ctrlKey).toBe(true);
      expect(onContext).not.toHaveBeenCalled();
      pressAt(target.querySelector<HTMLElement>("li[data-track-index='1']")!, 260);
      expect(onContext).toHaveBeenCalledTimes(1);
      expect(onRowSelect).toHaveBeenCalledTimes(1);
    } finally { vi.useRealTimers(); }
  });
});

describe("phone row columns", () => {
  it("moves plays into the subtitle and drops the empty duration slot", async () => {
    const withPlays = tracks.map((track, index) => ({ ...track, provenance: { playCount: 48_000_000 - index } })) as never[];
    const target = render({ tracks: withPlays, onPlay: vi.fn(), showPlayCounts: true });
    await tick();
    expect(target.querySelector(".play-count")).toBeNull();
    expect(target.querySelector(".duration-slot")).toBeNull();
    expect(target.querySelector("li .track-subtitle .plays-inline")?.textContent).toMatch(/48M plays/);
  });
});

describe("Back leaves selection mode before the page", () => {
  afterEach(() => resetBackStackForTests());
  it("host Back clears a parent-controlled selection and does not step a page", async () => {
    const goBack = vi.fn(), onCancelSelection = vi.fn();
    installBackStack({ canGoBack: () => true, goBack });
    render({ onPlay: vi.fn(), selectionMode: true, onCancelSelection, selectedTrackIds: ["t1"] });
    await tick();
    expect(handleHostBack()).toBe(true);
    expect(onCancelSelection).toHaveBeenCalledTimes(1);
    expect(goBack).not.toHaveBeenCalled();
  });
  it("Escape also leaves a parent-controlled selection", async () => {
    const onCancelSelection = vi.fn();
    render({ onPlay: vi.fn(), selectionMode: true, onCancelSelection, selectedTrackIds: ["t1"] });
    await tick();
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    expect(onCancelSelection).toHaveBeenCalledTimes(1);
  });
});

describe("reorder without selection mode", () => {
  it("moves the row the menu was opened on", async () => {
    const onReorder = vi.fn();
    const listed = tracks.map((track, index) => ({ ...track, provenance: { playlistPosition: index + 1 } }));
    render({ tracks: listed, reorderable: true, reorderHandles: true, onReorder });
    await tick();
    expect(document.querySelectorAll(".playlist-reorder-handle")).toHaveLength(listed.length);
    document.querySelector('li[data-row-key]')!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    await tick();
    [...document.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent?.trim() === "Move down")!.click();
    await tick();
    expect(onReorder).toHaveBeenCalledWith(0, 1);
  });
});

it("reorders a playlist by dragging the handle with a finger", async () => {
  const onReorder = vi.fn();
  const placed = tracks.map((track, at) => ({ ...track, provenance: { playlistPosition: at + 1 } }));
  const target = render({ tracks: placed, reorderHandles: true, reorderable: true, reorderCount: 2, onReorder });
  await tick();
  const [first, second] = [...target.querySelectorAll<HTMLElement>("li[data-playlist-position]")];
  const handle = first.querySelector<HTMLButtonElement>(".playlist-reorder-handle")!;
  document.elementsFromPoint = () => [second];
  vi.spyOn(second, "getBoundingClientRect").mockReturnValue({ top: 0, height: 100 } as DOMRect);
  const touch = (type: string, clientY: number) => handle.dispatchEvent(Object.assign(new MouseEvent(type, { bubbles: true, clientY }), { pointerType: "touch", pointerId: 7 }));
  touch("pointerdown", 10);
  touch("pointermove", 90);
  touch("pointerup", 90);
  expect(onReorder).toHaveBeenCalledWith(0, 1);
});
