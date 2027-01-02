// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime has no public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
const apiCall = vi.hoisted(() => vi.fn());
vi.mock("./lib/api", () => ({ call: apiCall, desktop: () => true }));
const layout = vi.hoisted(() => ({ phone: true }));
vi.mock("./lib/phone.svelte", () => ({ isPhone: () => layout.phone, isSmallPhone: () => false, PHONE_MAX_WIDTH: 699, PHONE_QUERY: "(max-width: 699px)" }));
import SearchPanel from "./SearchPanel.svelte";
import { SEARCH_HISTORY_KEY } from "./lib/search-history";
import { chooseSort, sortRow } from "./test-list-controls";

let destroy: (() => void) | undefined;
const storage = new Map<string, string>();
Object.defineProperty(globalThis, "localStorage", { configurable: true, value: { getItem: (k: string) => storage.get(k) ?? null, setItem: (k: string, v: string) => storage.set(k, v), removeItem: (k: string) => storage.delete(k), clear: () => storage.clear() } });
const realMatchMedia = window.matchMedia;
beforeEach(() => {
  // "Play the rest of the results" has its own tests in SearchPanel.test.ts.
  localStorage.setItem("burrata.discovery.play-rest.v1", "false");
  layout.phone = true;
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
  window.matchMedia = ((query: string) => ({ matches: true, media: query, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {}, onchange: null, dispatchEvent: () => false })) as never;
  apiCall.mockResolvedValue({});
});
afterEach(() => { vi.unstubAllGlobals(); destroy?.(); destroy = undefined; document.body.innerHTML = ""; storage.clear(); apiCall.mockReset(); window.matchMedia = realMatchMedia; });
async function settle() { for (let i = 0; i < 8; i++) await Promise.resolve(); await tick(); }
const typeButton = (target: ParentNode) => target.querySelector<HTMLButtonElement>(".phone-search-type")!;
const typeChoices = () => [...document.querySelectorAll<HTMLButtonElement>(".type-sheet button")];
const typeChoice = (label: string) => typeChoices().find(button => button.querySelector("span")?.textContent === label)!;
async function chooseType(target: ParentNode, label: string) {
  typeButton(target).click();
  await settle();
  typeChoice(label).click();
  await settle();
}
async function search(target: ParentNode, text: string) {
  const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
  input.value = text;
  input.dispatchEvent(new Event("input", { bubbles: true }));
  input.form!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  await settle();
  return input;
}
function render(props: Record<string, unknown> = {}) {
  const target = document.createElement("div"); document.body.append(target);
  const searchSource = vi.fn(async () => ({ complete: true, results: [] }));
  const instance = mount(SearchPanel, { target, props: { initialSources: ["bandcamp"], availableSources: [{ id: "bandcamp", name: "Bandcamp", kinds: ["track"] }], searchSource, ...props } as never });
  destroy = () => unmount(instance);
  return { target, searchSource, instance };
}

