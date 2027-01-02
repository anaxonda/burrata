// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime has no public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
const apiCall = vi.hoisted(() => vi.fn());
vi.mock("./lib/api", () => ({ call: apiCall, desktop: () => true }));
import SearchPanel from "./SearchPanel.svelte";
import { createGuestArtistSuggestions } from "./lib/federated-artist-suggestions";
import { chip, chooseSort, direction, durationInput, moreAction, moreSwitch, setDirection, sortRow, typeDuration } from "./test-list-controls";
import * as phone from "./lib/phone.svelte";

let destroy: (() => void) | undefined;
const storage = new Map<string, string>();
const originalResizeObserver = globalThis.ResizeObserver;
const originalShowModal = Object.getOwnPropertyDescriptor(HTMLDialogElement.prototype, "showModal");
Object.defineProperty(globalThis, "localStorage", { configurable: true, value: { getItem: (key: string) => storage.get(key) ?? null, setItem: (key: string, value: string) => storage.set(key, value), clear: () => storage.clear() } });
beforeEach(() => {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
  Object.defineProperty(HTMLDialogElement.prototype, "showModal", { configurable: true, value(this: HTMLDialogElement) { this.setAttribute("open", ""); } });
});
afterEach(() => {
  vi.useRealTimers(); destroy?.(); destroy = undefined; document.body.innerHTML = ""; storage.clear(); apiCall.mockReset(); vi.restoreAllMocks();
  if (originalResizeObserver) globalThis.ResizeObserver = originalResizeObserver;
  else Reflect.deleteProperty(globalThis, "ResizeObserver");
  if (originalShowModal) Object.defineProperty(HTMLDialogElement.prototype, "showModal", originalShowModal);
  else Reflect.deleteProperty(HTMLDialogElement.prototype, "showModal");
});
async function settle() { for (let i = 0; i < 8; i++) await Promise.resolve(); await tick(); }
function deferred<T = unknown>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((done, fail) => { resolve = done; reject = fail; });
  return { promise, resolve, reject };
}
function render(props: Record<string, unknown> = {}) {
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(SearchPanel, { target, props: { initialSources: ["library"], ...props } as never });
  destroy = () => unmount(instance);
  return target;
}

it("keeps the phone results filter in the filter window and keeps a single page action outside the sheet", async () => {
  vi.spyOn(phone, "isPhone").mockReturnValue(true);
  const row = (id: string, title: string) => ({ id, kind: "track", sourceId: "youtube-music", title,
    track: { id, provider: "youtube-music", providerId: id, artist: "Fixture Artist", title, sourceUrl: "", favorite: false } });
  const searchSource = vi.fn(async ({ cursor }: { cursor?: string | null }) => cursor
    ? { complete: true, results: [row("third", "Fixture Third")] }
    : { complete: true, nextCursor: "fixture-next", results: [row("first", "Fixture First"), row("second", "Fixture Second")] });
  const target = render({ query: "fixture", initialSources: ["youtube-music"],
    availableSources: [{ id: "youtube-music", name: "YouTube Music", kinds: ["track"] }], searchSource });
  await settle();
  expect(target.querySelector(".results-text-filter")).toBeNull();
  target.querySelector<HTMLButtonElement>(".phone-filters-open")!.click();
  await settle();
  const query = target.querySelector<HTMLInputElement>('.search-toolbar input[aria-label="Filter results"]')!;
  expect(query).not.toBeNull();
  expect(target.querySelector(".phone-filters-badge")).toBeNull();
  expect(target.querySelector(".search-toolbar .collect-more")).toBeNull();
  expect(target.querySelectorAll(".source-results .load-more")).toHaveLength(1);
  const count = searchSource.mock.calls.length;
  query.value = "Second";
  query.dispatchEvent(new Event("input", { bubbles: true }));
  await settle();
  expect(target.querySelector(".source-results")?.textContent).toContain("Fixture Second");
  expect(target.querySelector(".source-results")?.textContent).not.toContain("Fixture First");
  expect(searchSource).toHaveBeenCalledTimes(count);
  target.querySelector<HTMLButtonElement>(".source-results .load-more")!.click();
  await settle();
  expect(searchSource.mock.calls.slice(-1)[0]?.[0].cursor).toBe("fixture-next");
});

it.each([{ narrow: true, merged: false }, { narrow: false, merged: true }])(
  "filters loaded artist cards without a provider request (narrow=$narrow, merged=$merged)", async ({ narrow, merged }) => {
    vi.spyOn(phone, "isPhone").mockReturnValue(narrow);
    storage.set("burrata.discovery.search-scope.v2", JSON.stringify({ mode: "online", sourceId: "all", merged }));
    const searchSource = vi.fn(async () => ({ complete: true, results: [
      { id: "fixture-artist-a", kind: "artist", sourceId: "musicbrainz", title: "Fixture Ensemble", subtitle: "São Paulo" },
      { id: "fixture-artist-b", kind: "artist", sourceId: "musicbrainz", title: "Fixture Quartet", subtitle: "Lisbon" },
      { id: "fixture-album", kind: "album", sourceId: "musicbrainz", title: "Fixture Album" },
    ] }));
    const target = render({ query: "fixture", initialSources: undefined,
      availableSources: [{ id: "musicbrainz", name: "MusicBrainz", kinds: ["artist", "album"] }], searchSource });
    await settle();
    if (narrow) {
      target.querySelector<HTMLButtonElement>(".phone-search-type")!.click();
      await settle();
      [...document.querySelectorAll<HTMLButtonElement>(".type-sheet button")].find(button => button.querySelector("span")?.textContent === "Artists")!.click();
      await settle();
      target.querySelector<HTMLButtonElement>(".phone-filters-open")!.click();
      await settle();
    }
    const field = target.querySelector<HTMLInputElement>('input[aria-label="Filter results"]')!;
    expect(field.closest(narrow ? ".search-toolbar" : ".list-header-popover")).not.toBeNull();
    const count = searchSource.mock.calls.length;
    const setFilter = async (text: string) => {
      field.value = text;
      field.dispatchEvent(new Event("input", { bubbles: true }));
      await settle();
    };
    await setFilter("sao paulo");
    const results = target.querySelector(".source-results")!;
    expect(results.textContent).toContain("Fixture Ensemble");
    expect(results.textContent).not.toMatch(/Fixture Quartet|Fixture Album/);
    await setFilter("unmatched fixture");
    expect(results.querySelector("article")).toBeNull();
    expect(target.querySelector('input[aria-label="Filter results"]')).toBe(field);
    await setFilter("fixture quartet");
    expect(results.textContent).toContain("Fixture Quartet");
    expect(searchSource).toHaveBeenCalledTimes(count);
  });

/** "Group by source" in the Sort & filter panel, as this device remembers it. */
const groupedBySource = () => storage.set("burrata.list-filter.search", JSON.stringify({ group: "source" }));
const subgroup = (target: ParentNode, name: string) => target.querySelector<HTMLElement>(`.source-subgroup[aria-label="${name}"]`)!;
/** What the "Source status" list says about one source. */
const sourceStatus = (target: ParentNode, name: string) => [...target.querySelectorAll(".catalog-coverage li > span:first-child")]
  .map(node => node.textContent ?? "").find(text => text.startsWith(`${name} · `))?.slice(name.length + 3);
function sourceToggle(target: ParentNode = document) {
  return target.querySelector<HTMLButtonElement>("button.sources-toggle")!;
}
function sourceChoice(target: ParentNode = document) { return sourceToggle(target)?.dataset.sourceChoice; }
/** Wide layouts keep the source choice in the filter window of the type row. */
async function openFilters(target: ParentNode = document) {
  const button = target.querySelector<HTMLButtonElement>(".search-type-row .list-header-options");
  if (button && button.getAttribute("aria-expanded") !== "true") button.click();
  await settle();
}
const queueResultsAction = async (target: ParentNode) => { await settle(); return (await moreAction(target, "Queue results"))!; };
async function openSources(target: ParentNode = document) {
  await openFilters(target);
  // jsdom cannot show a popover, and so takes nothing inside one as focusable.
  target.querySelector(".search-type-row .list-header-popover")?.removeAttribute("popover");
  if (sourceToggle(target).getAttribute("aria-expanded") !== "true") sourceToggle(target).click();
  await settle();
  return document.querySelector<HTMLElement>('[aria-label="Choose online sources"]')!;
}
function sourceAction(picker: HTMLElement, label: string) {
  return [...picker.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent?.trim() === label)!;
}
async function chooseSources(target: ParentNode, ids: string[]) {
  const picker = await openSources(target);
  sourceAction(picker, "Clear").click(); await settle();
  for (const id of ids) picker.querySelector<HTMLInputElement>(`input[data-source-id="${id}"]`)!.click();
  await settle();
  sourceToggle(target).click(); await settle();
}

