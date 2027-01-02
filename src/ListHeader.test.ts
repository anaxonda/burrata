// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Node types are not part of the app config.
import { readFileSync } from "node:fs";
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount, createRawSnippet } from "../node_modules/svelte/src/index-client.js";
// @ts-expect-error Use the same client runtime for the component's flushSync and the test's mount.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import ListHeader from "./ListHeader.svelte";
import * as phoneLayout from "./lib/phone.svelte";
import { TRACK_ACTIONS, PRIMARY_ACTIONS, OVERFLOW_ACTIONS } from "./lib/track-actions";
import { defaultState, type ListFilterSpec } from "./lib/list-filters";
import SelectionBar from "./SelectionBar.svelte";

const options = createRawSnippet(() => ({ render: () => `<label>Sort<select aria-label="Sort tracks"><option>Title</option></select></label>` }));

describe("ListHeader", () => {
  afterEach(() => { document.body.innerHTML = ""; });
  it("restores phone toolbar actions before the browser handles Tab from the filter", async () => {
    vi.spyOn(phoneLayout, "isPhone").mockReturnValue(true);
    const instance = mount(ListHeader, { target: document.body, props: { listName: "Tracks", value: "" } });
    try {
      const input = document.querySelector<HTMLInputElement>(".list-header-search")!;
      const field = input.closest(".list-header-filter")!;
      input.focus();
      await tick();
      expect(field.classList.contains("focused")).toBe(true);
      const tab = new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true });
      input.dispatchEvent(tab);
      expect(tab.defaultPrevented).toBe(false);
      expect(field.classList.contains("focused")).toBe(false);
    } finally {
      await unmount(instance);
      vi.restoreAllMocks();
    }
  });

  it("reserves room for a wrapping desktop filter footer when scrolling to Apply", async () => {
    vi.spyOn(phoneLayout, "isPhone").mockReturnValue(false);
    const observers = new Map<Element, () => void>();
    vi.stubGlobal("ResizeObserver", class {
      constructor(private run: () => void) {}
      observe(el: Element) { observers.set(el, this.run); }
      disconnect() { for (const [el, callback] of observers) if (callback === this.run) observers.delete(el); }
    });
    const spec: ListFilterSpec = { id: "release-songs", release: true };
    const instance = mount(ListHeader, { target: document.body, props: { listName: "Tracks", spec, filter: defaultState(spec), resultCount: 5 } });
    try {
      const popover = document.querySelector<HTMLElement>(".list-header-popover")!;
      popover.showPopover = vi.fn();
      popover.hidePopover = vi.fn();
      const footer = popover.querySelector<HTMLElement>(".fp-footer")!;
      const scroller = popover.querySelector<HTMLElement>(".list-option-controls")!;
      let height = 60;
      Object.defineProperty(footer, "offsetHeight", { get: () => height });
      document.querySelector<HTMLButtonElement>(".list-header-options")!.click();
      await tick();
      expect(scroller.style.scrollPaddingBlockEnd).toBe("64px");
      height = 96;
      observers.get(footer)!();
      expect(scroller.style.scrollPaddingBlockEnd).toBe("100px");
      document.querySelector<HTMLButtonElement>(".list-header-options")!.click();
      await tick();
      expect(observers.has(footer)).toBe(false);
    } finally {
      await unmount(instance);
      vi.unstubAllGlobals();
      vi.restoreAllMocks();
    }
  });

  for (const [name, phone] of [["412 px phone", true], ["1280 px wide", false]] as const) {
    it(`renders the quiet filter line and one options button, sheet/popover without the query (${name})`, async () => {
      vi.spyOn(phoneLayout, "isPhone").mockReturnValue(phone);
      const instance = mount(ListHeader, { target: document.body, props: { listName: "Tracks", options, activeCount: 2 } });
      const input = document.querySelector<HTMLInputElement>('input[type="search"]')!;
      expect(input.placeholder).toBe("Filter Tracks…");
      const button = document.querySelector<HTMLButtonElement>('button[aria-label="Sort and filter"]')!;
      expect(button.classList.contains("icon-button")).toBe(true);
      expect(button.classList.contains("active")).toBe(true);
      expect(button.textContent?.trim()).toBe("");
      expect(document.getElementById(button.getAttribute("aria-describedby")!)?.textContent).toBe("2 active filters");
      expect(button.getAttribute("aria-expanded")).toBe("false");
      button.focus();
      button.click();
      await tick();
      expect(button.getAttribute("aria-expanded")).toBe("true");
      const panel = document.querySelector(phone ? "dialog.phone-sheet" : ".list-header-popover")!;
      expect(panel.querySelector('select[aria-label="Sort tracks"]')).not.toBeNull();
      expect(panel.querySelector('input[type="search"]')).toBeNull();
      const done = [...panel.querySelectorAll("button")].find(action => action.textContent === "Done")!;
      done.focus();
      // The phone sheet returns focus only after keyboard use (restore-focus.ts): after a pointer tap nothing stays focused on the trigger.
      document.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
      done.click();
      await tick();
      expect(button.getAttribute("aria-expanded")).toBe("false");
      expect(document.activeElement).toBe(button);
      void unmount(instance);
      document.body.innerHTML = "";
      vi.restoreAllMocks();
    });
  }
});