describe("SearchPanel on a phone", () => {
  it("submits the search when Enter (the keyboard's Go key) is pressed in the box", async () => {
    const { target, searchSource } = render();
    await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "night"; input.dispatchEvent(new Event("input", { bubbles: true }));
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
    await settle();
    expect(searchSource).toHaveBeenCalled();
    expect(input.getAttribute("enterkeyhint")).toBe("search");
  });

  it("names the type in one button and routes a Radio draft without submitting it", async () => {
    const onOpenDiscovery = vi.fn();
    const { target, searchSource } = render({ discoveryDestinations: ["radio"], onOpenDiscovery });
    await settle();
    // The start page needs neither button: the field, the types and the other places are all on it.
    expect(typeButton(target)).toBeNull();
    expect(target.querySelector(".phone-filters-open")).toBeNull();
    expect(target.querySelector('[role="tablist"]')).toBeNull();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "Evening jazz";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    expect(typeButton(target).getAttribute("aria-label")).toBe("Show: All");
    await chooseType(target, "Radio");
    expect(onOpenDiscovery).toHaveBeenCalledWith("radio", "Evening jazz");
    expect(searchSource).not.toHaveBeenCalled();
    expect(input.value).toBe("Evening jazz");
  });

  it("offers each place once on the start page and makes a type choice a step Back returns from", async () => {
    const onNavigate = vi.fn();
    const { target, searchSource } = render({ discoveryDestinations: ["radio", "works"], onOpenDiscovery: vi.fn(), onNavigate,
      availableSources: [{ id: "bandcamp", name: "Bandcamp" }] });
    await settle();
    const tiles = () => [...target.querySelectorAll<HTMLButtonElement>('[aria-label="Search only in"] button')];
    expect(tiles().map(tile => tile.textContent)).toEqual(["Tracks", "Albums", "Artists", "Playlists", "Videos", "Channels"]);
    expect([...target.querySelectorAll("button")].filter(button => button.textContent?.trim() === "Works")).toHaveLength(1);
    tiles()[1]!.click();
    await settle();
    expect(onNavigate).toHaveBeenCalledOnce();
    expect(typeButton(target).getAttribute("aria-label")).toBe("Show: Albums");
    expect(searchSource).not.toHaveBeenCalled();
    await search(target, "night");
    await chooseType(target, "Tracks");
    expect(onNavigate).toHaveBeenCalledTimes(2);
    expect(searchSource).toHaveBeenLastCalledWith(expect.objectContaining({ query: "night", kinds: ["track"] }));
    expect(target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!.value).toBe("night");
  });

  it("counts only the types a search really loaded", async () => {
    const results = ["a", "b"].map(id => ({ id, sourceId: "bandcamp", kind: "album", title: id }));
    const { target } = render({ availableSources: [{ id: "bandcamp", name: "Bandcamp" }], searchSource: vi.fn(async () => ({ complete: true, results })) });
    await settle();
    await search(target, "night");
    const counts = () => Object.fromEntries(typeChoices().map(button => [button.querySelector("span")!.textContent, button.querySelector("small")?.textContent ?? ""]));
    typeButton(target).click();
    await settle();
    expect(counts()).toMatchObject({ All: "", Albums: "2", Tracks: "" });
  });

  it("leaves the Radio result type unavailable in restricted party Search", async () => {
    const { target } = render({ guest: true, discoveryDestinations: ["radio", "concerts"], onOpenDiscovery: vi.fn() });
    await settle();
    await search(target, "night");
    expect(target.querySelector('[aria-label="Browse music"]')).toBeNull();
    // A party guest has tracks only, so there is nothing to choose.
    expect(typeButton(target)).toBeNull();
  });

  it("keeps all allowed shortcuts reachable without horizontal tab scrolling or extra searches", async () => {
    const onOpenDiscovery = vi.fn();
    const { target, searchSource } = render({ discoveryDestinations: ["radio", "concerts", "works", "places"], onOpenDiscovery });
    await settle();
    const actions = target.querySelectorAll<HTMLButtonElement>('[aria-label="Browse music"] button');
    expect(Array.from(actions, action => action.textContent?.trim())).toEqual(["Radio", "Concerts", "Works", "By place"]);
    actions[2]!.click();
    expect(onOpenDiscovery).toHaveBeenCalledWith("works", "");
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "Radio stations in Canada";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    expect(target.querySelector('[aria-label="Browse music"]')).toBeNull();
    const shortcut = [...target.querySelectorAll("button")].find(node => node.textContent?.includes("Browse radio stations in Canada"));
    // One ordinary result row among the results, not a block above them.
    expect(shortcut!.closest(".source-results .phone-row.intent")).not.toBeNull();
    shortcut!.click();
    expect(onOpenDiscovery).toHaveBeenCalledWith("radio", "", { country: "CA" });
    expect(input.value).toBe("Radio stations in Canada");
    expect(searchSource).not.toHaveBeenCalled();
  });

  it("leaves the idle desktop page calm: no recent block and no place buttons", async () => {
    layout.phone = false;
    const history = JSON.stringify({ version: 1, entries: [
      { query: "A recent search", kind: "all", mode: "online", sourceChoice: "all", customSourceIds: [], savedAt: 1 },
    ] });
    storage.set(SEARCH_HISTORY_KEY, history);
    const { target, searchSource } = render({ discoveryDestinations: ["places"], onOpenDiscovery: vi.fn() });
    await settle();
    expect(target.querySelector('section[aria-label="Recent searches"], [aria-label="Browse music"]')).toBeNull();
    expect(searchSource).not.toHaveBeenCalled();
    expect(storage.get(SEARCH_HISTORY_KEY)).toBe(history);
  });

  it("empties the box with its ✕ and keeps it ready for typing", async () => {
    const { target } = render();
    await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    const clear = () => target.querySelector<HTMLButtonElement>('[aria-label="Clear search text"]');
    expect(clear()).toBeNull();
    input.value = "night"; input.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    input.blur();
    clear()!.click();
    await settle();
    expect(input.value).toBe("");
    expect(document.activeElement).toBe(input);
    expect(clear()).toBeNull();
  });
  it("focuses the search box on open", async () => {
    const { target } = render();
    await settle();
    expect(document.activeElement).toBe(target.querySelector('[aria-label="Search music"]'));
  });

  it("keeps provider filters in one sheet and loaded results controls in the list", async () => {
    const id = "test-track";
    const track = { id, provider: "bandcamp", providerId: id, sourceUrl: "", title: "Night", artist: "Artist", favorite: false, provenance: {} };
    const { target } = render({
      initialSources: undefined,
      searchSource: vi.fn(async () => ({ complete: false, nextCursor: "next", results: [{ id, sourceId: "bandcamp", kind: "track", title: track.title, track }] })),
    });
    await settle();
    const toolbarIn = () => target.querySelector<HTMLElement>(".filter-window .search-toolbar");
    const done = () => target.querySelector<HTMLButtonElement>(".phone-sheet .sheet-cancel")!;
    expect(toolbarIn()).toBeNull();
    await search(target, "night");
    const filters = target.querySelector<HTMLButtonElement>(".phone-filters-open")!;
    expect(filters.classList.contains("filters-active")).toBe(false);
    expect(filters.hasAttribute("aria-controls")).toBe(false);
    filters.focus();
    filters.click();
    await settle();
    const toolbar = toolbarIn()!;
    expect(toolbar.closest("dialog")?.getAttribute("aria-label")).toBe("Filters");
    expect(toolbar.id).toBe(filters.getAttribute("aria-controls"));
    expect(document.activeElement).toBe(toolbar.closest("dialog"));
    // Sources, source status, sort, filters and the queue choices share this window; types have their own button.
    expect(toolbar.querySelector('[aria-label="Search scope"]')).not.toBeNull();
    expect(toolbar.querySelector('[aria-label="Result type"]')).toBeNull();
    expect(toolbar.querySelector('[aria-label="Filter results"]')).not.toBeNull();
    expect(toolbar.querySelector('[data-sort="title"]')).not.toBeNull();
    expect(toolbar.querySelector(".catalog-coverage")).not.toBeNull();
    expect(toolbar.textContent).toContain("Play the rest of the results");
    expect(target.querySelector(".results-text-filter")).toBeNull();
    expect(toolbar.querySelector(".sources-toggle")).not.toBeNull();
    toolbar.querySelector<HTMLButtonElement>('[aria-label="Merged catalogs"]')!.click();
    await settle();
    expect(filters.classList.contains("filters-active")).toBe(true);
    expect(filters.getAttribute("aria-label")).toBe("Filters, 1 active filter");
    expect(filters.querySelector(".phone-filters-badge")?.textContent).toBe("1");
    done().click();
    await settle();
    expect(toolbarIn()).toBeNull();
    expect(document.activeElement).toBe(filters);
    expect(filters.hasAttribute("aria-controls")).toBe(false);
    filters.click();
    await settle();
    expect(toolbarIn()?.querySelector('[aria-label="Merged catalogs"]')?.getAttribute("aria-pressed")).toBe("false");
    done().click();
    await settle();
    expect(target.querySelector(".source-results .more-results")?.textContent).toBe("Load more results");
    expect(toolbarIn()).toBeNull();
  });

  it("returns keyboard focus from Escape and resets filters without searching an unsubmitted draft", async () => {
    storage.set("burrata.discovery.sources.v1", JSON.stringify(["library"]));
    const searchSource = vi.fn(async () => ({ complete: true, results: [] }));
    const { target } = render({
      initialSources: undefined, searchSource,
      availableSources: [{ id: "library", name: "My library" }, { id: "bandcamp", name: "Bandcamp" }],
    });
    await settle();
    const options = target.querySelector<HTMLButtonElement>(".phone-filters-open")!;
    expect(options.getAttribute("aria-label")).toBe("Filters, 1 active filter");
    const text = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    text.value = "The Submitted Song";
    text.dispatchEvent(new Event("input", { bubbles: true }));
    text.form!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    expect(searchSource).toHaveBeenLastCalledWith(expect.objectContaining({ query: "The Submitted Song", sourceIds: ["library"] }));

    text.value = "An unsubmitted title under 4 minutes";
    text.dispatchEvent(new Event("input", { bubbles: true }));
    options.focus();
    options.click();
    await settle();
    const sheet = () => target.querySelector<HTMLElement>('dialog[aria-label="Filters"]');
    expect(document.activeElement).toBe(sheet());
    // Escape on the window itself is the dialog's own cancel.
    sheet()!.dispatchEvent(new Event("cancel", { cancelable: true }));
    await settle();
    expect(document.activeElement).toBe(options);
    expect(sheet()).toBeNull();

    options.click();
    await settle();
    // One Reset, beside Done, only while something is set.
    const reset = () => [...sheet()!.querySelectorAll<HTMLButtonElement>(".phone-sheet-footer button")].find(button => button.textContent === "Reset");
    reset()!.click();
    await settle();
    expect(searchSource).toHaveBeenCalledTimes(2);
    expect(searchSource).toHaveBeenLastCalledWith(expect.objectContaining({ query: "The Submitted Song", sourceIds: ["bandcamp"] }));
    expect(text.value).toBe("An unsubmitted title under 4 minutes");
    expect(options.getAttribute("aria-label")).toBe("Filters");
    expect(reset()).toBeUndefined();
    expect(JSON.parse(storage.get("burrata.discovery.search-scope.v2")!)).toEqual({ mode: "online", sourceId: "all", merged: true });
    sheet()!.querySelector<HTMLButtonElement>(".sheet-cancel")!.click();
    text.form!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    expect(searchSource).toHaveBeenLastCalledWith(expect.objectContaining({
      query: "An unsubmitted title under 4 minutes", sourceIds: ["bandcamp"],
    }));
  });

  it("keeps unsupported result descriptions reachable after closing the source picker and options sheet", async () => {
    const { target, searchSource } = render({
      initialSources: ["youtube", "discogs"],
      availableSources: [
        { id: "youtube", name: "YouTube", kinds: ["track"] },
        { id: "discogs", name: "Discogs", kinds: ["artist", "album"] },
      ],
    });
    await settle();
    [...target.querySelectorAll<HTMLButtonElement>('[aria-label="Search only in"] button')].find(tile => tile.textContent === "Tracks")!.click();
    await settle();
    const options = target.querySelector<HTMLButtonElement>(".phone-filters-open")!;
    options.focus();
    options.click();
    await settle();
    const sourceButton = target.querySelector<HTMLButtonElement>(".sources-toggle")!;
    sourceButton.click();
    await settle();
    const youtube = document.querySelector<HTMLInputElement>('.source-picker [data-source-id="youtube"]')!;
    youtube.click();
    await settle();
    const escape = () => document.activeElement?.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    escape();
    await settle();
    expect(document.querySelector(".source-picker")).toBeNull();
    expect(document.activeElement).toBe(sourceButton);
    escape();
    await settle();
    expect(document.activeElement).toBe(options);
    typeButton(target).click();
    await settle();
    const tracks = typeChoice("Tracks");
    expect(tracks.disabled).toBe(true);
    const note = document.getElementById(tracks.getAttribute("aria-describedby")!);
    expect(note?.hidden).toBe(true);
    expect(note?.textContent).toContain("Discogs does not support tracks");
    expect(target.querySelector(".search-toolbar")).toBeNull();
    expect(searchSource).not.toHaveBeenCalled();
  });

  it("shows a legacy set preset as Videos and keeps its source and query", async () => {
    const searchSource = vi.fn(async () => ({ complete: true, results: [] }));
    const { target } = render({
      query: "Fixture live set",
      searchPreset: { sourceId: "youtube", kind: "sets", requestId: 1 },
      searchSource,
      availableSources: [
        { id: "youtube", name: "YouTube", kinds: ["video", "set"] },
        { id: "bandcamp", name: "Bandcamp", kinds: ["track"] },
      ],
    });
    await settle();
    expect(searchSource).toHaveBeenLastCalledWith(expect.objectContaining({
      query: "Fixture live set", sourceIds: ["youtube"], kinds: ["video", "set"],
    }));
    // The type button shows the type, so it is not repeated as a filter.
    expect(typeButton(target).getAttribute("aria-label")).toBe("Show: Videos");
    // The source is the one thing that differs from normal.
    expect(target.querySelector(".phone-filters-open")!.getAttribute("aria-label")).toBe("Filters, 1 active filter");
  });

  it("lists recent searches on the start page, once, and clears them there", async () => {
    storage.set("burrata.discovery.search-history.v1", JSON.stringify({ version: 1, entries: [{ query: "aurora", mode: "online", sourceChoice: "all", kind: "all", customSourceIds: [], savedAt: Date.now() }] }));
    const { target } = render();
    await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.focus();
    input.dispatchEvent(new FocusEvent("focus"));
    await settle();
    expect(target.querySelector("#search-history-menu")).toBeNull();
    expect(target.querySelectorAll('[aria-label="Recent searches"]')).toHaveLength(1);
    expect(target.querySelector(".phone-recent")?.textContent).toBe("aurora");
    target.querySelector<HTMLButtonElement>(".clear-search-history")!.click();
    await settle();
    expect(target.querySelector('[aria-label="Recent searches"]')).toBeNull();
  });
  it("runs a recent search when it is tapped", async () => {
    storage.set("burrata.discovery.search-history.v1", JSON.stringify({ version: 1, entries: [{ query: "aurora", mode: "online", sourceChoice: "all", kind: "all", customSourceIds: [], savedAt: Date.now() }] }));
    const searchSource = vi.fn(async ({ sourceIds }: { sourceIds: string[] }) => ({ sourceId: sourceIds[0], complete: true, results: [] }));
    const { target } = render({ searchSource });
    await settle();
    target.querySelector<HTMLButtonElement>(".phone-recent")!.click();
    await settle();
    expect(searchSource.mock.lastCall?.[0]).toMatchObject({ query: "aurora" });
    expect(target.querySelector(".phone-start")).toBeNull();
  });
});