describe("SearchPanel", () => {
  const scopeKey = "burrata.discovery.search-scope.v2";
  const artistSources = ["deezer", "musicbrainz"].map(id => ({ id, name: id, kinds: ["artist"] }));
  const fred = { id: "123", kind: "artist", title: "Fred again..", sourceId: "deezer", url: "https://www.deezer.com/artist/123" };
  const mbid = "00000000-0000-4000-8000-000000000031";
  const mbFred = { ...fred, id: `musicbrainz:${mbid}`, sourceId: "musicbrainz", url: `https://musicbrainz.org/artist/${mbid}`,
    data: { artist: { provider: "musicbrainz", id: mbid } } };
  const lookups = () => apiCall.mock.calls.filter(([command]) => command === "catalog_search_identity_links");

  it.each(["new", "all", "custom"])("defaults %s preferences to merged and remembers explicit off after remount", async sourceId => {
    if (sourceId !== "new") storage.set(scopeKey, JSON.stringify({ mode: "online", sourceId, sourceIds: artistSources.map(s => s.id) }));
    const mountSearch = async () => {
      const target = render({ initialSources: undefined, availableSources: artistSources });
      await settle();
      return target.querySelector<HTMLButtonElement>('[aria-label="Merged catalogs"]')!;
    };
    const toggle = await mountSearch();
    expect(toggle.getAttribute("aria-pressed")).toBe("true");
    toggle.click(); await settle();
    expect(JSON.parse(storage.get(scopeKey)!)).toMatchObject({ merged: false });
    await destroy?.();
    expect((await mountSearch()).getAttribute("aria-pressed")).toBe("false");
  });

  it.each(["cached", "late", "failed", "unproven"])("shows immediate guest results with %s MusicBrainz proof", async mode => {
    const page = deferred(), links = deferred();
    apiCall.mockImplementation(command => command === "catalog_search_identity_links" ? links.promise : Promise.resolve({}));
    const target = render({ initialSources: undefined, hideLibrary: true, query: "fred again", availableSources: artistSources,
      searchSource: ({ sourceIds }: { sourceIds: string[] }) => sourceIds[0] === "musicbrainz" ? page.promise : Promise.resolve({ complete: true, results: [fred] }) });
    await settle();
    const cards = () => [...target.querySelectorAll(".source-results article")];
    const first = cards()[0]!;
    expect(first.textContent).toContain(fred.title);
    if (mode === "failed") page.reject(new Error("Unavailable"));
    else page.resolve({ complete: true, results: [{ ...mbFred, data: { ...mbFred.data, identityLinks: mode === "cached" ? [fred.url] : [] } }] });
    await settle();
    if (mode === "failed" || mode === "cached") expect(lookups()).toHaveLength(0);
    else {
      expect(lookups()).toHaveLength(1);
      expect(cards()).toHaveLength(2);
      expect(cards()[0]!.textContent).toContain("Possibly the same artist");
      const lead = cards()[0];
      links.resolve(mode === "late" ? { [`artist:musicbrainz:${mbid}`]: [fred.url] } : {});
      await settle();
      expect(cards()[0]).toBe(lead);
    }
    expect(cards()).toHaveLength(mode === "unproven" ? 2 : 1);
    if (mode === "cached" || mode === "late") expect(cards()[0]!.textContent).toContain("2 sources");
  });

  it.each(["scroll", "page scroll", "pointermove"])("keeps displayed order on %s when a better match arrives", async event => {
    const page = deferred();
    const target = render({ initialSources: undefined, query: "fred again", availableSources: artistSources,
      searchSource: ({ sourceIds }: { sourceIds: string[] }) => sourceIds[0] === "musicbrainz" ? page.promise
        : Promise.resolve({ complete: true, results: [{ ...fred, title: "Fred again archive" }] }) });
    await settle();
    const first = target.querySelector(".source-results article")!;
    if (event === "page scroll") window.dispatchEvent(new Event("scroll"));
    else target.querySelector(event === "scroll" ? ".search-content" : ".source-results")!.dispatchEvent(new Event(event, { bubbles: true }));
    await settle();
    page.resolve({ complete: true, results: [mbFred] });
    await settle();
    expect(target.querySelectorAll(".source-results article")).toHaveLength(2);
    expect(target.querySelector(".source-results article")).toBe(first);
  });

  it.each(["all", "merged", "deezer"])("honors automation source %s with saved source grouping", async sourceId => {
    groupedBySource();
    const target = render({ initialSources: undefined, availableSources: artistSources,
      automationSearch: { requestId: "scope", sourceId, query: "fred again", kind: "artists" },
      searchSource: async ({ sourceIds }: { sourceIds: string[] }) => ({ complete: true, results: sourceIds[0] === "musicbrainz"
        ? [{ ...mbFred, data: { ...mbFred.data, identityLinks: [fred.url] } }] : [fred] }) });
    await settle();
    expect(target.querySelectorAll(".source-results article")).toHaveLength(sourceId === "all" ? 2 : 1);
    expect(Boolean(target.querySelector("[data-merged-row-key]"))).toBe(sourceId === "merged");
    expect(target.querySelector('[aria-label="Merged catalogs"]')?.hasAttribute("disabled")).toBe(sourceId === "all");
    expect(lookups()).toHaveLength(0);
  });

  it("limits artist nominations to four across staggered provider replies", async () => {
    const page = deferred();
    apiCall.mockResolvedValue({});
    const artists = (sourceId: string) => Array.from({ length: 6 }, (_, i) => ({
      id: String(i), sourceId, kind: "artist", title: `Fred ${i}`, data: { artist: { provider: sourceId, id: String(i) } },
    }));
    render({ initialSources: undefined, query: "Fred 5", availableSources: [...artistSources, { id: "discogs", name: "Discogs", kinds: ["artist"] }],
      searchSource: async ({ sourceIds: [id] }: { sourceIds: string[] }) => id === "discogs" ? page.promise : { complete: true, results: artists(id) } });
    await settle();
    expect(lookups()).toHaveLength(4);
    expect(lookups()[0]![1].artists[0].name).toBe("Fred 5");
    page.resolve({ complete: true, results: artists("discogs") });
    await settle();
    expect(lookups()).toHaveLength(4);
  });

  it("merges browser guest results after choosing a Deezer suggestion", async () => {
    const sources = ["deezer", "monochrome"].map(id => ({ id, name: id, kinds: ["track"] }));
    const suggest = createGuestArtistSuggestions(async <T,>(_command: string, args: Record<string, unknown>) =>
      (args.provider === "deezer" ? [{ artist: { provider: "deezer", id: "1" }, name: "Fixture Band" }] : []) as T,
      () => sources, () => ({ searchOnline: true, library: { mode: "none" }, playback: "none", browserPlaylists: true,
        savePlaylistsOnServer: false, exportPlaylists: false, editPlaylists: { mode: "none" }, saveToDevice: true, downloadOnServer: false }));
    const searchSource = vi.fn(async ({ sourceIds: [sourceId] }: { sourceIds: string[] }) => ({ complete: true, results: [
      { id: sourceId, sourceId, kind: "track", title: "Song", track: { id: sourceId, provider: sourceId, providerId: sourceId,
        title: "Song", artist: "Fixture Band", isrc: "USABC1234567", durationSeconds: 180, favorite: false } },
    ] }));
    const target = render({ initialSources: undefined, hideLibrary: true, availableSources: sources,
      federatedArtistSuggestions: suggest, searchSource });
    await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.focus();
    input.value = "fix";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    await vi.waitFor(() => expect(target.querySelector("#artist-search-suggestions")?.textContent).toContain("Fixture Band"));
    target.querySelector<HTMLButtonElement>("#artist-search-suggestions button")!.click();
    await settle();
    expect(searchSource).toHaveBeenCalledTimes(2);
    expect(searchSource).toHaveBeenCalledWith(expect.objectContaining({ query: "Fixture Band" }));
    expect(target.querySelectorAll(".compact-track")).toHaveLength(1);
  });

  it("keeps old records under the other sources in All and says nothing when they fail", async () => {
    const sources = ["archive78", "deezer"].map(id => ({ id, name: id, kinds: ["track"] }));
    const row = (sourceId: string) => ({ id: sourceId, sourceId, kind: "track", title: "Song",
      track: { id: sourceId, provider: sourceId, providerId: sourceId, title: "Song", artist: `${sourceId} band`, favorite: false } });
    for (const failing of [false, true]) {
      const late = deferred();
      const searchSource = vi.fn(async ({ sourceIds: [sourceId] }: { sourceIds: string[] }) => {
        if (sourceId === "deezer") await late.promise;
        else if (failing) throw new Error("archive.org is unavailable");
        return { complete: true, results: [row(sourceId!)], nextCursor: sourceId === "archive78" ? "2" : null };
      });
      const target = render({ initialSources: undefined, guest: true, hideLibrary: true, query: "Song", availableSources: sources, searchSource });
      await settle();
      late.resolve(undefined); await settle();
      const rows = [...target.querySelectorAll(".compact-track")].map(element => element.textContent);
      expect(rows).toHaveLength(failing ? 1 : 2);
      expect(rows[0]).toContain("deezer band");
      expect(target.textContent).not.toContain("archive.org is unavailable");
      expect(target.textContent?.includes("All 78 rpm records")).toBe(!failing);
      destroy?.(); destroy = undefined; document.body.innerHTML = ""; storage.clear();
    }
  });

  it("merges proven party tracks using only injected searches", async () => {
    const onQueue = vi.fn();
    const target = render({ initialSources: undefined, guest: true, query: "Song", onQueue,
      availableSources: ["deezer", "youtube-music"].map(id => ({ id, name: id, kinds: ["track"] })),
      searchSource: async ({ sourceIds: [sourceId] }: { sourceIds: string[] }) => ({ complete: true, results: [
        { id: sourceId, sourceId, kind: "track", title: "Song", track: { id: sourceId, provider: sourceId, providerId: sourceId,
          title: "Song", artist: "Artist", isrc: "USABC1234567", durationSeconds: 180, favorite: false } },
      ] }) });
    await settle();
    expect(target.querySelectorAll(".compact-track")).toHaveLength(1);
    target.querySelector<HTMLButtonElement>(".track-title")!.click();
    expect(onQueue).toHaveBeenCalledTimes(1);
    expect(apiCall).not.toHaveBeenCalled();
  });

  it.each([
    ["Αλκηστισ", "Άλκηστις", true],
    ["Ελκα", "Έλκα", true],
    ["Елка", "Ёлка", true],
    ["Іжак", "Їжак", true],
    ["Payes", "Paye\u0301s", true],
    ["Мумии", "Мумий", false],
    ["가", "각", false],
  ])("uses search spelling %s against %s for ranking and link nomination", async (query, title, matches) => {
    const id = "00000000-0000-4000-8000-000000000021";
    const archive = `${query} Archive`;
    storage.set("burrata.discovery.search-scope.v2", JSON.stringify({
      mode: "online", sourceId: "custom", sourceIds: ["youtube-music", "musicbrainz"], merged: true,
    }));
    apiCall.mockResolvedValue({});
    const target = render({
      initialSources: undefined, query,
      availableSources: [
        { id: "youtube-music", name: "YouTube Music", kinds: ["artist"] },
        { id: "musicbrainz", name: "MusicBrainz", kinds: ["artist"] },
      ],
      searchSource: async ({ sourceIds }: { sourceIds: string[] }) => ({
        complete: true,
        results: sourceIds[0] === "youtube-music" ? [
          { id: "archive", kind: "artist", sourceId: "youtube-music", title: archive },
          { id: "nominee", kind: "artist", sourceId: "youtube-music", title: query },
        ] : [
          { id, kind: "artist", sourceId: "musicbrainz", title, data: { artist: { provider: "musicbrainz", id } } },
        ],
      }),
    });
    await settle();
    const rows = [...target.querySelectorAll('.source-results article')];
    const catalogPosition = rows.findIndex(row => row.textContent?.includes(title));
    const archivePosition = rows.findIndex(row => row.textContent?.includes(archive));
    expect(catalogPosition).toBeGreaterThanOrEqual(0);
    expect(archivePosition).toBeGreaterThanOrEqual(0);
    expect(catalogPosition < archivePosition).toBe(matches);
    const nominations = apiCall.mock.calls.filter(([command]) => command === "catalog_search_identity_links");
    expect(nominations).toEqual(matches ? [[
      "catalog_search_identity_links", { artists: [{ provider: "musicbrainz", id, name: title }], expandYoutube: false },
    ]] : []);
  });

  it("promotes verified artist groups above typed MusicBrainz and unverified exact namesakes", async () => {
    const mb = "00000000-0000-4000-8000-000000000021";
    const yt = "UCaaaaaaaaaaaaaaaaaaaaaa";
    const ytUrl = `https://music.youtube.com/channel/${yt}`;
    storage.set("burrata.discovery.search-scope.v2", JSON.stringify({ mode: "online", sourceId: "custom", sourceIds: ["youtube-music", "musicbrainz"], merged: true }));
    apiCall.mockResolvedValue({});
    const target = render({ initialSources: undefined, query: "Hermanos Gutierrez", availableSources: [{ id: "youtube-music", name: "YouTube Music", kinds: ["artist"] }, { id: "musicbrainz", name: "MusicBrainz", kinds: ["artist"] }], searchSource: async ({ sourceIds }: { sourceIds: string[] }) => ({ complete: true, results: sourceIds[0] === "youtube-music" ? [
      { id: "generic", kind: "artist", sourceId: "youtube-music", title: "Hermanos Gutiérrez", data: { artist: { provider: "youtube-music", id: "generic" } } },
      { id: yt, kind: "artist", sourceId: "youtube-music", title: "Hermanos Gutiérrez", url: ytUrl, data: { artist: { provider: "youtube-music", id: yt } } },
    ] : [
      { id: "standalone", kind: "artist", sourceId: "musicbrainz", title: "Hermanos Gutiérrez", data: { artist: { provider: "musicbrainz", id: "standalone" } } },
      { id: mb, kind: "artist", sourceId: "musicbrainz", title: "Hermanos Gutiérrez", url: `https://musicbrainz.org/artist/${mb}`, identityLinks: [ytUrl], data: { artist: { provider: "musicbrainz", id: mb } } },
    ] }) });
    await settle();
    const rows = target.querySelectorAll('.source-results article');
    expect(rows).toHaveLength(3);
    expect(rows[0]!.textContent).toContain("2 sources");
    expect(rows[0]!.querySelector<HTMLButtonElement>('[aria-label^="More actions"]')).not.toBeNull();
    expect(rows[1]!.textContent).toContain("MusicBrainz");
  });

  it("merges only the artist identity confirmed by the background MusicBrainz link lookup", async () => {
    const mb = "00000000-0000-4000-8000-000000000031";
    const yt = "UCbbbbbbbbbbbbbbbbbbbbbb";
    const ytUrl = `https://music.youtube.com/channel/${yt}`;
    const identityLookup = deferred<Record<string, string[]>>();
    storage.set("burrata.discovery.search-scope.v2", JSON.stringify({ mode: "online", sourceId: "custom", sourceIds: ["youtube-music", "musicbrainz"], merged: true }));
    apiCall.mockImplementation((command) => command === "catalog_search_identity_links" ? identityLookup.promise : Promise.resolve({}));
    const target = render({
      initialSources: undefined,
      query: "Hermanos Gutierrez",
      availableSources: [
        { id: "youtube-music", name: "YouTube Music", kinds: ["artist"] },
        { id: "musicbrainz", name: "MusicBrainz", kinds: ["artist"] },
      ],
      searchSource: async ({ sourceIds }: { sourceIds: string[] }) => ({ complete: true, results: sourceIds[0] === "youtube-music" ? [
        { id: yt, kind: "artist", sourceId: "youtube-music", title: "Hermanos Gutiérrez", url: ytUrl, data: { artist: { provider: "youtube-music", id: yt } } },
        { id: "namesake", kind: "artist", sourceId: "youtube-music", title: "Hermanos Gutiérrez", data: { artist: { provider: "youtube-music", id: "namesake" } } },
      ] : [
        { id: mb, kind: "artist", sourceId: "musicbrainz", title: "Hermanos Gutiérrez", url: `https://musicbrainz.org/artist/${mb}`, data: { artist: { provider: "musicbrainz", id: mb } } },
      ] }),
    });
    await settle();

    const results = target.querySelector('.source-results')!;
    expect(apiCall).toHaveBeenCalledWith("catalog_search_identity_links", { artists: [{ provider: "musicbrainz", id: mb, name: "Hermanos Gutiérrez" }], expandYoutube: false });
    expect(results.querySelectorAll("article")).toHaveLength(3);

    identityLookup.resolve({ [`artist:musicbrainz:${mb}`]: [ytUrl] });
    await settle();
    expect(results.querySelectorAll("article")).toHaveLength(2);
    const firstRow = results.querySelector("article")!;
    firstRow.querySelector<HTMLButtonElement>(`[aria-label="More actions for Hermanos Gutiérrez"]`)!.click();
    await settle();
    expect(document.querySelector(".catalog-alternatives")?.textContent).toContain("MusicBrainz");
    expect(document.querySelector(".catalog-alternatives")?.textContent).toContain("YouTube Music");
    document.querySelector<HTMLButtonElement>('[aria-label="Close actions"]')!.click();
    await settle();
    const openArtist = firstRow.querySelector<HTMLButtonElement>(".open-result")!;
    expect(openArtist.getAttribute("aria-keyshortcuts")).toBe("Shift+F10");
    openArtist.focus();
    openArtist.dispatchEvent(new KeyboardEvent("keydown", { key: "F10", shiftKey: true, bubbles: true, cancelable: true }));
    await settle();
    expect(document.querySelector(".catalog-alternatives")?.textContent).toContain("MusicBrainz");
    expect(document.querySelector(".catalog-alternatives")?.textContent).toContain("YouTube Music");
  });

  it("shows verified direct artist links while YouTube channel expansion is pending", async () => {
    const mb = "00000000-0000-4000-8000-000000000033";
    const spotify = "https://open.spotify.com/artist/1111111111111111111111";
    const bandcamp = "https://example.bandcamp.com/";
    const channel = "https://www.youtube.com/channel/UCaaaaaaaaaaaaaaaaaaaaaa";
    const ytm = "https://music.youtube.com/channel/UCbbbbbbbbbbbbbbbbbbbbbb";
    const expansion = deferred<Record<string, string[]>>();
    const key = `artist:musicbrainz:${mb}`;
    storage.set("burrata.discovery.search-scope.v2", JSON.stringify({ mode: "online", sourceId: "custom", sourceIds: ["spotify", "bandcamp", "youtube-music", "musicbrainz"], merged: true }));
    apiCall.mockImplementation((command, args) => command !== "catalog_search_identity_links" ? Promise.resolve({})
      : args.expandYoutube ? expansion.promise : Promise.resolve({ [key]: [spotify, bandcamp, channel] }));
    const target = render({ initialSources: undefined, query: "Artist", availableSources: [
      { id: "spotify", name: "Spotify", enabled: true, kinds: ["artist"] }, { id: "bandcamp", name: "Bandcamp", kinds: ["artist"] },
      { id: "youtube-music", name: "YouTube Music", kinds: ["artist"] }, { id: "musicbrainz", name: "MusicBrainz", kinds: ["artist"] },
    ], searchSource: async ({ sourceIds }: { sourceIds: string[] }) => {
      const sourceId = sourceIds[0];
      const row = (id: string, url: string) => ({ id, sourceId, kind: "artist", title: "Artist", url, data: { artist: { provider: sourceId, id } } });
      return { complete: true, results: sourceId === "spotify" ? [row("sp", spotify)]
        : sourceId === "bandcamp" ? [row("bc", bandcamp)]
        : sourceId === "youtube-music" ? [row("yt", ytm), row("namesake", "https://music.youtube.com/channel/UCcccccccccccccccccccccc")]
        : [row(mb, `https://musicbrainz.org/artist/${mb}`)] };
    } });
    await settle();
    const results = target.querySelector('.source-results')!;
    await vi.waitFor(() => expect(results.querySelectorAll("article")).toHaveLength(3));
    expect(apiCall).toHaveBeenCalledWith("catalog_search_identity_links", expect.objectContaining({ expandYoutube: true }));
    expansion.resolve({ [key]: [spotify, bandcamp, channel, ytm] });
    await settle();
    expect(results.querySelectorAll("article")).toHaveLength(2);
  });

  it("applies a verified artist lookup without waiting for an unrelated slow lookup", async () => {
    const slowMb = "00000000-0000-4000-8000-000000000031";
    const fastMb = "00000000-0000-4000-8000-000000000032";
    const ytUrl = "https://music.youtube.com/channel/UCbbbbbbbbbbbbbbbbbbbbbb";
    const slow = deferred<Record<string, string[]>>();
    const fast = deferred<Record<string, string[]>>();
    storage.set("burrata.discovery.search-scope.v2", JSON.stringify({ mode: "online", sourceId: "custom", sourceIds: ["youtube-music", "musicbrainz"], merged: true }));
    apiCall.mockImplementation((command, args) => command === "catalog_search_identity_links"
      ? (args.artists[0].id === slowMb ? slow.promise : fast.promise) : Promise.resolve({}));
    const target = render({
      initialSources: undefined, query: "Hermanos Gutierrez",
      availableSources: [{ id: "youtube-music", name: "YouTube Music", kinds: ["artist"] }, { id: "musicbrainz", name: "MusicBrainz", kinds: ["artist"] }],
      searchSource: async ({ sourceIds }: { sourceIds: string[] }) => ({ complete: true, results: sourceIds[0] === "youtube-music" ? [
        { id: "yt", kind: "artist", sourceId: "youtube-music", title: "Hermanos Gutiérrez", url: ytUrl, data: { artist: { provider: "youtube-music", id: "yt" } } },
        { id: "namesake", kind: "artist", sourceId: "youtube-music", title: "Hermanos Gutiérrez", data: { artist: { provider: "youtube-music", id: "namesake" } } },
      ] : [slowMb, fastMb].map(id => ({ id, kind: "artist", sourceId: "musicbrainz", title: "Hermanos Gutiérrez", url: `https://musicbrainz.org/artist/${id}`, data: { artist: { provider: "musicbrainz", id } } })) }),
    });
    await settle();
    const results = target.querySelector('.source-results')!;
    expect(apiCall.mock.calls.filter(([command]) => command === "catalog_search_identity_links")).toHaveLength(2);
    expect(results.querySelectorAll("article")).toHaveLength(4);
    fast.resolve({ [`artist:musicbrainz:${fastMb}`]: [ytUrl] });
    await settle();
    expect(results.querySelectorAll("article")).toHaveLength(3);
    slow.resolve({});
    await settle();
    expect(results.querySelectorAll("article")).toHaveLength(3);
  });

  it("opens a verified typed artist from an anchored Bandcamp result", async () => {
    const mb = "00000000-0000-4000-8000-000000000021";
    const yt = "UCaaaaaaaaaaaaaaaaaaaaaa";
    const bandcampUrl = "https://example.bandcamp.com";
    const ytUrl = `https://music.youtube.com/channel/${yt}`;
    const later = deferred(); const onArtist = vi.fn();
    storage.set("burrata.discovery.search-scope.v2", JSON.stringify({ mode: "online", sourceId: "custom", sourceIds: ["bandcamp", "musicbrainz", "youtube-music"], merged: true }));
    apiCall.mockResolvedValue({});
    const target = render({ initialSources: undefined, query: "Hermanos Gutierrez", onArtist, availableSources: [{ id: "bandcamp", name: "Bandcamp", kinds: ["artist"] }, { id: "musicbrainz", name: "MusicBrainz", kinds: ["artist"] }, { id: "youtube-music", name: "YouTube Music", kinds: ["artist"] }], searchSource: ({ sourceIds }: { sourceIds: string[] }) => sourceIds[0] === "bandcamp" ? Promise.resolve({ complete: true, results: [{ id: "bc", kind: "artist", sourceId: "bandcamp", title: "Hermanos Gutiérrez", url: bandcampUrl }] }) : sourceIds[0] === "musicbrainz" ? later.promise : Promise.resolve({ complete: true, results: [{ id: yt, kind: "artist", sourceId: "youtube-music", title: "Other", url: ytUrl, data: { artist: { provider: "youtube-music", id: yt } } }] }) });
    await settle();
    const original = [...target.querySelectorAll("article")].find(row => row.textContent?.includes("Bandcamp"))!;
    // Task L makes a native Bandcamp storefront browseable before other catalogs resolve.
    original.querySelector<HTMLButtonElement>(".open-result")!.click();
    expect(onArtist).toHaveBeenCalledWith({ provider: "bandcamp", id: bandcampUrl }, "Hermanos Gutiérrez", []);
    onArtist.mockClear();
    later.resolve({ complete: true, results: [{ id: mb, kind: "artist", sourceId: "musicbrainz", title: "Hermanos Gutiérrez", url: `https://musicbrainz.org/artist/${mb}`, identityLinks: [bandcampUrl, ytUrl], data: { artist: { provider: "musicbrainz", id: mb } } }] });
    await settle();
    expect([...target.querySelectorAll("article")]).toContain(original);
    original.querySelector<HTMLButtonElement>(".open-result")!.click();
    expect(onArtist).toHaveBeenCalledWith({ provider: "youtube-music", id: yt }, "Hermanos Gutiérrez", [{ provider: "musicbrainz", id: mb }]);
  });

  it.each([true, false])("opens a custom Bandcamp result only after backend verification (%s)", async verified => {
    const url = "https://music.artist.example/";
    const artist = { provider: "bandcamp", id: "https://artist.bandcamp.com" };
    const resolution = deferred<typeof artist>();
    const onArtist = vi.fn();
    apiCall.mockImplementation(command => command === "resolve_bandcamp_artist_alias" ? resolution.promise : Promise.resolve({}));
    const target = render({
      initialSources: ["bandcamp"], query: "Fixture Artist", onArtist,
      availableSources: [{ id: "bandcamp", name: "Bandcamp", kinds: ["artist"] }],
      searchSource: async () => ({
        complete: true,
        results: [{ id: "bandcamp:artist:42", kind: "artist", sourceId: "bandcamp", title: "Fixture Artist", url, data: { customArtistAlias: true } }],
      }),
    });
    await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "Fixture Artist";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    expect(apiCall.mock.calls.some(([command]) => command === "resolve_bandcamp_artist_alias")).toBe(false);
    expect(target.querySelector('a[href="https://music.artist.example/"]')).not.toBeNull();
    target.querySelector<HTMLButtonElement>('[aria-label="Open artist: Fixture Artist"]')!.click();
    expect(apiCall).toHaveBeenCalledWith("resolve_bandcamp_artist_alias", { url, requestId: expect.any(String) });
    expect(onArtist).not.toHaveBeenCalled();
    if (verified) resolution.resolve(artist);
    else resolution.reject(new Error("Band ID did not match"));
    await settle();
    if (verified) expect(onArtist).toHaveBeenCalledWith(artist);
    else {
      expect(onArtist).not.toHaveBeenCalled();
      expect(target.textContent).toContain("Burrata couldn’t verify this Bandcamp artist");
      expect(target.querySelector('a[href="https://music.artist.example/"]')).not.toBeNull();
    }
  });

  it("batches ownership for Search results and groups evidence-backed local copies", async () => {
    const tracks = ["Saved", "Downloaded"].map((title, index) => ({ id: `t${index}`, provider: "youtube", providerId: `t${index}`, artist: "Artist", title, favorite: false, localAvailability: index ? "available" : undefined, provenance: {} }));
    apiCall.mockImplementation(async command => {
      if (command === "local_ownership") return [{kind:"track",status:"owned",localAssetId:"asset-1",copies:1}, {kind:"track",status:"ambiguous"}];
      if (command === "list_assets_by_ids") return [{id:"asset-1",path:"/music/owned.flac",track:{ ...tracks[0], title:"Owned local copy" }}];
      return {};
    });
    const target = render({ query: "Artist", initialSources: ["youtube-music"], availableSources: [{ id: "youtube-music", name: "YouTube Music", kinds: ["track"] }], searchSource: async () => ({ complete: true, results: tracks.map(track => ({ id: track.id, kind: "track", sourceId: "youtube-music", title: track.title, track })) }) });
    await settle();
    const reads = apiCall.mock.calls.filter(([command]) => command === "local_ownership");
    expect(reads).toHaveLength(1);
    expect(reads[0]![1].items.map((track: { title: string }) => track.title)).toEqual(["Saved", "Downloaded"]);
    await vi.waitFor(() => expect(target.querySelector('[aria-label="Your local copies"]')?.textContent).toContain("Owned local copy"));
    const rows = target.querySelectorAll(".compact-track");
    expect(rows[0]!.querySelector('[aria-label="In library"]')).not.toBeNull();
    expect(rows[1]!.querySelector('[aria-label="In library"]')).toBeNull();
    expect(rows[1]!.textContent).toContain("Downloaded");
    const query = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    query.value = "Artist draft";
    query.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    expect(apiCall.mock.calls.filter(([command]) => command === "local_ownership")).toHaveLength(1);
  });

  it("waits for visible album cards and coalesces their ownership reads", async () => {
    const observed = new Map<Element, IntersectionObserverCallback>();
    vi.stubGlobal("IntersectionObserver", class {
      constructor(private callback: IntersectionObserverCallback) {}
      observe(element: Element) { observed.set(element, this.callback); }
      unobserve(element: Element) { observed.delete(element); }
      disconnect() {}
    });
    try {
      const release = {
        release: { provider: "musicbrainz", id: "release" },
        title: "Visible Album",
        sourceUrl: "https://musicbrainz.org/release/release",
        trackCount: 1,
        tracks: [{ title: "One", sourceUrl: "https://musicbrainz.org/recording/00000000-0000-4000-8000-000000000021" }],
        credits: [],
      };
      apiCall.mockImplementation(async command => command === "local_ownership"
        ? [{ kind: "track", status: "owned", localAssetId: "local", copies: 1 }] : {});
      const target = render({
        query: "Album", initialSources: ["musicbrainz"],
        availableSources: [{ id: "musicbrainz", name: "MusicBrainz", kinds: ["album"] }],
        searchSource: async () => ({ complete: true, results: [{ id: "release", kind: "album", sourceId: "musicbrainz", title: release.title, data: release }] }),
      });
      await settle();
      const card = target.querySelector("article.result-row")!;
      const readCount = () => apiCall.mock.calls.filter(([command]) => command === "local_ownership").length;
      expect(card).not.toBeNull();
      expect(readCount()).toBe(0);
      observed.get(card)!([{ target: card, isIntersecting: true } as IntersectionObserverEntry], {} as IntersectionObserver);
      expect(readCount()).toBe(0);
      await vi.waitFor(() => expect(card.textContent).toContain("1 of 1 owned"));
      expect(readCount()).toBe(1);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("retries a failed matched catalog-link batch only once", async () => {
    storage.set("burrata.discovery.search-scope.v2", JSON.stringify({ mode: "online", sourceId: "custom", sourceIds: ["musicbrainz", "youtube-music"], merged: true }));
    apiCall.mockImplementation((command) => command === "catalog_search_identity_links" ? Promise.reject(new Error("temporary")) : Promise.resolve({}));
    render({ initialSources: undefined, query: "Artist", availableSources: [{ id: "musicbrainz", name: "MusicBrainz", kinds: ["artist"] }, { id: "youtube-music", name: "YouTube Music", kinds: ["artist"] }], searchSource: async ({ sourceIds }: { sourceIds: string[] }) => ({ complete: true, results: [{ id: sourceIds[0], kind: "artist", sourceId: sourceIds[0], title: sourceIds[0] === "musicbrainz" ? "Artist" : "Ártist", data: { artist: { provider: sourceIds[0], id: sourceIds[0] } } }] }) });
    await settle();
    expect(apiCall.mock.calls.filter(([command]) => command === "catalog_search_identity_links")).toHaveLength(2);
  });

  it("merges an album as soon as its link arrives while another lookup is pending", async () => {
    const slow = deferred();
    const onDownloadAlbum = vi.fn();
    storage.set("burrata.discovery.search-scope.v2", JSON.stringify({ mode: "online", sourceId: "custom", sourceIds: ["musicbrainz", "spotify"], merged: true }));
    const albumId = "093VZZbxYt6AqQdA1ZKifR";
    const spotifyUrl = `https://open.spotify.com/album/${albumId}`;
    apiCall.mockImplementation((command, args) => {
      if (command !== "catalog_search_release_links") return Promise.resolve({});
      const release = (args as { releases: { id: string }[] }).releases[0];
      return release.id === "slow" ? slow.promise : Promise.resolve({ "musicbrainz:fast": [spotifyUrl] });
    });
    const target = render({
      initialSources: undefined, query: "Artist", onDownloadAlbum,
      availableSources: [{ id: "musicbrainz", name: "MusicBrainz", kinds: ["album"] }, { id: "spotify", name: "Spotify", enabled: true, kinds: ["album"] }],
      searchSource: async ({ sourceIds }: { sourceIds: string[] }) => {
        const provider = sourceIds[0];
        const results = ["slow", "fast"].map(key => {
          const id = provider === "spotify" && key === "fast" ? albumId : key;
          const url = provider === "spotify" && key === "fast" ? spotifyUrl : `https://example.test/${provider}/${key}`;
          return { id, kind: "album", sourceId: provider, title: key, url, data: { release: { provider, id }, title: key, sourceUrl: url, credits: [], tracks: [] } };
        });
        return { complete: true, results };
      },
    });
    await settle();
    await vi.waitFor(() => expect(target.querySelectorAll('.source-results article')).toHaveLength(3));
    expect(apiCall.mock.calls.filter(([command]) => command === "catalog_search_release_links")).toHaveLength(2);
    const mergedAlbum = [...target.querySelectorAll('.source-results article')]
      .find(row => row.textContent?.includes("fast"))!;
    mergedAlbum.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    await settle();
    const menu = document.querySelector('[aria-label="Actions for fast"]')!;
    menu.querySelector("details")!.open = true;
    [...menu.querySelectorAll("button")].find(button => button.textContent === "Download from Spotify")!.click();
    expect(onDownloadAlbum).toHaveBeenCalledWith(expect.objectContaining({ release: { provider: "spotify", id: albumId } }));
    slow.resolve({});
  });

  it("migrates merged mode and remembers it independently of selected providers", async () => {
    storage.set("burrata.discovery.search-scope.v2", JSON.stringify({ mode: "online", sourceId: "merged", sourceIds: ["bandcamp", "youtube-music"] }));
    const target = render({ initialSources: undefined, availableSources: [{ id: "bandcamp", name: "Bandcamp" }, { id: "youtube-music", name: "YouTube Music" }, { id: "musicbrainz", name: "MusicBrainz" }] });
    await settle();
    const toggle = target.querySelector<HTMLButtonElement>('button[aria-label="Merged catalogs"]')!;
    expect(toggle.textContent).toContain("Merged catalogs · On");
    const picker = await openSources(target);
    expect(picker.textContent).not.toContain("Merged catalogs");
    expect(picker.querySelector<HTMLInputElement>('[data-source-id="bandcamp"]')!.checked).toBe(true);
    sourceToggle(target).click(); await settle();
    toggle.click(); await settle();
    expect(toggle.textContent).toContain("Merged catalogs · Off");
    expect(JSON.parse(storage.get("burrata.discovery.search-scope.v2")!)).toMatchObject({ sourceId: "custom", sourceIds: ["bandcamp", "youtube-music"] });
    toggle.click(); await settle();
    expect(JSON.parse(storage.get("burrata.discovery.search-scope.v2")!)).toMatchObject({ sourceId: "custom", sourceIds: ["bandcamp", "youtube-music"], merged: true });
  });

  it("omits empty or redundant artist details in merged results", async () => {
    storage.set("burrata.discovery.search-scope.v2", JSON.stringify({ mode: "online", sourceId: "custom", sourceIds: ["musicbrainz", "youtube-music"], merged: true }));
    const target = render({
      initialSources: undefined,
      query: "Drake",
      availableSources: [{ id: "musicbrainz", name: "MusicBrainz", kinds: ["artist"] }, { id: "youtube-music", name: "YouTube Music", kinds: ["artist"] }],
      searchSource: async ({ sourceIds }: { sourceIds: string[] }) => ({
        complete: true,
        results: [{ id: sourceIds[0], kind: "artist", sourceId: sourceIds[0], title: "Drake", subtitle: sourceIds[0] === "musicbrainz" ? "US rapper" : undefined }],
      }),
    });
    await settle();
    const results = target.querySelector('.source-results')!;
    expect(results.querySelectorAll("article")).toHaveLength(2);
    expect(results.querySelector(".details-toggle")).toBeNull();
  });

  it("keeps an existing merged row and focus when a delayed provider adds an exact accented match", async () => {
    const later = deferred();
    storage.set("burrata.discovery.search-scope.v2", JSON.stringify({ mode: "online", sourceId: "custom", sourceIds: ["musicbrainz", "youtube-music"], merged: true }));
    const target = render({ initialSources: undefined, query: "bjork", availableSources: [{ id: "musicbrainz", name: "MusicBrainz", kinds: ["artist"] }, { id: "youtube-music", name: "YouTube Music", kinds: ["artist"] }], searchSource: ({ sourceIds }: { sourceIds: string[] }) => sourceIds[0] === "youtube-music" ? later.promise : Promise.resolve({ complete: true, results: [{ id: "first", kind: "artist", sourceId: "musicbrainz", title: "Björk Tribute", data: { artist: { provider: "musicbrainz", id: "first" } } }] }) });
    await settle();
    const results = target.querySelector('.source-results')!;
    const first = results.querySelector("article")!;
    const button = first.querySelector<HTMLButtonElement>(".open-result")!; button.focus();
    later.resolve({ complete: true, results: [{ id: "second", kind: "artist", sourceId: "youtube-music", title: "Björk", data: { artist: { provider: "youtube-music", id: "second" } } }] });
    await settle();
    expect(results.querySelectorAll("article")).toHaveLength(2);
    expect([...results.querySelectorAll("article")]).toContain(first);
    expect(results.querySelector("article")?.textContent).toContain("Björk");
    expect(document.activeElement).toBe(button);
  });

  it("keeps the focused merged row id and selection when a delayed catalog bridges two track groups", async () => {
    const mbUrl = "https://musicbrainz.org/recording/00000000-0000-4000-8000-000000000031";
    const spotifyUrl = "https://open.spotify.com/track/4uLU6hMCjMI75M1A2tKUQC";
    const delayed = deferred();
    const mbTrack = { id: "mb-song", provider: "musicbrainz", providerId: "mb-song", artist: "Artist", title: "Song", durationSeconds: 180, favorite: false, provenance: {} };
    const spotifyTrack = { id: "spotify-song", provider: "spotify", providerId: "spotify-song", artist: "Artist", title: "Song", durationSeconds: 180, favorite: false, provenance: {} };
    const onPlaylistTracks = vi.fn();
    storage.set("burrata.discovery.search-scope.v2", JSON.stringify({ mode: "online", sourceId: "custom", sourceIds: ["musicbrainz", "spotify", "youtube-music"], merged: true }));
    const target = render({ initialSources: undefined, query: "Song", onPlaylistTracks,
      availableSources: [
        { id: "musicbrainz", name: "MusicBrainz", kinds: ["track"] },
        { id: "spotify", name: "Spotify", kinds: ["track"], enabled: true },
        { id: "youtube-music", name: "YouTube Music", kinds: ["track"] },
      ],
      searchSource: ({ sourceIds }: { sourceIds: string[] }) => {
        const sourceId = sourceIds[0]!;
        if (sourceId === "youtube-music") return delayed.promise;
        const track = sourceId === "musicbrainz" ? mbTrack : spotifyTrack;
        return Promise.resolve({ complete: true, results: [{ id: track.id, kind: "track", sourceId, title: "Song", url: sourceId === "musicbrainz" ? mbUrl : spotifyUrl, track }] });
      },
    });
    await settle();
    const results = target.querySelector('.source-results')!;
    await vi.waitFor(() => expect(results.querySelectorAll("article")).toHaveLength(2), { timeout: 1000 });
    (await moreAction(target, "Select tracks"))!.click();
    await settle();
    const focusedRow = [...results.querySelectorAll<HTMLElement>("article")].find(row => row.textContent?.includes("Spotify"))!;
    const checkbox = focusedRow.querySelector<HTMLInputElement>('input[aria-label="Select Song for playlist"]')!;
    checkbox.click();
    checkbox.focus();
    expect(checkbox.checked).toBe(true);
    const stableKey = focusedRow.dataset.mergedRowKey;
    const scrollRoot = target.querySelector<HTMLElement>(".search-content")!;
    scrollRoot.scrollTop = 120;

    delayed.resolve({ complete: true, results: [{
      id: "youtube-song", kind: "track", sourceId: "youtube-music", title: "Song",
      identityLinks: [mbUrl, spotifyUrl],
      track: { id: "youtube-song", provider: "youtube-music", providerId: "youtube-song", artist: "Artist", title: "Song", durationSeconds: 180, favorite: false, provenance: {} },
    }] });
    await settle();

    await vi.waitFor(() => expect(results.querySelectorAll("article")).toHaveLength(1), { timeout: 1000 });
    const rows = results.querySelectorAll<HTMLElement>("article");
    expect(rows).toHaveLength(1);
    expect(rows[0]!.dataset.mergedRowKey).toBe(stableKey);
    expect(rows[0]!.querySelector<HTMLInputElement>('input[aria-label="Select Song for playlist"]')!.checked).toBe(true);
    expect(document.activeElement?.closest("article")).toBe(rows[0]);
    expect(scrollRoot.scrollTop).toBe(120);
    target.querySelector<HTMLButtonElement>(".add-selected")!.click();
    expect(onPlaylistTracks).toHaveBeenCalledWith([mbTrack]);
  });

  it.each([
    ["merged unqualified", "queen i want to break free", true, false, [201, 208]],
    ["merged separate version", "queen i want to break free single remix", true, false, [259, 208]],
    ["merged version in title", "queen i want to break free extended mix", true, false, [262, 208]],
    ["merged compound credit", "queen & guest i want to break free", true, false, [223, 208]],
    ["explicit duration sort", "queen i want to break free", true, true, [201, 208, 223, 259, 262]],
    ["single provider", "queen i want to break free", false, false, [259, 201, 262, 223]],
  ])("orders split-field Tracks for %s", async (_name, query, merged, sort, expected) => {
    const title = "I Want to Break Free";
    const makeRow = (sourceId: string, artist: string, trackTitle: string, durationSeconds: number, version?: string) => {
      const id = `${sourceId}:fixture-${durationSeconds}`;
      const track = { id, provider: sourceId, providerId: id, artist, title: trackTitle, version, durationSeconds, favorite: false, provenance: {} };
      return { id, kind: "track", sourceId, title: trackTitle, track };
    };
    const delivered = [
      makeRow("deezer", "Queen", title, 259, "Single Remix"),
      makeRow("deezer", "Queen", title, 201),
      makeRow("deezer", "Queen", title + " (Extended Mix)", 262),
      makeRow("deezer", "Queen & Guest", title, 223),
    ];
    const decoy = makeRow("itunes", "Fixture Performer", `${query} Cover`, 208);
    storage.set("burrata.discovery.search-scope.v2", JSON.stringify(merged
      ? { mode: "online", sourceId: "custom", sourceIds: ["deezer", "itunes"], merged: true }
      : { mode: "online", sourceId: "deezer" }));
    const target = document.createElement("div");
    document.body.append(target);
    const instance = mount(SearchPanel, { target, props: {
      query,
      availableSources: [{ id: "deezer", name: "Deezer", kinds: ["track"] }, { id: "itunes", name: "iTunes", kinds: ["track"] }],
      searchSource: async ({ sourceIds }: { sourceIds: string[] }) => ({
        complete: true, results: sourceIds[0] === "deezer" ? delivered : [decoy],
      }),
    } as never });
    destroy = () => unmount(instance);
    await settle();
    [...target.querySelectorAll<HTMLButtonElement>(".filters button")].find(button => button.textContent?.trim() === "Tracks")!.click();
    await settle();
    if (sort) {
      await chooseSort(target, "duration");
      await settle();
    }
    const snapshot = instance.inspectAutomationSearchUi();
    expect(snapshot).toMatchObject({ status: "ready", kind: "tracks", sourceId: merged ? "merged" : "deezer" });
    const rows: { durationSeconds?: number | null }[] = snapshot.rows!;
    const order = rows.map(row => row.durationSeconds);
    expect([...order].sort((a, b) => a! - b!)).toEqual(merged ? [201, 208, 223, 259, 262] : [201, 223, 259, 262]);
    expect(order.slice(0, expected.length)).toEqual(expected);
  });

  it("queues merged results in displayed order and continues from the selected video occurrence", async () => {
    const tracks = ["Truck Drivin' Man", "Act Naturally", "Together Again"].map((title, index) => ({ id: `youtube:video${index}`, provider: "youtube", providerId: `video${index}`, artist: "Buck Owens", title, favorite: false, provenance: {} }));
    storage.set("burrata.discovery.search-scope.v2", JSON.stringify({ mode: "online", sourceId: "custom", sourceIds: ["youtube-music"], merged: true }));
    const onPlay = vi.fn(); const onQueueTracks = vi.fn();
    const target = render({ initialSources: undefined, query: "buck owens", onPlay, onQueueTracks, availableSources: [{ id: "youtube-music", name: "YouTube Music", kinds: ["track"] }], searchSource: async () => ({ complete: true, results: tracks.map((track, index) => ({ id: `row${index}`, kind: "track", sourceId: "youtube-music", title: track.title, track })) }) });
    await settle();
    (await queueResultsAction(target)).click();
    expect(onQueueTracks).toHaveBeenLastCalledWith(tracks, "append");
    await settle();
    (await moreSwitch(target, "Play remaining loaded search results"))!.click(); await settle();
    target.querySelector<HTMLButtonElement>(`[aria-label="Play Act Naturally"]`)!.click();
    expect(onPlay).toHaveBeenLastCalledWith(tracks[1], tracks, 1);
  });

  it.each([true, false])("reports the public inspection scope for a custom provider selection (merged=%s)", async (merged) => {
    storage.set("burrata.discovery.search-scope.v2", JSON.stringify({
      mode: "online", sourceId: "custom", sourceIds: ["musicbrainz", "youtube-music"], merged,
    }));
    const target = document.createElement("div");
    document.body.append(target);
    const instance = mount(SearchPanel, { target, props: {
      query: "buck owens",
      availableSources: [
        { id: "musicbrainz", name: "MusicBrainz", enabled: true, kinds: ["track"] },
        { id: "youtube-music", name: "YouTube Music", enabled: true, kinds: ["track"] },
      ],
      searchSource: async ({sourceIds}: {sourceIds: string[]}) => {
        const sourceId = sourceIds[0];
        const track = { id: sourceId + ":fixture", provider: sourceId, providerId: "fixture", artist: "Buck Owens", title: sourceId, favorite: false, provenance: {} };
        return { complete: true, results: [{ id: track.id, kind: "track", sourceId, title: track.title, track }] };
      },
    } as never });
    destroy = () => unmount(instance);
    await settle();
    expect(instance.inspectAutomationSearchUi()).toMatchObject({
      status: "ready", sourceId: merged ? "merged" : "all",
      rows: expect.arrayContaining([{ sourceId: "musicbrainz" }, { sourceId: "youtube-music" }].map(row => expect.objectContaining(row))),
    });
    const inspection = instance.inspectAutomationSearchCards(0, 1);
    if (merged) {
      expect(inspection).toMatchObject({
        total: 0, groupTotal: 2,
        groups: [{ kind: "track", memberCount: 1, members: [{ sourceId: expect.any(String) }] }],
      });
    } else expect(inspection).not.toHaveProperty("groups");
  });

  it.each([
    ["the strokes", "The Strokes Tribute Band", "The Strokes"],
    ["Αλέξης", "Αλεξης", "Αλέξης"],
  ])("ranks an exact artist match for %s ahead of earlier source results", async (query, other, exact) => {
    storage.set("burrata.discovery.search-scope.v2", JSON.stringify({
      mode: "online", sourceId: "merged", sourceIds: ["bandcamp", "youtube-music"],
    }));
    const target = render({
      initialSources: undefined, query,
      availableSources: [
        { id: "bandcamp", name: "Bandcamp", kinds: ["artist"] },
        { id: "youtube-music", name: "YouTube Music", kinds: ["artist"] },
      ],
      searchSource: async ({ sourceIds }: { sourceIds: string[] }) => ({
        complete: true, results: sourceIds[0] === "bandcamp"
          ? [{ id: "other", kind: "artist", sourceId: "bandcamp", title: other }]
          : [{ id: "exact", kind: "artist", sourceId: "youtube-music", title: exact }],
      }),
    });
    await settle();
    const rows = target.querySelectorAll('.source-results article');
    expect(rows[0]?.textContent).toContain(exact);
    expect(rows[0]?.textContent).not.toContain(other);
  });

  it("ranks a linked artist with a leading article ahead of exact titles in merged All", async () => {
    const musicbrainz = "00000000-0000-4000-8000-000000000221";
    const youtube = "UCaaaaaaaaaaaaaaaaaaaaaa";
    const youtubeUrl = `https://music.youtube.com/channel/${youtube}`;
    storage.set("burrata.discovery.search-scope.v2", JSON.stringify({
      mode: "online", sourceId: "custom", sourceIds: ["musicbrainz", "youtube-music"], merged: true,
    }));
    apiCall.mockImplementation(async () => ({}));
    const target = render({
      initialSources: undefined, query: "strokes",
      availableSources: [{ id: "musicbrainz", name: "MusicBrainz" }, { id: "youtube-music", name: "YouTube Music" }],
      searchSource: async ({ sourceIds }: { sourceIds: string[] }) => ({
        complete: true,
        results: sourceIds[0] === "musicbrainz" ? [
          { id: "title", sourceId: "musicbrainz", kind: "album", title: "Strokes" },
          { id: musicbrainz, sourceId: "musicbrainz", kind: "artist", title: "The Strokes",
            data: { artist: { provider: "musicbrainz", id: musicbrainz } }, identityLinks: [youtubeUrl] },
        ] : [
          { id: youtube, sourceId: "youtube-music", kind: "artist", title: "The Strokes", url: youtubeUrl,
            data: { artist: { provider: "youtube-music", id: youtube } } },
        ],
      }),
    });
    await settle();
    const rows = target.querySelectorAll('.source-results article');
    expect(rows).toHaveLength(2);
    // One merged artist card; the album with the exact title is in its own block.
    expect(rows[1]?.closest(".source-group")?.getAttribute("aria-label")).toBe("Artists results");
    expect(rows[1]?.textContent).toContain("The Strokes");
    expect(rows[0]?.closest(".source-group")?.getAttribute("aria-label")).toBe("Albums results");
  });

  async function groupResults(target: HTMLElement, by: "Source" | "None") {
    const toggle = target.querySelector<HTMLButtonElement>(".list-header-options")!;
    if (toggle.getAttribute("aria-expanded") !== "true") toggle.click();
    await settle();
    chip(document, by)!.click();
    await settle();
    expect(Boolean(target.querySelector(".source-subgroup"))).toBe(by === "Source");
  }

  it("keeps artist proof completed while grouped by source", async () => {
    const pending = deferred();
    const id = "00000000-0000-4000-8000-000000000021";
    const url = "https://music.youtube.com/channel/UCaaaaaaaaaaaaaaaaaaaaaa";
    apiCall.mockImplementation(command => command === "catalog_search_identity_links" ? pending.promise : Promise.resolve({}));
    const target = render({ initialSources: undefined, query: "Band",
      availableSources: ["musicbrainz", "youtube-music"].map(id => ({ id, name: id, kinds: ["artist", "track"] })),
      searchSource: async ({ sourceIds: [sourceId] }: { sourceIds: string[] }) => ({ complete: true, results: [
        { id: sourceId, sourceId, kind: "artist", title: "Band", url: sourceId === "musicbrainz" ? `https://musicbrainz.org/artist/${id}` : url,
          data: { artist: { provider: sourceId, id: sourceId === "musicbrainz" ? id : "UCaaaaaaaaaaaaaaaaaaaaaa" } } },
      ] }) });
    await settle();
    expect(apiCall).toHaveBeenCalledWith("catalog_search_identity_links", expect.anything());
    await groupResults(target, "Source");
    pending.resolve({ [`artist:musicbrainz:${id}`]: [url] });
    await settle();
    expect(target.querySelectorAll(".source-results article")).toHaveLength(2);
    await groupResults(target, "None");
    expect(target.querySelectorAll(".source-results article")).toHaveLength(1);
  });

  it("reuses verified playback through repeated source grouping changes", async () => {
    const video = "0123456789a";
    const command = "catalog_search_verified_playback_links";
    apiCall.mockImplementation(name => Promise.resolve(name === command ? [video] : undefined));
    const target = render({ initialSources: undefined, query: "Song",
      availableSources: ["deezer", "youtube-music"].map(id => ({ id, name: id, kinds: ["track"] })),
      searchSource: async ({ sourceIds: [sourceId] }: { sourceIds: string[] }) => ({ complete: true, results: [
        { id: sourceId, sourceId, kind: "track", title: "Song", track: { id: sourceId, provider: sourceId, providerId: sourceId,
          sourceUrl: sourceId === "deezer" ? "" : `https://www.youtube.com/watch?v=${video}`,
          title: "Song", artist: "Artist", durationSeconds: 180, favorite: false } },
      ] }) });
    await settle();
    await vi.waitFor(() => expect(target.querySelectorAll(".compact-track")).toHaveLength(1));
    const checks = () => apiCall.mock.calls.filter(([name]) => name === command);
    expect(checks()).toHaveLength(1);
    for (let i = 0; i < 2; i++) {
      await groupResults(target, "Source");
      expect(target.querySelectorAll(".compact-track")).toHaveLength(2);
      await groupResults(target, "None");
      expect(target.querySelectorAll(".compact-track")).toHaveLength(1);
    }
    expect(checks()).toHaveLength(1);
    window.dispatchEvent(new Event("library-changed"));
    await settle();
    expect(checks()).toHaveLength(2);
  });

  it("labels adjacent namesakes only after the pointer leaves an intervening artist", async () => {
    const pending = deferred();
    apiCall.mockResolvedValue({});
    const target = render({ initialSources: undefined, query: "Alpha",
      availableSources: ["bandcamp", "musicbrainz"].map(id => ({ id, name: id, kinds: ["artist"] })),
      searchSource: ({ sourceIds: [sourceId] }: { sourceIds: string[] }) => sourceId === "musicbrainz" ? pending.promise
        : Promise.resolve({ complete: true, results: ["Alpha", "Beta"].map(title => ({ id: title, kind: "artist", sourceId, title })) }) });
    await settle();
    const results = target.querySelector(".source-results")!;
    const rows = () => [...results.querySelectorAll("article")];
    expect(rows()).toHaveLength(2);
    rows()[1]!.dispatchEvent(new Event("pointermove", { bubbles: true }));
    await settle();
    pending.resolve({ complete: true, results: [{ id: "mb", kind: "artist", sourceId: "musicbrainz", title: "Alpha",
      data: { artist: { provider: "musicbrainz", id: "mb" } } }] });
    await settle();
    expect(rows()).toHaveLength(3);
    expect(rows()[1]!.textContent).toContain("Beta");
    expect(results.querySelector(".possible-artist-label")).toBeNull();
    results.dispatchEvent(new Event("pointerleave"));
    await settle();
    expect(results.querySelectorAll(".possible-artist-label")).toHaveLength(1);
    expect(rows()[0]!.querySelector(".possible-artist-label")).not.toBeNull();
    expect(rows()[0]!.textContent).toContain("musicbrainz");
    expect(rows()[1]!.textContent).toContain("Alpha");
    expect(rows()[2]!.textContent).toContain("Beta");
  });

  it("groups unproven same-name artists under a muted label without merging them", async () => {
    storage.set("burrata.discovery.search-scope.v2", JSON.stringify({
      mode: "online", sourceId: "custom", sourceIds: ["bandcamp", "musicbrainz"], merged: true,
    }));
    apiCall.mockResolvedValue({});
    const target = render({
      initialSources: undefined, query: "Duende Libre",
      availableSources: [
        { id: "bandcamp", name: "Bandcamp", kinds: ["artist"] },
        { id: "musicbrainz", name: "MusicBrainz", kinds: ["artist"] },
      ],
      searchSource: async ({ sourceIds }: { sourceIds: string[] }) => ({
        complete: true, results: sourceIds[0] === "bandcamp"
          ? [{ id: "bc", kind: "artist", sourceId: "bandcamp", title: "DUENDE LIBRE" }]
          : [{ id: "mb", kind: "artist", sourceId: "musicbrainz", title: "Duende Libre", data: { artist: { provider: "musicbrainz", id: "mb" } } }],
      }),
    });
    await settle();
    const rows = target.querySelectorAll('.source-results article');
    expect(rows).toHaveLength(2);
    expect(target.querySelectorAll(".possible-artist-label")).toHaveLength(1);
    expect(rows[0]!.textContent).toContain("Possibly the same artist");
    expect(rows[0]!.textContent).toContain("MusicBrainz");
    expect(rows[1]!.textContent).not.toContain("Possibly the same artist");
    expect(rows[1]!.textContent).toContain("Bandcamp");
  });

  it("ranks a verified artist by the best name across its sources while keeping exact namesakes separate", async () => {
    const delayed = deferred();
    const mbid = "00000000-0000-4000-8000-000000000051";
    const channelId = "UCaaaaaaaaaaaaaaaaaaaaaa";
    const channelUrl = `https://music.youtube.com/channel/${channelId}`;
    storage.set("burrata.discovery.search-scope.v2", JSON.stringify({
      mode: "online", sourceId: "custom", sourceIds: ["youtube-music", "musicbrainz"], merged: true,
    }));
    apiCall.mockResolvedValue({});
    const target = render({
      initialSources: undefined, query: "The Night Shift",
      availableSources: [
        { id: "youtube-music", name: "YouTube Music", kinds: ["artist"] },
        { id: "musicbrainz", name: "MusicBrainz", kinds: ["artist"] },
      ],
      searchSource: ({ sourceIds }: { sourceIds: string[] }) => sourceIds[0] === "musicbrainz" ? delayed.promise : Promise.resolve({
        complete: true, results: [
          { id: "namesake", kind: "artist", sourceId: "youtube-music", title: "The Night Shift", subtitle: "Namesake",
            data: { artist: { provider: "youtube-music", id: "namesake" } } },
          { id: channelId, kind: "artist", sourceId: "youtube-music", title: "Night Shift Orchestra", url: channelUrl,
            data: { artist: { provider: "youtube-music", id: channelId } } },
          { id: "subtitle-only", kind: "artist", sourceId: "youtube-music", title: "Unrelated Artist", subtitle: "The Night Shift" },
        ],
      }),
    });
    await settle();
    const results = target.querySelector('.source-results')!;
    const original = [...results.querySelectorAll("article")].find(row => row.textContent?.includes("Night Shift Orchestra"));
    expect(results.querySelector("article")?.textContent).toContain("Namesake");
    delayed.resolve({ complete: true, results: [
      { id: mbid, kind: "artist", sourceId: "musicbrainz", title: "The Night Shift", url: `https://musicbrainz.org/artist/${mbid}`,
        identityLinks: [channelUrl], data: { artist: { provider: "musicbrainz", id: mbid } } },
    ] });
    await settle();
    const rows = results.querySelectorAll("article");
    expect(rows).toHaveLength(3);
    expect(rows[0]).toBe(original);
    expect(rows[1]?.textContent).toContain("Namesake");
    expect(rows[2]?.textContent).toContain("Unrelated Artist");
  });

  it("breaks otherwise equal artist ties by configured source and native order, regardless of arrival", async () => {
    const delayed = deferred();
    storage.set("burrata.discovery.search-scope.v2", JSON.stringify({
      mode: "online", sourceId: "custom", sourceIds: ["bandcamp", "soundcloud"], merged: true,
    }));
    const target = render({
      initialSources: undefined, query: "The Lanterns",
      availableSources: [
        { id: "soundcloud", name: "SoundCloud", kinds: ["artist"] },
        { id: "bandcamp", name: "Bandcamp", kinds: ["artist"] },
      ],
      searchSource: ({ sourceIds }: { sourceIds: string[] }) => sourceIds[0] === "bandcamp" ? delayed.promise : Promise.resolve({
        complete: true, results: [{ id: "sc", kind: "artist", sourceId: "soundcloud", title: "The Lanterns", subtitle: "Early response" }],
      }),
    });
    await settle();
    delayed.resolve({ complete: true, results: [
      { id: "bc-2", kind: "artist", sourceId: "bandcamp", title: "The Lanterns", subtitle: "First native result" },
      { id: "bc-1", kind: "artist", sourceId: "bandcamp", title: "The Lanterns", subtitle: "Second native result" },
    ] });
    await settle();
    const rows = target.querySelectorAll('.source-results article');
    expect([...rows].map(row => row.querySelector(".subtitle")?.textContent)).toEqual([
      "First native result · Bandcamp", "Second native result · Bandcamp", "Early response · SoundCloud",
    ]);
  });

  it("shows merged partial results and passes verified artist alternatives to the artist page", async () => {
    const mb = "00000000-0000-4000-8000-000000000021";
    const yt = "UCaaaaaaaaaaaaaaaaaaaaaa";
    const youtubeUrl = `https://music.youtube.com/channel/${yt}`;
    const pendingMusicBrainz = deferred();
    const onArtist = vi.fn();
    apiCall.mockResolvedValue({});
    storage.set("burrata.discovery.search-scope.v2", JSON.stringify({
      mode: "online", sourceId: "merged", sourceIds: ["musicbrainz", "youtube-music"],
    }));
    const target = render({
      initialSources: undefined, query: "The Artist", onArtist,
      availableSources: [
        { id: "musicbrainz", name: "MusicBrainz", kinds: ["artist"] },
        { id: "youtube-music", name: "YouTube Music", kinds: ["artist"] },
      ],
      searchSource: ({ sourceIds }: { sourceIds: string[] }) => sourceIds[0] === "musicbrainz" ? pendingMusicBrainz.promise : Promise.resolve({
        complete: true, results: [{ id: yt, kind: "artist", sourceId: "youtube-music", title: "The Artist", url: youtubeUrl, data: { artist: { provider: "youtube-music", id: yt } } }],
      }),
    });
    await settle();
    const results = target.querySelector('.source-results')!;
    expect(results.querySelectorAll("article")).toHaveLength(1);
    expect(results.textContent).toContain("Source status · searching");
    pendingMusicBrainz.resolve({ complete: true, results: [
      { id: mb, kind: "artist", sourceId: "musicbrainz", title: "The Artist", url: `https://musicbrainz.org/artist/${mb}`, identityLinks: [youtubeUrl], data: { artist: { provider: "musicbrainz", id: mb } } },
    ] });
    await settle();
    expect(results.querySelectorAll("article")).toHaveLength(1);
    expect(results.querySelector(".catalog-coverage summary")?.textContent).toBe("Source status");
    results.querySelector<HTMLButtonElement>(`[aria-label="More actions for The Artist"]`)!.click();
    await settle();
    expect(document.querySelector(".catalog-alternatives")?.textContent).toContain("MusicBrainz");
    results.querySelector<HTMLButtonElement>(".open-result")!.click();
    expect(onArtist).toHaveBeenCalledWith({ provider: "youtube-music", id: yt }, "The Artist", [{ provider: "musicbrainz", id: mb }]);
  });

  it("displays MusicBrainz metadata but plays the exact ready catalog variant", async () => {
    const mb = "00000000-0000-4000-8000-000000000021";
    const video = "0123456789a";
    const musicBrainzUrl = `https://musicbrainz.org/recording/${mb}`;
    const youtubeUrl = `https://www.youtube.com/watch?v=${video}`;
    const recording = { id: `musicbrainz:${mb}`, title: "Catalog title", provider: "musicbrainz", sourceUrl: musicBrainzUrl,
      providerId: mb, artist: "Artist", durationSeconds: 180, favorite: false, provenance: {} };
    const direct = { ...recording, title: "Direct video title", id: `youtube:${video}`, provider: "youtube", providerId: video, sourceUrl: youtubeUrl };
    const onPlay = vi.fn();
    const onContext = vi.fn(), onDownload = vi.fn(), onDownloadTracks = vi.fn();
    apiCall.mockResolvedValue({});
    storage.set("burrata.discovery.search-scope.v2", JSON.stringify({
      mode: "online", sourceId: "merged", sourceIds: ["musicbrainz", "youtube-music"],
    }));
    const target = render({
      initialSources: undefined, query: "Artist title", onPlay, onContext, onDownload, onDownloadTracks, onPlaylistTracks: vi.fn(),
      availableSources: [
        { id: "musicbrainz", name: "MusicBrainz", kinds: ["track"] },
        { id: "youtube-music", name: "YouTube Music", kinds: ["track"] },
      ],
      searchSource: async ({ sourceIds }: { sourceIds: string[] }) => ({
        complete: true, results: sourceIds[0] === "musicbrainz"
          ? [{ id: mb, kind: "track", sourceId: "musicbrainz", title: recording.title, url: musicBrainzUrl, track: recording, identityLinks: [youtubeUrl] }]
          : [{ id: video, kind: "track", sourceId: "youtube-music", title: direct.title, url: youtubeUrl, track: direct }],
      }),
    });
    await settle();
    expect(target.querySelectorAll(".compact-track")).toHaveLength(1);
    const track = target.querySelector(".compact-track")!;
    expect(track.textContent).toContain(recording.title);
    expect(track.textContent).toContain("Play from YouTube Music");
    track.querySelector<HTMLButtonElement>('[aria-label="Play Catalog title"]')!.click();
    expect(onPlay).toHaveBeenLastCalledWith(expect.objectContaining({ id: direct.id }));
    expect(target.querySelector(".catalog-alternatives")).toBeNull();
    track.closest("article")!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    track.querySelector<HTMLButtonElement>('[aria-label="Download Catalog title"]')!.click();
    expect(onDownload).toHaveBeenCalledWith(direct);
    (await moreAction(target, "Select tracks"))!.click();
    await settle();
    target.querySelector<HTMLInputElement>(".search-track-select input")!.click();
    await settle();
    target.querySelector<HTMLButtonElement>(".selection-bar .action-download")!.click();
    expect(onDownloadTracks).toHaveBeenCalledWith([direct]);
    expect(onContext.mock.lastCall![0]).toEqual(direct);
    expect(onContext.mock.lastCall![2].trackForQueue()).toEqual(direct);
    const alternatives = onContext.mock.lastCall![2].catalogAlternatives;
    alternatives.find((item: { label: string }) => item.label === "YouTube Music").play();
    expect(onPlay).toHaveBeenLastCalledWith(expect.objectContaining({ id: direct.id, providerId: video, provenance: expect.objectContaining({ userSelectedSource: true }) }));
  });

  it("loads exact MusicBrainz credits only on request and opens the credited conductor", async () => {
    const recordingId = "00000000-0000-4000-8000-000000000021";
    const conductorId = "00000000-0000-4000-8000-000000000022";
    const creditLookup = deferred();
    apiCall.mockImplementation((command) =>
      command === "get_musicbrainz_recording_credits" ? creditLookup.promise : Promise.resolve(undefined));
    const track = {
      id: `musicbrainz:${recordingId}`, provider: "musicbrainz", providerId: recordingId,
      artist: "The Orchestra", title: "Concerto movement", durationSeconds: 311, favorite: false, provenance: {},
    };
    const onContext = vi.fn();
    const onArtist = vi.fn();
    const target = render({
      query: "Concerto movement", initialSources: ["musicbrainz"],
      searchSource: async () => ({ complete: true, results: [
        { id: track.id, kind: "track", sourceId: "musicbrainz", title: track.title, track },
      ] }),
      onContext, onArtist,
    });
    await settle();
    expect(apiCall).not.toHaveBeenCalledWith("get_musicbrainz_recording_credits", expect.anything());
    target.querySelector<HTMLButtonElement>('[aria-label="Actions for Concerto movement"]')!.click();
    onContext.mock.lastCall![2].showRecordingCredits();
    await settle();
    expect(apiCall).toHaveBeenCalledWith("get_musicbrainz_recording_credits", { recordingId });
    expect(target.textContent).toContain("Loading recording credits");
    creditLookup.resolve({ classicalWork: null, recordingRelations: [
      { type: "conductor", artist: { id: conductorId, name: "The Conductor" } },
    ] });
    await settle();
    const link = target.querySelector<HTMLButtonElement>(".recording-credits button")!;
    expect(link.textContent).toBe("The Conductor");
    link.click();
    expect(onArtist).toHaveBeenCalledWith({ provider: "musicbrainz", id: conductorId });
  });

  it("changes the search scope immediately and disables regular search when no sources are selected", async () => {
    const searchSource = vi.fn(async () => ({complete:true,results:[]}));
    const target = render({query:"ambient",initialSources:["youtube"],availableSources:[
      {id:"youtube",name:"YouTube",enabled:true,kinds:["track"]},
      {id:"bandcamp",name:"Bandcamp",enabled:true,kinds:["track","album"]},
      {id:"musicbrainz",name:"MusicBrainz",enabled:true,kinds:["track","artist","album"]},
      {id:"spotify",name:"Spotify",enabled:false,kinds:["track"]},
    ],searchSource});
    await settle();
    const calls = searchSource.mock.calls.length;
    expect(calls).toBe(1);
    expect(sourceToggle(target).getAttribute("aria-label")).toBe("Sources, YouTube");
    expect(sourceToggle(target).textContent?.trim()).toBe("YouTube");
    const picker = await openSources(target);
    // Inside the filter window, not moved to the body where it would be behind it.
    expect(picker.closest(".list-header-popover")).not.toBeNull();
    expect([...picker.querySelectorAll("button")].map(button=>button.textContent?.trim())).toEqual(["Clear","Select all"]);
    expect(picker.querySelector('[data-source-id="spotify"]')).toBeNull();
    sourceAction(picker,"Select all").click(); await settle();
    expect([...picker.querySelectorAll<HTMLInputElement>('input[data-source-id]')].every(input=>input.checked)).toBe(true);
    expect(sourceChoice(target)).toBe("all");
    expect(searchSource).toHaveBeenCalledTimes(calls + 3);
    sourceAction(picker,"Clear").click(); await settle();
    const searchButton = target.querySelector<HTMLButtonElement>('.search-form button[type="submit"]')!;
    expect(searchButton.disabled).toBe(true);
    expect(target.textContent).toContain("Choose at least one source to search.");
    expect(searchSource).toHaveBeenCalledTimes(calls + 3);
    expect([...picker.querySelectorAll<HTMLInputElement>('input[type="checkbox"]')].some(input=>input.checked)).toBe(false);
    expect(sourceChoice(target)).toBe("custom");
    expect(JSON.parse(storage.get("burrata.discovery.search-scope.v2")!)).toEqual({mode:"online",merged:true,sourceId:"custom",sourceIds:[]});
    picker.querySelector<HTMLInputElement>('[data-source-id="bandcamp"]')!.click(); await settle();
    expect(searchButton.disabled).toBe(false);
    expect(sourceChoice(target)).toBe("bandcamp");
    expect(sourceToggle(target).getAttribute("aria-expanded")).toBe("true");
    expect(sourceToggle(target).getAttribute("aria-label")).toBe("Sources, Bandcamp");
    expect(searchSource).toHaveBeenCalledTimes(calls + 4);
    expect(searchSource).toHaveBeenLastCalledWith(expect.objectContaining({sourceIds:["bandcamp"]}));
    expect(JSON.parse(storage.get("burrata.discovery.search-scope.v2")!)).toMatchObject({sourceId:"bandcamp"});
  });

  it("retains source changes after Escape, outside dismissal, and reopening Search", async () => {
    const searchSource = vi.fn(async () => ({complete:true,results:[]}));
    const availableSources = [
      {id:"youtube",name:"YouTube",enabled:true,kinds:["track"]},
      {id:"bandcamp",name:"Bandcamp",enabled:true,kinds:["track"]},
    ];
    const target = render({query:"ambient",initialSources:["youtube"],availableSources,searchSource});
    await settle();
    let picker=await openSources(target);
    picker.querySelector<HTMLInputElement>('[data-source-id="bandcamp"]')!.click(); await settle();
    picker.dispatchEvent(new KeyboardEvent("keydown",{key:"Escape",bubbles:true,cancelable:true}));await settle();
    expect(document.querySelector('[aria-label="Choose online sources"]')).toBeNull();
    expect(document.activeElement).toBe(sourceToggle(target));
    expect(sourceChoice(target)).toBe("all");
    picker=await openSources(target);
    expect(picker.querySelector<HTMLInputElement>('[data-source-id="bandcamp"]')!.checked).toBe(true);
    expect(picker.querySelector<HTMLInputElement>('[data-source-id="youtube"]')!.checked).toBe(true);
    sourceAction(picker,"Clear").click(); await settle();
    document.body.dispatchEvent(new Event("pointerdown",{bubbles:true}));await settle();
    expect(document.querySelector('[aria-label="Choose online sources"]')).toBeNull();
    expect(JSON.parse(storage.get("burrata.discovery.search-scope.v2")!)).toEqual({mode:"online",merged:true,sourceId:"custom",sourceIds:[]});

    destroy?.();
    searchSource.mockClear();
    const reopened = render({query:"ambient",initialSources:undefined,availableSources,searchSource});
    await settle();
    expect(sourceToggle(reopened).textContent?.trim()).toBe("No sources");
    expect(reopened.querySelector<HTMLButtonElement>('.search-form button[type="submit"]')!.disabled).toBe(true);
    expect(searchSource).not.toHaveBeenCalled();
  });

  it("focuses the selected source and describes unsupported result types without dropping the source", async () => {
    const target = render({
      initialSources: ["youtube", "bandcamp"],
      availableSources: [
        { id: "youtube", name: "YouTube", kinds: ["track", "video", "set"] },
        { id: "bandcamp", name: "Bandcamp", kinds: ["track", "album"] },
      ],
    });
    await settle();
    const videos = [...target.querySelectorAll<HTMLButtonElement>(".filters button")]
      .find(button => button.textContent === "Videos")!;
    videos.click();
    await settle();
    const picker = await openSources(target);
    expect(sourceToggle(target).getAttribute("aria-controls")).toBe(picker.id);
    const youtube = picker.querySelector<HTMLInputElement>('[data-source-id="youtube"]')!;
    const bandcamp = picker.querySelector<HTMLInputElement>('[data-source-id="bandcamp"]')!;
    expect(document.activeElement).toBe(youtube);
    expect(bandcamp.getAttribute("aria-label")).toBe("Bandcamp");
    expect(document.getElementById(bandcamp.getAttribute("aria-describedby")!)?.textContent)
      .toBe("Unavailable for this result type");
    expect(bandcamp.checked).toBe(true);

    bandcamp.focus();
    bandcamp.click();
    await settle();
    expect(sourceToggle(target).getAttribute("aria-expanded")).toBe("true");
    const searchInput = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    searchInput.focus();
    await settle();
    expect(document.activeElement).toBe(searchInput);
    expect(sourceToggle(target).getAttribute("aria-expanded")).toBe("false");
    expect((await openSources(target)).querySelector<HTMLInputElement>('[data-source-id="bandcamp"]')?.checked).toBe(false);
  });

  it("applies Select all as the all-sources preference and leaves unchanged selections idle", async () => {
    const searchSource = vi.fn(async () => ({complete:true,results:[]}));
    const target=render({query:"ambient",initialSources:["youtube"],availableSources:[
      {id:"youtube",name:"YouTube",enabled:true,kinds:["track"]},
      {id:"bandcamp",name:"Bandcamp",enabled:true,kinds:["track"]},
    ],searchSource});
    await settle();
    const picker=await openSources(target);
    sourceAction(picker,"Select all").click();await settle();
    expect(sourceChoice(target)).toBe("all");
    expect(sourceToggle(target).textContent).toContain("All sources");
    expect(JSON.parse(storage.get("burrata.discovery.search-scope.v2")!)).toEqual({mode:"online",merged:true,sourceId:"all"});
    const calls=searchSource.mock.calls.length;
    sourceAction(picker,"Select all").click();await settle();
    expect(searchSource).toHaveBeenCalledTimes(calls);
  });

  it("adds Bandcamp alongside Spotify without losing the current source or querying unrelated providers", async () => {
    const searchSource=vi.fn(async(_request:{sourceIds:string[]})=>({complete:true,results:[]}));
    const target=render({initialSources:["spotify"],availableSources:[{id:"spotify",name:"Spotify",enabled:true,kinds:["track","artist","album"]},{id:"bandcamp",name:"Bandcamp",kinds:["track","artist","album"]},{id:"musicbrainz",name:"MusicBrainz",kinds:["track","artist","album"]}],searchSource});
    await settle();
    const input=target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value="Bamba Wassoulou Groove";input.dispatchEvent(new Event("input",{bubbles:true}));
    target.querySelector("form")!.dispatchEvent(new Event("submit",{bubbles:true,cancelable:true}));await settle();
    const calls=searchSource.mock.calls.length;
    await openSources(target);
    expect(searchSource).toHaveBeenCalledTimes(calls);
    const labels=[...document.querySelectorAll<HTMLLabelElement>('[aria-label="Choose online sources"] label')];
    expect(labels.map(label=>label.textContent?.trim())).toContain("Spotify");
    expect(labels.find(label=>label.textContent?.trim()==="Spotify")!.querySelector<HTMLInputElement>("input")!.checked).toBe(true);
    const bandcamp=labels.find(label=>label.textContent?.trim()==="Bandcamp")!.querySelector<HTMLInputElement>("input")!;
    bandcamp.checked=true;bandcamp.dispatchEvent(new Event("change",{bubbles:true}));await settle();
    expect(searchSource).toHaveBeenCalledTimes(calls + 2);
    expect(sourceToggle(target).getAttribute("aria-expanded")).toBe("true");
    expect(searchSource.mock.calls.some(([request])=>request.sourceIds.includes("spotify"))).toBe(true);
    expect(searchSource.mock.calls.some(([request])=>request.sourceIds.includes("bandcamp"))).toBe(true);
    expect(searchSource.mock.calls.some(([request])=>request.sourceIds.includes("musicbrainz"))).toBe(false);
    expect(JSON.parse(storage.get("burrata.discovery.search-scope.v2")!)).toMatchObject({sourceId:"custom",sourceIds:["spotify","bandcamp"]});
  });

  it.each([
    { initialSources: ["youtube"], exact: true },
    { initialSources: ["youtube", "soundcloud"], exact: false },
  ])("requests exact video lookup only for a single YouTube Videos search ($initialSources)", async ({ initialSources, exact }) => {
    const searchSource = vi.fn(async (_request: { sourceIds: string[]; exactVideoUrl?: boolean }) => ({
      complete: true, results: [],
    }));
    const target = render({ initialSources, searchSource, availableSources: [
      { id: "youtube", name: "YouTube", enabled: true, kinds: ["video", "set"] },
      { id: "soundcloud", name: "SoundCloud", enabled: true, kinds: ["video", "set"] },
    ] });
    await settle();
    [...target.querySelectorAll<HTMLButtonElement>(".filters button")]
      .find(button => button.textContent?.trim() === "Videos")!.click();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "https://youtu.be/UT4KozFa7KY";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    const requests = searchSource.mock.calls.map(([request]) => request);
    const youtube = requests.find(request => request.sourceIds.includes("youtube"))!;
    expect(youtube.exactVideoUrl === true).toBe(exact);
    expect(requests.some(request => request.sourceIds.includes("soundcloud"))).toBe(!exact);
  });

  it("shows undated results before a bounded lookup and ignores a stale date response", async () => {
    const dates = deferred<Record<string,string>>();
    apiCall.mockImplementation((name: string) => name === "youtube_upload_dates" ? dates.promise : undefined);
    const results = Array.from({ length: 12 }, (_, i) => {
      const id = String(i).padStart(11, "0");
      return { id: "youtube:" + id, kind: "video", title: id, sourceId: "youtube",
        track: { id: "youtube:" + id, title: id, provider: "youtube", providerId: id, artist: "", provenance: {} } };
    });
    const searchSource = vi.fn().mockResolvedValueOnce({complete:true,results})
      .mockResolvedValue({complete:true,results:[{...results[0],track:{...results[0].track, provenance:{uploadDateIso:"2022-01-01"}}}]});
    const target = render({ initialSources: ["youtube"], searchSource, availableSources: [
      { id: "youtube", name: "YouTube", enabled: true, kinds: ["video","set"] },
    ] });
    await settle();
    [...target.querySelectorAll<HTMLButtonElement>(".filters button")].find(b => b.textContent?.trim() === "Videos")!.click();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    for (const query of ["first", "second"]) {
      input.value = query;
      input.dispatchEvent(new Event("input", { bubbles: true }));
      target.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
      await settle();
      expect(target.textContent).toContain("00000000000");
    }
    expect(apiCall.mock.calls.find(([name]) => name === "youtube_upload_dates")?.[1].videoIds).toHaveLength(8);
    dates.resolve({ "00000000000": "2010-01-01" });
    await settle();
    expect(target.textContent).not.toContain("2010-01-01");
    expect(target.textContent).toContain("2022-01-01");
  });

  it.each(["Tracks", "Videos"])("sends the Uploaded filter for YouTube %s and sorts by upload date", async label => {
    const row = (id: string, uploadDateIso?: string) => ({ id: `youtube:${id}`, sourceId: "youtube", kind: label === "Tracks" ? "track" : "video", title: id, url: `https://www.youtube.com/watch?v=${id}`,
      track: { id: `youtube:${id}`, provider: "youtube", providerId: id, sourceUrl: `https://www.youtube.com/watch?v=${id}`, title: id, artist: "", favorite: false, provenance: uploadDateIso ? { uploadDateIso, uploadDateApproximate: true } : {} } });
    const searchSource = vi.fn(async (_request: { sourceIds: string[]; uploaded?: string }) => ({ complete: true, results: [row("aaaaaaaaaaa"), row("bbbbbbbbbbb", "2023-01-01")] }));
    const target = render({ initialSources: ["youtube"], searchSource, availableSources: [
      { id: "youtube", name: "YouTube", enabled: true, kinds: ["track", "video", "set"] },
    ] });
    await settle();
    [...target.querySelectorAll<HTMLButtonElement>(".filters button")].find(button => button.textContent?.trim() === label)!.click();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "fred again";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    expect(searchSource.mock.calls.every(([request]) => request.uploaded === undefined)).toBe(true);
    chip(target, "This week")!.click();
    await settle();
    expect(searchSource.mock.calls[searchSource.mock.calls.length - 1][0].uploaded).toBe("week");
    expect(sortRow(target, "releaseDate")?.getAttribute("aria-disabled")).toBeFalsy();
    expect(target.textContent).toContain("~");
    const before = searchSource.mock.calls.length;
    target.querySelector<HTMLButtonElement>(".search-type-row .fp-reset")!.click();
    await settle();
    expect(searchSource).toHaveBeenCalledTimes(before + 1);
    expect(searchSource.mock.calls[before]?.[0].uploaded).toBeUndefined();
  });

  it.each(["Artists","Albums"])("shows Bandcamp %s results with the supported actions", async label => {
    const kind=label==="Artists"?"artist":"album";
    const url=kind==="artist"?"https://fixture.bandcamp.com/":"https://fixture.bandcamp.com/album/record";
    const album = { release: { provider: "bandcamp", id: "1" }, title: "Fixture", sourceUrl: url, credits: [], tracks: [] };
    const artworkUrl = "https://f4.bcbits.com/img/0020118623_23.jpg";
    const searchSource=vi.fn(async()=>({complete:true,results:[{id:`bandcamp:${kind}:1`,sourceId:"bandcamp",kind,title:"Fixture",url,artworkUrl,data:kind==="album"?album:undefined}]}));
    const onAlbum = vi.fn();
    const onArtist = vi.fn();
    const target=render({initialSources:["bandcamp"],searchSource,onAlbum,onArtist});await settle();
    [...target.querySelectorAll<HTMLButtonElement>(".filters button")].find(button=>button.textContent===label)!.click();
    const input=target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;input.value="Fixture";input.dispatchEvent(new Event("input",{bubbles:true}));
    target.querySelector("form")!.dispatchEvent(new Event("submit",{bubbles:true,cancelable:true}));await settle();
    expect(searchSource).toHaveBeenCalledWith(expect.objectContaining({sourceIds:["bandcamp"],kinds:[kind]}));
    expect(target.querySelector(`a[href="${url}"]`)).toBeNull();
    expect(target.querySelector(".search-result-art img")?.getAttribute("src")).toBe(artworkUrl);
    expect(Boolean(target.querySelector(".search-result-art.portrait"))).toBe(kind === "artist");
    if (kind === "album") {
      target.querySelector(".result-row")!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
      await settle();
      const menu = target.querySelector<HTMLDialogElement>('[aria-label="Actions for Fixture"]')!;
      // The shared album menu, with the same wording as on the artist page.
      expect([...menu.querySelectorAll("button[data-action]")].map(button => button.textContent?.trim())).toEqual(["Open album", "Open album source"]);
      const opened = vi.spyOn(window, "open").mockReturnValue(null);
      menu.querySelector<HTMLButtonElement>(".source-link")!.click();
      expect(opened).toHaveBeenCalledWith(url, "_blank", "noopener,noreferrer");
      opened.mockRestore();
      menu.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
      await settle();
      target.querySelector<HTMLButtonElement>('[aria-label="Open album: Fixture"]')!.click();
      expect(onAlbum).toHaveBeenCalledWith(album);
    } else {
      target.querySelector<HTMLButtonElement>('[aria-label="Open artist: Fixture"]')!.click();
      expect(onArtist).toHaveBeenCalledWith({ provider: "bandcamp", id: "https://fixture.bandcamp.com" });
    }
  });

  it("opens a Bandcamp label as its canonical storefront", async () => {
    const onArtist = vi.fn();
    const searchSource = vi.fn(async () => ({ complete: true, results: [{
      id: "bandcamp:artist:42", sourceId: "bandcamp", kind: "artist", title: "Fixture Label",
      url: "https://fixture.bandcamp.com/music?from=search#ignored", data: { isLabel: true },
    }] }));
    const target = render({ initialSources: ["bandcamp"], searchSource, onArtist });
    await settle();
    [...target.querySelectorAll<HTMLButtonElement>(".filters button")].find(button => button.textContent === "Artists")!.click();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "Fixture Label";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    target.querySelector<HTMLButtonElement>('[aria-label="Open label: Fixture Label"]')!.click();
    expect(onArtist).toHaveBeenCalledWith({ provider: "bandcamp", id: "https://fixture.bandcamp.com" });
  });

  it("opens a pasted public Bandcamp playlist link without running a keyword search", async () => {
    const onOpenBandcampPlaylist = vi.fn();
    const searchSource = vi.fn(async () => ({ complete: true, results: [] }));
    const target = render({ initialSources: ["bandcamp"], searchSource, onOpenBandcampPlaylist });
    await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "https://bandcamp.com/listener/playlist/night-mix?from=share#tracks";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    await tick();
    expect(target.querySelector('button[type="submit"]')?.textContent).toBe("Open Bandcamp playlist");
    target.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    expect(onOpenBandcampPlaylist).toHaveBeenCalledWith("https://bandcamp.com/listener/playlist/night-mix");
    expect(searchSource).not.toHaveBeenCalled();
  });

  it("fits suggestions above a 320×568 phone keyboard even when focus predates the listener", async () => {
    vi.useFakeTimers();
    vi.spyOn(phone, "isPhone").mockReturnValue(true);
    const viewport = Object.assign(new EventTarget(), { width: 320, height: 568, offsetTop: 0 });
    vi.stubGlobal("visualViewport", viewport);
    try {
      const target = render({ initialSources: ["musicbrainz"], searchArtists: async () => [
        { artist: { provider: "musicbrainz", id: "1" }, name: "Fixture" },
      ] });
      await settle();
      const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
      input.addEventListener("focus", event => event.stopImmediatePropagation(), { capture: true, once: true });
      input.focus();
      input.value = "fix";
      input.dispatchEvent(new Event("input", { bubbles: true }));
      await vi.advanceTimersByTimeAsync(300);
      await settle();
      const list = target.querySelector<HTMLElement>("#artist-search-suggestions")!;
      const anchor = vi.spyOn(list.parentElement!, "getBoundingClientRect").mockReturnValue({ top: 82, bottom: 126 } as DOMRect);
      viewport.height = 268;
      viewport.offsetTop = 12;
      viewport.dispatchEvent(new Event("resize"));
      expect(list.style.maxHeight).toContain("142px");
      const pane = target.querySelector<HTMLElement>(".search-content")!;
      pane.style.overflow = "auto";
      list.showPopover = vi.fn();
      anchor.mockReturnValue({ top: 200, bottom: 244, left: 10, width: 300 } as DOMRect);
      viewport.dispatchEvent(new Event("scroll"));
      expect(list.getAttribute("popover")).toBe("manual");
      expect(list.showPopover).toHaveBeenCalledOnce();
      expect(list.style.position).toBe("fixed");
      expect(list.style.width).toBe("300px");
      expect(list.style.maxHeight).toContain("176px");
      anchor.mockReturnValue({ top: 40, bottom: 84 } as DOMRect);
      pane.dispatchEvent(new Event("scroll"));
      expect(list.hasAttribute("popover")).toBe(false);
      expect(list.style.position).toBe("");
      input.blur();
      await vi.advanceTimersByTimeAsync(1);
      expect(target.querySelector("#artist-search-suggestions")).toBeNull();
    } finally { vi.unstubAllGlobals(); }
  });

  it("debounces artist suggestions and opens a keyboard-selected artist without submitting", async () => {
    vi.useFakeTimers();
    const artist = { provider: "musicbrainz", id: "nipsey" } as const;
    const searchArtists = vi.fn(async () => [{ artist, name: "Nipsey Hussle", country: "US", sourceUrl: "https://musicbrainz.org/artist/nipsey" }]);
    const searchSource = vi.fn(async () => ({ complete: true, results: [] }));
    const onArtist = vi.fn();
    const target = render({ initialSources: ["musicbrainz"], searchArtists, searchSource, onArtist });
    await settle();
    const input = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    input.focus();
    input.value = "nipsey"; input.dispatchEvent(new Event("input", { bubbles: true }));
    await vi.advanceTimersByTimeAsync(299);
    expect(searchArtists).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1); await settle();
    expect(searchArtists).toHaveBeenCalledExactlyOnceWith("nipsey");
    expect(searchSource).not.toHaveBeenCalled();
    expect(input.getAttribute("aria-autocomplete")).toBe("list");
    expect(input.getAttribute("aria-expanded")).toBe("true");
    const option = target.querySelector('[aria-label="Artist suggestions"] [role="option"]')!;
    expect(option.textContent).toContain("Nipsey Hussle");
    for (const key of ["ArrowDown", "Enter"]) {
      const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
      input.dispatchEvent(event);
      await settle();
      expect(event.defaultPrevented).toBe(true);
      if (key === "ArrowDown") expect(input.getAttribute("aria-activedescendant")).toBe(option.id);
    }
    expect(onArtist).toHaveBeenCalledWith(artist);
    expect(input.getAttribute("aria-expanded")).toBe("false");
  });

  it("keeps explicit and recent searches available when artist suggestions are disabled", async () => {
    vi.useFakeTimers();
    const searchArtists = vi.fn(async () => []);
    const searchSource = vi.fn(async () => ({ complete: true, results: [] }));
    const target = render({ initialSources: ["musicbrainz"], searchSuggestionsEnabled: false, searchArtists, searchSource });
    await settle();
    const input = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    input.focus();
    input.value = "nipsey"; input.dispatchEvent(new Event("input", { bubbles: true }));
    await vi.advanceTimersByTimeAsync(300);
    expect(searchArtists).not.toHaveBeenCalled();
    expect(searchSource).not.toHaveBeenCalled();
    expect(input.getAttribute("aria-autocomplete")).toBe("none");
    input.form!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    expect(searchSource).toHaveBeenCalledWith(expect.objectContaining({ query: "nipsey" }));
    input.value = ""; input.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    expect(target.querySelector('[aria-label="Recent searches"]')?.textContent).toContain("nipsey");
  });

  it("ignores late artist suggestions after submitting and does not look up pasted links", async () => {
    vi.useFakeTimers();
    const result = deferred();
    const searchArtists = vi.fn(() => result.promise);
    const searchSource = vi.fn(async () => ({ complete: true, results: [] }));
    const target = render({ initialSources: ["musicbrainz"], searchArtists, searchSource });
    await settle();
    const input = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    input.focus();
    input.value = "https://www.youtube.com/watch?v=example";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    await vi.advanceTimersByTimeAsync(300);
    expect(searchArtists).not.toHaveBeenCalled();

    input.value = "Bach Brandenburg";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    await vi.advanceTimersByTimeAsync(300);
    expect(searchArtists).toHaveBeenCalledExactlyOnceWith("Bach Brandenburg");
    input.form!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    result.resolve([{ artist: { provider: "musicbrainz", id: "bach" }, name: "Bach" }]);
    await settle();
    expect(searchSource).toHaveBeenCalledWith(expect.objectContaining({ query: "Bach Brandenburg" }));
    expect(target.querySelector('[aria-label="Artist suggestions"]')).toBeNull();
  });

  it("does not offer Play for a Soulseek result that was never downloaded", async () => {
    const remote = { id: "slsk:remote", provider: "slskd", providerId: "peer/remote.flac", sourceUrl: "", title: "Remote file", artist: "Peer Artist", favorite: false, provenance: {} };
    const local = { ...remote, id: "slsk:local", providerId: "peer/local.flac", title: "Downloaded file", localPath: "/music/local.flac", localAvailability: "available" };
    const onDownload = vi.fn();
    const target = render({
      initialSources: ["soulseek"],
      availableSources: [{ id: "soulseek", name: "Soulseek", enabled: true, kinds: ["track"] }],
      searchSource: async () => ({ sourceId: "soulseek", complete: true, results: [
        { id: "r1", kind: "track", sourceId: "soulseek", title: remote.title, track: remote },
        { id: "r2", kind: "track", sourceId: "soulseek", title: local.title, track: local },
      ] }),
      onDownload, onPlay: vi.fn(),
    });
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "peer"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector<HTMLFormElement>(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    expect(target.querySelector('button[aria-label="Play Remote file"]')).toBeNull();
    expect(target.querySelector('.icon-action.play[aria-label*="Remote file"]')).toBeNull();
    expect(target.querySelector('button[aria-label="Download Remote file"]')).not.toBeNull();
    expect(target.querySelector('button[aria-label="Play Downloaded file"]')).not.toBeNull();
  });

  it("labels a Soulseek peer folder as unverified and uses the browsed exact tracks for batch actions", async () => {
    const track = { id: "slsk-file-a", provider: "youtube", providerId: "candidate-a", sourceUrl: "https://youtube.test/watch?v=candidate-a", title: "Folder Song", artist: "Folder Artist", favorite: false, provenance: { audioCandidate: { id: "youtube:candidate-a", provider: "youtube", url: "https://youtube.test/watch?v=candidate-a" } } };
    const onDownloadTracks = vi.fn();
    const onQueueTracks = vi.fn();
    apiCall.mockResolvedValue({ username: "peer-a", directory: "Folder", tracks: [track], candidates: [], complete: true });
    const target = render({
      initialSources: ["soulseek"],
      availableSources: [{ id: "soulseek", name: "Soulseek", enabled: true, kinds: ["artist", "album", "track"] }],
      searchSource: async () => ({ sourceId: "soulseek", complete: false, nextCursor: "more", results: [{
        id: "soulseek:folder:abc", kind: "album", sourceId: "soulseek", title: "Folder",
        data: { soulseekGroup: { kind: "peerFolder", identity: "folder-abc", peer: "peer-a", directory: "Folder", folderName: "Folder", inferredArtist: "Folder Artist", observedFileCount: 1, completeness: "unknown" } },
      }] }),
      onDownloadTracks, onQueueTracks,
    });
    const input = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    input.value = "Folder Artist"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector<HTMLFormElement>(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); await settle();
    expect(target.textContent).toContain("Source-reported peer folder");
    expect(target.textContent).toContain("unverified metadata");
    expect(target.textContent).toContain("do not establish the complete folder listing");
    target.querySelector<HTMLButtonElement>(".soulseek-browse")!.click(); await settle();
    expect(apiCall).toHaveBeenCalledWith("browse_soulseek_directory", expect.objectContaining({ username: "peer-a", directory: "Folder", requestId: expect.any(String) }));
    expect(target.textContent).toContain("Folder listing complete · 1 audio file");
    expect(target.textContent).toContain("Folder Song");
    expect(target.querySelector(".soulseek-download-folder")?.textContent?.trim()).toBe("Download 1 track");
    const queueFolder = target.querySelector<HTMLButtonElement>(".soulseek-queue-folder")!;
    expect(queueFolder.textContent).toBe("Add to playback queue");
    queueFolder.click();
    expect(onQueueTracks).toHaveBeenCalledWith([track], "append");
    expect(onDownloadTracks).not.toHaveBeenCalled();
    target.querySelector<HTMLButtonElement>(".soulseek-download-folder")!.click(); await settle();
    expect(onDownloadTracks).toHaveBeenCalledWith([track]);
  });

  it("shows observed Soulseek album folders under filename-derived artist groupings", async () => {
    apiCall.mockResolvedValue({ username: "peer-b", directory: "Album B", tracks: [], candidates: [], complete: false });
    const target = render({
      initialSources: ["soulseek"],
      availableSources: [{ id: "soulseek", name: "Soulseek", enabled: true, kinds: ["artist", "album"] }],
      searchSource: async () => ({ sourceId: "soulseek", complete: false, results: [{
        id: "soulseek:artist:abc", kind: "artist", sourceId: "soulseek", title: "Folder Artist",
        data: { soulseekArtistGroup: { kind: "peerArtist", identity: "artist-abc", peer: "peer-b", inferredName: "Folder Artist", evidence: "filenameObservations.folderArtist", folderCount: 1, folderIdentities: ["folder-b"], folders: [{ kind: "peerFolder", identity: "folder-b", peer: "peer-b", directory: "Album B", folderName: "Album B", observedFileCount: 2, completeness: "unknown" }] } },
      }] }),
    });
    const input = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    input.value = "Folder Artist"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector<HTMLFormElement>(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); await settle();
    expect(target.textContent).toContain("Not a verified artist profile");
    expect(target.textContent).toContain("Album B");
    expect(target.textContent).toContain("2 observed search hits");
    target.querySelector<HTMLButtonElement>(".soulseek-browse")!.click(); await settle();
    expect(apiCall).toHaveBeenCalledWith("browse_soulseek_directory", expect.objectContaining({ username: "peer-b", directory: "Album B" }));
    expect(target.textContent).toContain("Partial folder listing");
  });

  it("records only completed user searches and restores query, scope, and kind from history", async () => {
    const searchSource = vi.fn(async ({ sourceIds }: { sourceIds: string[] }) => ({ sourceId: sourceIds[0], complete: true, results: [] }));
    const providers = [
      { id: "library", name: "My library", enabled: true },
      { id: "youtube", name: "YouTube", enabled: true, kinds: ["track", "artist"] },
    ];
    let target = render({ initialSources: ["youtube"], availableSources: providers, searchSource });
    await settle();
    const artistFilter = [...target.querySelectorAll<HTMLButtonElement>(".filters button")].find(button => button.textContent === "Artists")!;
    artistFilter.click();
    const input = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    input.value = "Nipsey Hussle"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector<HTMLFormElement>(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    expect(JSON.parse(storage.get("burrata.discovery.search-history.v1")!).entries[0]).toMatchObject({ query: "Nipsey Hussle", kind: "artists", mode: "online", sourceChoice: "youtube" });
    expect(searchSource).toHaveBeenCalledTimes(1);

    destroy?.(); destroy = undefined;
    target = render({ initialSources: ["library"], availableSources: providers, searchSource });
    await settle();
    const secondInput = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    secondInput.focus(); await settle();
    expect(target.querySelector('[aria-label="Recent searches"]')?.textContent).toContain("Nipsey Hussle");
    target.querySelector<HTMLButtonElement>("#search-history-item-0")!.click(); await settle();
    expect(secondInput.value).toBe("Nipsey Hussle");
    expect(sourceChoice(target)).toBe("youtube");
    expect([...target.querySelectorAll<HTMLButtonElement>(".filters button")].find(button => button.textContent === "Artists")?.getAttribute("aria-selected")).toBe("true");
    expect(searchSource).toHaveBeenCalledTimes(2);
    expect(searchSource.mock.lastCall?.[0]).toMatchObject({ query: "Nipsey Hussle", sourceIds: ["youtube"] });
    secondInput.value = ""; secondInput.dispatchEvent(new Event("input", { bubbles: true })); await settle();
    expect(target.querySelector<HTMLButtonElement>(".clear-search-history")).not.toBeNull();
    target.querySelector<HTMLButtonElement>(".remove-search-history")!.click(); await settle();
    expect(storage.get("burrata.discovery.search-history.v1")).toContain('"entries":[]');
  });

  it("searches a remembered custom combination of online sources and excludes disabled providers", async () => {
    const searchSource = vi.fn(async ({ sourceIds }: { sourceIds: string[] }) => ({
      sourceId: sourceIds[0], complete: true,
      results: [{ id: `${sourceIds[0]}-row`, kind: "track", sourceId: sourceIds[0]!, title: `${sourceIds[0]} result` }],
    }));
    const target = render({
      initialSources: ["youtube", "soundcloud"],
      availableSources: [
        { id: "youtube", name: "YouTube", enabled: true, kinds: ["track"] },
        { id: "soundcloud", name: "SoundCloud", enabled: true, kinds: ["track"] },
        { id: "spotify", name: "Spotify", enabled: false, kinds: ["track"] },
      ], searchSource,
    });
    await settle();
    expect(sourceChoice(target)).toBe("custom");
    const picker = await openSources(target);
    expect(picker.textContent).not.toContain("Spotify");
    sourceToggle(target).click(); await settle();
    const input = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    input.value = "mix"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector<HTMLFormElement>(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    expect(searchSource.mock.calls.map(([request]) => request.sourceIds[0])).toEqual(expect.arrayContaining(["youtube", "soundcloud"]));
    expect(searchSource).toHaveBeenCalledTimes(2);
    expect(target.textContent).toContain("youtube result");
    expect(target.textContent).toContain("soundcloud result");
    expect(JSON.parse(storage.get("burrata.discovery.search-scope.v2")!).sourceIds).toEqual(["youtube", "soundcloud"]);
  });

  it("adds specifically selected online tracks from multiple sources to the queue", async () => {
    const sourceTracks = {
      monochrome: { id: "mono-select", provider: "monochrome", providerId: "m-1", sourceUrl: "https://monochrome.test/track/1", artist: "First Artist", title: "First Source Track", favorite: false, provenance: {} },
      youtube: { id: "youtube-select", provider: "youtube", providerId: "y-1", sourceUrl: "https://youtube.test/watch?v=y-1", artist: "Second Artist", title: "Second Source Track", favorite: false, provenance: {} },
    };
    const searchSource = vi.fn(async ({ sourceIds }: { sourceIds: string[] }) => {
      const sourceId = sourceIds[0]!;
      const track = sourceTracks[sourceId as keyof typeof sourceTracks];
      return { sourceId, complete: true, results: [{ id: track.id, kind: "track", sourceId, title: track.title, track }] };
    });
    const onQueueTracks = vi.fn();
    const onPlaylistTracks = vi.fn();
    const target = render({
      initialSources: ["monochrome", "youtube"],
      availableSources: [
        { id: "monochrome", name: "Monochrome", enabled: true, kinds: ["track"] },
        { id: "youtube", name: "YouTube", enabled: true, kinds: ["track"] },
      ],
      searchSource, onQueueTracks, onPlaylistTracks,
    });
    const input = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    input.value = "source mix"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector<HTMLFormElement>(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); await settle();
    (await moreAction(target, "Select tracks"))!.click(); await settle();
    target.querySelector<HTMLInputElement>("[aria-label='Select First Source Track for playlist']")!.click();
    target.querySelector<HTMLInputElement>("[aria-label='Select Second Source Track for playlist']")!.click(); await settle();
    expect(target.querySelector<HTMLButtonElement>(".queue-selected")?.textContent).toContain("Add to queue");
    target.querySelector<HTMLButtonElement>(".queue-selected")!.click(); await settle();
    expect(onQueueTracks).toHaveBeenCalledWith([sourceTracks.monochrome, sourceTracks.youtube], "append");
    target.querySelector<HTMLButtonElement>(".add-selected")!.click(); await settle();
    expect(onPlaylistTracks).toHaveBeenCalledWith([sourceTracks.monochrome, sourceTracks.youtube]);
  });

  it("keeps artist source links on the profile instead of search results", async () => {
    const target=render({initialSources:["musicbrainz"],availableSources:[{id:"musicbrainz",name:"MusicBrainz",enabled:true,kinds:["artist"]}],searchSource:async()=>({sourceId:"musicbrainz",complete:true,results:[{id:"artist",kind:"artist",sourceId:"musicbrainz",title:"Lucas Santtana",url:"https://musicbrainz.org/artist/755dd4a3-b3d5-49b3-9d94-142e3a703940"}]})});
    const query=target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    query.value="Lucas Santtana";query.dispatchEvent(new Event("input",{bubbles:true}));
    target.querySelector<HTMLFormElement>(".search-form")!.dispatchEvent(new Event("submit",{bubbles:true,cancelable:true}));await settle();
    expect(target.textContent).toContain("Lucas Santtana");
    expect([...target.querySelectorAll("a")].some(a=>a.textContent?.includes("Open source"))).toBe(false);
  });

  it("searches Bandcamp tracks and labels the result source", async () => {
    const track = { id: "bandcamp-track", provider: "bandcamp", providerId: "artist/track", sourceUrl: "https://artist.bandcamp.com/track/example", title: "Example Track", artist: "Example Artist", favorite: false, provenance: {} };
    const searchSource = vi.fn(async ({ sourceIds }: { sourceIds: string[] }) => ({
      sourceId: sourceIds[0], complete: true,
      results: [{ id: "bandcamp-track", kind: "track", sourceId: "bandcamp", title: track.title, track }],
    }));
    const target = render({ initialSources: ["bandcamp"], searchSource });
    await settle();
    [...target.querySelectorAll<HTMLButtonElement>(".filters button")].find(button => button.textContent === "Tracks")!.click();
    const input = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    input.value = "Example Track"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector<HTMLFormElement>(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); await settle();

    expect(searchSource).toHaveBeenCalledWith(expect.objectContaining({ query: "Example Track", sourceIds: ["bandcamp"], kinds: ["track"] }));
    expect(target.querySelector('[aria-label="Tracks results"]')).not.toBeNull();
    expect(target.querySelector('[aria-label="Bandcamp track result"]')).not.toBeNull();
  });

  it.each([true, false])("respects the provider count preference (%s) in track results", async (showProviderCounts) => {
    const track = {
      id: "count-track", provider: "youtube", providerId: "count-video",
      title: "A video", artist: "An artist", favorite: false,
      provenance: { remoteCatalog: { views: 42 } },
    };
    const target = render({
      showProviderCounts, initialSources: ["youtube"],
      availableSources: [{ id: "youtube", name: "YouTube", enabled: true, kinds: ["track"] }],
      searchSource: async () => ({
        sourceId: "youtube", complete: true,
        results: [{ id: "count-result", kind: "track", sourceId: "youtube", title: track.title, track }],
      }),
    });
    const query = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    query.value = "A video";
    query.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector<HTMLFormElement>(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    expect(target.querySelector(".compact-track .track-title")?.textContent).toContain(track.title);
    expect(target.querySelector(".compact-track .source-count")?.textContent ?? null).toBe(showProviderCounts ? "42 views" : null);
  });

  it("keeps result rows uniform: no per-row description button, even for videos that have text", async () => {
    const videoId = "FixtureA_01";
    const track = { id: "youtube:" + videoId, provider: "youtube", providerId: videoId,
      title: "Synthetic video", artist: "Fixture", favorite: false, provenance: {} };
    const target = render({
      initialSources: ["youtube"],
      availableSources: [{ id: "youtube", name: "YouTube", enabled: true, kinds: ["video"] }],
      searchSource: async () => ({ sourceId: "youtube", complete: true, results: [
        { id: "exact", kind: "video", sourceId: "youtube", title: track.title, track, data: { description: "Second line https://example.test/credits" } },
        { id: "no-description", kind: "video", sourceId: "youtube", title: "Without description",
          track: { ...track, id: "other", providerId: "FixtureB_02", title: "Without description" },
          data: { description: "  " } },
      ] }),
    });
    const query = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    query.value = track.title;
    query.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector<HTMLFormElement>(".search-form")!
      .dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();

    expect(target.querySelectorAll(".row-actions").length).toBeGreaterThan(1);
    expect(target.querySelector('button[aria-label^="Video description for"]')).toBeNull();
    expect(target.querySelector(".video-description-toggle")).toBeNull();
    const shapes = [...target.querySelectorAll(".row-actions")].map(row => [...row.querySelectorAll("button")].map(b => b.getAttribute("aria-label")?.replace(/ .*/, "")).join(","));
    expect(new Set(shapes).size).toBe(1);
    expect(apiCall.mock.calls.some(([command]) => command === "load_youtube_video_description")).toBe(false);
  });

  it("plays only the exact inspected search occurrence and rejects stale row handles", async () => {
    const first = { id: "same-track", provider: "youtube", providerId: "video-one", sourceUrl: "https://youtube.test/watch?v=one", title: "Same Song", artist: "Artist", favorite: false, provenance: {} };
    const second = { ...first, providerId: "video-two", sourceUrl: "https://youtube.test/watch?v=two", provenance: { remoteEntryId: "duplicate-occurrence" } };
    const searchSource = vi.fn(async () => ({ sourceId: "youtube", complete: true, results: [
      { id: "row-one", kind: "track", sourceId: "youtube", title: first.title, track: first },
      { id: "row-two", kind: "track", sourceId: "youtube", title: second.title, track: second },
    ] }));
    const onPlay = vi.fn();
    const artworkUpdate = deferred<typeof second & { artworkUrl: string }>();
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(SearchPanel, { target, props: {
      initialSources: ["youtube"], availableSources: [{ id: "youtube", name: "YouTube", enabled: true, kinds: ["track"] }],
      searchSource, onPlay, enrichTrack: (track: typeof first) => track.providerId === second.providerId ? artworkUpdate.promise : Promise.resolve(track),
    } as never });
    destroy = () => unmount(instance);
    const query = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    query.value = "same song"; query.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector<HTMLFormElement>(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); await settle();
    const initial = instance.inspectAutomationSearchUi(0, 10) as { revision: string; continueSearch: boolean };
    expect(initial.continueSearch).toBe(false);
    const enabled = await instance.setAutomationContinueSearch(initial.revision, true, Number.MAX_SAFE_INTEGER) as { status: string; revision: string; enabled: boolean };
    expect(enabled).toMatchObject({ status: "complete", enabled: true });
    const snapshot = instance.inspectAutomationSearchUi(0, 10) as { revision: string; total: number; rows: { occurrenceToken: string }[] };
    expect(snapshot.total).toBe(2);
    expect(snapshot.rows[0]!.occurrenceToken).not.toBe(snapshot.rows[1]!.occurrenceToken);
    const enriched = { ...second, artworkUrl: "https://example.com/cover.jpg" };
    artworkUpdate.resolve(enriched);
    await settle();
    expect(instance.playAutomationSearchResult(snapshot.revision, snapshot.rows[1]!.occurrenceToken, Number.MAX_SAFE_INTEGER)).toMatchObject({ status: "dispatched" });
    expect(onPlay).toHaveBeenCalledWith(enriched, [first, enriched], 1);
    await setDirection(target, direction(target) === "asc" ? "desc" : "asc"); await settle();
    expect(instance.playAutomationSearchResult(snapshot.revision, snapshot.rows[0]!.occurrenceToken, Number.MAX_SAFE_INTEGER)).toMatchObject({ status: "stale" });
    expect(onPlay).toHaveBeenCalledOnce();
  });
  it("opens exact visible playlist and channel cards through the normal callback", async () => {
    const rows = [
      { id: "yt-channel", sourceId: "youtube", kind: "channel", title: "Station", url: "https://www.youtube.com/@station" },
      { id: "yt-first", sourceId: "youtube", kind: "playlist", title: "Identical title", url: "https://www.youtube.com/playlist?list=first" },
      { id: "yt-second", sourceId: "youtube", kind: "playlist", title: "Identical title", url: "https://www.youtube.com/playlist?list=second" },
      { id: "spotify-list", sourceId: "spotify", kind: "playlist", title: "Mix", url: "https://open.spotify.com/playlist/playlist-id" },
      { id: "spotify-profile", sourceId: "spotify", kind: "profile", title: "Profile", url: "https://open.spotify.com/user/profile-id" },
    ];
    const searchSource = vi.fn(async ({ sourceIds }: { sourceIds: string[] }) => ({
      sourceId: sourceIds[0], complete: true, results: rows.filter(row => row.sourceId === sourceIds[0]),
    }));
    const onRemoteResult = vi.fn();
    const onAddRemotePlaylist = vi.fn();
    const target = document.createElement("div");
    document.body.append(target);
    groupedBySource();
    const props = {
      initialSources: [], availableSources: [
        { id: "youtube", name: "YouTube", enabled: true, kinds: ["track", "playlist", "channel"] },
        { id: "spotify", name: "Spotify", enabled: true, kinds: ["track", "playlist", "profile"] },
      ], searchSource, onRemoteResult, onAddRemotePlaylist,
    } as never;
    const instance = mount(SearchPanel, { target, props });
    destroy = () => unmount(instance);
    const input = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    input.value = "search fixture";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); await settle();

    type Card = { cardToken: string; sourceId: string; kind: string; title: string };
    type Page = { revision: string; total: number; offset: number; cards: Card[] };
    const now = Date.now();
    const clock = vi.spyOn(Date, "now").mockReturnValue(now);
    const page = instance.inspectAutomationSearchCards() as Page;
    expect(page.total).toBe(4);
    expect(page.cards.map(({ cardToken, ...card }) => {
      expect(cardToken).toMatch(/^[0-9a-f-]{36}$/);
      return card;
    })).toEqual(expect.arrayContaining(rows.slice(0, 4).map(({ sourceId, kind, title }) => ({ sourceId, kind, title }))));
    expect(JSON.stringify(page)).not.toMatch(/https:\/\/|search fixture|spotify-profile/);
    expect(instance.inspectAutomationSearchUi()).toMatchObject({ total: 0, rows: [] });
    const duplicatePage = instance.inspectAutomationSearchCards(2, 1) as Page;
    expect(duplicatePage).toMatchObject({ revision: page.revision, total: 4, offset: 2, cards: [expect.objectContaining({ title: page.cards[2]!.title })] });
    const duplicates = page.cards.filter(card => card.title === "Identical title");
    expect(duplicates[0]!.cardToken).not.toBe(duplicates[1]!.cardToken);
    expect(instance.openAutomationSearchCard(page.revision, duplicates[1]!.cardToken, now + 5000)).toMatchObject({
      status: "dispatched", sourceId: "youtube", kind: "playlist",
    });
    expect(onRemoteResult).toHaveBeenCalledExactlyOnceWith(rows[2]);
    expect(instance.openAutomationSearchCard(page.revision, duplicates[1]!.cardToken, now + 5000)).toMatchObject({ status: "stale" });
    const channel = page.cards.find(card => card.kind === "channel")!;
    const spotify = page.cards.find(card => card.sourceId === "spotify")!;
    expect(instance.openAutomationSearchCard(page.revision, spotify.cardToken, now)).toMatchObject({ status: "expired" });
    clock.mockReturnValue(now + 30_000);
    expect(instance.openAutomationSearchCard(page.revision, spotify.cardToken, now + 35_000)).toMatchObject({ status: "expired" });
    clock.mockRestore();

    const current = instance.inspectAutomationSearchCards() as Page;
    const currentChannel = current.cards.find(card => card.kind === "channel")!;
    expect(instance.openAutomationSearchCard(current.revision, currentChannel.cardToken, Number.MAX_SAFE_INTEGER)).toMatchObject({
      status: "dispatched", sourceId: "youtube", kind: "channel",
    });
    expect(onRemoteResult).toHaveBeenLastCalledWith(rows[0]);
    for (const type of ["playlists", "channels"]) target.querySelector<HTMLButtonElement>(`[aria-label='Collapse YouTube ${type}']`)?.click();
    await settle();
    expect(instance.openAutomationSearchCard(page.revision, channel.cardToken, Number.MAX_SAFE_INTEGER)).toMatchObject({ status: "stale" });
    const collapsed = instance.inspectAutomationSearchCards() as Page;
    expect(collapsed.cards).toEqual([expect.objectContaining({ sourceId: "spotify", kind: "playlist", title: "Mix" })]);
    await unmount(instance);
    const replacement = mount(SearchPanel, { target, props });
    destroy = () => unmount(replacement);
    expect(replacement.openAutomationSearchCard(collapsed.revision, collapsed.cards[0]!.cardToken, Number.MAX_SAFE_INTEGER)).toMatchObject({ status: "stale" });
    expect(onRemoteResult).toHaveBeenCalledTimes(2);
    expect(onAddRemotePlaylist).not.toHaveBeenCalled();
  });

  it.each([true, false])("keeps the inspected occurrence when an earlier provider finishes or appends search results (merged=%s)", async merged => {
    storage.set("burrata.discovery.search-scope.v2", JSON.stringify({ mode: "online", sourceId: "all", merged }));
    const track = { id: "track", provider: "musicbrainz", providerId: "recording", sourceUrl: "https://musicbrainz.org/recording/recording", title: "Song", artist: "Artist", favorite: false, provenance: {} };
    const duplicate = { ...track, provenance: { remoteEntryId: "second-occurrence" } };
    const discogs = { ...track, id: "first-discogs", provider: "discogs", providerId: "release", sourceUrl: "", title: "Earlier provider" };
    const later = { ...discogs, id: "second-discogs", title: "Later page" };
    const row = (item: typeof track, sourceId: string, id: string) => ({ id, kind: "track", sourceId, title: item.title, track: item });
    const firstDiscogsPage = deferred<{ sourceId: string; complete: boolean; nextCursor: string; results: ReturnType<typeof row>[] }>();
    const onPlay = vi.fn();
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(SearchPanel, { target, props: {
      initialSources: [],
      availableSources: [
        { id: "musicbrainz", name: "MusicBrainz", enabled: true, kinds: ["track"] },
        { id: "discogs", name: "Discogs", enabled: true, kinds: ["track"] },
      ],
      searchSource: async ({ sourceIds: [sourceId], cursor }: { sourceIds: string[]; cursor?: string | null }) => {
        if (sourceId === "discogs") return cursor
          ? { sourceId, complete: true, results: [row(later, sourceId, "discogs-two")] }
          : firstDiscogsPage.promise;
        return { sourceId, complete: true, results: [row(track, sourceId, "first"), row(duplicate, sourceId, "second")] };
      },
      onPlay,
    } as never });
    destroy = () => unmount(instance);
    const query = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    query.value = "song"; query.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    (await moreSwitch(target, "Play remaining loaded search results"))!.click();
    await settle();
    const initial = instance.inspectAutomationSearchUi() as { revision: string; rows: { occurrenceToken: string; sourceId: string }[] };
    expect(initial.rows.map(item => item.sourceId)).toEqual(["musicbrainz", "musicbrainz"]);
    const { occurrenceToken } = initial.rows[1];

    firstDiscogsPage.resolve({ sourceId: "discogs", complete: false, nextCursor: "page-two", results: [row(discogs, "discogs", "discogs-one")] });
    await settle();
    expect(instance.playAutomationSearchResult(initial.revision, occurrenceToken, Number.MAX_SAFE_INTEGER)).toMatchObject({ status: "dispatched" });
    const order = merged ? [track, duplicate, discogs] : [discogs, track, duplicate];
    expect(onPlay).toHaveBeenLastCalledWith(duplicate, order, order.indexOf(duplicate));

    target.querySelector<HTMLButtonElement>(".more-results")!.click();
    await settle();
    expect(instance.playAutomationSearchResult(initial.revision, occurrenceToken, Number.MAX_SAFE_INTEGER)).toMatchObject({ status: "dispatched" });
    expect(onPlay).toHaveBeenLastCalledWith(duplicate, [...order, later], order.indexOf(duplicate));
  });
  it.each([
    { minimum: "", status: "dispatched", plays: 1 },
    { minimum: "375", status: "stale", plays: 0 },
  ])("checks visible membership after an exact-source duration refinement with minimum '$minimum'", async ({ minimum, status, plays }) => {
    const track = {
      id: "youtube:DQCXk4rQmCQ", provider: "youtube", providerId: "DQCXk4rQmCQ",
      sourceUrl: "https://www.youtube.com/watch?v=DQCXk4rQmCQ",
      title: "Right Here Right Now (Jill Scott x Terry Hunter)", artist: "Jill Scott", durationSeconds: 375,
      favorite: false, provenance: {},
    };
    const details = deferred<typeof track>();
    const onPlay = vi.fn();
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(SearchPanel, { target, props: {
      initialSources: ["youtube"],
      availableSources: [{ id: "youtube", name: "YouTube", enabled: true, kinds: ["track"] }],
      searchSource: async () => ({ sourceId: "youtube", complete: true, results: [{ id: "row", sourceId: "youtube", kind: "track", title: track.title, track }] }),
      enrichTrack: () => details.promise,
      onPlay,
    } as never });
    destroy = () => unmount(instance);
    const query = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    query.value = "Right Here Right Now"; query.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    const durationFilter = durationInput(target, "Minimum")!;
    durationFilter.value = minimum;
    durationFilter.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    const initial = instance.inspectAutomationSearchUi() as { revision: string; rows: { occurrenceToken: string; durationSeconds: number }[] };
    expect(initial.rows[0]!.durationSeconds).toBe(375);
    const refreshed = { ...track, durationSeconds: 374 };
    details.resolve(refreshed);
    await settle();
    expect(instance.playAutomationSearchResult(initial.revision, initial.rows[0]!.occurrenceToken, Number.MAX_SAFE_INTEGER)).toMatchObject({ status });
    expect(onPlay.mock.calls).toEqual(plays ? [[refreshed]] : []);
  });
  it("narrows loaded search results with the shared filter field", async () => {
    const mk = (id: string, title: string) => ({ id, provider: "youtube", providerId: id, sourceUrl: `https://youtube.test/watch?v=${id}`, title, artist: "Artist", favorite: false, provenance: {} });
    const tracks = [mk("f1", "Blue Train"), mk("f2", "Kind of Blue"), mk("f3", "So What")];
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(SearchPanel, { target, props: {
      initialSources: ["youtube"],
      availableSources: [{ id: "youtube", name: "YouTube", enabled: true, kinds: ["track"] }],
      searchSource: async () => ({ sourceId: "youtube", complete: true, results: tracks.map(track => ({ id: track.id, sourceId: "youtube", kind: "track", title: track.title, track })) }),
    } as never });
    destroy = () => unmount(instance);
    const query = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    query.value = "miles"; query.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    const titles = () => [...target.querySelectorAll(".track-title")].map(node => node.textContent?.trim());
    expect(titles()).toHaveLength(3);
    const filter = target.querySelector<HTMLInputElement>("[aria-label='Filter results']")!;
    filter.value = "blue"; filter.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    expect(titles().sort()).toEqual(["Blue Train", "Kind of Blue"]);
  });
  it("rejects a prior component's revision when a later search panel remounts", async () => {
    const track = { id:"remount-track", provider:"youtube", providerId:"remount", sourceUrl:"https://youtube.test/watch?v=remount", title:"Remount Song", artist:"Artist", favorite:false, provenance:{} };
    const props = { initialSources:["youtube"], availableSources:[{id:"youtube",name:"YouTube",enabled:true,kinds:["track"]}], searchSource:async()=>({sourceId:"youtube",complete:true,results:[{id:"remount-row",kind:"track",sourceId:"youtube",title:track.title,track}]}) };
    const first = mount(SearchPanel,{target:document.body,props:props as never});
    destroy=()=>unmount(first);
    const oldRevision=(first.inspectAutomationSearchUi() as {revision:string}).revision;
    await unmount(first); document.body.innerHTML="";
    const second=mount(SearchPanel,{target:document.body,props:props as never});
    destroy=()=>unmount(second);
    const current=second.inspectAutomationSearchUi() as {revision:string;continueSearch:boolean};
    expect(current.revision).not.toBe(oldRevision);
    expect(await second.setAutomationContinueSearch(oldRevision,true,Number.MAX_SAFE_INTEGER)).toMatchObject({status:"stale"});
    expect(second.inspectAutomationSearchUi()).toMatchObject({continueSearch:false});
  });
  it("rechecks the deadline before changing preference or dispatching playback", async () => {
    const track={id:"deadline-track",provider:"youtube",providerId:"deadline",sourceUrl:"https://youtube.test/watch?v=deadline",title:"Deadline Song",artist:"Artist",favorite:false,provenance:{}};
    const onPlay=vi.fn();
    const target=document.createElement("div");document.body.append(target);
    const instance=mount(SearchPanel,{target,props:{initialSources:["youtube"],availableSources:[{id:"youtube",name:"YouTube",enabled:true,kinds:["track"]}],searchSource:async()=>({sourceId:"youtube",complete:true,results:[{id:"deadline-row",kind:"track",sourceId:"youtube",title:track.title,track}]}),onPlay} as never});destroy=()=>unmount(instance);
    const query=target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;query.value="deadline";query.dispatchEvent(new Event("input",{bubbles:true}));target.querySelector<HTMLFormElement>(".search-form")!.dispatchEvent(new Event("submit",{bubbles:true,cancelable:true}));await settle();
    const snapshot=instance.inspectAutomationSearchUi() as {revision:string;rows:{occurrenceToken:string}[]};
    const now=vi.spyOn(Date,"now");
    now.mockReturnValueOnce(100).mockReturnValueOnce(100).mockReturnValueOnce(2_000);
    expect(await instance.setAutomationContinueSearch(snapshot.revision,true,1_000)).toMatchObject({status:"expired"});
    expect(instance.inspectAutomationSearchUi()).toMatchObject({continueSearch:false});
    expect(storage.get("burrata.discovery.continue-search.v1")).not.toBe("true");
    now.mockReturnValueOnce(100).mockReturnValueOnce(100).mockReturnValueOnce(2_000);
    expect(instance.playAutomationSearchResult(snapshot.revision,snapshot.rows[0]!.occurrenceToken,1_000)).toMatchObject({status:"expired"});
    expect(onPlay).not.toHaveBeenCalled();
    now.mockRestore();
  });
  it("reports the playable excerpt duration for a ranged search result", async () => {
    const parent={id:"parent-mix",provider:"youtube",providerId:"mix",sourceUrl:"https://youtube.test/watch?v=mix",title:"Long Mix",artist:"Artist",durationSeconds:600,favorite:false,provenance:{}};
    const excerpt={...parent,id:"chapter:parent:part",provider:"chapter",title:"Part",durationSeconds:600,playbackRange:{parentTrackId:parent.id,chapterId:"part",sourceUrl:parent.sourceUrl,startTime:45,endTime:80,parentTitle:parent.title}};
    const target=document.createElement("div");document.body.append(target);
    const instance=mount(SearchPanel,{target,props:{initialSources:["youtube"],availableSources:[{id:"youtube",name:"YouTube",enabled:true,kinds:["track"]}],searchSource:async()=>({sourceId:"youtube",complete:true,results:[{id:"chapter-row",kind:"track",sourceId:"youtube",title:excerpt.title,track:excerpt}]})} as never});destroy=()=>unmount(instance);
    const query=target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;query.value="part";query.dispatchEvent(new Event("input",{bubbles:true}));target.querySelector<HTMLFormElement>(".search-form")!.dispatchEvent(new Event("submit",{bubbles:true,cancelable:true}));await settle();
    const snapshot=instance.inspectAutomationSearchUi() as {rows:{durationSeconds:number|null}[]};
    expect(snapshot.rows[0]!.durationSeconds).toBe(35);
  });

  it("uses unique revisions across remounts and byte-bounds Unicode metadata safely", async () => {
    const track = { id: "unicode-track", provider: "youtube", providerId: "unicode", sourceUrl: "https://youtube.test/watch?v=unicode", title: "🎵".repeat(100), artist: "Ж界".repeat(150), favorite: false, provenance: {} };
    const props = { initialSources: ["youtube"], availableSources: [{ id: "youtube", name: "YouTube", enabled: true, kinds: ["track"] }], searchSource: async () => ({ sourceId: "youtube", complete: true, results: [{ id: "unicode-row", kind: "track", sourceId: "youtube", title: track.title, track }] }) };
    const first = mount(SearchPanel, { target: document.body, props: props as never });
    destroy = () => unmount(first);
    const query = document.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    query.value = "界".repeat(200); query.dispatchEvent(new Event("input", { bubbles: true }));
    document.querySelector<HTMLFormElement>(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); await settle();
    const before = first.inspectAutomationSearchUi() as { revision: string; query: string; rows: { title: string; artist: string }[] };
    expect(new TextEncoder().encode(before.query).byteLength).toBeLessThanOrEqual(500);
    expect(before.query.endsWith("\uFFFD")).toBe(false);
    expect(new TextEncoder().encode(before.rows[0]!.title).byteLength).toBeLessThanOrEqual(300);
    expect(new TextEncoder().encode(before.rows[0]!.artist).byteLength).toBeLessThanOrEqual(300);
    await unmount(first); document.body.innerHTML = "";
    const second = mount(SearchPanel, { target: document.body, props: props as never });
    destroy = () => unmount(second);
    const after = second.inspectAutomationSearchUi() as { revision: string; continueSearch: boolean };
    expect(after.revision).not.toBe(before.revision);
    expect(await second.setAutomationContinueSearch(before.revision, true, Number.MAX_SAFE_INTEGER)).toMatchObject({ status: "stale" });
    expect(second.inspectAutomationSearchUi()).toMatchObject({ continueSearch: false });
  });
  it("keeps sort, filter and the ⋯ menu in the results bar", async () => {
    const track = { id: "compact-track", provider: "spotify", providerId: "compact-track", sourceUrl: "https://open.spotify.com/track/compact-track", artist: "Artist", title: "Compact result", favorite: false, provenance: {} };
    const target = render({ initialSources: ["spotify"], availableSources: [
      { id: "library", name: "My library", enabled: true, kinds: ["track"] },
      { id: "spotify", name: "Spotify", enabled: true, kinds: ["track"] },
    ], searchSource: async () => ({ complete: false, nextCursor: "more", results: [{ id: track.id, kind: "track", sourceId: "spotify", title: track.title, track }] }) });
    await settle();
    // Types, then sort, Filters (with the sources) and ⋯ in the one row under the box.
    const row = target.querySelector(".search-form .search-type-row")!;
    expect(row.querySelector(".filters")).not.toBeNull();
    expect(row.querySelector(".list-header-popover")!.contains(sourceToggle(target))).toBe(true);
    const query = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    query.value = "compact"; query.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector<HTMLFormElement>(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    const bar = target.querySelector(".list-header")!;
    expect(bar.querySelector(".queue-search-results")).toBeNull(); // no queue handler in this render
    expect(bar.querySelector(".sort-menu")).not.toBeNull();
    expect(bar.querySelector('[aria-label="Filter"]')).not.toBeNull();
    expect(target.querySelector(".search-more-menu")).toBeNull();
    const continuation = (await moreSwitch(target, "Play remaining loaded search results"))!;
    expect(continuation.closest("label")?.textContent).toContain("Queue the rest of the results");
    continuation.click(); await settle();
    // A switch leaves the menu open.
    expect(target.querySelector(".search-more-menu")).not.toBeNull();
    expect(continuation.checked).toBe(true);
    expect(await moreAction(target, "Collect more tracks")).not.toBeNull();
    await typeDuration(target, "Minimum", "0:01"); await settle();
    expect(bar.querySelector('[aria-label="Filter"]')!.classList.contains("active")).toBe(true);
  });
  it("keeps Queue results in ⋯ with the other result actions", async () => {
    const track = { id: "bar", provider: "library", providerId: "bar", sourceUrl: "local:bar", artist: "Artist", title: "Bar", favorite: false, provenance: {} };
    const onQueueTracks = vi.fn();
    const target = render({ onQueueTracks, searchSource: async () => ({ complete: true, results: [{ id: "bar", kind: "track", sourceId: "library", title: "Bar", track }] }) });
    await settle();
    const input = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    input.value = "bar"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    const controls = [...target.querySelector(".list-header")!.querySelectorAll(".sort-menu-button, [aria-label='Filter'], .search-more")];
    const order = controls.map(node => ["sort-menu-button", "search-more"].find(name => node.classList.contains(name)) ?? "filter")
      .filter((name, i, all) => name !== all[i - 1]);
    expect(order).toEqual(["sort-menu-button", "filter", "search-more"]);
    expect(await moreSwitch(target, "Automatically queue newly loaded search results")).not.toBeNull();
    // Nothing left to collect: the entry is not offered.
    expect(await moreAction(target, "Collect more tracks")).toBeNull();
    (await queueResultsAction(target)).click();
    expect(onQueueTracks).toHaveBeenCalledWith([expect.objectContaining({ id: "bar" })], "append");
  });

  it("clears restored account-owned rows and cursors after an account change without issuing a replacement query", async () => {
    const {providerNavigationSnapshots}=await import("./lib/provider-navigation-snapshots");providerNavigationSnapshots.clear();
    let account="first-account";
    apiCall.mockImplementation(async(command:string)=>command==="get_managed_provider_session_status"?{spotifyAccountId:account,accountRevisions:{spotify:account==="first-account"?1:2}}:{});
    const searchSource=vi.fn(async()=>({sourceId:"spotify",complete:false,nextCursor:"private-page-two",results:[{id:"owned-row",kind:"track",sourceId:"spotify",title:"Old private result",track:{id:"old",provider:"spotify",providerId:"aaaaaaaaaaaaaaaaaaaaaa",sourceUrl:"https://open.spotify.com/track/aaaaaaaaaaaaaaaaaaaaaa",provenance:{},title:"Old private result",artist:"Artist",favorite:false,durationSeconds:240}}]}));
    const props={query:"Previous query",initialSources:["spotify"],availableSources:[{id:"spotify",name:"Spotify",enabled:true,kinds:["track"]}],searchSource};
    const first=mount(SearchPanel,{target:document.body,props});await settle();await settle();
    expect(document.body.textContent).toContain("Old private result");
    first.captureNavigationSnapshot("account-route");const reads=searchSource.mock.calls.length;
    await unmount(first);document.body.innerHTML="";account="second-account";
    const second=mount(SearchPanel,{target:document.body,props:{...props,navigationSnapshotKey:"account-route"}});destroy=()=>unmount(second);await settle();
    await second.restoreNavigationSnapshot("account-route");await settle();
    expect(document.querySelector<HTMLInputElement>('[aria-label="Search music"]')?.value).toBe("Previous query");
    expect(document.body.textContent).not.toContain("Old private result");expect(document.querySelector(".load-more")).toBeNull();
    expect(document.body.textContent).toContain("account changed");expect(searchSource).toHaveBeenCalledTimes(reads);
    const retained=providerNavigationSnapshots.get<{rowsBySource:Record<string,unknown[]>;cursors:Record<string,string>}>("search-panel","account-route","search-routes");
    expect(retained?.rowsBySource.spotify).toBeUndefined();expect(retained?.cursors.spotify).toBeUndefined();
    providerNavigationSnapshots.clear();
  });

  it("keeps restored rows and shows no notice when the managed session stopped but the account is unchanged or unknown", async () => {
    const {providerNavigationSnapshots}=await import("./lib/provider-navigation-snapshots");providerNavigationSnapshots.clear();
    let status:Record<string,unknown>={running:true,spotifyAccountId:"same-account",accountRevisions:{spotify:1}};
    apiCall.mockImplementation(async(command:string)=>command==="get_managed_provider_session_status"?status:{});
    const searchSource=vi.fn(async()=>({sourceId:"spotify",complete:false,nextCursor:"page-two",results:[{id:"public-row",kind:"track",sourceId:"spotify",title:"Public catalog result",track:{id:"pub",provider:"spotify",providerId:"aaaaaaaaaaaaaaaaaaaaaa",sourceUrl:"https://open.spotify.com/track/aaaaaaaaaaaaaaaaaaaaaa",provenance:{},title:"Public catalog result",artist:"Artist",favorite:false,durationSeconds:240}}]}));
    const props={query:"Previous query",initialSources:["spotify"],availableSources:[{id:"spotify",name:"Spotify",enabled:true,kinds:["track"]}],searchSource};
    for(const stopped of [{running:false,mode:"stopped",spotifyAccountId:"same-account",accountRevisions:{spotify:1}},{running:false}]){
      status={running:true,spotifyAccountId:"same-account",accountRevisions:{spotify:1}};
      const first=mount(SearchPanel,{target:document.body,props});await settle();await settle();
      first.captureNavigationSnapshot("stopped-route");const reads=searchSource.mock.calls.length;
      await unmount(first);document.body.innerHTML="";status=stopped;
      const second=mount(SearchPanel,{target:document.body,props:{...props,navigationSnapshotKey:"stopped-route"}});destroy=()=>unmount(second);await settle();
      await second.restoreNavigationSnapshot("stopped-route");await settle();
      expect(document.body.textContent).toContain("Public catalog result");
      expect(document.body.textContent).not.toContain("were cleared");expect(searchSource).toHaveBeenCalledTimes(reads);
      await unmount(second);document.body.innerHTML="";providerNavigationSnapshots.clear();
    }
  });

  it("drops oversized inspected chapter metadata while preserving search rows and pagination", async () => {
    const {providerNavigationSnapshots}=await import("./lib/provider-navigation-snapshots");providerNavigationSnapshots.clear();
    const row={id:"chapter-result",kind:"track",sourceId:"soundcloud",title:"Chapter source",url:"https://example.test/source",track:{id:"chapter-source",provider:"youtube",providerId:"chapter-source",sourceUrl:"https://example.test/source",title:"Chapter source",artist:"Artist",favorite:false,provenance:{}}};
    const searchSource=vi.fn(async()=>({sourceId:"soundcloud",complete:false,nextCursor:"next-page",results:[row]}));
    const enrichSource=vi.fn(async()=>({id:"candidate",provider:"youtube",url:row.url,title:row.title,formats:[],permission:"unknown",confidence:"high",score:1,reasons:[],official:false,chapters:Array.from({length:10001},(_,i)=>({id:`chapter-${i}`,title:`Chapter ${i}`,startTime:i*2,endTime:i*2+1,confidence:"high"}))}));
    const instance=mount(SearchPanel,{target:document.body,props:{query:"chapters",initialSources:["soundcloud"],availableSources:[{id:"soundcloud",name:"SoundCloud",enabled:true,kinds:["track"]}],searchSource,enrichSource} as never});destroy=()=>unmount(instance);
    await settle();document.querySelector<HTMLButtonElement>('[aria-label="Actions for Chapter source"]')!.click();await settle();Array.from(document.querySelectorAll<HTMLButtonElement>("button")).find(button => button.textContent?.includes("Track information"))?.click();await settle();document.querySelector<HTMLButtonElement>(".chapter-check")!.click();await settle();
    instance.captureNavigationSnapshot("chapter-budget");
    const saved=providerNavigationSnapshots.get<{rowsBySource:Record<string,unknown[]>;cursors:Record<string,string>;chaptersByRow:Record<string,unknown>;chapterMetadataEvicted:boolean}>("search-panel","chapter-budget","search-routes")!;
    expect(enrichSource).toHaveBeenCalledOnce();expect(saved.rowsBySource.soundcloud).toHaveLength(1);expect(saved.cursors.soundcloud).toBe("next-page");
    expect(saved.chaptersByRow).toEqual({});expect(saved.chapterMetadataEvicted).toBe(true);expect(providerNavigationSnapshots.rows).toBe(1);
    providerNavigationSnapshots.clear();
  });

  it("adds a Spotify playlist to the local library from its search result", async () => {
    const row = { id: "playlist-1", kind: "playlist", sourceId: "spotify", title: "Saved mix", url: "https://open.spotify.com/playlist/playlist-1" };
    const searchSource = vi.fn(async () => ({ sourceId: "spotify", complete: true, results: [row] }));
    const onAddRemotePlaylist = vi.fn();
    const target = render({
      initialSources: ["spotify"], availableSources: [{ id: "spotify", name: "Spotify", enabled: true, kinds: ["track", "artist", "album", "playlist"] }],
      searchSource, onAddRemotePlaylist, onRemoteResult: vi.fn(),
    });
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "saved mix"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); await settle();
    target.querySelector<HTMLButtonElement>(".add-playlist-result")!.click(); await settle();
    expect(onAddRemotePlaylist).toHaveBeenCalledWith(row, expect.objectContaining({ signal: expect.any(AbortSignal), onProgress: expect.any(Function) }));
    expect(target.textContent).toContain("Added to library");
  });

  it("adds selected track search occurrences without collapsing duplicate recordings", async () => {
    const first = { id: "same-recording", provider: "youtube", providerId: "youtube:one", sourceUrl: "https://youtube.test/watch?v=one", artist: "Artist", title: "Song", favorite: false, provenance: { remoteEntryId: "one" } };
    const second = { ...first, providerId: "youtube:two", sourceUrl: "https://youtube.test/watch?v=two", provenance: { remoteEntryId: "two" } };
    const searchSource = vi.fn(async () => ({ sourceId: "youtube", complete: true, results: [
      { id: "occurrence-one", kind: "track", sourceId: "youtube", title: "Song", track: first },
      { id: "occurrence-two", kind: "track", sourceId: "youtube", title: "Song", track: second },
    ] }));
    const onPlaylistTracks = vi.fn();
    const onQueue = vi.fn();
    const onQueueTracks = vi.fn();
    const target = render({
      initialSources: ["youtube"], availableSources: [{ id: "youtube", name: "YouTube", enabled: true, kinds: ["track", "video", "playlist", "channel"] }],
      searchSource, onPlaylistTracks, onQueue, onQueueTracks,
    });
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "song"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); await settle();
    expect(target.querySelectorAll<HTMLInputElement>('.search-track-select input')).toHaveLength(0);
    (await moreAction(target, "Select tracks"))!.click(); await settle();
    const checks = [...target.querySelectorAll<HTMLInputElement>('.search-track-select input')];
    expect(checks).toHaveLength(2);
    checks[1]!.click(); checks[0]!.click();
    await settle();
    target.querySelector<HTMLButtonElement>('.queue-selected')!.click();
    expect(onQueueTracks).toHaveBeenCalledOnce();
    expect(onQueueTracks).toHaveBeenCalledWith([first, second], "append");
    expect(onQueue).not.toHaveBeenCalled();
    target.querySelector<HTMLButtonElement>('.add-selected')!.click();
    expect(onPlaylistTracks).toHaveBeenCalledWith([first, second]);
  });
  it("keeps search-track checkboxes hidden until Select and clears the mode on Cancel or query replacement", async () => {
    const track = { id: "track-one", provider: "youtube", providerId: "one", artist: "Artist", title: "Song", favorite: false };
    const searchSource = vi.fn(async () => ({ sourceId: "youtube", complete: true, results: [{ id: "row-one", kind: "track", sourceId: "youtube", title: "Song", track }] }));
    const target = render({
      initialSources: ["youtube"], availableSources: [{ id: "youtube", name: "YouTube", enabled: true, kinds: ["track"] }],
      searchSource, onPlaylistTracks: vi.fn(),
    });
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "song"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); await settle();
    expect(target.querySelectorAll<HTMLInputElement>('.search-track-select input')).toHaveLength(0);
    (await moreAction(target, "Select tracks"))!.click(); await settle();
    const checkbox = target.querySelector<HTMLInputElement>('.search-track-select input')!;
    checkbox.click();
    expect(checkbox.checked).toBe(true);
    target.querySelector<HTMLButtonElement>('.cancel-selection')!.click(); await settle();
    expect(target.querySelectorAll<HTMLInputElement>('.search-track-select input')).toHaveLength(0);
    expect(await moreAction(target, "Select tracks")).not.toBeNull();
    (await moreAction(target, "Select tracks"))!.click(); await settle();
    target.querySelector<HTMLInputElement>('.search-track-select input')!.click();
    input.value = "different query"; input.dispatchEvent(new Event("input", { bubbles: true })); await settle();
    expect(target.querySelectorAll<HTMLInputElement>('.search-track-select input')).toHaveLength(0);
    expect(await moreAction(target, "Select tracks")).not.toBeNull();
  });
  it("runs an automation search through the selected source and reports bounded counts", async () => {
    const onAutomationSearchComplete = vi.fn();
    apiCall.mockImplementation(async (command: string) => {
      if (command === "search_source") return { complete: true, results: [
        { id: "row-1", kind: "track", sourceId: "musicbrainz", title: "Result" },
        { id: "row-2", kind: "artist", sourceId: "musicbrainz", title: "Artist" },
      ] };
      throw new Error(`Unexpected command: ${command}`);
    });
    const target = render({
      query: "Daft Punk",
      initialSources: ["musicbrainz"],
      availableSources: [{ id: "musicbrainz", name: "MusicBrainz", enabled: true, kinds: ["track", "artist", "album"] }],
      automationSearch: { requestId: "auto-1", query: "Daft Punk", sourceId: "musicbrainz", kind: "tracks" },
      onAutomationSearchComplete,
    });
    await settle();
    await new Promise(resolve => setTimeout(resolve, 0));
    await settle();
    expect(apiCall).toHaveBeenCalledTimes(1);
    expect(apiCall.mock.calls[0][0]).toBe("search_source");
    expect(apiCall.mock.calls[0][1]).toEqual(expect.objectContaining({ query: "Daft Punk", sourceIds: ["musicbrainz"], kinds: ["track"] }));
    expect(onAutomationSearchComplete).toHaveBeenCalledTimes(1);
    expect(onAutomationSearchComplete).toHaveBeenCalledWith({
      requestId: "auto-1", status: "complete", sourceId: "musicbrainz", kind: "tracks", resultCounts: { musicbrainz: 2 },
      sourceCoverage: { musicbrainz: { hasMore: false, incomplete: false } },
    });
    expect(JSON.stringify(onAutomationSearchComplete.mock.calls[0][0])).not.toContain("Daft Punk");
  });

  it.each([true, false])("distinguishes provider failure from an empty search (failed=%s)", async (failed) => {
    let requestFails = failed;
    apiCall.mockImplementation(async (command: string) => {
      if (command !== "search_source") throw new Error(`Unexpected command: ${command}`);
      if (requestFails) throw new Error("MusicBrainz returned HTTP 503");
      return { complete: true, results: [] };
    });
    const target = document.createElement("div");
    document.body.append(target);
    const instance = mount(SearchPanel, { target, props: {
      initialSources: ["musicbrainz"],
      availableSources: [{ id: "musicbrainz", name: "MusicBrainz", enabled: true, kinds: ["track"] }],
      automationSearch: { requestId: "auto-empty-or-failed", query: "Rachmaninoff", sourceId: "musicbrainz", kind: "tracks" },
    } as never });
    destroy = () => unmount(instance);
    await settle(); await new Promise(resolve => setTimeout(resolve, 0)); await settle();
    expect(target.textContent).toContain(failed ? "Unavailable" : "No results from MusicBrainz.");
    expect(instance.inspectAutomationSearchUi()).toMatchObject({
      status: "ready", total: 0, rows: [], unavailableSourceIds: failed ? ["musicbrainz"] : [],
    });
    if (failed) {
      requestFails = false;
      target.querySelector<HTMLButtonElement>(".notice.error + button")!.click();
      await settle();
      expect(target.textContent).toContain("No results from MusicBrainz.");
      expect(instance.inspectAutomationSearchUi()).toMatchObject({ unavailableSourceIds: [] });
    }
  });

  it("reports partial automation coverage without changing operation status", async () => {
    const onAutomationSearchComplete = vi.fn();
    apiCall.mockImplementation(async (command: string) => {
      if (command === "search_source") return { complete: false, results: [
        { id: "partial", kind: "artist", sourceId: "musicbrainz", title: "Partial artist" },
      ] };
      throw new Error(`Unexpected command: ${command}`);
    });
    const target = render({
      initialSources: ["musicbrainz"],
      availableSources: [{ id: "musicbrainz", name: "MusicBrainz", enabled: true, kinds: ["track", "artist", "album"] }],
      automationSearch: { requestId: "auto-partial", query: "Artist", sourceId: "musicbrainz", kind: "artists" },
      onAutomationSearchComplete,
    });
    await settle(); await new Promise(resolve => setTimeout(resolve, 0)); await settle();
    expect(onAutomationSearchComplete).toHaveBeenCalledWith({
      requestId: "auto-partial", status: "complete", sourceId: "musicbrainz", kind: "artists", resultCounts: { musicbrainz: 1 },
      sourceCoverage: { musicbrainz: { hasMore: false, incomplete: true } },
    });
    expect(target.textContent).toContain("Incomplete results; no continuation is available");
  });

  it("reports per-source continuation coverage for automation searches", async () => {
    const onAutomationSearchComplete = vi.fn();
    apiCall.mockImplementation(async (command: string) => {
      if (command === "search_source") return { complete: false, nextCursor: "next-page", results: [] };
      throw new Error(`Unexpected command: ${command}`);
    });
    render({
      initialSources: ["musicbrainz"],
      availableSources: [{ id: "musicbrainz", name: "MusicBrainz", enabled: true, kinds: ["track"] }],
      automationSearch: { requestId: "auto-more", query: "Track", sourceId: "musicbrainz", kind: "tracks" },
      onAutomationSearchComplete,
    });
    await settle(); await new Promise(resolve => setTimeout(resolve, 0)); await settle();
    expect(onAutomationSearchComplete).toHaveBeenCalledWith(expect.objectContaining({
      requestId: "auto-more", status: "complete",
      sourceCoverage: { musicbrainz: { hasMore: true, incomplete: true } },
    }));
  });

  it("completes an automation search as cancelled exactly once", async () => {
    const pending = deferred<unknown>();
    const onAutomationSearchComplete = vi.fn();
    apiCall.mockImplementation(async (command: string) => {
      if (command === "search_source") return pending.promise;
      if (command === "cancel_remote_read") { pending.reject(new Error("cancelled")); return true; }
      throw new Error(`Unexpected command: ${command}`);
    });
    const target = render({
      query: "Artist",
      initialSources: ["musicbrainz"],
      availableSources: [{ id: "musicbrainz", name: "MusicBrainz", enabled: true, kinds: ["track", "artist", "album"] }],
      automationSearch: { requestId: "auto-cancel", query: "Artist", sourceId: "musicbrainz", kind: "tracks" },
      onAutomationSearchComplete,
    });
    await settle();
    target.querySelector<HTMLButtonElement>(".search-form button[type=button]")!.click();
    await settle();
    expect(onAutomationSearchComplete).toHaveBeenCalledTimes(1);
    expect(onAutomationSearchComplete).toHaveBeenCalledWith({
      requestId: "auto-cancel", status: "cancelled", sourceId: "musicbrainz", kind: "tracks", resultCounts: {}, errorCode: "cancelled",
    });
  });

  it("cancels a stalled collection read and preserves already loaded results", async () => {
    const page = deferred<unknown>();
    const track = { id: "loaded", provider: "library", providerId: "loaded", sourceUrl: "local:loaded", artist: "Artist", title: "Loaded track", favorite: false, provenance: {} };
    apiCall.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "search_source") return args?.cursor ? page.promise : { complete: false, nextCursor: "page-2", results: [{ id: "loaded", kind: "track", sourceId: "library", title: "Loaded track", track }] };
      if (command === "cancel_remote_read") { page.reject(new Error("Remote read was canceled")); return true; }
      throw new Error(`Unexpected command: ${command}`);
    });
    const target = render({ initialSources: ["library"] }); await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "loaded"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); await settle();
    (await moreSwitch(target, "Play remaining loaded search results"))!.click(); await settle();
    (await moreAction(target, "Collect more tracks"))!.click(); await settle();
    const requestId = apiCall.mock.calls.find(([command, args]) => command === "search_source" && (args as Record<string, unknown>)?.cursor === "page-2")?.[1]?.requestId;
    target.querySelector<HTMLButtonElement>(".collection-status button")!.click(); await settle();
    expect(apiCall).toHaveBeenCalledWith("cancel_remote_read", { requestId });
    expect(target.textContent).toContain("Collection cancelled; loaded results kept.");
    expect(target.textContent).toContain("Loaded track");
    expect(target.textContent).not.toContain("Unavailable");
  });

  it("cancels a hung collection at its deadline and retains its loaded rows", async () => {
    vi.useFakeTimers();
    const page = deferred<unknown>();
    const track = { id: "loaded", provider: "library", providerId: "loaded", sourceUrl: "local:loaded", artist: "Artist", title: "Loaded track", favorite: false, provenance: {} };
    apiCall.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "search_source") return args?.cursor ? page.promise : { complete: false, nextCursor: "page-2", results: [{ id: "loaded", kind: "track", sourceId: "library", title: "Loaded track", track }] };
      if (command === "cancel_remote_read") { page.reject(new Error("Remote read was canceled")); return true; }
      throw new Error(`Unexpected command: ${command}`);
    });
    const target = render({ initialSources: ["library"] }); await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "loaded"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); await settle();
    (await moreSwitch(target, "Play remaining loaded search results"))!.click(); await settle();
    (await moreAction(target, "Collect more tracks"))!.click(); await settle();
    const requestId = apiCall.mock.calls.find(([command, args]) => command === "search_source" && (args as Record<string, unknown>)?.cursor === "page-2")?.[1]?.requestId;
    await vi.advanceTimersByTimeAsync(120_000); await settle();
    expect(apiCall).toHaveBeenCalledWith("cancel_remote_read", { requestId });
    expect(target.textContent).toContain("Collection stopped at the two-minute limit; loaded results kept.");
    expect(target.textContent).toContain("Loaded track");
  });

  it("allows a new collection action after an overlong all-kind page reaches its result budget", async () => {
    const track = { id: "loaded", provider: "library", providerId: "loaded", sourceUrl: "local:loaded", artist: "Artist", title: "Loaded track", favorite: false, provenance: {} };
    const duplicateArtist = { id: "same-artist", kind: "artist", sourceId: "library", title: "Artist result" };
    const searchSource = vi.fn(async ({ cursor }: { cursor?: string | null }) => {
      if (!cursor) return { complete: false, nextCursor: "page-1", results: [{ id: "loaded", kind: "track", sourceId: "library", title: "Loaded track", track }] };
      if (cursor === "page-1") return { complete: false, nextCursor: "page-2", results: Array.from({ length: 10_001 }, () => duplicateArtist) };
      return { complete: true, results: [{ ...duplicateArtist, id: "later-artist", title: "Later result" }] };
    });
    const target = render({
      initialSources: ["library"],
      availableSources: [{ id: "library", name: "Library", enabled: true, kinds: ["track", "artist"] }],
      searchSource,
    });
    await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "loaded"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); await settle();
    (await moreAction(target, "Collect more tracks"))!.click(); await settle();
    expect(searchSource).toHaveBeenCalledWith(expect.objectContaining({ cursor: "page-1", limit: 30 }));
    expect(target.textContent).toContain("Artist result");

    (await moreAction(target, "Collect more tracks"))!.click(); await settle();
    expect(searchSource).toHaveBeenCalledWith(expect.objectContaining({ cursor: "page-2" }));
    expect(target.textContent).toContain("Later result");
  });

  it("searches the selected source progressively and renders compact track actions", async () => {
    const track = { id: "t1", provider: "library", providerId: "t1", sourceUrl: "local:t1", artist: "A Artist", title: "A Song", favorite: false, provenance: {} };
    const searchSource = vi.fn(async ({ sourceIds }: { sourceIds: string[] }) => ({ sourceId: sourceIds[0], complete: true, results: [{ id: "t1", kind: "track", sourceId: "library", title: "A Song", track }] }));
    const onPlay = vi.fn();
    const target = render({ searchSource, onPlay });
    await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "A Song"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    expect(searchSource).toHaveBeenCalledWith(expect.objectContaining({ query: "A Song", sourceIds: ["library"], limit: 30 }));
    expect(target.textContent).toContain("A Song");
    expect(target.querySelectorAll(".compact-track .shared-track-list li")).toHaveLength(1);
    expect(target.querySelector(".compact-track .track-list-viewport")?.classList.contains("playlist")).toBe(true);
    expect(target.querySelector<HTMLButtonElement>('.compact-track .position-play[aria-label="Play A Song"]')).not.toBeNull();
    expect(target.querySelector<HTMLButtonElement>(".compact-track .more-trigger")?.getAttribute("aria-label")).toBe("Actions for A Song");
    // A field the loaded results lack is not offered at all.
    expect(sortRow(target, "title")).not.toBeNull();
    expect(sortRow(target, "album")).toBeNull();
    expect(target.querySelector<HTMLButtonElement>('[aria-label="Download A Song"]')).not.toBeNull();
    target.querySelector<HTMLButtonElement>('.compact-track .row-actions .icon-action[aria-label="Download A Song"]')!.click();
    target.querySelector<HTMLButtonElement>('.compact-track .position-play[aria-label="Play A Song"]')!.click();
    expect(onPlay).toHaveBeenCalledWith(track);
  });

  it("uses playlist-style rows for video and track results with left playback and ordered continuation", async () => {
    const video = { id: "video-result", provider: "youtube", providerId: "video-result", sourceUrl: "https://youtube.test/watch?v=video", title: "BaBa Extended Mix", artist: "DJ Example", artworkUrl: "https://img.example/video.jpg", durationSeconds: 240, favorite: false, provenance: { sourceKind: "audioSearch" } };
    const catalogTrack = { id: "catalog-result", provider: "youtube", providerId: "catalog-result", sourceUrl: "https://youtube.test/watch?v=catalog", title: "Second Track", artist: "Another Artist", favorite: true, provenance: {} };
    const onPlay = vi.fn(), onFavorite = vi.fn(), onDownload = vi.fn();
    const searchSource = vi.fn(async () => ({ sourceId: "youtube", complete: true, results: [
      { id: "video-row", kind: "video", sourceId: "youtube", title: video.title, url: video.sourceUrl, track: video },
      { id: "track-row", kind: "track", sourceId: "youtube", title: catalogTrack.title, track: catalogTrack },
    ] }));
    const target = render({
      initialSources: ["youtube"],
      availableSources: [{ id: "youtube", name: "YouTube", enabled: true, kinds: ["track", "video"] }],
      searchSource, onPlay, onFavorite, onDownload, playingTrack: catalogTrack,
    });
    await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "extended mix"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();

    const lists = [...target.querySelectorAll<HTMLElement>(".compact-track .track-list-viewport")];
    expect(lists).toHaveLength(2);
    expect(lists.every(list => list.classList.contains("playlist"))).toBe(true);
    expect([...target.querySelectorAll(".compact-track .track-position")].map(node => node.textContent)).toEqual(["1", "1"]);
    expect(target.querySelectorAll(".compact-track .position-play")).toHaveLength(2);
    expect(target.querySelector(".compact-track .shared-track-list li.current")?.textContent).toContain("Second Track");
    expect(target.querySelector('[aria-label="Download BaBa Extended Mix"]')).not.toBeNull();
    expect(target.querySelector('[aria-label="Add BaBa Extended Mix to Liked Songs"]')).not.toBeNull();

    (await moreSwitch(target, "Play remaining loaded search results"))!.click();
    await settle();
    target.querySelector<HTMLButtonElement>('.position-play[aria-label="Play BaBa Extended Mix"]')!.click();
    expect(onPlay).toHaveBeenCalledWith(video, [catalogTrack, video], 1); // Tracks stand above videos.
    target.querySelector<HTMLButtonElement>('[aria-label="Add BaBa Extended Mix to Liked Songs"]')!.click();
    target.querySelector<HTMLButtonElement>('[aria-label="Download BaBa Extended Mix"]')!.click();
    expect(onFavorite).toHaveBeenCalledWith(video);
    expect(onDownload).toHaveBeenCalledWith(video);
  });

  it("keeps sort fields from the loaded set available when duration filters hide their rows", async () => {
    const withTempo = { id: "short-tempo", provider: "library", providerId: "short-tempo", sourceUrl: "local:short-tempo", artist: "Artist", title: "Short with tempo", favorite: false, provenance: {}, durationSeconds: 60, bpm: 124 };
    const withoutTempo = { id: "long-no-tempo", provider: "library", providerId: "long-no-tempo", sourceUrl: "local:long-no-tempo", artist: "Artist", title: "Long without tempo", favorite: false, provenance: {}, durationSeconds: 120 };
    const target = render({
      initialSources: ["library"],
      availableSources: [{ id: "library", name: "Library", enabled: true, kinds: ["track"] }],
      searchSource: async () => ({ sourceId: "library", complete: true, results: [
        { id: "short-tempo", kind: "track", sourceId: "library", title: withTempo.title, track: withTempo },
        { id: "long-no-tempo", kind: "track", sourceId: "library", title: withoutTempo.title, track: withoutTempo },
      ] }),
    });
    await settle();
    const query = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    query.value = "tempo"; query.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    expect(target.textContent).toContain("Short with tempo");
    expect(target.textContent).toContain("Long without tempo");
    const bpmOption = () => sortRow(target, "bpm");
    expect(bpmOption()).not.toBeNull();

    const minimum = durationInput(target, "Minimum")!;
    minimum.value = "90"; minimum.dispatchEvent(new Event("input", { bubbles: true })); await settle();
    expect(target.textContent).toContain("Long without tempo");
    expect(target.textContent).not.toContain("Short with tempo");
    expect(bpmOption()?.textContent?.trim()).toBe("BPM");
  });

  it("keeps a large mixed result set bounded and scrolls to the correct row", async () => {
    const results = Array.from({ length: 1_000 }, (_, index) => {
      const title = `Virtual result ${index + 1}`;
      if (index % 2) return { id: `row-${index}`, kind: "video", sourceId: "library", title, subtitle: "Creator" };
      const track = { id: `track-${index}`, provider: "library", providerId: `track-${index}`, sourceUrl: `local:${index}`, artist: "Artist", title, favorite: false, provenance: {} };
      return { id: `row-${index}`, kind: "track", sourceId: "library", title, track };
    });
    const target = render({ searchSource: async () => ({ complete: true, results }) });
    await settle();
    const input = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    input.value = "virtual"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    expect(target.querySelectorAll(".virtual-result-item")).toHaveLength(10); // "All" shows five of each type.
    [...target.querySelectorAll<HTMLButtonElement>(".filters button")].find(button => button.textContent === "Tracks")!.click();
    await settle();
    const panel = target.querySelector<HTMLElement>(".search-content")!;
    const virtualResults = target.querySelector<HTMLElement>(".virtual-results")!;
    expect(panel.querySelector(":scope > .search-form")).not.toBeNull();
    Object.defineProperty(panel, "clientHeight", { configurable: true, value: 600 });
    let simulatedScrollTop = panel.scrollTop;
    Object.defineProperty(panel, "scrollTop", { configurable: true, get: () => simulatedScrollTop, set: (value: number) => { simulatedScrollTop = value; } });
    panel.getBoundingClientRect = () => ({ top: 0 } as DOMRect);
    virtualResults.getBoundingClientRect = () => ({ top: 200 - panel.scrollTop } as DOMRect);
    expect(target.querySelectorAll(".virtual-result-item").length).toBeLessThan(40);
    expect(target.textContent).toContain("Virtual result 1");
    expect(target.textContent).not.toContain("Virtual result 999");

    // The tracks are one block, above the videos.
    panel.scrollTop = 200 + 350 * 65;
    panel.dispatchEvent(new Event("scroll"));
    await new Promise(resolve => setTimeout(resolve, 30));
    await settle();
    expect(virtualResults.querySelectorAll(".virtual-result-item").length).toBeLessThan(40); // Each block is bounded.
    expect(virtualResults.textContent).toContain("Virtual result 701");
    expect(virtualResults.textContent).not.toContain("Virtual result 1 ");
    const renderedItems = [...virtualResults.querySelectorAll<HTMLElement>(".virtual-result-item")];
    const lastRendered = renderedItems[renderedItems.length - 1]!;
    const nextIndex = Number(lastRendered.dataset.virtualIndex) + 1;
    const controls = [...lastRendered.querySelectorAll<HTMLElement>("button:not(:disabled),a[href],input:not(:disabled),select:not(:disabled),textarea:not(:disabled),summary")].filter(control => !control.closest("details:not([open])") || control.matches("summary"));
    const lastControl = controls[controls.length - 1]!;
    // Track actions now use the shared menu trigger rather than a details summary.
    expect(lastControl.matches(".more-trigger")).toBe(true);
    lastControl.focus();
    const tab = new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true });
    lastControl.dispatchEvent(tab);
    expect(tab.defaultPrevented).toBe(true);
    await settle();
    expect(target.querySelector(`.virtual-result-item[data-virtual-index="${nextIndex}"]`)?.contains(document.activeElement)).toBe(true);
  });

  it("recalculates the bounded window when the scroll viewport resizes", async () => {
    const observers: { targets: Set<Element>; trigger: (target: Element) => void }[] = [];
    const OriginalResizeObserver = globalThis.ResizeObserver;
    class ResizeObserverShim {
      targets = new Set<Element>();
      constructor(private callback: ResizeObserverCallback) {
        observers.push({ targets: this.targets, trigger: target => this.callback([{ target, contentRect: { width: 800, height: 100 } } as ResizeObserverEntry], this as unknown as ResizeObserver) });
      }
      observe(target: Element) { this.targets.add(target); }
      unobserve(target: Element) { this.targets.delete(target); }
      disconnect() { this.targets.clear(); }
    }
    Object.defineProperty(globalThis, "ResizeObserver", { configurable: true, value: ResizeObserverShim });
    try {
      const results = Array.from({ length: 100 }, (_, index) => ({ id: `video-${index}`, kind: "video", sourceId: "library", title: `Video ${index}` }));
      const target = render({ searchSource: async () => ({ complete: true, results }) });
      await settle();
      const input = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
      input.value = "resize"; input.dispatchEvent(new Event("input", { bubbles: true }));
      target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
      await settle();
      [...target.querySelectorAll<HTMLButtonElement>(".filters button")].find(button => button.textContent === "Tracks")!.click();
      await settle();
      const panel = target.querySelector<HTMLElement>(".search-content")!;
      const before = target.querySelectorAll(".virtual-result-item").length;
      Object.defineProperty(panel, "clientHeight", { configurable: true, value: 100 });
      const observer = observers.find(entry => entry.targets.has(panel));
      expect(observer).toBeDefined();
      observer!.trigger(panel);
      await new Promise(resolve => setTimeout(resolve, 30));
      await settle();
      expect(target.querySelectorAll(".virtual-result-item").length).toBeLessThan(before);
    } finally {
      Object.defineProperty(globalThis, "ResizeObserver", { configurable: true, value: OriginalResizeObserver });
    }
  });

  it("shows only supported result kinds for a single provider", async () => {
    const target = render({ initialSources: ["spotify"],
      availableSources: [{ id: "spotify", name: "Spotify", enabled: true, kinds: ["profile"] }],
      searchSource: vi.fn(async () => ({ complete: true, results: [] })) });
    await settle();
    expect([...target.querySelectorAll<HTMLButtonElement>(".filters button")].map(button => button.textContent)).toEqual(["All", "Channels"]);
    expect(target.querySelector("#unsupported-result-kinds")).toBeNull();
  });

  it("asks for videos and sets under Videos when a provider declares video support", async () => {
    const searchSource = vi.fn(async () => ({ complete: true, results: [] }));
    const target = render({
      initialSources: ["youtube"],
      availableSources: [{ id: "youtube", name: "YouTube", enabled: true, kinds: ["track", "video"] }],
      searchSource,
    });
    await settle();
    expect(target.querySelector("#unsupported-result-kinds")).toBeNull();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "video search"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    const videos = [...target.querySelectorAll<HTMLButtonElement>(".filters button")].find(button => button.textContent === "Videos")!;
    expect(videos.disabled).toBe(false);
    videos.click();
    await settle();
    expect(searchSource).toHaveBeenCalledWith(expect.objectContaining({ sourceIds: ["youtube"], kinds: ["video", "set"] }));
  });

  it("hides track controls for playlist results and restores their saved filter on track searches", async () => {
    const longTrack = { id: "long", provider: "library", providerId: "long", sourceUrl: "local:long", artist: "Artist", title: "Long enough", durationSeconds: 120, favorite: false, provenance: {} };
    const shortTrack = { ...longTrack, id: "short", providerId: "short", sourceUrl: "local:short", title: "Too short", durationSeconds: 30 };
    const target = render({
      initialSources: ["spotify"],
      availableSources: [{ id: "spotify", name: "Spotify", enabled: true, kinds: ["playlist", "profile", "channel", "artist", "album", "track"] }],
      searchSource: async ({ kinds }: { kinds: string[] }) => kinds.includes("playlist")
        ? ({ complete: true, results: [{ id: "mix", kind: "playlist", sourceId: "spotify", title: "Saved mix", url: "https://open.spotify.com/playlist/mix" }] })
        : kinds.includes("track")
          ? ({ complete: true, results: [longTrack, shortTrack].map(track => ({ id: track.id, kind: "track", sourceId: "spotify", title: track.title, track })) })
          : ({ complete: true, results: [] }),
    });
    await settle();
    const first = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    first.value = "saved"; first.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    await typeDuration(target, "Minimum", "90");
    const playlists = [...target.querySelectorAll<HTMLButtonElement>(".filters button")].find(button => button.textContent === "Playlists")!;
    playlists.click();
    const input = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    input.value = "saved"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    expect(target.querySelector('.sort-menu, [aria-label="Minimum duration"], .search-more')).toBeNull();
    expect(target.textContent).toContain("Saved mix");
    for (const label of ["Channels", "Artists", "Albums"]) {
      [...target.querySelectorAll<HTMLButtonElement>(".filters button")].find(button => button.textContent === label)!.click();
      await settle();
      expect(target.querySelector('.sort-menu, [aria-label="Minimum duration"], .search-more'), `${label} results hide track-only controls`).toBeNull();
    }

    const tracks = [...target.querySelectorAll<HTMLButtonElement>(".filters button")].find(button => button.textContent === "Tracks")!;
    tracks.click();
    await settle();
    expect(durationInput(target, "Minimum")?.value).toBe("90");
    expect(target.textContent).toContain("Long enough");
    expect(target.textContent).not.toContain("Too short");
  });

  it("searches connected Spotify playlists and opens the selected import", async () => {
    const row={id:"0123456789ABCDEFGHIJKL",kind:"playlist",sourceId:"spotify",title:"Selected playlist",url:"https://open.spotify.com/playlist/0123456789ABCDEFGHIJKL"};
    const searchSource=vi.fn(async()=>({sourceId:"spotify",complete:true,results:[row]}));
    const onRemoteResult=vi.fn();
    const target=render({initialSources:["spotify"],availableSources:[{id:"spotify",name:"Spotify",enabled:true,kinds:["track","playlist"]}],searchSource,onRemoteResult});
    await settle();
    const input=target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value="Selected";input.dispatchEvent(new Event("input",{bubbles:true}));
    [...target.querySelectorAll<HTMLButtonElement>('.filters button')].find(button=>button.textContent==="Playlists")!.click();
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit",{bubbles:true,cancelable:true}));
    await settle();
    expect(searchSource).toHaveBeenCalledWith(expect.objectContaining({sourceIds:["spotify"],kinds:["playlist"]}));
    target.querySelector<HTMLButtonElement>('.open-result')!.click();
    expect(onRemoteResult).toHaveBeenCalledWith(row);
  });

  it("opens Spotify artist results at their provider profile", async () => {
    const row = { id: "artist-id", kind: "artist", sourceId: "spotify", title: "Artist", url: "https://open.spotify.com/artist/artist-id" };
    const searchSource = vi.fn(async () => ({ complete: true, results: [row] }));
    const onRemoteResult = vi.fn();
    const target = render({ initialSources: ["spotify"], availableSources: [{ id: "spotify", name: "Spotify", enabled: true, kinds: ["artist"] }], searchSource, onRemoteResult });
    await settle();
    const input = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    input.value = "Artist"; input.dispatchEvent(new Event("input", { bubbles: true }));
    [...target.querySelectorAll<HTMLButtonElement>(".filters button")].find(button => button.textContent === "Artists")!.click();
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    const button = target.querySelector<HTMLButtonElement>(".open-result")!;
    expect(button.textContent).toContain("Explore artist");
    button.click();
    expect(onRemoteResult).toHaveBeenCalledWith(row);
  });

  it("shows each non-track title once inside its action target", async () => {
    const longName = "Bulgarian State Radio & Television Female Vocal Choir — Long credited name";
    const artist = { id: "mb-artist", kind: "artist", sourceId: "musicbrainz", title: longName, subtitle: "Choir · Bulgaria", artworkUrl: "https://commons.wikimedia.org/fixture.jpg", data: { artist: { provider: "musicbrainz", id: "mb-artist" } } };
    const album = { id: "mb-album", kind: "album", sourceId: "musicbrainz", title: "Folk Songs", subtitle: "Choir", data: { release: { provider: "musicbrainz", id: "mb-release" }, title: "Folk Songs", tracks: [], sourceUrl: "https://musicbrainz.org/release/mb-release", credits: [] } };
    const onArtist = vi.fn(); const onAlbum = vi.fn(); const onRemoteResult = vi.fn();
    const searchSource = vi.fn(async () => ({ sourceId: "musicbrainz", complete: true, results: [artist, album] }));
    const target = render({ initialSources: ["musicbrainz"], availableSources: [
      { id: "musicbrainz", name: "MusicBrainz", enabled: true, kinds: ["track", "artist", "album"] },
    ], searchSource, onArtist, onAlbum, onRemoteResult });
    const input = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    input.value = "Choir"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); await settle();

    const rows = [...target.querySelectorAll<HTMLElement>(".source-group .result-row")];
    expect(rows).toHaveLength(2);
    expect(rows.map(item => item.closest(".source-group")!.querySelector("h3")?.textContent)).toEqual(["Albums", "Artists"]);
    rows.reverse(); // Albums come first; the checks below name the artist first.
    const artistButton = rows[0]!.querySelector<HTMLButtonElement>(".open-result")!;
    expect(artistButton.textContent?.match(new RegExp(longName, "g"))).toHaveLength(1);
    expect(artistButton.getAttribute("aria-label")).toContain(longName);
    expect(rows[0]!.textContent).toContain("Choir · Bulgaria");
    expect(rows[0]!.querySelector(".search-result-art img")?.getAttribute("src")).toBe("https://commons.wikimedia.org/fixture.jpg");
    artistButton.click();
    expect(onArtist).toHaveBeenCalledWith({ provider: "musicbrainz", id: "mb-artist" });

    const albumButton = rows[1]!.querySelector<HTMLButtonElement>(".open-result")!;
    expect(albumButton.textContent?.match(/Folk Songs/g)).toHaveLength(1);
    albumButton.click();
    expect(onAlbum).toHaveBeenCalledWith(album.data);
  });

  it("loads MusicBrainz artist artwork once per MBID and ignores results from an old search scope", async () => {
    const artist = { id: "mb-lazy-artist", kind: "artist", sourceId: "musicbrainz", title: "Lazy Artist", data: { artist: { provider: "musicbrainz", id: "mb-lazy-artist" } } };
    let finishProfile!: (value: { imageUrl: string }) => void;
    const loadArtistProfile = vi.fn(() => new Promise<{ imageUrl: string }>(resolve => { finishProfile = resolve; }));
    const searchSource = vi.fn(async ({ query }: { query: string }) => ({ sourceId: "musicbrainz", complete: true, results: query === "first" ? [artist, { ...artist, id: "mb-lazy-artist-duplicate" }] : [] }));
    const target = render({
      initialSources: ["musicbrainz"],
      availableSources: [{ id: "musicbrainz", name: "MusicBrainz", enabled: true, kinds: ["artist"] }],
      searchSource, loadArtistProfile,
    });
    const input = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    input.value = "first"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector<HTMLFormElement>(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); await settle();
    expect(loadArtistProfile).toHaveBeenCalledTimes(1);

    input.value = "second"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector<HTMLFormElement>(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); await settle();
    finishProfile({ imageUrl: "https://commons.wikimedia.org/stale.jpg" }); await settle();
    expect(target.querySelector("img[src='https://commons.wikimedia.org/stale.jpg']")).toBeNull();
  });

  it("shows a fetched MusicBrainz portrait in the current search results", async () => {
    const artist={id:"musicbrainz:ab1b3f93-99ba-4a5b-868f-e412ab0a57fb",kind:"artist",sourceId:"musicbrainz",title:"Ojos de Brujo",data:{artist:{provider:"musicbrainz",id:"ab1b3f93-99ba-4a5b-868f-e412ab0a57fb"}}};
    const imageUrl="https://images.test/ojos.jpg";
    const loadArtistProfile=vi.fn(async()=>({imageUrl}));
    const target=render({initialSources:["musicbrainz"],availableSources:[{id:"musicbrainz",name:"MusicBrainz",enabled:true,kinds:["artist"]}],searchSource:vi.fn(async()=>({sourceId:"musicbrainz",complete:true,results:[artist]})),loadArtistProfile});
    const input=target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;input.value="Ojos de Brujo";input.dispatchEvent(new Event("input",{bubbles:true}));
    target.querySelector<HTMLFormElement>(".search-form")!.dispatchEvent(new Event("submit",{bubbles:true,cancelable:true}));await settle();
    expect(loadArtistProfile).toHaveBeenCalledOnce();
    expect(target.querySelector<HTMLImageElement>(".result-row img")?.getAttribute("src")).toBe(imageUrl);
  });

  it("keeps playlist, profile, and channel titles as single direct action targets", async () => {
    const rows = [
      { id: "playlist-id", kind: "playlist", sourceId: "youtube", title: "Village playlist", url: "https://www.youtube.com/playlist?list=playlist-id" },
      { id: "profile-id", kind: "profile", sourceId: "spotify", title: "A long public profile name", url: "https://open.spotify.com/user/profile-id" },
      { id: "channel-id", kind: "channel", sourceId: "youtube", title: "Choir channel", url: "https://www.youtube.com/channel/channel-id" },
    ];
    const searchSource = vi.fn(async ({ sourceIds }: { sourceIds: string[] }) => ({ complete: true, results: rows.filter(row => row.sourceId === sourceIds[0]) }));
    const onRemoteResult = vi.fn();
    const target = render({
      initialSources: [],
      availableSources: [
        { id: "youtube", name: "YouTube", enabled: true, kinds: ["track", "playlist", "channel"] },
        { id: "spotify", name: "Spotify", enabled: true, kinds: ["track", "playlist", "profile"] },
      ],
      searchSource, onRemoteResult,
    });
    const input = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    input.value = "choir"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); await settle();
    const buttons = [...target.querySelectorAll<HTMLButtonElement>(".open-result")];
    expect(buttons).toHaveLength(3);
    for (const button of buttons) {
      const expectedTitle = button.getAttribute("title")!;
      expect(button.textContent?.match(new RegExp(expectedTitle, "g"))).toHaveLength(1);
      expect(button.getAttribute("aria-label")).toContain(expectedTitle);
      button.click();
    }
    expect(onRemoteResult.mock.calls.map(([row]) => row)).toEqual(expect.arrayContaining(rows));
  });

  it("collects additional pages without enabling queue continuation", async () => {
    const tracks = ["First", "Second"].map((title, i) => ({ id: `collect-${i}`, provider: "library", providerId: `collect-${i}`, sourceUrl: "", artist: "Artist", title, favorite: false, provenance: {} }));
    const searchSource = vi.fn(async ({ cursor }: { cursor?: string | null }) => ({ complete: !cursor ? false : true, nextCursor: cursor ? null : "page-2", results: [tracks[cursor ? 1 : 0]].map(track => ({ id: track.id, kind: "track", sourceId: "library", title: track.title, track })) }));
    const onPlay = vi.fn(); const target = render({ searchSource, onPlay }); await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "collect"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); await settle();
    expect((await moreSwitch(target, "Play remaining loaded search results"))!.checked).toBe(false);
    (await moreAction(target, "Collect more tracks"))!.click(); await settle();
    expect(searchSource).toHaveBeenCalledTimes(2);
    expect(target.textContent).toContain("Second");
    expect((await moreSwitch(target, "Play remaining loaded search results"))!.checked).toBe(false);
    target.querySelector<HTMLButtonElement>('[aria-label="Play Second"]')!.click(); await settle();
    expect(onPlay).toHaveBeenCalledWith(tracks[1]);
  });

  it("shows continuation when a provider page is complete but still has a cursor", async () => {
    const first = { id: "page-first", kind: "track", sourceId: "library", title: "First", track: { id: "page-first", provider: "library", providerId: "page-first", sourceUrl: "", artist: "Artist", title: "First", favorite: false, provenance: {} } };
    const second = { id: "page-second", kind: "track", sourceId: "library", title: "Second", track: { id: "page-second", provider: "library", providerId: "page-second", sourceUrl: "", artist: "Artist", title: "Second", favorite: false, provenance: {} } };
    const searchSource = vi.fn(async ({ cursor }: { cursor?: string | null }) => cursor
      ? { complete: true, results: [first, second] }
      : { complete: true, nextCursor: "page-two", results: [first] });
    const target = render({ searchSource }); await settle();
    const input = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    input.value = "paged"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); await settle();
    expect(target.textContent).toContain("More results available");
    expect(target.querySelector<HTMLButtonElement>(".load-more")).not.toBeNull();
    target.querySelector<HTMLButtonElement>(".load-more")!.click(); await settle();
    expect(searchSource).toHaveBeenCalledTimes(2);
    expect(target.textContent).toContain("Complete");
    expect(target.textContent).not.toContain("More results available");
    expect(target.querySelector(".load-more")).toBeNull();
    expect(target.querySelectorAll("article.result-row")).toHaveLength(2);
    expect(target.textContent).toContain("First");
    expect(target.textContent).toContain("Second");
  });

  it("queues loaded results in displayed order without fetching another page or starting playback", async () => {
    const tracks = ["First", "Second", "Short"].map((title, index) => ({
      id: `result-${index}`, provider: "library", providerId: `result-${index}`,
      sourceUrl: "", artist: "Artist", title, durationSeconds: index === 2 ? 30 : 90,
      favorite: false, provenance: {},
    }));
    const searchSource = vi.fn(async () => ({
      complete: false, nextCursor: "next-page",
      results: tracks.map(track => ({ id: track.id, kind: "track", sourceId: "library", title: track.title, track })),
    }));
    const onQueueTracks = vi.fn();
    const onPlay = vi.fn();
    const target = render({ searchSource, onQueueTracks, onPlay });
    const queueButton = () => moreAction(target, "Queue results");
    await settle();

    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "tracks";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    const minimum = durationInput(target, "Minimum")!;
    minimum.value = "60";
    minimum.dispatchEvent(new Event("input", { bubbles: true }));
    await setDirection(target, direction(target) === "asc" ? "desc" : "asc");
    await settle();

    (await queueButton())!.click();
    expect(onQueueTracks).toHaveBeenCalledExactlyOnceWith([tracks[1], tracks[0]], "append");
    expect(searchSource).toHaveBeenCalledTimes(1);
    expect(onPlay).not.toHaveBeenCalled();

    await typeDuration(target, "Minimum", "600");
    await settle();
    expect(await queueButton()).toBeNull();
    await typeDuration(target, "Minimum", "");
    await settle();
    expect(await queueButton()).not.toBeNull();
    expect(searchSource).toHaveBeenCalledTimes(1);
  });

  it("auto-queues only new search rows when enabled and never starts playback", async () => {
    const track = (id: string) => ({ id, provider: "library", providerId: id, sourceUrl: `local:${id}`, artist: "Artist", title: `Song ${id}`, favorite: false, provenance: {} });
    const first = { id: "row-a", kind: "track", sourceId: "library", title: "Song a", track: track("a") };
    const second = { id: "row-b", kind: "track", sourceId: "library", title: "Song b", track: track("b") };
    const third = { id: "row-c", kind: "track", sourceId: "library", title: "Song c", track: track("c") };
    const searchSource = vi.fn(async ({ cursor }: { cursor?: string | null }) => cursor === "page-two"
      ? { complete: false, nextCursor: "page-three", results: [first, second, second] }
      : cursor === "page-three"
        ? { complete: true, results: [second, third] }
        : { complete: false, nextCursor: "page-two", results: [first] });
    const onQueueTracks = vi.fn();
    const onPlay = vi.fn();
    const target = render({ searchSource, onQueueTracks, onPlay }); await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "song"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector<HTMLFormElement>(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); await settle();
    expect(onQueueTracks).not.toHaveBeenCalled();

    const autoQueue = (await moreSwitch(target, "Automatically queue newly loaded search results"))!;
    expect(autoQueue.checked).toBe(false);
    autoQueue.click(); await settle();
    expect(storage.get("burrata.discovery.auto-queue-search-results.v1")).toBe("true");
    target.querySelector<HTMLButtonElement>(".load-more")!.click(); await settle();
    expect(onQueueTracks).toHaveBeenCalledTimes(1);
    expect(onQueueTracks).toHaveBeenLastCalledWith([second.track], "append");
    target.querySelector<HTMLButtonElement>(".load-more")!.click(); await settle();
    expect(onQueueTracks).toHaveBeenCalledTimes(2);
    expect(onQueueTracks).toHaveBeenLastCalledWith([third.track], "append");
    expect(onQueueTracks).not.toHaveBeenCalledWith([first.track], "append");
    expect(onPlay).not.toHaveBeenCalled();
  });

  it("auto-queues only new occurrences with matching release evidence on the next search page", async () => {
    const row = (id: string, releaseDate?: string) => {
      const track = { id, provider: "library", providerId: id, sourceUrl: `local:${id}`, artist: "Artist", title: `Song ${id}`, releaseDate, favorite: false, provenance: { uploadDateIso: "1985-04-01" } };
      return { id: `row-${id}`, kind: "track", sourceId: "library", title: track.title, track };
    };
    const first = row("first", "1985"), matching = row("match", "1985-06");
    const unknown = row("unknown"), outside = row("outside", "1984");
    const searchSource = vi.fn(async ({ cursor }: { cursor?: string | null }) => cursor === "page-two"
      ? { complete: true, results: [first, unknown, matching, outside] }
      : { complete: false, nextCursor: "page-two", results: [first] });
    const onQueueTracks = vi.fn();
    const target = render({ searchSource, onQueueTracks });
    await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "song";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector<HTMLFormElement>(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();

    for (const label of ["Released from", "Released to"]) {
      const bound = target.querySelector<HTMLInputElement>(`[aria-label="${label}"]`)!;
      bound.value = "1985";
      bound.dispatchEvent(new Event("input", { bubbles: true }));
    }
    await settle();
    target.querySelector<HTMLButtonElement>(".fp-release-apply")!.click();
    await settle();
    expect(searchSource).toHaveBeenCalledTimes(1);
    (await moreSwitch(target, "Automatically queue newly loaded search results"))!.click();
    await settle();
    target.querySelector<HTMLButtonElement>(".load-more")!.click();
    await settle();

    expect(searchSource).toHaveBeenCalledTimes(2);
    expect(onQueueTracks).toHaveBeenCalledExactlyOnceWith([matching.track], "append");
    expect(target.textContent).toContain("Song match");
    expect(target.textContent).not.toContain("Song unknown");
    expect(target.textContent).not.toContain("Song outside");
  });

  it("keeps upcoming YouTube results visible and out of the auto-queue", async () => {
    storage.set("burrata.discovery.auto-queue-search-results.v1", "true");
    const upcoming = {id:"youtube:obKEphN9qSA",provider:"youtube",providerId:"obKEphN9qSA",title:"Upcoming set",artist:"",favorite:false,provenance:{youtubeUpcoming:true}};
    const published = {...upcoming,id:"youtube:MdVbn7zA-aA",providerId:"MdVbn7zA-aA",title:"Published set",provenance:{}};
    const onQueueTracks = vi.fn();
    const target = render({
      initialSources:["youtube"],availableSources:[{id:"youtube",name:"YouTube",enabled:true,kinds:["track"]}],onQueueTracks,
      searchSource:async () => ({sourceId:"youtube",complete:true,results:[upcoming,published].map(track=>({
        id:track.id,kind:"track",sourceId:"youtube",title:track.title,track,
      }))}),
    });
    await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "Boiler Room";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    expect(target.querySelector<HTMLButtonElement>('[aria-label="Upcoming YouTube video: Upcoming set"]')?.disabled).toBe(true);
    expect(onQueueTracks).toHaveBeenCalledExactlyOnceWith([published],"append");
  });

  it("scopes automatic queue deduplication to each search generation", async () => {
    storage.set("burrata.discovery.auto-queue-search-results.v1", "true");
    const track = { id: "same-track", provider: "library", providerId: "same-track", sourceUrl: "local:same-track", artist: "Artist", title: "Same track", favorite: false, provenance: {} };
    const row = { id: "same-row", kind: "track", sourceId: "library", title: track.title, track };
    const searchSource = vi.fn(async () => ({ complete: true, results: [row] }));
    const onQueueTracks = vi.fn();
    const target = render({ searchSource, onQueueTracks }); await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    const submit = async (query: string) => {
      input.value = query; input.dispatchEvent(new Event("input", { bubbles: true }));
      target.querySelector<HTMLFormElement>(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); await settle();
    };
    await submit("first query");
    await submit("second query");
    expect(searchSource).toHaveBeenCalledTimes(2);
    expect(onQueueTracks).toHaveBeenNthCalledWith(1, [track], "append");
    expect(onQueueTracks).toHaveBeenNthCalledWith(2, [track], "append");
  });

  it("does not auto-queue a late page after a newer search starts", async () => {
    storage.set("burrata.discovery.auto-queue-search-results.v1", "true");
    const oldPage = deferred<{ complete: boolean; results: unknown[] }>();
    const oldTrack = { id: "old", provider: "library", providerId: "old", sourceUrl: "local:old", artist: "Artist", title: "Old", favorite: false, provenance: {} };
    const newTrack = { id: "new", provider: "library", providerId: "new", sourceUrl: "local:new", artist: "Artist", title: "New", favorite: false, provenance: {} };
    const searchSource = vi.fn(async ({ query }: { query: string }) => query === "old query"
      ? oldPage.promise
      : { complete: true, results: [{ id: "new-row", kind: "track", sourceId: "library", title: "New", track: newTrack }] });
    const onQueueTracks = vi.fn();
    const target = render({ searchSource, onQueueTracks }); await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    const submit = (query: string) => {
      input.value = query; input.dispatchEvent(new Event("input", { bubbles: true }));
      target.querySelector<HTMLFormElement>(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    };
    submit("old query"); await settle();
    submit("new query"); await settle();
    oldPage.resolve({ complete: true, results: [{ id: "old-row", kind: "track", sourceId: "library", title: "Old", track: oldTrack }] });
    await settle();
    expect(onQueueTracks).toHaveBeenCalledTimes(1);
    expect(onQueueTracks).toHaveBeenCalledWith([newTrack], "append");
    expect(onQueueTracks).not.toHaveBeenCalledWith([oldTrack], "append");
  });

  it("does not auto-queue a failed source response and queues its successful retry once", async () => {
    storage.set("burrata.discovery.auto-queue-search-results.v1", "true");
    const track = { id: "retry-track", provider: "library", providerId: "retry-track", sourceUrl: "local:retry-track", artist: "Artist", title: "Retry result", favorite: false, provenance: {} };
    const searchSource = vi.fn()
      .mockRejectedValueOnce(new Error("Source temporarily unavailable"))
      .mockResolvedValueOnce({ complete: true, results: [{ id: "retry-row", kind: "track", sourceId: "library", title: track.title, track }] });
    const onQueueTracks = vi.fn();
    const target = render({ searchSource, onQueueTracks }); await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "retry"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector<HTMLFormElement>(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); await settle();
    expect(target.textContent).toContain("Source temporarily unavailable");
    expect(onQueueTracks).not.toHaveBeenCalled();

    target.querySelector<HTMLButtonElement>(".notice.error + button")!.click(); await settle();
    expect(onQueueTracks).toHaveBeenCalledOnce();
    expect(onQueueTracks).toHaveBeenCalledWith([track], "append");
  });

  it("stops cursor cycles, retains collected rows and resets cursor history for a new search", async () => {
    const searchSource = vi.fn(async ({ cursor }: { cursor?: string | null }) => {
      const id = cursor || "first";
      const track = { id, provider: "library", providerId: id, sourceUrl: "", artist: "Artist", title: `Song ${id}`, favorite: false, provenance: {} };
      return { complete: false, nextCursor: cursor === "a" ? "b" : "a", results: [{ id, kind: "track", sourceId: "library", title: track.title, track }] };
    });
    const target = render({ searchSource }); await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "cycle"; input.dispatchEvent(new Event("input", { bubbles: true }));
    const submit = () => target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    submit(); await settle(); (await moreAction(target, "Collect more tracks"))!.click();
    for (let i=0;i<4;i++) await settle();
    expect(searchSource).toHaveBeenCalledTimes(3);
    expect(target.textContent).toContain("Song first"); expect(target.textContent).toContain("Song a"); expect(target.textContent).toContain("Song b");
    expect(target.textContent).toContain("Loaded results are incomplete");
    expect(target.querySelector(".load-more")).toBeNull();
    input.value = "fresh"; input.dispatchEvent(new Event("input", { bubbles: true })); submit(); await settle();
    expect(target.querySelector(".load-more")).not.toBeNull();
    expect(target.textContent).not.toContain("Loaded results are incomplete");
  });

  it("labels incomplete results without a continuation cursor honestly", async () => {
    const partialRow = { id: "partial", kind: "artist", sourceId: "library", title: "Partial result" };
    const searchSource = async ({ cursor }: { cursor?: string | null }) => cursor
      ? { complete: false, results: Array.from({ length: 10_001 }, (_, index) => ({ ...partialRow, id: `partial-${index}` })) }
      : { complete: false, nextCursor: "page-2", results: [] };
    const target = render({ searchSource });
    await settle();
    const input = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    input.value = "partial"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    expect(await moreAction(target, "Collect more tracks")).not.toBeNull();
    (await moreAction(target, "Collect more tracks"))!.click();
    await settle();
    expect(target.textContent).toContain("Partial result");
    (await moreAction(target, "Collect more tracks"))!.click();
    await settle();
    expect(target.textContent).toContain("Incomplete results; no continuation is available");
    expect(target.textContent).not.toContain("More results available");
    expect(target.querySelector(".load-more")).toBeNull();
  });

  it("plays the selected Monochrome audio source without pinning the remaining search results", async () => {
    const exact = "170796013471154176";
    const other = "240966681495732224";
    const makeTrack = (providerId: string, title: string) => {
      const id = `monochrome:${providerId}`;
      const sourceUrl = `https://tracks.monochrome.st/track/${providerId}`;
      return {
        id, providerId, provider: "monochrome", sourceUrl, artist: "Manos Loizos", title, favorite: false,
        provenance: { sourceKind: "audioSearch", audioCandidate: { id, provider: "monochrome", url: sourceUrl, title } },
      };
    };
    const shorter = makeTrack(other, "Shorter result");
    const track = makeTrack(exact, "Zeibekiko (From Evdokia)");
    const mismatched = {
      ...track,
      title: "Unbound result",
      provenance: { ...track.provenance, audioCandidate: { ...track.provenance.audioCandidate, url: shorter.sourceUrl } },
    };
    const searchSource = vi.fn(async () => ({
      complete: true,
      results: [shorter, track, mismatched].map((result, index) => ({
        id: `mono-row-${index}`, kind: "track", sourceId: "monochrome", title: result.title, track: result,
      })),
    }));
    const onPlay = vi.fn();
    const target = render({
      query: "Zeibekiko", searchSource, onPlay, initialSources: ["monochrome"],
      availableSources: [{ id: "monochrome", name: "Monochrome", enabled: true, kinds: ["track"] }],
    });
    await settle();

    const selected = { ...track, provenance: { ...track.provenance, userSelectedSource: true } };
    const play = (title: string) => target.querySelector<HTMLButtonElement>(`[aria-label="Play ${title}"]`)!.click();
    play(track.title);
    expect(onPlay).toHaveBeenLastCalledWith(selected);
    expect(track.provenance).not.toHaveProperty("userSelectedSource");
    play(mismatched.title);
    expect(onPlay).toHaveBeenLastCalledWith(mismatched);

    (await moreSwitch(target, "Play remaining loaded search results"))!.click();
    await settle();
    play(track.title);
    expect(onPlay).toHaveBeenLastCalledWith(selected, [shorter, selected, mismatched], 1);
  });

  it("continues collected tracks from the selected row when enabled", async () => {
    const tracks = ["Second", "First"].map((title, index) => ({ id: `t${index}`, provider: "library", providerId: `t${index}`, sourceUrl: `local:t${index}`, artist: "Artist", title, favorite: false, provenance: {} }));
    const searchSource = vi.fn(async ({ cursor }: { cursor?: string | null }) => cursor
      ? ({ complete: true, results: [{ id: "t2", kind: "track", sourceId: "library", title: "Third", track: { ...tracks[0], id: "t2", title: "Third" } }] })
      : ({ complete: true, nextCursor: "next", results: tracks.map(track => ({ id: track.id, kind: "track", sourceId: "library", title: track.title, track })) }));
    const onPlay = vi.fn();
    const target = render({ searchSource, onPlay });
    await settle();
    const input = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    input.value = "tracks"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
        (await moreSwitch(target, "Play remaining loaded search results"))!.click();
    await settle();
    expect(storage.get("burrata.discovery.continue-search.v1")).toBe("true");
    await chooseSort(target, "title");
    (await moreAction(target, "Collect more tracks"))!.click();
    await settle();
    target.querySelector<HTMLButtonElement>("[aria-label='Play Second']")!.click();
    await settle();
    expect(onPlay).toHaveBeenCalledWith(tracks[0], [tracks[1], tracks[0], { ...tracks[0], id: "t2", title: "Third" }], 1);
  });

  it("keeps repeated same-reference search occurrences in descending source order", async () => {
    const repeated = { id: "repeat", provider: "library", providerId: "repeat", sourceUrl: "local:repeat", artist: "Artist", title: "Repeated", favorite: false, provenance: {} };
    const searchSource = vi.fn(async () => ({ complete: true, results: [
      { id: "occurrence-first", kind: "track", sourceId: "library", title: "Repeated", track: repeated },
      { id: "occurrence-second", kind: "track", sourceId: "library", title: "Repeated", track: repeated },
    ] }));
    const onPlay = vi.fn();
    const target = render({ searchSource, onPlay });
    await settle();
    const input = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    input.value = "repeated"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    (await moreSwitch(target, "Play remaining loaded search results"))!.click();
    await settle();
    await setDirection(target, direction(target) === "asc" ? "desc" : "asc");
    await settle();

    // The first rendered row is the second provider occurrence after reversal.
    target.querySelectorAll<HTMLButtonElement>(".track-title")[0]!.click();
    await settle();
    expect(onPlay).toHaveBeenCalledWith(repeated, [repeated, repeated], 0);
  });

  it("uses parsed mm:ss bounds and playable chapter duration in the displayed queue", async () => {
    const tracks = [
      { id: "long", provider: "library", providerId: "long", sourceUrl: "local:long", artist: "Artist", title: "Long", durationSeconds: 90, favorite: false, provenance: {} },
      { id: "chapter", provider: "library", providerId: "chapter", sourceUrl: "local:chapter", artist: "Artist", title: "Chapter", durationSeconds: 600, playbackRange: { parentTrackId: "parent", chapterId: "part", sourceUrl: "local:parent", startTime: 30, endTime: 75, parentTitle: "Parent" }, favorite: false, provenance: {} },
    ];
    const searchSource = vi.fn(async () => ({ complete: true, results: tracks.map(track => ({ id: track.id, kind: "track", sourceId: "library", title: track.title, track })) }));
    const onPlay = vi.fn();
    const target = render({ searchSource, onPlay });
    await settle();
    const input = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    input.value = "tracks"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    (await moreSwitch(target, "Play remaining loaded search results"))!.click();
    const maximum = durationInput(target, "Maximum")!;
    maximum.value = "0:45"; maximum.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    expect(target.querySelectorAll(".source-group .result-row")).toHaveLength(1);
    target.querySelector<HTMLButtonElement>('[aria-label="Play Chapter"]')!.click();
    expect(onPlay).toHaveBeenCalledWith(tracks[1], [tracks[1]], 0);
  });

  it("keeps empty search messages separate from global empty-pane styling", async () => {
    const searchSource = vi.fn(async ({ sourceIds }: { sourceIds: string[] }) => ({ sourceId: sourceIds[0], complete: true, results: [] }));
    const target = render({ searchSource });
    await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "missing recording";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();

    const message = target.querySelector<HTMLElement>(".search-empty");
    expect(message?.textContent).toContain("No results from");
    expect(message?.classList.contains("empty")).toBe(false);
  });

  it("cancels a stale search response", async () => {
    let finish!: (value: { complete: boolean; results: { id: string; kind: string; sourceId: string; title: string }[] }) => void;
    const searchSource = vi.fn(() => new Promise<{ complete: boolean; results: { id: string; kind: string; sourceId: string; title: string }[] }>(resolve => { finish = resolve; }));
    const target = render({ searchSource });
    await settle();
    const input = target.querySelector<HTMLInputElement>(".search-form input")!;
    input.value = "first"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await vi.waitFor(() => expect(typeof finish).toBe("function"), { timeout: 1000 });
    target.querySelector<HTMLButtonElement>(".search-form button[type=button]")?.click();
    finish({ complete: true, results: [{ id: "stale", kind: "track", sourceId: "library", title: "Stale result" }] });
    await settle();
    expect(target.textContent).toContain("Cancelled");
    expect(target.textContent).not.toContain("Stale result");
    expect(target.textContent).not.toContain("No results from Library");
  });

  it("migrates the old source list to all online while excluding unsupported providers", async () => {
    storage.set("burrata.discovery.sources.v1", JSON.stringify(["library", "musicbrainz", "spotify", "beatport", "soundcloud"]));
    const target = render({ initialSources: undefined, availableSources: [
      { id: "library", name: "My library", kinds: ["track"] },
      { id: "musicbrainz", name: "MusicBrainz", kinds: ["track", "artist", "album"] },
      { id: "discogs", name: "Discogs", kinds: ["artist", "album"] },
      { id: "spotify", name: "Spotify (imported)", kinds: ["track"] },
      { id: "beatport", name: "Beatport", kinds: ["track"] },
      { id: "soundcloud", name: "SoundCloud", kinds: ["track", "set"], enabled: false },
    ] });
    await settle();
    expect(target.querySelector<HTMLButtonElement>('[role="tab"][data-tab-id="online"]')?.getAttribute("aria-selected")).toBe("true");
    expect(target.querySelector<HTMLButtonElement>('[role="tab"][data-tab-id="library"]')?.getAttribute("aria-selected")).toBe("false");
    expect(sourceChoice(target)).toBe("all");
    const picker = await openSources(target);
    expect([...picker.querySelectorAll<HTMLInputElement>("input[data-source-id]")].map(input => input.dataset.sourceId)).toEqual(["musicbrainz", "discogs"]);
    sourceToggle(target).click(); await settle();
    expect(storage.get("burrata.discovery.search-scope.v2")).toBe(JSON.stringify({ mode: "online", sourceId: "all", merged: true }));
  });

  it("uses startup-restored discovery preferences when browser storage rolls back", async () => {
    storage.set("burrata.discovery.search-scope.v2", JSON.stringify({ mode: "online", sourceId: "all" }));
    const importedScope = JSON.stringify({ mode: "online", sourceId: "youtube" });
    const startupReadStorage = { getItem: (key: string) => key === "burrata.discovery.search-scope.v2" ? importedScope : storage.get(key) ?? null };
    const target = render({ initialSources: undefined, startupReadStorage, availableSources: [
      { id: "library", name: "My library", kinds: ["track"] },
      { id: "youtube", name: "YouTube", kinds: ["track"] },
      { id: "musicbrainz", name: "MusicBrainz", kinds: ["track"] },
    ] });
    await settle();
    expect(sourceChoice(target)).toBe("youtube");
    expect(storage.get("burrata.discovery.search-scope.v2")).toBe(JSON.stringify({ mode: "online", sourceId: "youtube", merged: true }));
  });

  it("defaults to all enabled supported online sources", async () => {
    const target = render({ initialSources: undefined, availableSources: [
      { id: "library", name: "My library", kinds: ["track"] },
      { id: "musicbrainz", name: "MusicBrainz", kinds: ["track"] },
      { id: "discogs", name: "Discogs", kinds: ["artist", "album"] },
      { id: "youtube", name: "YouTube", kinds: ["track", "video"] },
      { id: "soulseek", name: "Soulseek", kinds: ["track"], enabled: false },
    ] });
    await settle();
    expect(target.querySelector<HTMLButtonElement>('[role="tab"][data-tab-id="online"]')?.getAttribute("aria-selected")).toBe("true");
    expect(sourceChoice(target)).toBe("all");
    const picker = await openSources(target);
    expect([...picker.querySelectorAll<HTMLInputElement>("input[data-source-id]")].map(input => input.dataset.sourceId))
      .toEqual(["musicbrainz", "discogs", "youtube"]);
  });

  it("keeps My library controls focused on local tracks", async () => {
    const target = render({ initialSources: ["library"], availableSources: [
      { id: "library", name: "My library", kinds: ["track"] },
      { id: "musicbrainz", name: "MusicBrainz", kinds: ["artist", "album", "track"] },
      { id: "youtube", name: "YouTube", kinds: ["track", "video"] },
    ] });
    await settle();
    expect(sourceToggle(target)).toBeNull();
    expect(target.textContent).toContain("Saved tracks, imports and downloads");
    expect([...target.querySelectorAll<HTMLButtonElement>(".filters button")].map(button => button.textContent?.trim()))
      .toEqual(["All", "Tracks"]);
    expect(target.querySelector<HTMLButtonElement>('[role="tab"][data-tab-id="library"]')?.getAttribute("aria-selected")).toBe("true");
  });

  it("shows only online sources that support the active result type", async () => {
    const searchSource = vi.fn(async ({ sourceIds }: { sourceIds: string[] }) => ({ sourceId: sourceIds[0], complete: true, results: [] }));
    const target = render({ initialSources: undefined, availableSources: [
      { id: "library", name: "My library", kinds: ["track"] },
      { id: "musicbrainz", name: "MusicBrainz", kinds: ["track", "artist", "album"] },
      { id: "discogs", name: "Discogs", kinds: ["artist", "album"] },
      { id: "youtube", name: "YouTube", kinds: ["track", "video"] },
      { id: "soundcloud", name: "SoundCloud", kinds: ["track", "set"] },
      { id: "soulseek", name: "Soulseek", kinds: ["track"] },
    ], searchSource });
    await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "artist"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    [...target.querySelectorAll<HTMLButtonElement>(".filters button")].find(button => button.textContent?.trim() === "Artists")!.click();
    await settle();
    expect(searchSource.mock.calls.slice(-2).map(([request]) => request.sourceIds[0])).toEqual(["musicbrainz", "discogs"]);
    expect(["YouTube", "SoundCloud", "Soulseek"].map(name => sourceStatus(target, name))).toEqual([undefined, undefined, undefined]);
    expect(sourceStatus(target, "MusicBrainz")).toBeTruthy();
    expect(sourceStatus(target, "Discogs")).toBeTruthy();
  });

  it.each([["deezer", "Deezer"], ["itunes", "iTunes Search"]])(
    "selects %s as a separate track catalog and remembers that choice",
    async (sourceId, name) => {
      const searchSource = vi.fn(async () => ({ complete: true, results: [] }));
      const target = render({ query: "Song", initialSources: ["youtube"], searchSource });
      await settle();
      await chooseSources(target, [sourceId]);

      expect(sourceChoice(target)).toBe(sourceId);
      expect(sourceToggle(target).textContent).toContain(name);
      expect(searchSource).toHaveBeenLastCalledWith(expect.objectContaining({ sourceIds: [sourceId] }));
      expect(JSON.parse(storage.get("burrata.discovery.search-scope.v2")!)).toEqual({
        mode: "online", sourceId, merged: true,
      });
    },
  );

  it("searches library, all online sources, and one chosen source immediately on scope changes", async () => {
    const searchSource = vi.fn(async ({ sourceIds }: { sourceIds: string[] }) => ({
      sourceId: sourceIds[0], complete: true,
      results: [{ id: `${sourceIds[0]}-hit`, kind: "track", sourceId: sourceIds[0], title: `${sourceIds[0]} hit` }],
    }));
    const target = render({ initialSources: ["library"], availableSources: [
      { id: "library", name: "My library", kinds: ["track"] },
      { id: "musicbrainz", name: "MusicBrainz", kinds: ["track", "artist", "album"] },
      { id: "discogs", name: "Discogs", kinds: ["artist", "album"] },
      { id: "youtube", name: "YouTube", kinds: ["track", "video", "artist"] },
      { id: "spotify", name: "Spotify (imported)", kinds: ["track"] },
      { id: "soulseek", name: "Soulseek", kinds: ["track"], enabled: false },
    ], searchSource });
    await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "artist title"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    expect(searchSource).toHaveBeenLastCalledWith(expect.objectContaining({ query: "artist title", sourceIds: ["library"] }));

    target.querySelector<HTMLButtonElement>('[role="tab"][data-tab-id="online"]')!.click();
    await settle();
    expect(searchSource).toHaveBeenCalledWith(expect.objectContaining({ query: "artist title", sourceIds: ["musicbrainz"] }));
    expect(searchSource).toHaveBeenCalledWith(expect.objectContaining({ query: "artist title", sourceIds: ["discogs"] }));
    expect(searchSource).toHaveBeenCalledWith(expect.objectContaining({ query: "artist title", sourceIds: ["youtube"] }));
    const picker = await openSources(target);
    expect([...picker.querySelectorAll<HTMLInputElement>("input[data-source-id]")].map(input => input.dataset.sourceId)).toEqual(["musicbrainz", "discogs", "youtube"]);
    expect(target.textContent).not.toContain("Spotify (imported)");
    expect(target.textContent).not.toContain("Soulseek");

    await chooseSources(target, ["youtube"]);
    await settle();
    expect(searchSource).toHaveBeenLastCalledWith(expect.objectContaining({ query: "artist title", sourceIds: ["youtube"] }));
    expect(storage.get("burrata.discovery.search-scope.v2")).toBe(JSON.stringify({ mode: "online", sourceId: "youtube", merged: true }));
    [...target.querySelectorAll<HTMLButtonElement>(".filters button")].find(button => button.textContent?.trim() === "Artists")!.click();
    await settle();
    expect(searchSource).toHaveBeenLastCalledWith(expect.objectContaining({ sourceIds: ["youtube"] }));
    target.querySelector<HTMLButtonElement>('[role="tab"][data-tab-id="library"]')!.click();
    await settle();
    expect(target.querySelector<HTMLButtonElement>('.filters [aria-selected="true"]')?.textContent).toBe("Tracks");
    expect(searchSource).toHaveBeenLastCalledWith(expect.objectContaining({ query: "artist title", sourceIds: ["library"], kinds: ["track"] }));
  });

  it("preserves an unsupported selected kind when switching providers", async () => {
    const searchSource = vi.fn(async () => ({ complete: true, results: [] }));
    const target = render({ initialSources: ["youtube"], availableSources: [
      { id: "youtube", name: "YouTube", kinds: ["track"] },
      { id: "discogs", name: "Discogs", kinds: ["artist", "album"] },
    ], searchSource });
    await settle();
    [...target.querySelectorAll<HTMLButtonElement>(".filters button")].find(button => button.textContent?.trim() === "Tracks")!.click();
    await settle();
    await chooseSources(target, ["discogs"]);
    await settle();
    const selected = target.querySelector<HTMLButtonElement>('.filters [aria-selected="true"]');
    expect(selected?.textContent).toBe("Tracks");
    expect(selected?.disabled).toBe(true);
    expect(target.textContent).toContain("Discogs does not support tracks");
    expect(sourceChoice(target)).toBe("discogs");
    [...target.querySelectorAll<HTMLButtonElement>(".filters button")].find(button => button.textContent?.trim() === "Albums")!.click();
    await settle();
    expect(target.querySelector("#unsupported-result-kinds")).toBeNull();
    expect(target.querySelector<HTMLButtonElement>('.filters [aria-selected="true"]')?.textContent).toBe("Albums");
  });

  it("cancels a Soulseek job whose start response arrives after a newer query", async () => {
    vi.useFakeTimers();
    const staleStart = deferred<unknown>();
    const searchSource = vi.fn(({ query }: { query: string }) => query === "old peer query"
      ? staleStart.promise
      : Promise.resolve({ sourceId: "soulseek", complete: false, progress: "searching", nextCursor: "new-session", results: [
        { id: "current-result", kind: "artist", sourceId: "soulseek", title: "Current result" },
      ] }));
    apiCall.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "poll_search_source") {
        expect(args).toEqual({ searchId: "new-session", sourceId: "soulseek" });
        return { sourceId: "soulseek", complete: true, nextCursor: null, results: [] };
      }
      if (command === "cancel_slskd_search") return true;
      throw new Error(`Unexpected command: ${command}`);
    });
    const target = render({ initialSources: ["soulseek"], searchSource });
    await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    const submit = () => target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    input.value = "old peer query"; input.dispatchEvent(new Event("input", { bubbles: true })); submit(); await settle();
    expect(searchSource).toHaveBeenCalledTimes(1);

    input.value = "new peer query"; input.dispatchEvent(new Event("input", { bubbles: true })); submit(); await settle();
    await vi.advanceTimersByTimeAsync(900); await settle();
    expect(searchSource).toHaveBeenCalledTimes(2);

    staleStart.resolve({ sourceId: "soulseek", complete: false, progress: "searching", nextCursor: "old-session", results: [
      { id: "stale-result", kind: "artist", sourceId: "soulseek", title: "Stale result" },
    ] });
    await settle();
    expect(apiCall).toHaveBeenCalledWith("cancel_slskd_search", { searchId: "old-session" });
    expect(apiCall).not.toHaveBeenCalledWith("cancel_slskd_search", { searchId: "new-session" });
    expect(target.textContent).toContain("Current result");
    expect(target.textContent).not.toContain("Stale result");
    expect(target.querySelector(".load-more")).toBeNull();
  });

  it("polls a partial Soulseek search through page completion and loads its next cursor", async () => {
    const firstBatch = Array.from({ length: 50 }, (_, index) => ({
      id: `peer-${index + 1}`, kind: "track", sourceId: "soulseek", title: `Peer Track ${index + 1}`,
    }));
    const searchSource = vi.fn()
      .mockResolvedValueOnce({ sourceId: "soulseek", complete: false, progress: "searching", nextCursor: "slsk-search-1", results: [] })
      .mockResolvedValueOnce({ sourceId: "soulseek", complete: true, nextCursor: null, results: [
        { id: "peer-51", kind: "track", sourceId: "soulseek", title: "Peer Track 51" },
      ] });
    apiCall.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "poll_search_source") {
        expect(args).toEqual({ searchId: "slsk-search-1", sourceId: "soulseek" });
        return { sourceId: "soulseek", complete: true, nextCursor: "slsk-search-1@50", results: firstBatch };
      }
      throw new Error(`Unexpected command: ${command}`);
    });
    const target = render({ initialSources: ["soulseek"], searchSource });
    await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "peer track"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    expect(searchSource).toHaveBeenCalledTimes(1);
    expect(sourceStatus(target, "Soulseek")).toBe("Searching Soulseek…");
    expect(target.querySelector(".catalog-coverage summary")?.textContent).toContain("searching");
    expect(target.querySelector(".load-more")).toBeNull();

    await new Promise((resolve) => setTimeout(resolve, 950));
    await settle();
    expect(apiCall).toHaveBeenCalledWith("poll_search_source", { searchId: "slsk-search-1", sourceId: "soulseek" });
    expect(target.textContent).toContain("Peer Track 1");
    expect(target.textContent).not.toContain("Peer Track 50");
    expect(sourceStatus(target, "Soulseek")).toBe("More results available");
    expect(target.querySelector(".catalog-coverage summary")?.textContent).not.toContain("searching");
    expect(target.querySelectorAll(".virtual-result-item").length).toBeLessThan(40);
    expect(target.querySelector<HTMLButtonElement>(".load-more")).not.toBeNull();

    target.querySelector<HTMLButtonElement>(".load-more")!.click();
    await settle();
    expect(searchSource).toHaveBeenCalledTimes(2);
    expect(searchSource).toHaveBeenLastCalledWith(expect.objectContaining({
      query: "peer track", sourceIds: ["soulseek"], cursor: "slsk-search-1@50", limit: 30,
    }));
    expect(target.querySelectorAll(".virtual-result-item").length).toBeLessThan(40);
  });

  it("keeps a new Soulseek search active when an old poll completes late", async () => {
    vi.useFakeTimers();
    const oldPoll = deferred<unknown>();
    const searchSource = vi.fn(async ({ query }: { query: string }) => ({
      sourceId: "soulseek", complete: false, nextCursor: `session-${query}`, results: [],
    }));
    apiCall.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "cancel_slskd_search") return null;
      if (command === "poll_search_source") {
        return args?.searchId === "session-old"
          ? oldPoll.promise
          : { sourceId: "soulseek", complete: true, nextCursor: null, results: [] };
      }
      throw new Error(`Unexpected command: ${command}`);
    });
    const target = render({ initialSources: ["soulseek"], searchSource });
    await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    const submit = (value: string) => {
      input.value = value;
      input.dispatchEvent(new Event("input", { bubbles: true }));
      target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    };
    submit("old");
    await settle();
    await vi.advanceTimersByTimeAsync(900);
    await settle();
    submit("new");
    await settle();
    oldPoll.resolve({ sourceId: "soulseek", complete: false, nextCursor: "session-old", results: [] });
    await settle();
    expect(apiCall).toHaveBeenCalledWith("cancel_slskd_search", { searchId: "session-old" });
    expect(apiCall).not.toHaveBeenCalledWith("cancel_slskd_search", { searchId: "session-new" });
    expect(target.querySelector(".catalog-coverage summary")?.textContent).toContain("searching");
    await vi.advanceTimersByTimeAsync(900);
    await settle();
    expect(target.textContent).toContain("No results from Soulseek");
  });

  it("announces an empty Soulseek search only after polling finishes", async () => {
    vi.useFakeTimers();
    const searchSource = vi.fn(async () => ({
      sourceId: "soulseek", complete: false, nextCursor: "peer-search", progress: "searching", results: [],
    }));
    apiCall.mockResolvedValueOnce({
      sourceId: "soulseek", complete: false, nextCursor: "peer-search", progress: "InProgress · 0 results", results: [],
    }).mockResolvedValueOnce({
      sourceId: "soulseek", complete: true, nextCursor: null, progress: "Completed · 0 results", results: [],
    });
    const target = render({ initialSources: ["soulseek"], searchSource });
    await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "No peer album"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    await vi.advanceTimersByTimeAsync(900);
    await settle();
    expect(sourceStatus(target, "Soulseek")).toBe("Searching Soulseek…");
    expect(target.textContent).not.toContain("InProgress");
    expect(target.textContent).not.toContain("No results from Soulseek");
    expect(target.querySelector(".load-more")).toBeNull();

    await vi.advanceTimersByTimeAsync(900);
    await settle();
    expect(target.querySelector(".catalog-coverage summary")?.textContent).not.toContain("searching");
    expect(target.textContent).toContain("No results from Soulseek");
  });

  it("drops an expired Soulseek cursor and lets Retry start a fresh search while keeping loaded rows", async () => {
    const firstPage = { sourceId: "soulseek", complete: true, nextCursor: "expired-search@30", results: [
      { id: "loaded-peer", kind: "track", sourceId: "soulseek", title: "Loaded peer result" },
    ] };
    const freshPage = { sourceId: "soulseek", complete: true, nextCursor: null, results: [
      { id: "fresh-peer", kind: "track", sourceId: "soulseek", title: "Fresh peer result" },
    ] };
    const searchSource = vi.fn()
      .mockResolvedValueOnce(firstPage)
      .mockRejectedValueOnce(new Error("Unknown or expired slskd search"))
      .mockResolvedValueOnce(freshPage);
    const target = render({ initialSources: ["soulseek"], searchSource });
    await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "beatles love me do"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector<HTMLFormElement>(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();

    target.querySelector<HTMLButtonElement>(".load-more")!.click();
    await settle();
    expect(target.textContent).toContain("Loaded peer result");
    expect(target.textContent).toContain("This Soulseek search expired");
    expect(target.querySelector(".load-more")).toBeNull();

    [...target.querySelectorAll<HTMLButtonElement>(".notice.error + button")].find(button => button.textContent === "Retry Soulseek")!.click();
    await settle();
    expect(searchSource).toHaveBeenCalledTimes(3);
    expect(searchSource).toHaveBeenLastCalledWith(expect.objectContaining({
      query: "beatles love me do", sourceIds: ["soulseek"], cursor: null,
    }));
    expect(target.textContent).toContain("Loaded peer result");
    expect(target.textContent).toContain("Fresh peer result");
    expect(target.textContent).not.toContain("This Soulseek search expired");
  });

  it("renders cached chapters as a disclosure and sends chapter playback through the callback", async () => {
    const chapter = { id: "c1", title: "First track", startTime: 0, endTime: 90, confidence: "high" };
    const track = { id: "video1", provider: "youtube", providerId: "video1", sourceUrl: "https://youtube.com/watch?v=1", artist: "DJ", title: "Live set", favorite: false, provenance: { audioCandidate: { id: "candidate1", provider: "youtube", url: "https://youtube.com/watch?v=1", title: "Live set", formats: [], permission: "unknown", confidence: "high", score: 1, reasons: [], official: false, chapters: [chapter] } } };
    const searchSource = vi.fn(async ({ sourceIds }: { sourceIds: string[] }) => ({ sourceId: sourceIds[0], complete: true, results: [{ id: "video1", kind: "video", sourceId: "youtube", title: "Live set", url: track.sourceUrl, track }] }));
    const onPlayChapter = vi.fn();
    const target = render({ initialSources: ["youtube"], searchSource, onPlayChapter });
    await settle();
    const input = target.querySelector<HTMLInputElement>(".search-form input")!;
    input.value = "Live set"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    const badge = target.querySelector<HTMLElement>(".set-tracks-badge")!;
    expect(badge.textContent).toContain("1");
    expect(target.querySelectorAll(".set-entry")).toHaveLength(0);
    badge.click();
    await vi.waitFor(() => expect(target.querySelectorAll(".set-entry")).toHaveLength(1));
    target.querySelector<HTMLButtonElement>(".set-entry-play")!.click();
    expect(onPlayChapter).toHaveBeenCalledWith(track, track.provenance.audioCandidate, chapter);
    await vi.waitFor(() => expect(target.querySelectorAll(".set-entry")).toHaveLength(0));
    expect(target.querySelector(".set-tracks-badge")?.textContent).toContain("1");
  });

  it("mounts inspected chapter actions only while expanded and keeps metadata cached when collapsed", async () => {
    const chapter = { id: "lazy-1", title: "Queued set section", startTime: 30, endTime: 90, confidence: "high" };
    const track = { id: "youtube:6CVsBOjeDzk", provider: "youtube", providerId: "6CVsBOjeDzk", sourceUrl: "https://youtube.com/watch?v=6CVsBOjeDzk", artist: "DJ", title: "Long set", favorite: false, provenance: {} };
    const candidate = { id: track.id, provider: "youtube", url: track.sourceUrl, title: track.title, formats: [], permission: "unknown", confidence: "high", score: 1, reasons: [], official: false, chapters: [chapter] };
    const searchSource = vi.fn(async ({ sourceIds }: { sourceIds: string[] }) => ({ sourceId: sourceIds[0], complete: true, results: [{ id: track.id, kind: "video", sourceId: "youtube", title: track.title, url: track.sourceUrl, track }] }));
    const enrichSource = vi.fn(async () => candidate);
    const onPlayChapter = vi.fn();
    const onPlay = vi.fn();
    const onNext = vi.fn();
    const onQueue = vi.fn();
    const onInspectedChapters = vi.fn();
    const target = render({ initialSources: ["youtube"], searchSource, enrichSource, onPlayChapter, onPlay,
      onNext, onQueue, onInspectedChapters, playingTrack: track });
    await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "Long set"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    target.querySelector<HTMLButtonElement>('[aria-label="Actions for Long set"]')!.click();
    await settle();
    Array.from(target.querySelectorAll<HTMLButtonElement>("button")).find(button => button.textContent?.includes("Track information"))!.click();
    await settle();
    target.querySelector<HTMLButtonElement>(".chapter-check")!.click();
    await settle();
    const badge = target.querySelector<HTMLElement>(".set-tracks-badge")!;
    expect(enrichSource).toHaveBeenCalledTimes(1);
    expect(target.querySelectorAll(".set-entry")).toHaveLength(0);
    const hint = { videoId: track.providerId, chapters: [
      { id: chapter.id, title: chapter.title, startTime: 30, endTime: 90 },
    ] };
    const playbackTrack = { ...track, provenance: { searchPlaybackChapters: hint } };
    expect(onInspectedChapters).toHaveBeenCalledWith(hint);

    badge.click();
    await vi.waitFor(() => expect(target.querySelectorAll(".set-entry")).toHaveLength(1));
    target.querySelector<HTMLButtonElement>(".set-entry-play")!.click();
    expect(onPlayChapter).toHaveBeenCalledWith(track, candidate, chapter);
    await vi.waitFor(() => expect(target.querySelectorAll(".set-entry")).toHaveLength(0));
    expect(enrichSource).toHaveBeenCalledTimes(1);
    expect(target.querySelector(".set-tracks-badge")?.textContent).toContain("1");

    target.querySelector<HTMLButtonElement>(".track-title")!.click();
    expect(onPlay.mock.calls[0]?.[0]).toEqual(playbackTrack);
    for (const [label, action] of [["Play next", onNext], ["Add to queue", onQueue]] as const) {
      target.querySelector<HTMLButtonElement>('[aria-label="Actions for Long set"]')!.click();
      await settle();
      Array.from(target.querySelectorAll<HTMLButtonElement>("button")).find(button => button.textContent?.trim() === label)!.click();
      await settle();
      expect(action).toHaveBeenCalledWith(playbackTrack);
    }
    expect(enrichSource).toHaveBeenCalledTimes(1);
  });

  it("does not advertise empty or unusable cached chapter lists", async () => {
    const candidate = (id: string, chapters: unknown[]) => ({
      id, provider: "soundcloud", url: `https://soundcloud.com/artist/${id}`, title: id,
      formats: [], permission: "unknown", confidence: "unknown", score: 0, reasons: [], official: false, chapters,
    });
    const emptyTrack = { id: "empty", provider: "soundcloud", providerId: "empty", sourceUrl: "https://soundcloud.com/artist/empty", artist: "Artist", title: "Empty chapters", favorite: false,
      provenance: { audioCandidate: candidate("empty", []) } };
    const invalidTrack = { id: "invalid", provider: "soundcloud", providerId: "invalid", sourceUrl: "https://soundcloud.com/artist/invalid", artist: "Artist", title: "Invalid chapters", favorite: false,
      provenance: { audioCandidate: candidate("invalid", [{ id: "bad", title: "No duration", startTime: 0, endTime: 0, confidence: "low" }]) } };
    const searchSource = vi.fn(async ({ sourceIds }: { sourceIds: string[] }) => ({ sourceId: sourceIds[0], complete: true, results: [
      { id: "empty", kind: "video", sourceId: "soundcloud", title: emptyTrack.title, url: emptyTrack.sourceUrl, track: emptyTrack },
      { id: "invalid", kind: "video", sourceId: "soundcloud", title: invalidTrack.title, url: invalidTrack.sourceUrl, track: invalidTrack },
    ] }));
    const target = render({ initialSources: ["soundcloud"], searchSource });
    await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "chapters"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();

    expect(target.querySelectorAll(".chapter-badge.available")).toHaveLength(0);
    expect(target.querySelectorAll(".chapter-details")).toHaveLength(0);
    expect(target.querySelectorAll(".chapter-badge")).toHaveLength(0);
    expect(target.textContent).not.toContain("Chapters unknown");
    expect(target.textContent).not.toContain("No chapters");
  });

  it("collapses provider groups accessibly while retaining pagination and excluding hidden results from continuation", async () => {
    groupedBySource();
    const mb = { id: "mb-track", provider: "musicbrainz", providerId: "mb-track", sourceUrl: "https://musicbrainz.test/recording/mb-track", title: "MB Song", artist: "Artist", favorite: false, provenance: {} };
    const discogs = { id: "discogs-track", provider: "discogs", providerId: "discogs-track", sourceUrl: "https://discogs.test/release/discogs-track", title: "Discogs Song", artist: "Artist", favorite: false, provenance: {} };
    const searchSource = vi.fn(async ({ sourceIds, cursor }: { sourceIds: string[]; cursor?: string | null }) => {
      if (sourceIds[0] === "musicbrainz") return cursor
        ? { sourceId: "musicbrainz", complete: true, results: [{ id: "mb-later", kind: "track", sourceId: "musicbrainz", title: "MB Later", track: { ...mb, id: "mb-later", title: "MB Later" } }] }
        : { sourceId: "musicbrainz", complete: false, nextCursor: "page-2", results: [{ id: "mb-row", kind: "track", sourceId: "musicbrainz", title: mb.title, track: mb }] };
      return { sourceId: "discogs", complete: true, results: [{ id: "discogs-row", kind: "track", sourceId: "discogs", title: discogs.title, track: discogs }] };
    });
    const onPlay = vi.fn(), onQueueTracks = vi.fn();
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(SearchPanel, { target, props: {
      initialSources: [],
      availableSources: [
        { id: "musicbrainz", name: "MusicBrainz", enabled: true, kinds: ["track"] },
        { id: "discogs", name: "Discogs", enabled: true, kinds: ["track"] },
      ], searchSource, onPlay, onQueueTracks,
    } as never });
    destroy = () => unmount(instance);
    const input = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    input.value = "song"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector<HTMLFormElement>(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    (await moreSwitch(target, "Play remaining loaded search results"))!.click(); await settle();
    const initialAutomation = instance.inspectAutomationSearchUi(0, 10) as { revision: string; total: number; rows: { occurrenceToken: string; sourceId: string }[] };
    expect(initialAutomation.total).toBe(2);
    expect(searchSource.mock.calls.map(([request]) => request.sourceIds[0])).toEqual(["musicbrainz", "discogs"]);
    expect(initialAutomation.rows.map(row => row.sourceId)).toEqual(["discogs", "musicbrainz"]);
    expect([...target.querySelectorAll<HTMLElement>(".source-subgroup")].map(group => group.getAttribute("aria-label")))
      .toEqual(["Discogs tracks", "MusicBrainz tracks"]);

    const mbGroup = subgroup(target, "MusicBrainz tracks");
    const toggle = mbGroup.querySelector<HTMLButtonElement>(".source-toggle")!;
    expect(toggle.tagName).toBe("BUTTON");
    expect(toggle.getAttribute("aria-controls")).toBeTruthy();
    toggle.focus();
    expect(document.activeElement).toBe(toggle);
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    toggle.click(); await settle();
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(instance.playAutomationSearchResult(initialAutomation.revision, initialAutomation.rows.find(row => row.sourceId === "musicbrainz")!.occurrenceToken, Number.MAX_SAFE_INTEGER)).toMatchObject({ status: "stale" });
    const collapsedAutomation = instance.inspectAutomationSearchUi(0, 10) as { revision: string; total: number; rows: { sourceId: string }[] };
    expect(collapsedAutomation.total).toBe(1);
    expect(collapsedAutomation.rows.map(row => row.sourceId)).toEqual(["discogs"]);
    expect(collapsedAutomation.revision).not.toBe(initialAutomation.revision);
    expect(mbGroup.querySelector<HTMLDivElement>("[id^='search-results-']")?.hidden).toBe(true);
    expect(mbGroup.querySelector(".result-row")?.textContent).toContain("MB Song");
    expect(mbGroup.querySelector<HTMLButtonElement>(".load-more")).not.toBeNull();

    (await queueResultsAction(target)).click();
    expect(onQueueTracks).toHaveBeenLastCalledWith([discogs], "append");

    const discogsGroup = subgroup(target, "Discogs tracks");
    discogsGroup.querySelector<HTMLButtonElement>(".icon-action.play")!.click(); await settle();
    expect(onPlay).toHaveBeenCalledWith(discogs, [discogs], 0);

    mbGroup.querySelector<HTMLButtonElement>(".load-more")!.click(); await settle();
    expect(searchSource).toHaveBeenCalledWith(expect.objectContaining({ sourceIds: ["musicbrainz"], cursor: "page-2" }));
    expect(mbGroup.querySelector<HTMLDivElement>("[id^='search-results-']")?.hidden).toBe(true);
    toggle.click(); await settle();
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(mbGroup.textContent).toContain("MB Song");
    expect(mbGroup.textContent).toContain("MB Later");
    const restoredAutomation = instance.inspectAutomationSearchUi(0, 10) as { total: number; rows: { sourceId: string }[] };
    expect(restoredAutomation.total).toBe(3);
    expect(restoredAutomation.rows.map(row => row.sourceId)).toEqual(["discogs", "musicbrainz", "musicbrainz"]);
  });
});