describe("shared action list", () => {
  it("offers Soulseek sharing in the overflow menu with the per-selection wording, only when supplied", async () => {
    globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
    Object.defineProperty(HTMLDialogElement.prototype, "showModal", { configurable: true, value: function (this: HTMLDialogElement) { this.setAttribute("open", ""); } });
    const run = vi.fn();
    const instance = mount(SelectionBar, { target: document.body, props: { count: 2, actions: { play: () => {}, share: run }, labels: { share: "Stop sharing" }, onCancel: () => {} } });
    document.querySelector<HTMLButtonElement>(".action-more")!.click(); await tick();
    const item = [...document.querySelectorAll<HTMLButtonElement>('.selection-menu button')].find(b => b.textContent?.trim() === "Stop sharing")!;
    item.click(); expect(run).toHaveBeenCalledTimes(1);
    void unmount(instance); document.body.innerHTML = "";
    const bare = mount(SelectionBar, { target: document.body, props: { count: 2, actions: { play: () => {} }, onCancel: () => {} } });
    expect(document.querySelector(".action-more")).toBeNull();
    void unmount(bare); document.body.innerHTML = "";
  });
  it("bar shows exactly the supplied primary actions in the shared order", () => {
    const actions = Object.fromEntries(TRACK_ACTIONS.map(a => [a.id, () => {}]));
    const instance = mount(SelectionBar, { target: document.body, props: { count: 2, actions, onCancel: () => {} } });
    const labels = [...document.querySelectorAll(".selection-bar button.selection-action")].map(b => b.getAttribute("aria-label") ?? b.textContent?.trim());
    const expected = [...PRIMARY_ACTIONS.map(id => TRACK_ACTIONS.find(a => a.id === id)!.label), "More selection actions", "Cancel"];
    expect(labels).toEqual(expected);
    expect(OVERFLOW_ACTIONS.length).toBeGreaterThan(0);
    void unmount(instance);
    document.body.innerHTML = "";
  });
});

const sources = import.meta.glob("./*.svelte", { query: "?raw", import: "default", eager: true }) as Record<string, string>;
const source = (name: string): string => sources[`./${name}.svelte`] ?? "";
describe("every list uses the shared header", () => {
  it("no list renders the old ListFilter field", () => {
    for (const [file, text] of Object.entries(sources).filter(([file]) => !file.endsWith("/ListFilter.svelte"))) expect(text, file).not.toContain("<ListFilter");
  });
  it.each(["LibraryBrowser", "AlbumDetailView", "ArtistPage", "SearchPanel", "PlaybackQueuePanel", "DirectoryBrowser", "RadioView", "App", "LibraryComposers", "ClassicalWorks", "RemotePlaylistDetail", "SubsonicLibrary", "LibraryBookmarks", "LibraryNotes", "DownloadsList"])("%s renders ListHeader", (name: string) => {
    expect(source(name)).toContain("<ListHeader");
  });
});