it.each([[320, 568], [390, 844]])("previews merged blocks and sorts whole sections at %ix%i", async (width, height) => {
  vi.stubGlobal("innerWidth", width);
  vi.stubGlobal("innerHeight", height);
  const ids = ["bandcamp", "soundcloud"];
  const onContext = vi.fn();
  const { target } = render({
    onContext,
    initialSources: ids,
    availableSources: ids.map(id => ({ id, name: id, enabled: true, kinds: ["track", "album", "artist", "playlist", "set"] })),
    searchSource: async ({ sourceIds: [sourceId] }: { sourceIds: string[] }) => {
      const dates = sourceId === ids[0] ? ["2022", null, "2019"] : ["20200503", "2024", "2021", "2022"];
      const results = dates.map((date, index) => {
        const id = sourceId + String(index);
        const shared = date === "2022";
        const title = shared ? "bandcamp0" : id;
        const url = "https://fixture.bandcamp.com/track/night";
        return { id, sourceId, kind: "track", title, identityLinks: id === "soundcloud3" ? [url] : [],
          track: { id, provider: sourceId, providerId: id, sourceUrl: id === "bandcamp0" ? url : "", title, artist: "Artist", favorite: false,
            releaseDate: sourceId === ids[0] ? date : null, provenance: { sourceMetadata: { uploadDate: date } } } };
      });
      return { complete: true, results: [...results, ...["album", "artist", "playlist", "set"].map(kind =>
        ({ sourceId, kind, title: sourceId + kind, id: sourceId + kind, data: { releaseDate: dates[0], credits: [] } }))] };
    },
  });
  await settle();
  const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
  input.value = "night";
  input.dispatchEvent(new Event("input", { bubbles: true }));
  target.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  await settle();
  expect([...target.querySelectorAll(".source-group h3")].map(h => h.querySelector("span")?.textContent ?? h.textContent)).toEqual(["Tracks", "Albums", "Artists", "Playlists", "Videos"]);
  const sharedCards = () => [...target.querySelectorAll(".track-title")].filter(node => node.textContent?.trim() === "bandcamp0");
  expect(sharedCards()).toHaveLength(1);
  sharedCards()[0]!.closest("article")!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
  expect(onContext.mock.lastCall![2].catalogAlternatives.map((item: { label: string }) => item.label).sort()).toEqual(ids);
  const titles = () => [...target.querySelectorAll(".track-title")].map(node => node.textContent?.trim());
  expect(titles()).toHaveLength(5);
  expect(target.querySelector(".phone-type-heading")?.textContent).toBe("Tracks6 ›");
  target.querySelector<HTMLButtonElement>(".phone-type-heading")!.click();
  await settle();
  expect(typeButton(target).getAttribute("aria-label")).toBe("Show: Tracks");
  expect(titles()).toHaveLength(6);
  expect(sharedCards()).toHaveLength(1);
  // The second line of a phone row is artist and length only.
  expect(target.textContent).not.toMatch(/Uploaded|Released/);
  target.querySelector<HTMLButtonElement>(".phone-filters-open")!.click();
  await settle();
  await chooseSort(target, "releaseDate");
  const direction = () => target.querySelector<HTMLButtonElement>(".fp-dir")!;
  if (direction().getAttribute("aria-pressed") === "true") direction().click();
  await settle();
  expect(titles()).toEqual(["bandcamp2", "soundcloud0", "soundcloud2", "bandcamp0", "soundcloud1", "bandcamp1"]);
  direction().click();
  await settle();
  expect(titles()).toEqual(["soundcloud1", "bandcamp0", "soundcloud2", "soundcloud0", "bandcamp2", "bandcamp1"]);
});

