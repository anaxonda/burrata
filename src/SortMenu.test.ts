// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Exercise Svelte browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
// @ts-expect-error node types are not in the frontend tsconfig; the test reads source files as text.
import { readFileSync } from "node:fs";
import SortMenu from "./SortMenu.svelte";
import ListHeader from "./ListHeader.svelte";
import * as phoneLayout from "./lib/phone.svelte";
import type { ListFilterSpec } from "./lib/list-filters";

const options = [
  { id: "title", label: "Title" }, { id: "artist", label: "Artist" }, { id: "release", label: "Release date" },
  { id: "recent", label: "Date added" }, { id: "bpm", label: "BPM" }, { id: "plays", label: "Plays" },
];
afterEach(() => { document.body.innerHTML = ""; vi.restoreAllMocks(); });

describe("SortMenu", () => {
  for (const phone of [false, true]) {
    it(`opens a grouped menu with direction first and flips direction on the active field (${phone ? "phone" : "wide"})`, async () => {
      vi.spyOn(phoneLayout, "isPhone").mockReturnValue(phone);
      const calls: [string, string][] = [];
      const instance = mount(SortMenu, { target: document.body, props: { options, field: "recent", dir: "desc", defaultField: "title", onchange: (f: string, d: string) => calls.push([f, d]) } });
      const button = document.querySelector<HTMLButtonElement>(".sort-menu-button")!;
      expect(button.getAttribute("aria-label")).toBe("Sort: date added, newest first");
      expect(button.classList.contains("active")).toBe(true);
      button.click(); await tick();
      const menu = document.querySelector(phone ? "dialog.phone-sheet" : ".sm-popover")!;
      const segmented = [...menu.querySelectorAll(".sm-dir button")].map(b => b.textContent);
      expect(segmented).toEqual(["Oldest first", "Newest first"]);
      expect([...menu.querySelectorAll(".sm-heading")].map(h => h.textContent)).toEqual(["Basic", "Dates", "Music", "Popularity"]);
      menu.querySelector<HTMLButtonElement>('[data-sort="recent"]')!.click();
      menu.querySelector<HTMLButtonElement>('[data-sort="title"]')!.click();
      expect(calls).toEqual([["recent", "asc"], ["title", "asc"]]);
      void unmount(instance);
    });
  }

  it("a click outside closes the sort or filter menu without reaching the row underneath", async () => {
    vi.spyOn(phoneLayout, "isPhone").mockReturnValue(false);
    const row = document.createElement("button"); document.body.append(row);
    const played = vi.fn(); row.addEventListener("click", played);
    const press = async (el: Element) => { el.dispatchEvent(new Event("pointerdown", { bubbles: true })); (el as HTMLElement).click(); await tick(); };
    const sort = mount(SortMenu, { target: document.body, props: { options, field: "recent", dir: "desc", defaultField: "title", onchange: () => {} } });
    const header = mount(ListHeader, { target: document.body, props: { options: (() => {}) as never, noun: "track" } });
    for (const button of document.querySelectorAll<HTMLButtonElement>(".sort-menu-button, .list-header-options")) {
      played.mockClear();
      await press(button);
      expect(button.getAttribute("aria-expanded")).toBe("true");
      await press(row);
      expect(button.getAttribute("aria-expanded")).toBe("false");
      expect(played).not.toHaveBeenCalled();
      await press(row);
      expect(played).toHaveBeenCalledTimes(1);
      // Its own button closes it too, and does not open it again with the same click.
      await press(button); await press(button);
      expect(button.getAttribute("aria-expanded")).toBe("false");
      // Also when the press is held for long.
      await press(button);
      vi.useFakeTimers();
      try {
        button.dispatchEvent(new Event("pointerdown", { bubbles: true })); await tick();
        expect(button.getAttribute("aria-expanded")).toBe("false");
        vi.advanceTimersByTime(2000);
        button.dispatchEvent(new Event("pointerup", { bubbles: true })); button.click(); await tick();
        expect(button.getAttribute("aria-expanded")).toBe("false");
      } finally { vi.useRealTimers(); }
    }
    expect(document.querySelectorAll(".sort-menu-button, .list-header-options").length).toBe(2);
    void unmount(sort); void unmount(header);
  });

  it("writes the current order beside the icon where the page asks for it", () => {
    const show = (props: Record<string, unknown>) => mount(SortMenu, { target: document.body, props: { options, field: "recent", dir: "desc", defaultField: "title", onchange: () => {}, ...props } as never });
    const plain = show({});
    expect(document.querySelector(".sort-menu-order")).toBeNull();
    void unmount(plain);
    const named = show({ showOrder: true });
    expect(document.querySelector(".sort-menu-button .sort-menu-order")?.textContent).toBe(options.find(option => option.id === "recent")!.label);
    void unmount(named);
  });

  it("ListHeader draws the sort icon in the toolbar and the filter panel no longer holds Sort", async () => {
    vi.spyOn(phoneLayout, "isPhone").mockReturnValue(true);
    const spec: ListFilterSpec = { id: "t-sortmenu", sorts: [{ id: "title" }, { id: "artist" }], show: ["liked"] };
    const filter = { sort: "title", dir: "asc" as const, show: [], sources: [], types: [], length: "" as const, view: "", group: "", extras: {} };
    const instance = mount(ListHeader, { target: document.body, props: { listName: "Tracks", spec, filter } });
    expect(document.querySelector(".sort-menu-button")).not.toBeNull();
    document.querySelector<HTMLButtonElement>('button[aria-label="Filter"]')!.click(); await tick();
    expect(document.querySelector("dialog.phone-sheet [data-sort]")).toBeNull();
    void unmount(instance);
  });
});