it("pages merged results through one sentinel and waits for each provider before rotating", async () => {
  let hit: (() => void) | undefined;
  vi.stubGlobal("IntersectionObserver", class {
    constructor(private callback: IntersectionObserverCallback) {}
    observe(node: Element) {
      if (node.matches(".search-tail")) hit = () => this.callback(
        [{ target: node, isIntersecting: true } as IntersectionObserverEntry], this as unknown as IntersectionObserver);
    }
    unobserve() {}
    disconnect() {}
  });
  try {
    const pending = deferred();
    const pages: string[] = [];
    const searchSource = async ({ sourceIds, cursor }: { sourceIds: string[]; cursor?: string }) => {
      const sourceId = sourceIds[0]!;
      if (cursor) {
        pages.push(sourceId);
        if (pages.length === 1) await pending.promise;
      }
      const id = sourceId + (cursor ?? "first");
      const track = { id, provider: sourceId, providerId: id, sourceUrl: "", title: id, artist: "Example", favorite: false, provenance: {} };
      return { sourceId, complete: true, nextCursor: cursor ? "second" : "first-page",
        results: [{ id, sourceId, kind: "track", title: id, track }] };
    };
    const ids = ["monochrome", "youtube"];
    const target = render({ initialSources: ids, searchSource,
      availableSources: ids.map(id => ({ id, name: id, enabled: true, kinds: ["track"] })) });
    await settle();
    expect(target.querySelector('[aria-label="Merged catalogs"]')?.getAttribute("aria-pressed")).toBe("true");
    await settle();
    const input = target.querySelector<HTMLInputElement>("[aria-label='Search music']")!;
    input.value = "example";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    await settle();
    expect(target.querySelectorAll(".search-content .search-tail")).toHaveLength(1);
    hit!();
    await settle();
    hit!();
    expect(pages).toHaveLength(1);
    pending.resolve(undefined);
    await settle();
    await settle();
    hit!();
    await settle();
    expect(new Set(pages)).toEqual(new Set(ids));
  } finally { vi.unstubAllGlobals(); }
});