it("fills a track-only results page and keeps expanded source status inside the options sheet", async () => {
  const results = Array.from({ length: 12 }, (_, index) => {
    const id = String(index);
    return { id, kind: "track", sourceId: "bandcamp", title: id,
      track: { id, provider: "bandcamp", providerId: id, title: id, artist: "Artist", provenance: {} } };
  });
  const { target } = render({ query: "night", searchSource: async () => ({ complete: true, results }) });
  await settle();
  expect(target.querySelectorAll(".track-title")).toHaveLength(12);
  expect(target.querySelector(".catalog-coverage")).toBeNull();
  const options = target.querySelector<HTMLButtonElement>(".phone-filters-open")!;
  const detailsIn = () => target.querySelector<HTMLDetailsElement>(".search-toolbar .catalog-coverage");
  options.click();
  await settle();
  const details = detailsIn()!;
  details.open = true;
  details.dispatchEvent(new Event("toggle"));
  await settle();
  target.querySelector<HTMLButtonElement>(".phone-sheet .sheet-cancel")!.click();
  await settle();
  expect(target.querySelector(".catalog-coverage")).toBeNull();
  options.click();
  await settle();
  expect(detailsIn()?.open).toBe(true);
});

async function searchCards(kind: string, count: number, onAlbum = vi.fn()) {
  const results = Array.from({ length: count }, (_, index) => {
    const id = String(index + 1);
    return { id, sourceId: "bandcamp", kind, title: kind + id,
      data: { release: { provider: "bandcamp", id }, sourceUrl: "https://example.test/" + id, credits: [], releaseDate: String(2025 - index) } };
  });
  const panel = render({
    availableSources: [{ id: "bandcamp", name: "Bandcamp", enabled: true, kinds: ["track", "artist", "album"] }],
    searchSource: async () => ({ complete: true, results }), onAlbum,
  });
  await settle();
  const input = panel.target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
  input.value = "night";
  input.dispatchEvent(new Event("input", { bubbles: true }));
  panel.target.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  await settle();
  return panel;
}