describe("no list renders its own filter or sort controls", () => {
  // ArtistHistory shows a fixed recent-plays list; RemotePlaylists is a catalog search form, not a list filter.
  // RegionalSongChart's ListHeader is in the page that shows it (ArtistPlaces). Concerts uses ListHeader for
  // its concert list and keeps catalog search forms for artists, venues and songs.
  const exempt = new Set(["ArtistHistory", "RemotePlaylists", "ListHeader", "RegionalSongChart", "LiveConcerts"]);
  const withTracks = Object.entries(sources).filter(([file, text]) => text.includes("<TrackList") && !exempt.has(file.replace(/^\.\/|\.svelte$/g, "")));
  it("every file that renders a TrackList uses ListHeader", () => {
    expect(withTracks.length).toBeGreaterThan(8);
    for (const [file, text] of withTracks) expect(text, file).toContain("<ListHeader");
  });
  it("no filter or search text field is rendered outside ListHeader", () => {
    for (const [file, text] of withTracks) {
      expect(text, file).not.toMatch(/<input(?![^>]*type="checkbox")(?![^>]*(destinations|artist name|by year|Search music))[^>]*aria-label=["{`][^>]*(Filter|Search)[^>]*>/);
      expect(text.replace(/<input[^>]*Search music[^>]*>/, ""), file).not.toMatch(/<input[^>]*type="search"/);
    }
  });
});

describe("every selection surface uses the shared SelectionBar", () => {
  it.each(["TrackList", "SearchPanel", "PlaybackQueuePanel"])("%s renders SelectionBar", (name: string) => {
    expect(source(name)).toContain("<SelectionBar");
  });
  it("no list keeps a private selection bar", () => {
    expect(source("TrackList")).not.toContain("phone-selection-bar");
    expect(source("SearchPanel")).not.toContain("add-search-selected");
  });
});

// DOM layout is checked in App.integration; preserve the measured origin used by
// large desktop and phone lists when their search row moves below the banner.
describe("playlist search scroll origin", () => {
  it("includes both banner and search heights in virtual row offsets", () => {
    const app = source("App");
    expect(app).toContain("(playlistHeroVisible ? playlistIntroHeight : 0) + trackFilterHeight");
    expect(app).toContain("scrollTop - trackRowsStart");
    expect(app).toContain("index * rowHeight + trackRowsStart");
    expect(app).toContain("if (top < seen + stickyHeight) setOffsetWithin(table, top - stickyHeight)");
    expect(app).toContain('bind:offsetHeight={playlistSearchHeight}');
  });

  it("with a spec: draws the shared panel, badges non-default state, and the phone sheet has one close and no footer", async () => {
    const spec: ListFilterSpec = { id: "hdr", sorts: [{ id: "recent" }, { id: "title" }], show: ["liked"] };
    for (const phone of [true, false]) {
      vi.spyOn(phoneLayout, "isPhone").mockReturnValue(phone);
      const filter = { ...defaultState(spec), show: ["liked" as const] };
      const instance = mount(ListHeader, { target: document.body, props: { listName: "Tracks", spec, filter, resultCount: 5 } });
      const button = document.querySelector<HTMLButtonElement>('button[aria-label="Filter"]')!;
      expect(button.classList.contains("active")).toBe(true);
      expect(document.getElementById(button.getAttribute("aria-describedby")!)?.textContent).toBe("1 active filter");
      button.click(); await tick();
      expect(document.querySelector('[data-testid="filter-panel"]')).not.toBeNull();
      expect(document.querySelector(".fp-count")?.textContent).toBe("5 tracks");
      expect([...document.querySelectorAll("button")].some(b => b.textContent === "Done" || b.textContent === "Cancel")).toBe(false);
      if (phone) expect(document.querySelectorAll(".sheet-close")).toHaveLength(1);
      void unmount(instance); document.body.innerHTML = ""; vi.restoreAllMocks();
    }
  });

  it("is a quiet funnel line: names the list and its size, shows the count while filtering, clears with ✕", async () => {
    vi.spyOn(phoneLayout, "isPhone").mockReturnValue(false);
    const instance = mount(ListHeader, { target: document.body, props: { listName: "Liked Songs", resultCount: 312, noun: "track", totalCount: 312, value: "" } });
    const line = document.querySelector<HTMLElement>('[data-testid="list-filter"]')!;
    expect(line.querySelector("svg")).not.toBeNull();
    expect(line.querySelector("input")!.placeholder).toBe("Filter 312 tracks…");
    expect(line.querySelector(".filter-count")).toBeNull();
    const input = line.querySelector<HTMLInputElement>("input")!;
    input.value = "night"; input.dispatchEvent(new Event("input", { bubbles: true }));
    await tick();
    expect(line.classList.contains("active")).toBe(true);
    expect(line.querySelector(".filter-count")?.textContent).toContain("312 of 312");
    line.querySelector<HTMLButtonElement>(".filter-clear")!.click();
    await tick();
    expect(input.value).toBe("");
    expect(line.querySelector(".filter-count")).toBeNull();
    void unmount(instance);
    document.body.innerHTML = "";
  });

  it("shortens a placeholder that does not fit the bar, keeping the full text as the field's name", async () => {
    vi.spyOn(phoneLayout, "isPhone").mockReturnValue(true);
    let width = 90;
    let resize = () => {};
    vi.stubGlobal("ResizeObserver", class { constructor(run: () => void) { resize = run; } observe() {} disconnect() {} });
    vi.spyOn(HTMLInputElement.prototype, "clientWidth", "get").mockImplementation(() => width);
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue({ font: "", measureText: (text: string) => ({ width: text.length * 7 }) } as never);
    const instance = mount(ListHeader, { target: document.body, props: { listName: "Results", resultCount: 115, noun: "result" } });
    await tick();
    const input = document.querySelector<HTMLInputElement>("input")!;
    expect(input.placeholder).toBe("Filter…");
    expect(input.getAttribute("aria-label")).toBe("Filter 115 results");
    width = 300; resize(); await tick();
    expect(input.placeholder).toBe("Filter 115 results…");
    expect(input.getAttribute("aria-label")).toBe("Filter Results");
    void unmount(instance);
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  it("on a phone always shows the filter field in the toolbar row and filters as you type", async () => {
    vi.spyOn(phoneLayout, "isPhone").mockReturnValue(true);
    let typed = "";
    const instance = mount(ListHeader, { target: document.body, props: { listName: "Tracks", value: "", oninput: () => { typed = "x"; } } });
    const line = document.querySelector<HTMLElement>('[data-testid="list-filter"]')!;
    expect(line.classList.contains("collapsed")).toBe(false);
    const input = line.querySelector<HTMLInputElement>("input")!;
    expect(input.placeholder).toMatch(/^Filter/);
    input.value = "abc"; input.dispatchEvent(new Event("input", { bubbles: true }));
    await tick();
    expect(typed).toBe("x");
    void unmount(instance);
    document.body.innerHTML = "";
  });
});

describe("ListHeader in its surroundings", () => {
  // jsdom does no layout or cascade, so the colour and pinning rules are checked in the source.
  const read = (path: string) => readFileSync(path, "utf8");
  it("takes the colour of what it sits on, with cards and sheets naming their own", () => {
    expect(read("src/ListHeader.svelte")).toContain("background: var(--list-bar-bg, var(--base, var(--surface)));");
    expect(read("src/style.css")).toMatch(/\.artist-page,[^{]*dialog \{ --list-bar-bg: var\(--panel/);
    expect(read("src/style.css")).not.toContain(".app-shell.light .list-header");
  });
  it("paints a phone's pinned row in the same colour as the bar inside it", () => {
    expect(read("src/phone-layout.css")).toContain(".app-shell.phone > main .sticky-toolbar { background: var(--list-bar-bg, var(--base)); }");
  });
  it("pins the History filter flush and moves it into the top bar like other lists", () => {
    expect(read("src/App.svelte")).toContain("<ListHeader dock bind:value={historyQuery}");
    expect(read("src/player.css")).toContain(".history-page { --sticky-inset: 20px; padding-block-start: 0; }");
  });
  it("docks the Subsonic filter, insets the phone folder browser and pads the pinned search form", () => {
    expect(read("src/SubsonicLibrary.svelte")).toContain("<ListHeader dock bind:value={filter}");
    expect(read("src/DirectoryBrowser.svelte")).toContain(".directory-browser.phone { padding:0 8px; gap:4px; }");
    expect(read("src/SearchPanel.svelte")).toContain("align-items:center; padding-block:3px; }");
  });
  it("Escape that clears the filter does not also close the dialog around it", async () => {
    const instance = mount(ListHeader, { target: document.body, props: { listName: "playlists", value: "road" } });
    const input = document.querySelector<HTMLInputElement>('input[type="search"]')!;
    const first = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    input.dispatchEvent(first);
    await tick();
    expect(first.defaultPrevented).toBe(true);
    const second = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    input.dispatchEvent(second);
    expect(second.defaultPrevented).toBe(false);
    void unmount(instance);
    document.body.innerHTML = "";
  });
});
