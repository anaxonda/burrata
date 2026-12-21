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

  it("ListHeader draws the sort icon in the toolbar and the filter panel no longer holds Sort", async () => {
    vi.spyOn(phoneLayout, "isPhone").mockReturnValue(true);
    const spec: ListFilterSpec = { id: "t-sortmenu", sorts: [{ id: "title" }, { id: "artist" }], show: ["liked"] };
    const filter = { sort: "title", dir: "asc" as const, show: [], sources: [], types: [], length: "" as const, view: "", group: "", extras: {} };
    const instance = mount(ListHeader, { target: document.body, props: { listName: "Tracks", spec, filter } });
    expect(document.querySelector(".sort-menu-button")).not.toBeNull();
    document.querySelector<HTMLButtonElement>('button[aria-label="Sort and filter"]')!.click(); await tick();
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
  const pages = ["App", "RemotePlaylistDetail", "LibraryBrowser", "AlbumDetailView", "ArtistPage", "ArtistHistory", "PlaybackQueuePanel", "SearchPanel", "RadioView", "DownloadsList", "DirectoryBrowser", "LibraryComposers", "LibraryBookmarks", "LibraryNotes", "ClassicalWorks", "GuestLibrary"];
  for (const page of pages) {
    it(`${page} renders a ListHeader`, () => { expect(readFileSync(`src/${page}.svelte`, "utf8")).toContain("<ListHeader"); });
  }
});