it.each([true, false])("uses provider order when switching from reversed All to Artists (phone=%s)", async phone => {
  layout.phone = phone;
  const { target } = await searchCards("artist", 3);
  const sheet = async () => { if (phone) target.querySelector<HTMLButtonElement>(".phone-filters-open")!.click(); await settle(); };
  const titles = () => [...target.querySelectorAll(".result-title strong, .phone-row-title")].map(node => node.textContent);
  if (phone) await sheet(); else target.querySelector<HTMLButtonElement>(".sort-menu-button")?.click();
  await settle();
  // Reverse "Best match": the menu row again on a wide screen, the direction button in the phone's filter window.
  if (phone) target.querySelector<HTMLButtonElement>(".fp-dir")!.click(); else sortRow(target, "sourceOrder")!.click();
  await settle();
  expect(titles()).toEqual(["artist3", "artist2", "artist1"]);
  if (phone) {
    target.querySelector<HTMLButtonElement>(".phone-sheet .sheet-cancel")!.click();
    await chooseType(target, "Artists");
    await sheet();
    expect(sortRow(target, "sourceOrder")).toBeNull();
  } else {
    [...target.querySelectorAll<HTMLButtonElement>(".filters button")].find(button => button.textContent === "Artists")!.click();
    await settle();
    expect(target.querySelector(".sort-menu-button")).toBeNull();
  }
  expect(titles()).toEqual(["artist1", "artist2", "artist3"]);
});