describe("phone list pages all use the shared in-toolbar filter field", () => {
  it("renders the filter field on a phone without a tap", async () => {
    vi.spyOn(phoneLayout, "isPhone").mockReturnValue(true);
    const instance = mount(ListHeader, { target: document.body, props: { listName: "Playlist", value: "" } });
    const input = document.querySelector<HTMLInputElement>('[data-testid="list-filter"] input')!;
    expect(input.getAttribute("aria-label")).toBe("Filter Playlist");
    void unmount(instance);
  });
  const pages = ["App", "RemotePlaylistDetail", "LibraryBrowser", "AlbumDetailView", "ArtistPage", "ArtistHistory", "PlaybackQueuePanel", "SearchPanel", "RadioView", "DownloadsList", "DirectoryBrowser", "LibraryComposers", "LibraryBookmarks", "LibraryNotes", "ClassicalWorks"];
  for (const page of pages) {
    it(`${page} renders a ListHeader`, () => { expect(readFileSync(`src/${page}.svelte`, "utf8")).toContain("<ListHeader"); });
  }
});

describe("SortMenu keyboard and availability", () => {
  const mk = (props: Record<string, unknown>) => mount(SortMenu, { target: document.body, props: { options, field: "title", dir: "asc", onchange: () => {}, ...props } });
  const key = (el: Element | null, k: string) => { el!.dispatchEvent(new KeyboardEvent("keydown", { key: k, bubbles: true, cancelable: true })); };
  it("opens with ArrowDown, focuses the active field, roves with arrows without selecting, and Escape returns focus", async () => {
    vi.spyOn(phoneLayout, "isPhone").mockReturnValue(false);
    const calls: string[][] = [];
    const instance = mk({ field: "artist", onchange: (f: string, d: string) => calls.push([f, d]) });
    const trigger = document.querySelector<HTMLButtonElement>(".sort-menu-button")!;
    trigger.focus(); key(trigger, "ArrowDown"); await tick(); await tick();
    expect(trigger.getAttribute("aria-expanded")).toBe("true");
    const radios = [...document.querySelectorAll<HTMLElement>('[role="radio"]')];
    expect(radios.filter(r => r.tabIndex === 0).map(r => r.dataset.sort)).toEqual(["artist"]);
    expect(document.activeElement).toBe(document.querySelector('[data-sort="artist"]'));
    key(document.activeElement, "ArrowDown");
    expect(document.activeElement).not.toBe(document.querySelector('[data-sort="artist"]'));
    expect(calls).toEqual([]);
    const dirs = document.querySelectorAll<HTMLButtonElement>(".sm-dir button");
    dirs[0]!.focus(); key(dirs[0]!, "ArrowRight");
    expect(document.activeElement).toBe(dirs[1]);
    key(document.activeElement, "Escape"); await tick();
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
    expect(document.activeElement).toBe(trigger);
    void unmount(instance);
  });
  it("skips unavailable fields and never applies a direction for one", async () => {
    vi.spyOn(phoneLayout, "isPhone").mockReturnValue(false);
    const calls: string[][] = [];
    const instance = mk({ field: "bpm", options: options.map(o => ({ ...o, disabled: o.id === "bpm" || o.id === "plays" })), onchange: (f: string, d: string) => calls.push([f, d]) });
    document.querySelector<HTMLButtonElement>(".sort-menu-button")!.click(); await tick();
    expect(document.querySelector('[data-sort="bpm"]')!.getAttribute("tabindex")).toBe("-1");
    expect(document.querySelectorAll('[role="radio"][tabindex="0"]').length).toBe(1);
    const first = document.querySelector('[role="radio"][tabindex="0"]')!;
    expect(first.getAttribute("aria-disabled")).toBeNull();
    document.querySelectorAll<HTMLButtonElement>(".sm-dir button")[1]!.click();
    // Unavailable fields other than the active one are not listed.
    expect(document.querySelector('[data-sort="plays"]')).toBeNull();
    expect(calls).toEqual([]);
    void unmount(instance);
  });
  it("hides the direction control for original order and lists no unavailable rows on a phone", async () => {
    vi.spyOn(phoneLayout, "isPhone").mockReturnValue(true);
    const instance = mk({ field: "original", options: [{ id: "original", label: "Original order" }, ...options.map(o => ({ ...o, disabled: o.id === "release" || o.id === "bpm" }))] });
    document.querySelector<HTMLButtonElement>(".sort-menu-button")!.click(); await tick();
    expect(document.querySelector(".sm-dir.sm-dir-hidden")).not.toBeNull();
    expect([...document.querySelectorAll("[data-sort]")].map(row => (row as HTMLElement).dataset.sort)).toEqual(["original", "title", "artist", "recent", "plays"]);
    expect(document.body.textContent).not.toContain("unavailable");
    void unmount(instance);
  });
  it("uses the top-layer popover, a scrollable bound, and no stale phone rule hides the queue sort", () => {
    const css = readFileSync("src/phone-layout.css", "utf8");
    expect(css).not.toMatch(/tools-open\) \.queue-sort-upcoming/);
    const src = readFileSync("src/SortMenu.svelte", "utf8");
    expect(src).toContain('popover={canPopover ? "manual" : undefined}');
    expect(src).toMatch(/max-height: calc\(100dvh - 16px\); overflow: auto/);
  });
});