/** Two pages of tracks and one album under "All", then "See all" of the tracks. */
async function seeAllTracks(props: Record<string, unknown> = {}, before: (target: HTMLElement) => Promise<void> | void = () => {}) {
  const row = (id: string) => ({ id, kind: "track", sourceId: "bandcamp", title: `Song ${id}`, url: "",
    track: { id, provider: "bandcamp", providerId: id, sourceUrl: "", artist: "Artist", title: `Song ${id}`, favorite: false } });
  const album = { id: "album", kind: "release", sourceId: "bandcamp", title: "Album", url: "https://example.org/album" };
  const first = ["1", "2", "3", "4", "5", "6"].map(row);
  const searchSource = vi.fn(async ({ query, cursor }: { query: string; cursor?: string | null }) => query !== "first words"
    ? { sourceId: "bandcamp", complete: true, results: [row("of another search")] }
    : cursor ? { sourceId: "bandcamp", complete: true, results: [row("only on page two")] }
    : { sourceId: "bandcamp", complete: false, nextCursor: "two", results: [...first, album] });
  const target = render({ query: "first words", initialSources: ["bandcamp"],
    availableSources: [{ id: "bandcamp", name: "Bandcamp", kinds: ["track", "release"] }], searchSource, ...props });
  await settle();
  if (!searchSource.mock.calls.length) target.querySelector<HTMLFormElement>(".search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  await settle(); await settle();
  await before(target);
  const calls = searchSource.mock.calls.length;
  target.querySelector<HTMLButtonElement>('.see-all-results[aria-label$="tracks"]')!.click();
  await settle(); await settle();
  expect(searchSource.mock.calls.length).toBeGreaterThan(calls);
  return { target, requests: searchSource.mock.calls.slice(calls).map(([request]) => request) };
}
const loadMore = async (target: HTMLElement) => { target.querySelector<HTMLButtonElement>(".catalog-coverage li button")!.click(); await settle(); };

it("keeps the rows that were already loaded when See all reads the first page again", async () => {
  const { target } = await seeAllTracks({ onQueueTracks: vi.fn() }, loadMore);
  expect(target.querySelector(".source-results")?.textContent).toContain("Song only on page two");
  expect(target.querySelectorAll(".source-results .compact-track")).toHaveLength(7);
});

it("queues no song a second time when See all reads the first page again", async () => {
  storage.set("burrata.discovery.auto-queue-search-results.v1", "true");
  const onQueueTracks = vi.fn();
  await seeAllTracks({ onQueueTracks }, loadMore);
  const queued = onQueueTracks.mock.calls.flatMap(([tracks]) => (tracks as { id: string }[]).map(track => track.id));
  expect([...queued].sort()).toEqual(["1", "2", "3", "4", "5", "6", "only on page two"]);
});

it("opens all results of the submitted search, not of words typed since", async () => {
  const { target, requests } = await seeAllTracks({}, async page => {
    const input = page.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "other words"; input.dispatchEvent(new Event("input", { bubbles: true })); await settle();
  });
  expect(requests.map(request => request.query)).toEqual(requests.map(() => "first words"));
  expect(target.querySelector(".source-results")?.textContent).not.toContain("of another search");
  expect(target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!.value).toBe("other words");
});

it("gives a source chosen in a wide page's search row no chip and no Reset; ⋯ brings up the source status", async () => {
  vi.spyOn(phone, "isPhone").mockReturnValue(false);
  const target = render({ query: "fixture", initialSources: undefined,
    availableSources: [{ id: "musicbrainz", name: "MusicBrainz", kinds: ["track"] }, { id: "youtube", name: "YouTube", kinds: ["track"] }],
    searchSource: async () => ({ complete: true, results: [{ id: "fixture-track", kind: "track", sourceId: "musicbrainz", title: "Fixture Track" }] }) });
  await settle();
  await chooseSources(target, ["musicbrainz"]);
  await settle();
  expect(target.querySelector(".search-active-filters")).toBeNull();
  const status = () => target.querySelector<HTMLDetailsElement>(".catalog-coverage")!;
  expect(status().classList.contains("no-failure")).toBe(true);
  target.querySelector<HTMLButtonElement>('[aria-label="More result actions"]')!.click();
  await settle();
  [...document.querySelectorAll<HTMLButtonElement>(".search-more-menu button")].find(button => button.textContent?.trim() === "Source status")!.click();
  await settle();
  expect(status().classList.contains("no-failure")).toBe(false);
  expect(status().open).toBe(true);
});

describe("artist links stored by the artist page", () => {
  const mb = "3905011f-ac59-4d50-9095-1545a9944de8", yt = "UC1W5uWrqB0AkQmiq5Lmc6FA";
  const ytUrl = `https://music.youtube.com/channel/${yt}`;
  const musicbrainz = { provider: "musicbrainz", id: mb }, youtube = { provider: "youtube-music", id: yt };
  function search(artistLinks: Record<string, unknown>, mbData: Record<string, unknown> = {}) {
    storage.set("burrata.discovery.search-scope.v2", JSON.stringify({ mode: "online", sourceId: "custom", sourceIds: ["youtube-music", "musicbrainz"], merged: true }));
    apiCall.mockResolvedValue({});
    return render({ initialSources: undefined, query: "Claudio Arrau", artistLinks,
      availableSources: [{ id: "youtube-music", name: "YouTube Music", kinds: ["artist"] }, { id: "musicbrainz", name: "MusicBrainz", kinds: ["artist"] }],
      searchSource: async ({ sourceIds }: { sourceIds: string[] }) => ({ complete: true, results: sourceIds[0] === "youtube-music"
        ? [{ id: yt, kind: "artist", sourceId: "youtube-music", title: "Claudio Arrau", url: ytUrl, data: { artist: youtube } }]
        : [{ id: mb, kind: "artist", sourceId: "musicbrainz", title: "Claudio Arrau", url: `https://musicbrainz.org/artist/${mb}`, data: { artist: musicbrainz, ...mbData } }] }) });
  }
  const cards = (target: HTMLElement) => target.querySelectorAll(".source-results article").length;
  const label = (target: HTMLElement) => target.querySelector(".possible-artist-label");
  const nothing = { links: [], unlinks: [], autoLinks: [] };

  it("merges a stored link at once, without asking anything online", async () => {
    const stored = vi.fn(async (artist: { provider: string }) => artist.provider === "musicbrainz"
      ? { ...nothing, autoLinks: [{ artist: youtube, evidence: { rule: "R1" } }] } : nothing);
    const match = vi.fn(async () => false);
    const target = search({ stored, match });
    await settle(); await settle();
    expect(cards(target)).toBe(1);
    expect(label(target)).toBeNull();
    expect(match).not.toHaveBeenCalled();
  });

  it("keeps unlinked artists apart even when MusicBrainz itself links them", async () => {
    const target = search({ stored: async (artist: { provider: string }) => artist.provider === "musicbrainz" ? { ...nothing, unlinks: [youtube] } : nothing,
      match: async () => false }, { identityLinks: [ytUrl] });
    await settle(); await settle();
    expect(cards(target)).toBe(2);
  });

  it("checks a possible pair once and merges a late proof without moving the first card", async () => {
    const proof = deferred<boolean>();
    const match = vi.fn((_anchor: unknown, _candidate: unknown, _signal: AbortSignal) => proof.promise);
    const target = search({ stored: async () => nothing, match });
    await settle(); await settle();
    expect(cards(target)).toBe(2);
    expect(match).toHaveBeenCalledTimes(1);
    expect(match.mock.calls[0]!.slice(0, 2)).toEqual([musicbrainz, youtube]);
    const first = target.querySelector(".source-results article")!;
    proof.resolve(true);
    await settle(); await settle();
    expect(cards(target)).toBe(1);
    expect(target.querySelector(".source-results article")).toBe(first);
    expect(match).toHaveBeenCalledTimes(1);
  });

  it("tells namesakes apart on a phone by their sources, and only them", async () => {
    vi.spyOn(phone, "isPhone").mockReturnValue(true);
    const target = search({ stored: async () => nothing, match: async () => false });
    await settle(); await settle();
    expect([...target.querySelectorAll(".source-results .phone-row-subtext")].map(node => node.textContent?.trim()).sort()).toEqual(["MusicBrainz", "YouTube Music"]);
  });

  it("leaves two artists who only share a name as two cards", async () => {
    const match = vi.fn(async () => false);
    const target = search({ stored: async () => nothing, match });
    await settle(); await settle();
    expect(cards(target)).toBe(2);
    expect(label(target)?.textContent).toContain("Possibly the same artist");
  });
});

describe("concert collections", () => {
  const collections = (query: string) => "rave tapes".includes(query.toLowerCase()) ? [{ id: "rave", name: "Rave Tapes", recordings: 765 }] : [];
  function search(query: string, artists: unknown[]) {
    const open = vi.fn();
    const target = render({ query, initialSources: ["musicbrainz"], matchingCollections: collections, onOpenConcertCollection: open,
      availableSources: [{ id: "musicbrainz", name: "MusicBrainz", kinds: ["artist"] }],
      searchSource: async () => ({ complete: true, results: artists }) });
    return { target, open };
  }

  it("is the last row of the artists, and opens the collection", async () => {
    const { target, open } = search("rave", [{ id: "a", kind: "artist", sourceId: "musicbrainz", title: "Rave On" }]);
    await settle(); await settle();
    const group = target.querySelector('[aria-label="Artists results"]')!;
    const row = group.querySelector(".collection-row")!;
    expect(row.textContent).toContain("Rave Tapes");
    expect(row.textContent).toContain("Collection · 765 recordings");
    expect(group.textContent!.indexOf("Rave Tapes")).toBeGreaterThan(group.textContent!.indexOf("Rave On"));
    row.querySelector<HTMLButtonElement>("button")!.click();
    expect(open).toHaveBeenCalledWith("rave", "Rave Tapes");
  });

  it("stands alone when no artist is found, and needs three letters", async () => {
    const { target } = search("rave", []);
    await settle(); await settle();
    expect(target.querySelector(".collection-row")).not.toBeNull();
    expect(target.textContent).not.toContain("No results from");
    destroy?.(); document.body.innerHTML = "";
    const short = search("ra", []);
    await settle(); await settle();
    expect(short.target.querySelector(".collection-row")).toBeNull();
  });
});