it("restores an opened type on Back after opening album eight", async () => {
  const onAlbum = vi.fn();
  const { target, instance } = await searchCards("album", 8, onAlbum);
  const eighth = '[aria-label="Open album: album8"]';
  expect(target.querySelector(eighth)).toBeNull();
  target.querySelector<HTMLButtonElement>(".phone-type-heading")!.click();
  await settle();
  target.querySelector<HTMLButtonElement>(eighth)!.click();
  expect(onAlbum).toHaveBeenCalledOnce();
  const key = instance.captureNavigationSnapshot("album-eight");
  await destroy?.();
  target.remove();
  const back = render({ navigationSnapshotKey: key, availableSources: [{ id: "bandcamp", name: "Bandcamp", enabled: true, kinds: ["track", "artist", "album"] }] });
  await back.instance.restoreNavigationSnapshot(key);
  await settle();
  expect(back.target.querySelector(eighth)).not.toBeNull();
  expect(typeButton(back.target).getAttribute("aria-label")).toBe("Show: Albums");
});

it("queues the results from the menu, not from a button in the bar", async () => {
  const track = { id: "q", provider: "bandcamp", providerId: "q", sourceUrl: "", title: "Night", artist: "Artist", favorite: false, provenance: {} };
  const onQueueTracks = vi.fn();
  const { target } = render({ onQueueTracks, query: "night", searchSource: async () => ({ complete: false, nextCursor: "next", results: [{ id: "q", sourceId: "bandcamp", kind: "track", title: "Night", track }] }) });
  await settle();
  expect(target.querySelector(".queue-search-results")).toBeNull();
  target.querySelector<HTMLButtonElement>(".phone-filters-open")!.click();
  await settle();
  // Phones load more from the end of the list, not from the menu.
  expect(document.body.textContent).toContain("Play the rest of the results");
  expect(document.body.textContent).not.toContain("Collect more tracks");
  [...document.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent?.includes("Queue results"))!.click();
  expect(onQueueTracks).toHaveBeenCalledExactlyOnceWith([track], "append");
});

it("keeps one row after a search: no type bar and no results bar, and a failed source marks the filter button", async () => {
  const kinds = ["track", "album"];
  const { target } = render({ initialSources: ["bandcamp", "soundcloud"], availableSources: [{ id: "bandcamp", name: "Bandcamp", kinds }, { id: "soundcloud", name: "SoundCloud", kinds }],
    searchSource: async ({ sourceIds: [id] }: { sourceIds: string[] }) => { if (id === "soundcloud") throw new Error("offline"); return { complete: true, results: [{ id: "a", sourceId: id, kind: "album", title: "a" }] }; } });
  await settle();
  await search(target, "night");
  expect(target.querySelectorAll(".phone-search-row")).toHaveLength(1);
  expect(target.querySelector(".results-text-filter")).toBeNull();
  expect(target.querySelector('[role="tablist"]')).toBeNull();
  expect(target.querySelector(".search-active-filters")).toBeNull();
  const filters = target.querySelector<HTMLButtonElement>(".phone-filters-open")!;
  expect(filters.getAttribute("aria-label")).toContain("a source is unavailable");
  filters.click();
  await settle();
  expect(target.querySelector(".search-toolbar")!.textContent).toContain("Retry SoundCloud");
});

it("shows a guest only the searches kept in their own browser", async () => {
  layout.phone = true;
  const own = { query: "my own search", kind: "tracks", mode: "online", sourceChoice: "all", customSourceIds: [], savedAt: 1 };
  storage.set(SEARCH_HISTORY_KEY, JSON.stringify({ version: 1, entries: [own] }));
  const { target } = render({ guest: true });
  await settle();
  const recent = () => [...target.querySelectorAll(".phone-recent")].map(button => button.textContent);
  expect(recent()).toEqual(["my own search"]);
  await search(target, "second guest search");
  const stored = JSON.parse(storage.get(SEARCH_HISTORY_KEY)!).entries.map((entry: { query: string }) => entry.query);
  expect(stored).toEqual(["second guest search", "my own search"]);
  // Nothing about recent searches is read from or sent to the host.
  expect(apiCall.mock.calls.filter(([name]) => /history/i.test(String(name)))).toEqual([]);
});
