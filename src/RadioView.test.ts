// @vitest-environment jsdom
// @ts-expect-error Use Svelte's browser runtime because Vitest otherwise picks its server export.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Use the browser store runtime with the Svelte test mount.
import { fromStore, writable } from "../node_modules/svelte/src/store/index-client.js";
import isrcNormalization from "../docs/fixtures/isrc-normalization.json";
beforeEach(() => {
  localStorage.removeItem("burrata.radio.directory-view.v1");
  globalThis.ResizeObserver = class {observe() {} unobserve() {} disconnect() {}} as unknown as typeof ResizeObserver;
  Object.defineProperty(HTMLDialogElement.prototype, "showModal", {configurable: true, value: function(this: HTMLDialogElement) {this.setAttribute("open", "");}});
});

const mocks = vi.hoisted(() => ({ call: vi.fn() }));
vi.mock("./lib/api", () => ({ call: mocks.call }));
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import { headerDock } from "./lib/header-dock.svelte";
import { commitRemoval, undoRemoval } from "./lib/undo-removal.svelte";
import RadioView from "./RadioView.svelte";
import { resetStationLogoCache } from "./lib/radio-station-art";
import { worldwideStationMaxAge } from "./lib/radio-browser-view";
import type { StationSearchState } from "./StationSearch.svelte";
import type { RadioStation, RadioTrackMetadata } from "./RadioView.svelte";

const stations: RadioStation[] = [
  { id: "main", name: "Main Mix", streamUrl: "https://stream.radioparadise.com/flac", sourceUrl: "https://radioparadise.com/listen/stream-links" },
  { id: "mellow", name: "Mellow Mix", streamUrl: "https://stream.radioparadise.com/mellow-flac", sourceUrl: "https://radioparadise.com/listen/stream-links" },
  { id: "rock", name: "Rock Mix", streamUrl: "https://stream.radioparadise.com/rock-flac", sourceUrl: "https://radioparadise.com/listen/stream-links" },
  { id: "global", name: "Global Mix", streamUrl: "https://stream.radioparadise.com/eclectic-flac", sourceUrl: "https://radioparadise.com/listen/stream-links" },
];
let cleanup: (() => void) | undefined;
afterEach(() => { cleanup?.(); cleanup = undefined; vi.useRealTimers(); resetStationLogoCache(); vi.clearAllMocks(); document.body.innerHTML = ""; });

describe("RadioView for a guest", () => {
  const found: RadioStation = { id: "rb:960e57c5-0601-11e8-ae97-52543be04c81", name: "Jazz Harbour", streamUrl: "https://radio.example/jazz", sourceUrl: "https://www.radio-browser.info/", country: "Canada", codec: "MP3", bitrateKbps: 192, faviconUrl: "http://radio.example/logo.png" };
  const nothing = { query: "", country: "", tag: "", found: null };
  const filterButton = () => document.querySelector<HTMLButtonElement>('[aria-label="Country and genre"]')!;
  const addCountry = (code: string) => {
    const select = document.querySelector<HTMLSelectElement>('select[aria-label="Station country filter"]')!;
    select.value = code;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  };
  const chip = (name: string) => [...document.querySelectorAll<HTMLButtonElement>(".filter-panel button")].find(button => button.textContent?.trim() === name)!;
  const showResults = () => chip("Show results").click();
  // The region is one of the window's choices; it narrows what is loaded.
  const chooseRegion = async (name: string) => {
    filterButton().click();
    await settle();
    const select = document.querySelector<HTMLSelectElement>('select[aria-label="Region in station results"]')!;
    select.value = name;
    select.dispatchEvent(new Event("change", { bubbles: true }));
    await settle();
    showResults();
  };
  const settle = async () => { for (let i = 0; i < 10; i++) await Promise.resolve(); await tick(); };
  const show = async (props: Record<string, unknown>) => {
    const instance = mount(RadioView, { target: document.body, props: { onPlayStation: vi.fn(), onArtist: vi.fn(), savedStations: [], ...props } as never });
    cleanup = () => { void unmount(instance); };
    await settle();
    return instance;
  };

  it("loads one worldwide collection with optional filters and reuses it on return", async () => {
    // The list view: the map has every located station and needs no sample.
    localStorage.setItem("burrata.radio.directory-view.v1", "list");
    const canvas = vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
    const north = { ...found, faviconUrl: null, location: { latitude: 45, longitude: -74 } };
    const south = { ...found, id: "rb:560e57c5-0601-11e8-ae97-52543be04c81", name: "Cape Radio",
      faviconUrl: "https://radio.example/cover", location: { latitude: -34, longitude: 18 } };
    const fallback = { ...found, id: "filtered", name: "Filter match" };
    const onSearch = vi.fn(), onOpen = vi.fn(), resolveLogo = vi.fn().mockResolvedValue(null);
    let finishBrowse!: (stations: RadioStation[]) => void;
    mocks.call.mockImplementationOnce(() => new Promise<RadioStation[]>(resolve => { finishBrowse = resolve; })).mockResolvedValueOnce([fallback]);
    const directory = { search: nothing, onSearch, onOpen, resolveLogo, canSearch: true, browseAllowed: true };
    const switchView = async (name: string) => {
      [...document.querySelectorAll<HTMLButtonElement>('[aria-label="Station directory view"] button')]
        .find(button => button.textContent === name)!.click();
      await settle();
    };
    try {
      await show({ directory });
      expect(mocks.call.mock.calls).toEqual([["search_radio_stations", { query: "", browse: true }]]);
      finishBrowse([north, { ...found, id: "missing-coordinates" }, south, north]);
      await settle();
      expect(onSearch.mock.lastCall?.[0]).toMatchObject({ found: [north, south], resultFromWorldwide: true });
      expect(document.querySelector('[aria-label="Radio stations"]')?.textContent).toContain("Cape Radio");
      expect(document.querySelector(".station-result-logo img")).toBeNull();
      expect(resolveLogo).not.toHaveBeenCalled();
      expect(mocks.call).toHaveBeenCalledTimes(1);

      const query = document.querySelector<HTMLInputElement>('[aria-label="Search internet radio"]')!;
      query.value = "alt";
      query.dispatchEvent(new Event("input", { bubbles: true }));
      await settle();
      document.querySelector<HTMLFormElement>(".station-search")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
      await settle();
      expect(mocks.call).toHaveBeenLastCalledWith("search_radio_stations", { query: "alt", country: null, tag: null, limit: 20 });
      expect(document.querySelector('[aria-label="Radio stations"]')?.textContent).toContain("Filter match");
      expect(resolveLogo).toHaveBeenCalledWith("filtered");
      [...document.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent === "Clear filters")!.click();
      await settle();
      const restored = onSearch.mock.lastCall?.[0] as StationSearchState;
      expect(restored).toMatchObject({ query: "", country: "", tag: "", found: [north, south], resultFromWorldwide: true });
      await cleanup?.();
      await show({ directory: { ...directory, search: restored } });
      expect(document.querySelector('[aria-label="Radio stations"]')?.textContent).toContain("Cape Radio");
      expect(mocks.call).toHaveBeenCalledTimes(2);
    } finally { canvas.mockRestore(); }
  });

  it("shows every located station on the map without a country or genre", async () => {
    // A drawing surface that accepts everything: the list takes the map's size from its drawing.
    const surface: unknown = new Proxy({}, { get: () => () => surface, set: () => true });
    const canvas = vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(surface as never);
    const style = vi.spyOn(window, "getComputedStyle").mockReturnValue({ color: "", getPropertyValue: () => "" } as never);
    const ids = ["960e57c5-0601-11e8-ae97-52543be04c81", "560e57c5-0601-11e8-ae97-52543be04c81"];
    mocks.call.mockResolvedValue({ fetchedAt: 1, ids: ids.join(""), names: "<b>North</b>\nSouth",
      countries: "CA  ", points: [45000, -74000, -34000, 18000] });
    try {
      await show({ directory: { search: nothing, onSearch: vi.fn(), onOpen: vi.fn(), browseAllowed: true } });
      await import("./WorldStationMap.svelte");
      await settle();
      expect(mocks.call.mock.calls).toEqual([["search_radio_stations", { query: "", world: true }]]);
      expect(document.querySelector(".world-map h2")).not.toBeNull();
      await new Promise(resolve => setTimeout(resolve, 200));
      // Names are strangers' text: shown as they are, never as markup.
      expect(document.querySelector(".world-map strong")?.textContent?.trim()).toBe("<b>North</b>");
      expect(document.querySelector(".world-map b")).toBeNull();
    } finally { canvas.mockRestore(); style.mockRestore(); }
  });

  it("shows an outage and distinguishes an empty retry", async () => {
    // The list view: the map has every located station and needs no sample.
    localStorage.setItem("burrata.radio.directory-view.v1", "list");
    const canvas = vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
    const onSearch = vi.fn();
    mocks.call.mockRejectedValueOnce(new Error("Synthetic directory outage")).mockResolvedValueOnce([]);
    try {
      await show({ directory: { search: nothing, onSearch, onOpen: vi.fn(), browseAllowed: true } });
      const map = document.querySelector(".station-search-results")!;
      expect(map.querySelector('[role="alert"]')?.textContent).toContain("Could not load worldwide stations");
      expect(onSearch).not.toHaveBeenCalled();
      [...map.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent === "Retry worldwide stations")!.click();
      await settle();
      expect(map.querySelector('[role="alert"]')).toBeNull();
      expect(map.textContent).toContain("No stations with map locations");
      expect(onSearch).toHaveBeenCalledWith(expect.objectContaining({ resultFromWorldwide: true, found: [] }));
      expect(mocks.call.mock.calls).toEqual([
        ["search_radio_stations", { query: "", browse: true }],
        ["search_radio_stations", { query: "", browse: true }],
      ]);
    } finally { canvas.mockRestore(); }
  });

  it("requests no worldwide stations in favorites or with discovery disabled and ignores an old guest session", async () => {
    // The list view: the map has every located station and needs no sample.
    localStorage.setItem("burrata.radio.directory-view.v1", "list");
    localStorage.setItem("burrata.radio.directory-view.v1", "list");
    const state = writable({ allowed: false, favorites: true, session: {} }), current = fromStore(state);
    const onSearch = vi.fn();
    const rows = [{ ...found, location: { latitude: 1, longitude: 1 } }];
    let finishOld!: (stations: RadioStation[]) => void;
    mocks.call.mockImplementationOnce(() => new Promise<RadioStation[]>(resolve => { finishOld = resolve; })).mockResolvedValueOnce([]);
    await show({ directory: { search: nothing, onSearch, onOpen: vi.fn(),
      get canSearch() { return current.current.allowed; },
      get browseAllowed() { return current.current.allowed; },
      get session() { return current.current.session; },
      favorites: { stations: [], get show() { return current.current.favorites; }, onShow: vi.fn(), onToggle: vi.fn() },
    } });
    state.update((value: { allowed: boolean; favorites: boolean; session: object }) => ({ ...value, allowed: true }));
    await settle();
    expect(mocks.call).not.toHaveBeenCalled();
    state.update((value: { allowed: boolean; favorites: boolean; session: object }) => ({ ...value, favorites: false, allowed: false }));
    await settle();
    expect(mocks.call).not.toHaveBeenCalled();
    state.update((value: { allowed: boolean; favorites: boolean; session: object }) => ({ ...value, allowed: true }));
    await settle();
    expect(mocks.call).toHaveBeenCalledTimes(1);
    state.update((value: { allowed: boolean; favorites: boolean; session: object }) => ({ ...value, session: {} }));
    await settle();
    finishOld(rows);
    await settle();
    expect(mocks.call).toHaveBeenCalledTimes(2);
    expect(onSearch).toHaveBeenCalledOnce();
    expect(onSearch).toHaveBeenLastCalledWith(expect.objectContaining({ found: [] }));
    expect(document.body.textContent).not.toContain(found.name);
  });

  it("ignores a late worldwide response after the filters change and refreshes expired results on a later visit", async () => {
    // The list view: the map has every located station and needs no sample.
    localStorage.setItem("burrata.radio.directory-view.v1", "list");
    localStorage.setItem("burrata.radio.directory-view.v1", "list");
    const rows = [{ ...found, location: { latitude: 1, longitude: 1 } }];
    let finishOld!: (stations: RadioStation[]) => void;
    mocks.call.mockImplementationOnce(() => new Promise<RadioStation[]>(resolve => { finishOld = resolve; })).mockResolvedValueOnce([]);
    const onSearch = vi.fn();
    const directory = { search: nothing, onSearch, onOpen: vi.fn(), browseAllowed: true };
    await show({ directory });
    const query = document.querySelector<HTMLInputElement>('[aria-label="Search internet radio"]')!;
    query.value = "blues";
    query.dispatchEvent(new Event("input", { bubbles: true }));
    finishOld(rows);
    await settle();
    expect(onSearch).not.toHaveBeenCalled();
    expect(document.body.textContent).not.toContain(found.name);
    await cleanup?.();
    await show({ directory: { ...directory, search: { ...nothing, found: rows, resultFromWorldwide: true,
      worldwide: { found: rows, loadedAt: Date.now() - worldwideStationMaxAge } } } });
    expect(mocks.call).toHaveBeenCalledTimes(2);
    expect(onSearch).toHaveBeenCalledWith(expect.objectContaining({ found: [] }));
  });

  it("appends worldwide rows on scroll and through the accessible fallback without fetching again", async () => {
    // The list view: the map has every located station and needs no sample.
    localStorage.setItem("burrata.radio.directory-view.v1", "list");
    localStorage.setItem("burrata.radio.directory-view.v1", "list");
    let intersect!: () => void;
    vi.stubGlobal("IntersectionObserver", class {
      constructor(callback: IntersectionObserverCallback) {
        intersect = () => callback([{ isIntersecting: true } as IntersectionObserverEntry], this as unknown as IntersectionObserver);
      }
      observe() {}
      disconnect() {}
    });
    const rows = Array.from({ length: 155 }, (_, index) => ({ ...found,
      id: `rb:960e57c5-0601-11e8-ae97-${String(index).padStart(12, "0")}`,
      name: `Fixture station ${index + 1}`, location: { latitude: index - 75, longitude: 0 },
    }));
    const onSearch = vi.fn(), onDraft = vi.fn(), resolveLogo = vi.fn().mockResolvedValue(null);
    mocks.call.mockResolvedValueOnce(rows);
    try {
      await show({ directory: { search: nothing, onSearch, onDraft, onOpen: vi.fn(), resolveLogo, browseAllowed: true } });
      const stations = () => document.querySelectorAll('[aria-label="Radio stations"] li').length;
      expect(document.querySelector(".station-results-heading h2")?.textContent).toBe("150 stations");
      expect(stations()).toBe(24);
      intersect();
      await settle();
      expect(stations()).toBe(48);
      const next = () => [...document.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent === "Show more stations");
      next()!.click();
      await settle();
      expect(stations()).toBe(72);
      expect(onDraft).toHaveBeenLastCalledWith(expect.objectContaining({ visibleStations: 72 }));
      expect(mocks.call).toHaveBeenCalledOnce();
      expect(resolveLogo).not.toHaveBeenCalled();
    } finally { vi.unstubAllGlobals(); }
  });

  it("searches the directory and recovers a missing station logo", async () => {
    mocks.call.mockImplementation(async (command: string) => {
      if (command === "search_radio_stations") return [found];
      throw new Error(`Unexpected command ${command}`);
    });
    const onSearch = vi.fn(), onOpen = vi.fn(), onPlayStation = vi.fn();
    await show({ onPlayStation, directory: { search: nothing, onSearch, onOpen } });
    expect(document.querySelector('[aria-label="Station directory view"] button[aria-pressed="true"]')?.textContent).toBe("Map");
    const input = document.querySelector<HTMLInputElement>('[aria-label="Search internet radio"]')!;
    input.value = "jazz";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    await tick();
    document.querySelector<HTMLFormElement>(".station-search")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    expect(onSearch).toHaveBeenCalledWith({ query: "jazz", country: "", tag: "", mapOpen: true, found: [found] });
    expect(document.querySelector('[aria-label="Radio stations"]')?.textContent).toContain("Jazz Harbour");
    expect(document.querySelector('[aria-label^="Remove"]')).toBeNull();
    document.querySelector<HTMLButtonElement>('[aria-label="Radio stations"] .station-card :is(.ec-title, .phone-row-main)')!.click();
    expect(onOpen).toHaveBeenCalledWith(found);
    expect(onPlayStation).not.toHaveBeenCalled();
    document.querySelector<HTMLButtonElement>('[aria-label="Play Jazz Harbour"]')!.click();
    expect(onPlayStation).toHaveBeenCalledWith(found);
    expect(mocks.call.mock.calls.map(([command]) => command)).toEqual(["search_radio_stations","resolve_radio_station_artwork"]);
  });

  it("keeps radio results with their submitted filters through edits and restoration", async () => {
    const onSearch = vi.fn(), onDraft = vi.fn(), onOpen = vi.fn();
    let finishSearch!: (rows: RadioStation[]) => void;
    mocks.call.mockImplementationOnce(() => new Promise<RadioStation[]>(resolve => { finishSearch = resolve; }));
    const directory = { search: { ...nothing, country: "CA", found: [found] }, onSearch, onDraft, onOpen,
      resolveLogo: vi.fn().mockResolvedValue(null) };
    await show({ directory });
    const type = (value: string) => {
      const input = document.querySelector<HTMLInputElement>('[aria-label="Search internet radio"]')!;
      input.value = value;
      input.dispatchEvent(new Event("input", { bubbles: true }));
    };
    const submit = () => document.querySelector<HTMLFormElement>(".station-search")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    type("harbour");
    await settle();
    // The last answer stays on screen until a new one arrives.
    expect(document.body.textContent).toContain("Jazz Harbour");
    expect(onDraft).toHaveBeenLastCalledWith({
      query: "harbour", country: "CA", tag: "", mapOpen: true, resultFilters: { query: "", country: "CA", tag: "" },
    });
    submit();
    expect(mocks.call).toHaveBeenCalledWith("search_radio_stations", { query: "harbour", country: "CA", tag: null, limit: 20 });

    type("lake");
    type("harbour");
    finishSearch([{ ...found, name: "Old result" }]);
    await settle();
    expect(onSearch).not.toHaveBeenCalled();
    expect(document.body.textContent).not.toContain("Old result");
    expect(document.body.textContent).toContain("Jazz Harbour");

    type("lake");
    const restored = { ...onDraft.mock.lastCall![0], found: [found] };
    cleanup?.();
    await show({ directory: { ...directory, search: restored } });
    expect(document.querySelector<HTMLInputElement>('[aria-label="Search internet radio"]')!.value).toBe("lake");
    expect(document.body.textContent).toContain("Jazz Harbour");
  });

  it("searches several countries and genres only after Show results", async () => {
    localStorage.setItem("burrata.radio.directory-view.v1", "list");
    const onSearch = vi.fn();
    mocks.call.mockResolvedValue([found]);
    await show({ directory: { search: nothing, onSearch, onOpen: vi.fn(), resolveLogo: vi.fn().mockResolvedValue(null) } });
    filterButton().click();
    await settle();
    addCountry("CA");
    await settle();
    addCountry("FR");
    chip("Jazz").click();
    chip("Blues").click();
    chip("Match all").click();
    await settle();
    expect(mocks.call).not.toHaveBeenCalled();
    showResults();
    await settle();
    expect(mocks.call).toHaveBeenCalledExactlyOnceWith("search_radio_stations",
      { query: "", country: "CA,FR", tag: "Jazz,Blues", tagMatch: "all", limit: 50 });
    expect(onSearch).toHaveBeenLastCalledWith(expect.objectContaining({ country: "CA,FR", tag: "Jazz,Blues", tagMatch: "all" }));
    // A guest's search combines no more than three lookups.
    filterButton().click();
    await settle();
    chip("Match any").click();
    await settle();
    expect(document.body.textContent).toContain("Choose fewer countries or genres.");
    expect(chip("Show results").disabled).toBe(true);
  });

  it("distinguishes a genuine empty radio search from an unavailable directory", async () => {
    mocks.call.mockResolvedValueOnce([]).mockRejectedValueOnce(new Error("Synthetic directory outage"));
    const onSearch = vi.fn();
    await show({ directory: { search: { ...nothing, query: "jazz" }, onSearch, onOpen: vi.fn() } });
    const form = document.querySelector<HTMLFormElement>(".station-search")!;
    const submit = () => form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    submit();
    await settle();
    expect(document.body.textContent).toContain("No matching stations.");
    expect(onSearch).toHaveBeenCalledOnce();

    submit();
    await settle();
    expect(document.querySelector('[role="alert"]')?.textContent).toContain("The station directory is unavailable.");
    expect(document.body.textContent).not.toContain("No matching stations.");
    expect(onSearch).toHaveBeenCalledOnce();
  });

  it("keeps map zoom reachable before the stations in a dense cluster", async () => {
    const canvas = vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
    const onDraft = vi.fn();
    try {
      const clustered = Array.from({ length: 20 }, (_, index) => ({
        ...found, id: `rb:550e8400-e29b-41d4-a716-${String(index).padStart(12, "0")}`, name: `Harbour ${index}`,
        location: { latitude: 44, longitude: -72 },
      }));
      await show({ directory: {
        search: { ...nothing, query: "Harbour", found: clustered, mapOpen: true },
        onOpen: vi.fn(), onSearch: vi.fn(), onDraft, resolveLogo: vi.fn().mockResolvedValue(null),
      } });
      await import("./RadioStationMap.svelte");
      await settle();
      document.querySelector<HTMLButtonElement>('[aria-label="20 stations near this location"]')!.click();
      await settle();
      const zoom = document.querySelector<HTMLButtonElement>('[aria-label="Zoom in"]')!;
      const selected = document.querySelector('[aria-label="Stations at selected location"]')!;
      expect(selected.querySelectorAll("li")).toHaveLength(20);
      expect(zoom.compareDocumentPosition(selected) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
      zoom.click();
      await settle();
      expect(onDraft).toHaveBeenLastCalledWith(expect.objectContaining({ mapView: expect.objectContaining({ zoom: 2 }) }));
      expect(document.querySelector('[aria-label="Reset view"]')).not.toBeNull();
    } finally { canvas.mockRestore(); }
  });

  it("turns the globe toward results on the far side without running another search", async () => {
    const canvas = vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
    const onDraft = vi.fn(), onSearch = vi.fn();
    try {
      const station = { ...found, name: "West Coast", location: { latitude: 49, longitude: -123 } };
      await show({ directory: {
        search: { ...nothing, query: "West Coast", found: [station], mapOpen: true },
        onOpen: vi.fn(), onSearch, onDraft, resolveLogo: vi.fn().mockResolvedValue(null),
      } });
      await import("./RadioStationMap.svelte");
      await settle();
      [...document.querySelectorAll<HTMLButtonElement>(".directory-views button")].find(button => button.textContent === "Globe")!.click();
      await settle();
      expect(onDraft).toHaveBeenLastCalledWith(expect.objectContaining({ mapProjection: "globe", mapView: expect.objectContaining({ zoom: 1 }) }));
      expect(document.querySelector('[aria-label="Select West Coast on map"]')).not.toBeNull();
      expect(onSearch).not.toHaveBeenCalled();
    } finally { canvas.mockRestore(); }
  });

  it("browses a country without a station name and narrows its results by reported region", async () => {
    const quebec = { ...found, location: { region: "Québec", latitude: 46.8, longitude: -71.2 } };
    const ontario = { ...found, id: "rb:158796ee-34db-4310-b9b0-d59cfb462135", name: "Lake City", location: { region: "Ontario" } };
    const resolveLogo = vi.fn().mockResolvedValue(null);
    const onSearch = vi.fn(), onOpen = vi.fn(), onPlayStation = vi.fn();
    mocks.call.mockResolvedValue([quebec, ontario]);
    await show({ onPlayStation, directory: { search: { ...nothing, mapOpen: false }, onSearch, onOpen, resolveLogo } });
    expect(document.querySelector('select[aria-label="Station country filter"] option[value="CA"]')?.textContent).toBe("Canada");
    filterButton().click();
    await settle();
    addCountry("CA");
    await settle();
    showResults();
    await settle();
    expect(mocks.call).toHaveBeenCalledWith("search_radio_stations", { query: "", country: "CA", tag: null, limit: 20 });
    expect(onSearch).toHaveBeenCalledWith({ query: "", country: "CA", tag: "", mapOpen: false, found: [quebec, ontario] });
    const cards = () => document.querySelector('[aria-label="Radio stations"]')?.textContent ?? "";
    expect(cards()).toContain("Jazz Harbour");
    expect(cards()).toContain("Lake City");
    expect(document.querySelector(".radio-station-map")).toBeNull();
    const canvas = vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
    try {
      [...document.querySelectorAll("button")].find(button => button.textContent === "Map")!.click();
      await import("./RadioStationMap.svelte");
      await settle();
      document.querySelector<HTMLButtonElement>('[aria-label="Select Jazz Harbour on map"]')!.click();
      await settle();
      document.querySelector<HTMLButtonElement>('[aria-label="Play Jazz Harbour from map"]')!.click();
      expect(onOpen).toHaveBeenCalledWith(quebec);
      expect(onPlayStation).toHaveBeenCalledWith(quebec);
    } finally { canvas.mockRestore(); }
    await chooseRegion("Ontario");
    await settle();
    expect(cards()).toContain("Lake City");
    expect(cards()).not.toContain("Jazz Harbour");
    expect(mocks.call).toHaveBeenCalledTimes(1);
  });

  it("fits changed regions after a hidden map and keeps deliberate zoom across projections", async () => {
    const canvas = vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
    const onDraft = vi.fn(), onSearch = vi.fn();
    const station = { ...found, name: "West Coast", location: { region: "West", latitude: 49, longitude: -123 } };
    const island = { ...found, id: "rb:158796ee-34db-4310-b9b0-d59cfb462136", name: "Island", location: { region: "East", latitude: -17, longitude: 179 } };
    try {
      await show({ directory: {
        search: { ...nothing, query: "Coast", found: [station, island], region: "West", mapOpen: false },
        onOpen: vi.fn(), onSearch, onDraft, resolveLogo: vi.fn().mockResolvedValue(null),
      } });
      const button = (name: string) => [...document.querySelectorAll("button")].find(row => row.textContent === name)!;
      button("Map").click();
      await import("./RadioStationMap.svelte");
      await settle();
      expect(document.querySelector('[aria-label="Select West Coast on map"]')).not.toBeNull();
      button("List").click();
      await settle();
      await chooseRegion("East");
      await settle();
      button("Map").click();
      await settle();
      expect(document.querySelector('[aria-label="Select Island on map"]')).not.toBeNull();
      button("Globe").click();
      await settle();
      expect(document.querySelector('[aria-label="Select Island on map"]')).not.toBeNull();
      document.querySelector<HTMLButtonElement>('[aria-label="Zoom out"]')!.click();
      await settle();
      button("Map").click();
      await settle();
      expect(onDraft).toHaveBeenLastCalledWith(expect.objectContaining({ manualMapView: true, mapView: expect.objectContaining({ zoom: 2 }) }));
      expect(onSearch).not.toHaveBeenCalled();
    } finally { canvas.mockRestore(); }
  });

  it("expands one square globe and restores focus and selection without searching", async () => {
    const canvas = vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
    try {
      const onDraft = vi.fn();
      const station = { ...found, location: { latitude: 0, longitude: 0 } };
      await show({ directory: { search: { ...nothing, query: "Jazz", found: [station], mapOpen: true, mapProjection: "globe" },
        onOpen: vi.fn(), onSearch: vi.fn(), onDraft, resolveLogo: vi.fn().mockResolvedValue(null) } });
      await import("./RadioStationMap.svelte");
      await settle();
      const pin = () => document.querySelector<HTMLButtonElement>('[aria-label="Select Jazz Harbour on map"]');
      pin()!.click();
      await settle();
      expect(pin()?.getAttribute("aria-pressed")).toBe("true");
      const expand = document.querySelector<HTMLButtonElement>('[aria-label="Expand station globe"]')!;
      expand.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true }));
      expand.click();
      await settle();
      const dialog = document.querySelector<HTMLDialogElement>(".expanded-station-map")!;
      expect(dialog.open).toBe(true);
      expect(document.activeElement).toBe(dialog.querySelector(".restore-station-map"));
      expect(document.querySelectorAll(".radio-station-map canvas")).toHaveLength(1);
      expect(dialog.querySelector("canvas")?.width).toBe(dialog.querySelector("canvas")?.height);
      expect(pin()?.getAttribute("aria-pressed")).toBe("true");
      dialog.dispatchEvent(new Event("cancel", { cancelable: true }));
      await settle();
      expect(document.querySelector(".expanded-station-map")).toBeNull();
      expect(document.activeElement).toBe(expand);
      expect(pin()?.getAttribute("aria-pressed")).toBe("true");
      expect(onDraft).toHaveBeenLastCalledWith(expect.objectContaining({ selectedResultId: station.id }));
      expect(mocks.call).not.toHaveBeenCalled();
    } finally { canvas.mockRestore(); }
  });

  it("keeps the sorted results, including unlocated stations, available in the expanded map", async () => {
    const canvas = vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
    const station = { ...found, location: { latitude: 0, longitude: 0 } };
    const unlocated = { ...found, id: "rb:158796ee-34db-4310-b9b0-d59cfb462136", name: "Dawn" };
    const onOpen = vi.fn(), onSearch = vi.fn();
    try {
      await show({ directory: { search: { ...nothing, query: "Jazz", sort: "name", found: [station, unlocated], mapOpen: true },
        onOpen, onSearch, resolveLogo: vi.fn().mockResolvedValue(null) } });
      await import("./RadioStationMap.svelte");
      await settle();
      expect(document.querySelector(".map-stations")).toBeNull();
      document.querySelector<HTMLButtonElement>(".expand-station-map")!.click();
      await settle();
      const names = () => [...document.querySelectorAll(".expanded-station-map .open-station strong")].map(el => el.textContent);
      expect(names()).toEqual(["Dawn", "Jazz Harbour"]);
      document.querySelector<HTMLButtonElement>('[aria-label="Select Jazz Harbour on map"]')!.click();
      await settle();
      expect(names()).toEqual(["Jazz Harbour"]);
      const showAll = document.querySelector<HTMLButtonElement>(".expanded-station-map .map-results-heading button")!;
      expect(showAll.textContent).toBe("Show all stations");
      showAll.click();
      await settle();
      expect(names()).toEqual(["Dawn", "Jazz Harbour"]);
      expect(document.activeElement).toBe(document.querySelector(".expanded-station-map .map-stations"));
      document.querySelector<HTMLButtonElement>(".expanded-station-map .open-station")!.click();
      await settle();
      expect(onOpen).toHaveBeenCalledWith(expect.objectContaining({ id: unlocated.id }));
      expect(document.querySelector(".expanded-station-map")).toBeNull();
      expect(onSearch).not.toHaveBeenCalled();
      expect(mocks.call).not.toHaveBeenCalled();
    } finally { canvas.mockRestore(); }
  });

  it("remembers only the explicit view and accepts suggested or custom genres", async () => {
    const canvas = vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
    try {
      const directory = { search: nothing, onOpen: vi.fn(), onSearch: vi.fn() };
      await show({ directory });
      const view = (name: string) => [...document.querySelectorAll<HTMLButtonElement>(".directory-views button")].find(row => row.textContent === name)!;
      expect(view("Map").getAttribute("aria-pressed")).toBe("true");
      view("Globe").click();
      await settle();
      view("List").click();
      await settle();
      expect(localStorage.getItem("burrata.radio.directory-view.v1")).toBe("list");
      cleanup?.();
      await show({ directory });
      expect(view("List").getAttribute("aria-pressed")).toBe("true");
      expect(document.querySelector(".radio-station-map")).toBeNull();
      filterButton().click();
      await settle();
      chip("Jazz").click();
      const genre = document.querySelector<HTMLInputElement>('input[aria-label="Station genre filter"]')!;
      genre.value = "Custom local groove";
      genre.dispatchEvent(new Event("input", { bubbles: true }));
      await settle();
      chip("Add").click();
      await settle();
      expect(mocks.call).not.toHaveBeenCalled();
      mocks.call.mockResolvedValue([]);
      showResults();
      await settle();
      expect(mocks.call).toHaveBeenCalledExactlyOnceWith("search_radio_stations", { query: "", country: null, tag: "Jazz,Custom local groove", limit: 50 });
      cleanup?.();
      await show({ directory: { ...directory, search: { ...nothing, mapOpen: true } } });
      expect(view("Map").getAttribute("aria-pressed")).toBe("true");
      expect(localStorage.getItem("burrata.radio.directory-view.v1")).toBe("list");
    } finally { canvas.mockRestore(); }
  });

  it("sorts loaded guest directory rows without changing the map, selection or provider request", async () => {
    const canvas = vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
    try {
      const onDraft = vi.fn();
      const rows = [
        { ...found, name: "Echo", location: { latitude: 0, longitude: -80 } },
        { ...found, id: "b", name: "Zulu", votes: 7, location: { latitude: 0, longitude: 0 } },
        { ...found, id: "c", name: "Alpha", votes: 7 },
        { ...found, id: "d", name: "Bravo", votes: 0 },
        { ...found, id: "e", name: "Delta", votes: -1 },
      ];
      const directory = { search: { ...nothing, query: "Radio", found: rows, mapOpen: true },
        onOpen: vi.fn(), onSearch: vi.fn(), onDraft, resolveLogo: vi.fn().mockResolvedValue(null) };
      await show({ directory });
      await import("./RadioStationMap.svelte");
      await settle();
      const names = () => [...document.querySelectorAll(".station-result-copy strong")].map(row => row.textContent);
      const pins = () => [...document.querySelectorAll(".map-pin")].map(pin => pin.getAttribute("aria-label"));
      const order = () => document.querySelector<HTMLButtonElement>('.sort-menu-button[aria-label^="Sort loaded stations"]')!;
      const setOrder = async (sort: string) => {
        order().click();
        await settle();
        expect(order().getAttribute("aria-expanded")).toBe("true");
        document.querySelector<HTMLButtonElement>(`[data-sort="${sort}"]`)!.click();
        await settle();
        expect(order().getAttribute("aria-expanded")).toBe("false");
      };
      expect(names()).toEqual(["Echo", "Zulu", "Alpha", "Bravo", "Delta"]);
      document.querySelector<HTMLButtonElement>('[aria-label="Select Zulu on map"]')!.click();
      await settle();
      const originalPins = pins();
      await setOrder("popular");
      expect(names()).toEqual(["Zulu", "Alpha", "Bravo", "Echo", "Delta"]);
      expect(document.querySelector('[aria-label="Bravo"]')?.textContent).toContain("0 votes");
      expect(document.querySelector('[aria-label="Delta"]')?.textContent).not.toContain("votes");
      expect(pins()).toEqual(originalPins);
      expect(document.querySelector('[aria-label="Zulu"]')?.getAttribute("aria-current")).toBe("true");
      await setOrder("name");
      expect(names()).toEqual(["Alpha", "Bravo", "Delta", "Echo", "Zulu"]);
      const restored = { ...onDraft.mock.lastCall![0], found: rows };
      cleanup?.();
      await show({ directory: { ...directory, search: restored } });
      expect(order().textContent?.trim()).toBe("A–Z");
      expect(document.querySelector('[aria-label="Zulu"]')?.getAttribute("aria-current")).toBe("true");
      await setOrder("match");
      expect(names()).toEqual(["Echo", "Zulu", "Alpha", "Bravo", "Delta"]);
      expect(mocks.call).not.toHaveBeenCalled();
    } finally { canvas.mockRestore(); }
  });

  it("restores an open globe without focusing or scrolling it and retains results without coordinates", async () => {
    const canvas = vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
    try {
      const onDraft = vi.fn();
      const instance = await show({ directory: {
        search: { ...nothing, query: "jazz", found: [found], mapOpen: true, mapProjection: "globe" },
        onOpen: vi.fn(), onSearch: vi.fn(), onDraft, resolveLogo: vi.fn().mockResolvedValue(null),
      } });
      await import("./RadioStationMap.svelte");
      await settle();

      const page = document.querySelector<HTMLElement>(".radio-page")!;
      const state = instance.captureDiscoveryNavigation();
      instance.restoreDiscoveryNavigation({ ...state, scrollTop: 84 });
      await settle();
      expect(page.scrollTop).toBe(84);
      expect(document.activeElement).toBe(document.body);
      expect(document.querySelector(".place-map.globe")).not.toBeNull();
      expect(document.querySelector(".map-pin, [aria-label='Region in station results']")).toBeNull();
      expect(document.querySelector(".radio-station-map")?.textContent).toContain("These stations have not reported map locations.");
      expect(document.querySelector(".station-search-results")?.textContent).toContain("Jazz Harbour");
      expect(onDraft).not.toHaveBeenCalled();
    } finally { canvas.mockRestore(); }
  });

  it("shows the song announced by the playing station without guest recognition", async () => {
    await show({ savedStations: [found], selectedStationId: found.id, playingStationId: found.id,
      currentStationMetadata: { stationId: found.id, artist: "The Trio", title: "Harbour Lights", metadataConfidence: "station-reported metadata" },
      directory: { search: nothing, onOpen: vi.fn(), onSearch: vi.fn() } });
    expect(document.querySelector(".radio-track-card")?.textContent).toContain("Harbour Lights");
    expect(document.querySelector(".identify-button, .history")).toBeNull();
  });

  it("opens a saved station and exposes the favorite toggle on its page", async () => {
    const station = { ...found, faviconUrl: null, streamUrl: "", sourceUrl: "" };
    const onOpen = vi.fn(), onToggle = vi.fn();
    const directory = {
      search: nothing, onOpen, onSearch: vi.fn(), resolveLogo: vi.fn().mockResolvedValue(null),
      favorites: { stations: [station], show: true, onShow: vi.fn(), onToggle },
    };
    const route = writable(""), current = fromStore(route);
    const instance = mount(RadioView, { target: document.body, props: {
      onPlayStation: vi.fn(), onArtist: vi.fn(), savedStations: [station], directory,
      get selectedStationId() { return current.current; },
    } });
    cleanup = () => { void unmount(instance); };
    await settle();
    expect(document.querySelector(".station-search")).toBeNull();
    document.querySelector<HTMLButtonElement>('[aria-label="Radio stations"] .station-card :is(.ec-title, .phone-row-main)')!.click();
    expect(onOpen).toHaveBeenCalledWith(station);
    route.set(station.id);
    await settle();
    const favorite = document.querySelector<HTMLButtonElement>('[aria-label="Remove Jazz Harbour from saved stations"]')!;
    expect(favorite.getAttribute("aria-pressed")).toBe("true");
    favorite.click();
    expect(onToggle).toHaveBeenCalledWith(station);
    expect(mocks.call).not.toHaveBeenCalled();
  });

  it("replaces a broken guest song cover with the station logo and clears it on song and station changes", async () => {
    const station = { ...found, faviconUrl: null };
    const other = { ...station, id: "shared:main", name: "Other Station", faviconUrl: "https://images.example/other.png" };
    const logo = "data:image/png;base64,AA";
    let finishLogo!: (value: string) => void;
    const waiting = new Promise<string>(resolve => { finishLogo = resolve; });
    const state = writable({ station, title: "First Song", artworkUrl: "https://images.example/first.png" });
    const current = fromStore(state);
    const instance = mount(RadioView, { target: document.body, props: {
      onPlayStation: vi.fn(), onArtist: vi.fn(), savedStations: [station, other],
      get selectedStationId() { return current.current.station.id; },
      get playingStationId() { return current.current.station.id; },
      get currentStationMetadata() {
        const row = current.current;
        return { stationId: row.station.id, title: row.title, artist: "Artist", sourceUrl: "", artworkUrl: row.artworkUrl, metadataConfidence: "station-reported" };
      },
      directory: { search: nothing, onOpen: vi.fn(), onSearch: vi.fn(),
        resolveLogo: (id: string) => id === station.id ? Promise.resolve(logo) : waiting },
    } });
    cleanup = () => { void unmount(instance); };
    await settle();
    const cover = () => document.querySelector<HTMLImageElement>(".radio-track-card img");
    expect(cover()?.getAttribute("src")).toBe("https://images.example/first.png");
    cover()!.dispatchEvent(new Event("error"));
    await settle();
    expect(cover()?.getAttribute("src")).toBe(logo);
    state.set({ station, title: "Second Song", artworkUrl: "https://images.example/second.png" });
    await settle();
    expect(cover()?.getAttribute("src")).toBe("https://images.example/second.png");
    state.set({ station: other, title: "Another Station Song", artworkUrl: "" });
    await settle();
    expect(cover()?.getAttribute("src")).toBe(other.faviconUrl);
    document.querySelector<HTMLImageElement>(".station-favicon")!.dispatchEvent(new Event("error"));
    await settle();
    state.set({ station, title: "Third Song", artworkUrl: "https://images.example/third.png" });
    await settle();
    finishLogo("data:image/png;base64,BB");
    await settle();
    expect(cover()?.getAttribute("src")).toBe("https://images.example/third.png");
    expect(document.querySelector(".station-favicon")?.getAttribute("src")).toBe(logo);
    expect(document.querySelector(".radio-track-card")?.textContent).not.toContain("Another Station Song");
  });

  it("shows shared stations without directory search or station editing", async () => {
    const station = {...found,id:"shared:main",streamUrl:"",sourceUrl:""};
    const onPlayStation=vi.fn();
    await show({savedStations:[station],onPlayStation,directory:{canSearch:false,search:nothing,onSearch:vi.fn(),onOpen:vi.fn()}});
    expect(document.querySelector(".station-search, .station-map-panel")).toBeNull();
    expect(document.querySelector('[aria-label^="Remove"]')).toBeNull();
    document.querySelector<HTMLButtonElement>('[aria-label="Play Jazz Harbour"]')!.click();
    expect(onPlayStation).toHaveBeenCalledWith(station);
  });

  it.each(["ready", "failed"] as const)("keeps public directory search visible when the shared list is %s", async status => {
    const retry = vi.fn();
    await show({ directory: { canSearch: true, search: nothing, onSearch: vi.fn(), onOpen: vi.fn(), shared: { status, retry } } });
    expect(document.querySelector('[aria-label="Search internet radio"]')).not.toBeNull();
    if (status === "failed") {
      expect(document.body.textContent).toContain("Could not load shared stations.");
      expect(document.body.textContent).not.toContain("No stations are shared.");
      document.querySelector<HTMLButtonElement>('.page-error-retry')!.click();
      expect(retry).toHaveBeenCalledOnce();
    } else {
      expect(document.body.textContent).toContain("No stations are shared.");
    }
  });

  it("shows a playing station without the host's history, recognition, playlists or edits, and asks for none", async () => {
    vi.useFakeTimers();
    mocks.call.mockRejectedValue(new Error("not for a guest"));
    const onPausePlayback = vi.fn();
    await show({ savedStations: [found], selectedStationId: found.id, playingStationId: found.id, onPausePlayback, onOpenHistory: vi.fn(),
      onIdentifyPlayingStation: vi.fn(), directory: { search: { ...nothing, query: "jazz", found: [found] }, onSearch: vi.fn(), onOpen: vi.fn() } });
    await vi.advanceTimersByTimeAsync(120_000);
    expect(new Set(mocks.call.mock.calls.map(([tool]) => tool))).toEqual(new Set(["resolve_radio_station_artwork"]));
    expect(document.querySelector("h1")?.textContent).toBe("Jazz Harbour");
    for (const absent of [".history", ".radio-playlist-capture", ".identify-button", ".edit-station-url", '[aria-label="Filter stations"]']) {
      expect(document.querySelector(absent), absent).toBeNull();
    }
    document.querySelector<HTMLButtonElement>('[aria-label="Pause Jazz Harbour"]')!.click();
    expect(onPausePlayback).toHaveBeenCalled();
  });

  it("gives a guest's station a menu with only what a guest may do", async () => {
    const play = vi.fn(), queue = vi.fn(), toggleSaved = vi.fn(), source = vi.fn();
    await show({ savedStations: [found], selectedStationId: found.id, stationActions: () => ({ play, queue, saved: false, toggleSaved, source }),
      directory: { search: { ...nothing, query: "jazz", found: [found] }, onSearch: vi.fn(), onOpen: vi.fn() } });
    document.querySelector<HTMLButtonElement>('.station-actions [aria-label="More actions for Jazz Harbour"]')!.click();
    await tick();
    const entries = [...document.querySelectorAll(".action-menu [data-action], .phone-sheet [data-action]")].map(item => item.getAttribute("data-action"));
    expect(entries.sort()).toEqual(["favorite", "play", "queue", "source"]);
  });
});

describe("RadioView", () => {
  it("has one Discover control beside the saved stations instead of a Saved/Discover toggle", async () => {
    mocks.call.mockResolvedValue(stations);
    const onShow = vi.fn();
    const instance = mount(RadioView, { target: document.body, props: {
      onPlayStation: vi.fn(), onArtist: vi.fn(), savedStations: stations, selectedStationId: "main",
      ownerDiscovery: { show: false, search: { query: "", country: "", tag: "", found: null },
        onDraft: vi.fn(), onSearch: vi.fn(), onShow, onRestore: vi.fn(), onOpen: vi.fn(), onSave: vi.fn() },
    } });
    cleanup = () => { void unmount(instance); };
    for (let i = 0; i < 10; i++) await Promise.resolve();
    await tick();
    expect(document.querySelector('[aria-label="Your stations and directory"]')).toBeNull();
    expect([...document.querySelectorAll("button")].filter(button => button.textContent?.trim() === "Saved stations")).toEqual([]);
    const discover = document.querySelectorAll<HTMLButtonElement>('[aria-label="Discover stations"]');
    expect(discover).toHaveLength(1);
    discover[0]!.click();
    expect(onShow).toHaveBeenCalledExactlyOnceWith(true);
  });

  it("loads worldwide stations only when the owner opens Discover stations", async () => {
    localStorage.setItem("burrata.radio.directory-view.v1", "list");
    const view = writable(false), current = fromStore(view);
    const found = [{ ...stations[0]!, id: "rb:960e57c5-0601-11e8-ae97-52543be04c81", location: { latitude: 0, longitude: 0 } }];
    mocks.call.mockImplementation(async (command: string) => command === "search_radio_stations" ? found : stations);
    const onSearch = vi.fn();
    const instance = mount(RadioView, { target: document.body, props: {
      onPlayStation: vi.fn(), onArtist: vi.fn(), savedStations: stations,
      ownerDiscovery: { get show() { return current.current; }, browseAllowed: true,
        search: { query: "", country: "", tag: "", found: null }, onShow: view.set,
        onSearch, onDraft: vi.fn(), onRestore: vi.fn(), onOpen: vi.fn(), onSave: vi.fn() },
    } });
    cleanup = () => { void unmount(instance); };
    await tick();
    expect(mocks.call.mock.calls.some(([command]) => command === "search_radio_stations")).toBe(false);
    expect(document.querySelector(".station-search")).toBeNull();
    document.querySelector<HTMLButtonElement>('[aria-label="Discover stations"]')!.click();
    await vi.waitFor(() => expect(onSearch).toHaveBeenCalledWith(expect.objectContaining({ found })));
    expect(mocks.call.mock.calls.filter(([command]) => command === "search_radio_stations")).toEqual([
      ["search_radio_stations", { query: "", browse: true }],
    ]);
  });

  it("opens the owner's directory results without playing or saving a station", async () => {
    const found: RadioStation = {
      id: "rb:960e57c5-0601-11e8-ae97-52543be04c81", name: "Unstored fixture",
      streamUrl: "https://radio.example.test/live", sourceUrl: "https://www.radio-browser.info/", location: { latitude: 47, longitude: -73 },
    };
    const onOpen = vi.fn(), onPlay = vi.fn(), onSave = vi.fn().mockResolvedValue(undefined);
    const route = writable(""), current = fromStore(route);
    const canvas = vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
    mocks.call.mockResolvedValue(stations);
    const instance = mount(RadioView, { target: document.body, props: {
      onPlayStation: vi.fn(), onArtist: vi.fn(), savedStations: stations,
      get selectedStationId() { return current.current; },
      ownerDiscovery: { show: true, search: { query: "", country: "CA", tag: "", found: [found] },
        onDraft: vi.fn(), onSearch: vi.fn(), onShow: () => route.set(""), onRestore: vi.fn(), onOpen, onPlay, onSave },
    } });
    cleanup = () => { void unmount(instance); canvas.mockRestore(); };
    await import("./RadioStationMap.svelte");
    for (let i = 0; i < 10; i++) await Promise.resolve();
    await tick();
    const page = document.querySelector<HTMLElement>(".radio-page")!;
    page.scrollTop = 128;
    document.querySelector<HTMLButtonElement>('[aria-label="Directory stations"] .ec-title')!.click();
    expect(onOpen).toHaveBeenCalledWith(found);
    expect(onPlay).not.toHaveBeenCalled();
    expect(onSave).not.toHaveBeenCalled();
    document.querySelector<HTMLButtonElement>(`[aria-label="Play ${found.name}"]`)!.click();
    expect(onPlay).toHaveBeenCalledWith(found);
    expect(onSave).not.toHaveBeenCalled();
    await tick();
    // The row's selection already opened the map cluster. Its Play action is independent too.
    document.querySelector<HTMLButtonElement>(`[aria-label="Play ${found.name} from map"]`)!.click();
    expect(onPlay).toHaveBeenCalledTimes(2);
    expect(onSave).not.toHaveBeenCalled();
    route.set(found.id);
    await tick();
    expect(document.querySelector(".radio-page h1")?.textContent).toBe(found.name);
    expect(mocks.call.mock.calls.map(([tool]) => tool)).toEqual(["get_radio_stations"]);
    [...document.querySelectorAll("button")].find(button => button.textContent === "Play station")!.click();
    expect(onPlay).toHaveBeenCalledTimes(3);
    expect(onSave).not.toHaveBeenCalled();
    [...document.querySelectorAll("button")].find(button => button.textContent === "Save station")!.click();
    await tick();
    expect(onSave).toHaveBeenCalledWith(found);
    expect(onPlay).toHaveBeenCalledTimes(3);

    page.scrollTop = 0;
    [...document.querySelectorAll("button")].find(button => button.textContent === "Back to station results")!.click();
    await tick();
    await tick();
    expect(page.scrollTop).toBe(128);
    expect(document.querySelector('[aria-label="Directory stations"]')?.textContent).toContain(found.name);
  });

  it("docks station history at the scroll edge and returns it on narrow panes and scroll back", async () => {
    mocks.call.mockImplementation(async (command: string) => command === "get_radio_stations" ? stations : { items: [], total: 0 });
    const main = document.createElement("main");
    document.body.append(main);
    let width = 900;
    Object.defineProperty(main, "clientWidth", { get: () => width });
    let resize = () => {};
    vi.stubGlobal("ResizeObserver", class {
      constructor(private callback: () => void) {}
      observe(node: Element) { if (node === main) resize = this.callback; }
      disconnect() {}
    });
    vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => { callback(0); return 0; });
    headerDock.host = true;
    const instance = mount(RadioView, { target: main, props: { onPlayStation: vi.fn(), onArtist: vi.fn(), savedStations: stations, selectedStationId: "main" } });
    try {
      const page = main.querySelector<HTMLElement>(".radio-page")!;
      page.style.overflowY = "auto";
      await tick();
      const toolbar = page.querySelector<HTMLElement>(".station-history-toolbar")!;
      toolbar.style.position = "sticky";
      const field = toolbar.querySelector<HTMLElement>(".list-header")!;
      Object.defineProperty(field, "offsetHeight", { value: 44 });
      await tick();
      const scroll = async (top: number) => {
        page.scrollTop = top;
        page.dispatchEvent(new Event("scroll"));
        await tick();
      };
      await scroll(420);
      expect(headerDock.content).toBeTruthy();
      expect(toolbar.querySelector<HTMLElement>(".list-header-spacer")?.style.height).toBe("44px");
      width = 540;
      resize(); await tick();
      expect(toolbar.querySelector('[aria-label="Search station history"]')).toBeTruthy();
      width = 900;
      resize(); await tick();
      expect(headerDock.content).toBeTruthy();
      await scroll(0);
      expect(headerDock.content).toBeNull();
      expect(toolbar.querySelector('[aria-label="Search station history"]')).toBeTruthy();
    } finally {
      await unmount(instance);
      headerDock.host = false;
      vi.unstubAllGlobals();
    }
  });

  it("replaces failed radio artwork and resets the station image when its source changes", async () => {
    const artworkStations: RadioStation[] = [
      { ...stations[0]!, faviconUrl: "https://images.example/invalid" },
      { ...stations[1]!, faviconUrl: "https://images.example/valid" },
    ];
    mocks.call.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "search_playback_history") return { items: [], total: 0 };
      if (command === "get_station_details") return { stationId: args?.stationId };
      throw new Error(`Unexpected command ${command}`);
    });
    const instance = mount(RadioView, {
      target: document.body,
      props: {
        onPlayStation: vi.fn(),
        onArtist: vi.fn(),
        savedStations: artworkStations,
        currentStationMetadata: {
          stationId: "main", artist: "Artist", title: "Live Song",
          artworkUrl: "https://images.example/bad-cover", sourceUrl: "https://radio.example",
          metadataConfidence: "station-reported",
        },
      },
    });
    cleanup = () => { void unmount(instance); };
    for (let i = 0; i < 8; i++) await Promise.resolve();
    await tick();

    const favicon = document.querySelector<HTMLImageElement>(".station-favicon")!;
    expect(favicon.getAttribute("src")).toBe("https://images.example/invalid");
    favicon.dispatchEvent(new Event("error"));
    await tick();
    expect(document.querySelector(".station-favicon")).toBeNull();
    expect(document.querySelector('[aria-label="Main Mix station artwork"] [data-icon]')?.getAttribute("data-icon")).toBe("music");

    const cover = document.querySelector<HTMLImageElement>('.radio-track-card img[alt="Album artwork for Live Song"]')!;
    cover.dispatchEvent(new Event("error"));
    await tick();
    expect(document.querySelector('.radio-track-card img[alt="Album artwork for Live Song"]')).toBeNull();
    expect(document.querySelector('[aria-label="No artwork available for Live Song"] [data-icon]')?.getAttribute("data-icon")).toBe("music");

    document.querySelectorAll<HTMLButtonElement>('[aria-label="Radio stations"] .station-card :is(.ec-title, .phone-row-main)')[1]!.click();
    await tick();
    expect(document.querySelector<HTMLImageElement>(".station-favicon")?.getAttribute("src")).toBe("https://images.example/valid");
    expect(document.querySelector('[aria-label="Mellow Mix station artwork"]')).toBeNull();
  });

  it("recovers a failed station icon without delaying playback or changing its saved URL", async () => {
    const image = "data:image/png;base64,c2FuaXRpemVk";
    mocks.call.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "resolve_radio_station_artwork") return image;
      if (command === "get_radio_stations") return [original];
      if (command === "search_playback_history") return { items: [], total: 0 };
      if (command === "get_station_details") return { stationId: args?.stationId };
      return null;
    });
    const original = { ...stations[0]!, faviconUrl: "https://old.example/gone.png" };
    const onPlayStation = vi.fn();
    const instance = mount(RadioView, { target: document.body, props: { onPlayStation, onArtist: vi.fn(), savedStations: [original] } });
    cleanup = () => { void unmount(instance); };
    for (let i = 0; i < 8; i++) await Promise.resolve();
    await tick();
    expect(mocks.call).not.toHaveBeenCalledWith("resolve_radio_station_artwork", expect.anything());
    document.querySelector<HTMLImageElement>(".station-favicon")!.dispatchEvent(new Event("error"));
    for (let i = 0; i < 8; i++) await Promise.resolve();
    await tick();
    expect(mocks.call).toHaveBeenCalledWith("resolve_radio_station_artwork", { stationId: "main" });
    expect(document.querySelector<HTMLImageElement>(".station-favicon")?.getAttribute("src")).toBe(image);
    expect(original.faviconUrl).toBe("https://old.example/gone.png");
    expect(onPlayStation).not.toHaveBeenCalled();
  });

  it("ignores stale artwork recovery after selecting a different station", async () => {
    let finish!: (value: string) => void;
    const pending = new Promise<string>((resolve) => { finish = resolve; });
    const artworkStations = [stations[0]!, { ...stations[1]!, faviconUrl: "https://images.example/mellow.png" }];
    mocks.call.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "resolve_radio_station_artwork") return pending;
      if (command === "get_radio_stations") return artworkStations;
      if (command === "search_playback_history") return { items: [], total: 0 };
      if (command === "get_station_details") return { stationId: args?.stationId };
      return null;
    });
    const instance = mount(RadioView, { target: document.body, props: { onPlayStation: vi.fn(), onArtist: vi.fn(), savedStations: artworkStations } });
    cleanup = () => { void unmount(instance); };
    for (let i = 0; i < 8; i++) await Promise.resolve();
    await tick();
    expect(mocks.call).toHaveBeenCalledWith("resolve_radio_station_artwork", { stationId: "main" });
    document.querySelectorAll<HTMLButtonElement>('[aria-label="Radio stations"] .station-card :is(.ec-title, .phone-row-main)')[1]!.click();
    await tick();
    finish("data:image/png;base64,b2xkLXN0YXRpb24=");
    for (let i = 0; i < 8; i++) await Promise.resolve();
    await tick();
    expect(document.querySelector<HTMLImageElement>(".station-favicon")?.getAttribute("src")).toBe("https://images.example/mellow.png");
  });

  it("lists verified stations, shows now-playing metadata, and reports artist info without matching identity", async () => {
    vi.useFakeTimers();
    const earlierId = "a".repeat(64), liveId = "b".repeat(64);
    mocks.call.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "get_radio_stations") return stations;
      if (command === "get_station_details") return { stationId: args?.stationId };
      if (command === "get_radio_song_track") {
        const item = args?.metadata as RadioTrackMetadata;
        const providerId = item.title === "Earlier Song" ? earlierId : liveId;
        return { id: `radio_song:${providerId}`, provider: "radio_song", providerId, sourceUrl: "", artist: item.artist, title: item.title, album: item.album, durationSeconds: item.title === "Earlier Song" ? 180 : undefined, favorite: false, provenance: { sourceKind: "radioSong", identity: "unverified station metadata", radioStationId: item.stationId } };
      }
      if (command === "identify_radio_station") return {
        stationId: args?.stationId, nowPlaying: { stationId: args?.stationId, artist: "Radio Artist", title: "Live Song", album: "Current Album", year: "2025", artworkUrl: "https://img.radioparadise.com/covers/l/current.jpg", sourceUrl: stations[0]!.sourceUrl, metadataConfidence: "station-reported; catalog identity unverified" },
        secondsRemaining: 40, history: [{ stationId: args?.stationId, artist: "Older Artist", title: "Earlier Song", sourceUrl: stations[0]!.sourceUrl, metadataConfidence: "station-reported", observedAt: "2026-10-13T20:34:00.000Z" }], historyAvailable: true, note: "Station history is available.",
      };
      if (command === "poll_radio_station") return {
        stationId: args?.stationId, nowPlaying: {
          stationId: args?.stationId, artist: "Radio Artist", title: "Live Song", album: "Current Album", year: "2025",
          artworkUrl: "https://img.radioparadise.com/covers/l/current.jpg", sourceUrl: stations[0]!.sourceUrl,
          metadataConfidence: "station-reported; catalog identity unverified",
        }, secondsRemaining: 40, history: [{
          stationId: args?.stationId, artist: "Older Artist", title: "Earlier Song", sourceUrl: stations[0]!.sourceUrl,
          metadataConfidence: "station-reported", observedAt: "2026-10-13T20:34:00.000Z",
        }], historyAvailable: true, note: "Station history is available.",
      };
      throw new Error(`Unexpected command ${command}`);
    });
    const onPlayStation = vi.fn(), onArtist = vi.fn(), onNowPlaying = vi.fn(), onPlayTrack = vi.fn(), onFavoriteTrack = vi.fn(), onInfoTrack = vi.fn(), onOpenHistory = vi.fn();
    const instance = mount(RadioView, { target: document.body, props: { onPlayStation, onArtist, onNowPlaying, onPlayTrack, onFavoriteTrack, onInfoTrack, onOpenHistory, playingStationId: "main" } });
    cleanup = () => { void unmount(instance); };
    for (let i = 0; i < 8; i++) await Promise.resolve();
    await tick();
    expect(document.querySelectorAll(".station-card")).toHaveLength(4);
    const radioScrollRegion = document.querySelector<HTMLElement>(".radio-page");
    expect(radioScrollRegion?.getAttribute("aria-label")).toBe("Radio");
    expect(document.querySelector(".history")?.closest(".radio-page")).toBe(radioScrollRegion);
    expect(document.querySelector('[aria-label="Now playing on Main Mix"]')?.textContent).toContain("Live Song");
    expect(document.querySelector<HTMLButtonElement>(".identify-button")?.textContent).toContain("Identify current song");
    expect(document.querySelector(".recognition-note, .confidence-details")).toBeNull();
    expect(document.querySelector(".radio-now-playing")?.textContent).not.toMatch(/SongRec|Shazam|Catalog identity|Station details/);
    expect(document.querySelector('[aria-label^="Recently heard"]')?.textContent).toContain("Earlier Song");
    expect(document.querySelector('[aria-label^="Recently heard"] .track-subtitle')?.textContent).toContain("Via Main Mix");
    expect(document.querySelector('[aria-label^="Recently heard"] time')?.textContent).toContain("2026");
    expect(document.querySelector('[aria-label^="Recently heard"] time')?.getAttribute("title")).toContain("2026");
    expect(document.querySelector('[aria-label^="Recently heard"] .track-title')?.textContent).toContain("Earlier Song");
    const chip = (label: string) => [...document.querySelectorAll<HTMLButtonElement>(".filter-panel .fp-chip")].find(button => button.textContent === label)!;
    chip("3–10 min").click(); await tick();
    expect(document.querySelectorAll(".shared-track-list li")).toHaveLength(1);
    expect(document.querySelectorAll('[aria-label="Radio stations"] .station-card')).toHaveLength(4);
    chip("Over 20 min").click(); await tick();
    expect(document.querySelectorAll(".shared-track-list li")).toHaveLength(0);
    chip("Over 20 min").click(); await tick();
    const historySearch = document.querySelector<HTMLInputElement>('[aria-label="Search station history"]')!;
    historySearch.value = "no match"; historySearch.dispatchEvent(new Event("input", { bubbles: true })); await tick();
    expect(document.querySelector(".history")?.textContent).toContain("No recent tracks match this filter.");
    historySearch.value = "older artist"; historySearch.dispatchEvent(new Event("input", { bubbles: true })); await tick();
    expect(document.querySelector('[aria-label^="Recently heard"] .track-title')?.textContent).toContain("Earlier Song");
    document.querySelector<HTMLButtonElement>(".full-history")!.click();
    expect(onOpenHistory).toHaveBeenCalledWith("main");
    const heart = document.querySelector<HTMLButtonElement>('.radio-now-playing [aria-label="Add Live Song to Liked Songs"]')!;
    expect(heart.getAttribute("aria-pressed")).toBe("false");
    heart.click();
    await tick();
    expect(onFavoriteTrack).toHaveBeenCalledWith(expect.objectContaining({ id: `radio_song:${liveId}`, freshBroadcast: true, album: "Current Album" }));
    expect(document.querySelector('[aria-label="Add Earlier Song to Liked Songs"]')).toBeTruthy();
    document.querySelector<HTMLButtonElement>('[aria-label="Add Earlier Song to Liked Songs"]')!.click();
    for (let i = 0; i < 8; i++) await Promise.resolve();
    expect(onFavoriteTrack).toHaveBeenCalledWith(expect.objectContaining({ id: `radio_song:${earlierId}`, sourceUrl: "" }));
    document.querySelector<HTMLButtonElement>(".identify-button")!.click();
    for (let i = 0; i < 8; i++) await Promise.resolve();
    expect(mocks.call).toHaveBeenCalledWith("identify_radio_station", { stationId: "main" });
    document.querySelector<HTMLButtonElement>('[aria-label="Play Earlier Song"]')!.click();
    for (let i = 0; i < 8; i++) await Promise.resolve();
    expect(onPlayTrack).toHaveBeenCalledWith(expect.objectContaining({ id: `radio_song:${earlierId}`, title: "Earlier Song", artist: "Older Artist", sourceUrl: "" }), expect.any(Array), 0);
    document.querySelector<HTMLButtonElement>('[aria-label="Actions for Earlier Song"]')!.click(); await tick();
    [...document.querySelectorAll<HTMLButtonElement>(".track-menu button")].find(button => button.textContent === "Track information")!.click();
    for (let i = 0; i < 8; i++) await Promise.resolve();
    expect(onInfoTrack).toHaveBeenCalledWith(expect.objectContaining({ id: `radio_song:${earlierId}`, title: "Earlier Song", sourceUrl: "" }));
    expect(document.querySelector('[aria-label^="Recently heard"]')?.textContent).toContain("your listening history");
    expect(document.querySelector("h1")?.textContent).toBe("Main Mix");
    expect(document.querySelector('img[alt="Album artwork for Live Song"]')?.getAttribute("src")).toBe("https://img.radioparadise.com/covers/l/current.jpg");
    document.querySelector<HTMLButtonElement>(".artist-link")!.click();
    for (let i = 0; i < 8; i++) await Promise.resolve();
    expect(onArtist).toHaveBeenCalledWith(expect.objectContaining({
      id: `radio_song:${liveId}`, provider: "radio_song", artist: "Radio Artist", title: "Live Song",
      provenance: expect.objectContaining({ identity: "unverified station metadata", radioStationId: "main" }),
    }));
    document.querySelectorAll<HTMLButtonElement>('[aria-label="Radio stations"] .station-card :is(.ec-title, .phone-row-main)')[1]!.click();
    for (let i = 0; i < 8; i++) await Promise.resolve();
    await tick();
    expect(onPlayStation).not.toHaveBeenCalled();
    document.querySelector<HTMLButtonElement>(".station-actions .collection-play")!.click();
    expect(onPlayStation).toHaveBeenCalledOnce();
    expect(onPlayStation).toHaveBeenCalledWith(expect.objectContaining(stations[1]));
    expect(mocks.call).toHaveBeenCalledWith("poll_radio_station", { stationId: "main", recognize: false });
    expect(onNowPlaying).toHaveBeenCalled();
    const metadataCallsBeforeUnmount = mocks.call.mock.calls.filter(([command]) => command === "poll_radio_station").length;
    cleanup?.(); cleanup = undefined;
    await vi.advanceTimersByTimeAsync(120_000);
    expect(mocks.call.mock.calls.filter(([command]) => command === "poll_radio_station")).toHaveLength(metadataCallsBeforeUnmount);
  });


  it("hides the standalone station grid when the parent selects a sidebar station", async () => {
    mocks.call.mockImplementation(async (command: string) => {
      if (command === "get_radio_stations") return stations;
      if (command === "get_station_details") return { stationId: "rock" };
      if (command === "poll_radio_station") return { stationId: "rock", nowPlaying: null, history: [], historyAvailable: false, note: "" };
      throw new Error(`Unexpected command ${command}`);
    });
    const instance = mount(RadioView, { target: document.body, props: { onPlayStation: vi.fn(), onArtist: vi.fn(), selectedStationId: "rock", playingStationId: "rock" } });
    cleanup = () => { void unmount(instance); };
    for (let i = 0; i < 8; i++) await Promise.resolve();
    await tick();
    expect(document.querySelector('[aria-label="Radio stations"]')).toBeNull();
    expect(document.querySelector('[aria-label="Now playing on Rock Mix"]')).not.toBeNull();
    expect(document.querySelector(".radio-empty")?.textContent).toContain("Current track information is unavailable.");
    expect(document.querySelector(".radio-empty")?.classList.contains("empty")).toBe(false);
    expect(document.querySelector<HTMLButtonElement>(".station-actions .collection-play")?.getAttribute("aria-label")).toContain("Play Rock Mix");
    expect(mocks.call).toHaveBeenCalledWith("poll_radio_station", { stationId: "rock", recognize: false });
  });

  it("keeps Add station in the sidebar flow and saves an alternate URL to the same station ID", async () => {
    const candidate: RadioStation = { id: "rb:alternate", name: "Main Mix", streamUrl: "https://alternate.example/main", sourceUrl: "https://directory.example", codec: "AAC", bitrateKbps: 256 };
    const updated = { ...stations[0]!, streamUrl: candidate.streamUrl };
    mocks.call.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "get_radio_stations") return stations;
      if (command === "get_station_details") return { stationId: args?.stationId, streamUrl: "https://radio.example/stale-details" };
      if (command === "poll_radio_station") return { stationId: args?.stationId, nowPlaying: null, history: [], historyAvailable: false, note: "" };
      if (command === "search_radio_stations") return [stations[0], candidate];
      if (command === "edit_radio_station_url") return [updated, ...stations.slice(1)];
      throw new Error(`Unexpected command ${command}`);
    });
    const onStationsChanged = vi.fn();
    const instance = mount(RadioView, { target: document.body, props: { onPlayStation: vi.fn(), onArtist: vi.fn(), onStationsChanged, selectedStationId: "main" } });
    cleanup = () => { void unmount(instance); };
    for (let i = 0; i < 8; i++) await Promise.resolve();
    await tick();
    expect([...document.querySelectorAll("button")].some(button => button.textContent?.includes("Add station"))).toBe(false);
    // Editing and removal live in the station's "…" menu, not as always-visible buttons.
    expect([...document.querySelectorAll(".station-actions button")].map(button => button.className.split(" ").find(name => name.startsWith("collection-")))).toEqual(["collection-play", "collection-more"]);
    document.querySelector<HTMLButtonElement>('.station-actions [aria-label="More actions for Main Mix"]')!.click();
    await tick();
    [...document.querySelectorAll<HTMLButtonElement>('.station-menu button')].find(button => button.textContent === "Edit stream URL")!.click();
    await tick();
    expect(document.querySelector(".station-menu")).toBeNull();
    const input = document.querySelector<HTMLInputElement>('[aria-label="Edit stream URL"]')!;
    expect(input.value).toBe(stations[0]!.streamUrl);
    document.querySelector<HTMLButtonElement>(".edit-station-url button[type=button]")!.click();
    for (let i = 0; i < 8; i++) await Promise.resolve();
    await tick();
    expect(mocks.call).toHaveBeenCalledWith("search_radio_stations", { query: "Main Mix", country: null, tag: null, limit: 20 });
    expect(document.querySelector('[aria-label="Alternate streams"]')?.textContent).toContain("256 kbps");
    expect(document.querySelector('[aria-label="Alternate streams"]')?.textContent).toContain("AAC");
    expect(document.querySelector('[aria-label="Alternate streams"]')?.textContent).not.toContain(stations[0]!.streamUrl);
    expect(mocks.call).not.toHaveBeenCalledWith("edit_radio_station_url", expect.anything());
    document.querySelector<HTMLButtonElement>('[aria-label="Alternate streams"] button')!.click();
    await tick();
    expect(input.value).toBe(candidate.streamUrl);
    document.querySelector<HTMLFormElement>(".edit-station-url")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    for (let i = 0; i < 8; i++) await Promise.resolve();
    await tick();
    expect(mocks.call).toHaveBeenCalledWith("edit_radio_station_url", { stationId: "main", url: candidate.streamUrl });
    expect(onStationsChanged).toHaveBeenLastCalledWith([updated, ...stations.slice(1)]);
    expect(mocks.call).not.toHaveBeenCalledWith("add_radio_station", expect.anything());
  });

  it("cancels alternate-stream selection without changing the saved station", async () => {
    const candidate: RadioStation = { id: "rb:alternate", name: "Main Mix", streamUrl: "https://alternate.example/main", sourceUrl: "https://directory.example", codec: "AAC", bitrateKbps: 256 };
    mocks.call.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "get_radio_stations") return stations;
      if (command === "get_station_details") return { stationId: args?.stationId };
      if (command === "poll_radio_station") return { stationId: args?.stationId, nowPlaying: null, history: [], historyAvailable: false, note: "" };
      if (command === "search_radio_stations") return [candidate];
      throw new Error(`Unexpected command ${command}`);
    });
    const instance = mount(RadioView, { target: document.body, props: { onPlayStation: vi.fn(), onArtist: vi.fn(), selectedStationId: "main" } });
    cleanup = () => { void unmount(instance); };
    for (let i = 0; i < 8; i++) await Promise.resolve();
    await tick();
    document.querySelector<HTMLButtonElement>('.station-actions [aria-label="More actions for Main Mix"]')!.click();
    await tick();
    [...document.querySelectorAll<HTMLButtonElement>('.station-menu button')].find(button => button.textContent === "Edit stream URL")!.click();
    await tick();
    document.querySelector<HTMLButtonElement>(".edit-station-url button[type=button]")!.click();
    for (let i = 0; i < 8; i++) await Promise.resolve();
    await tick();
    document.querySelector<HTMLButtonElement>('[aria-label="Alternate streams"] button')!.click();
    await tick();
    expect(document.querySelector<HTMLInputElement>('[aria-label="Edit stream URL"]')!.value).toBe(candidate.streamUrl);
    document.querySelector<HTMLButtonElement>('.edit-station-url button.remove-station')!.click();
    await tick();
    expect(document.querySelector('[aria-label="Edit stream URL"]')).toBeNull();
    expect(mocks.call).not.toHaveBeenCalledWith("edit_radio_station_url", expect.anything());
    expect(mocks.call).not.toHaveBeenCalledWith("add_radio_station", expect.anything());
  });

  it("uses the selected station’s own page identity and loads persistent history without polling while browsing", async () => {
    const station: RadioStation = {
      id: "rb:jazz", name: "Jazz One", streamUrl: "https://stream.example/jazz", sourceUrl: "https://stream.example/jazz",
      provider: "radio_browser", country: "Canada", tags: "jazz,swing", codec: "AAC", bitrateKbps: 128,
    };
    const history = [{ stationId: station.id, artist: "Earlier Artist", title: "Yesterday Song", sourceUrl: station.sourceUrl, metadataConfidence: "station-reported" }];
    mocks.call.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "get_radio_stations") return [station];
      if (command === "get_station_details") return {
        stationId: station.id, description: "A jazz station for late-night listening.", homepageUrl: "https://jazz.example/",
        faviconUrl: "https://jazz.example/favicon.png", country: "Canada", tags: "jazz,swing", codec: "AAC", bitrateKbps: 128,
        history, historyAvailable: true,
      };
      throw new Error(`Unexpected command ${command}`);
    });
    const instance = mount(RadioView, { target: document.body, props: { onPlayStation: vi.fn(), onArtist: vi.fn(), selectedStationId: station.id } });
    cleanup = () => { void unmount(instance); };
    for (let i = 0; i < 8; i++) await Promise.resolve();
    await tick();
    expect(document.querySelector("h1")?.textContent).toBe("Jazz One");
    expect(document.querySelector("h1")?.textContent).not.toContain("Radio Paradise");
    expect(document.querySelector(".station-identity p:not(.eyebrow)")?.textContent).toContain("late-night listening");
    expect(document.querySelector<HTMLAnchorElement>('.heading-actions a')?.href).toBe("https://jazz.example/");
    expect(document.querySelector<HTMLImageElement>(".station-favicon")?.src).toBe("https://jazz.example/favicon.png");
    expect(document.querySelector(".station-details")?.textContent).toContain("128 kbps");
    expect(document.querySelector(".history")?.textContent).toContain("Yesterday Song");
    expect(document.querySelector(".history")?.textContent).toContain("your listening history");
    expect(mocks.call).toHaveBeenCalledWith("get_station_details", { stationId: station.id });
    expect(mocks.call.mock.calls.some(([command]) => command === "poll_radio_station")).toBe(false);
  });

  it("offers manual stream recognition for the playing station and accepts the result", async () => {
    const recognized: RadioTrackMetadata = {
      stationId: "main", artist: "Recognized Artist", title: "Recognized Song", sourceUrl: stations[0]!.sourceUrl,
      metadataConfidence: "SongRec fingerprint; catalog match unverified",
    };
    const onNowPlaying = vi.fn();
    mocks.call.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "get_radio_stations") return stations;
      if (command === "get_station_details") return { stationId: "main" };
      if (command === "poll_radio_station") return {
        stationId: "main", nowPlaying: args?.recognize ? recognized : null,
        history: args?.recognize ? [recognized] : [], historyAvailable: Boolean(args?.recognize), note: "",
      };
      if (command === "identify_radio_station") return { stationId: "main", nowPlaying: recognized, history: [recognized], historyAvailable: true, note: "" };
      throw new Error(`Unexpected command ${command}`);
    });
    const instance = mount(RadioView, { target: document.body, props: { onPlayStation: vi.fn(), onArtist: vi.fn(), playingStationId: "main", selectedStationId: "main", onNowPlaying } });
    cleanup = () => { void unmount(instance); };
    for (let i = 0; i < 8; i++) await Promise.resolve();
    await tick();
    expect(document.querySelector<HTMLButtonElement>(".identify-button")?.textContent).toContain("Identify current song");
    expect(mocks.call).toHaveBeenCalledWith("poll_radio_station", { stationId: "main", recognize: false });
    document.querySelector<HTMLButtonElement>(".identify-button")!.click();
    for (let i = 0; i < 8; i++) await Promise.resolve();
    expect(mocks.call).toHaveBeenCalledWith("identify_radio_station", { stationId: "main" });
    expect(document.querySelector(".radio-track-copy h2")?.textContent).toBe("Recognized Song");
    expect(onNowPlaying).toHaveBeenCalledWith(stations[0], recognized);
  });
  it.each([[3, true], [30, false]])("shows a past identification from %i hours ago only while recent, labelled with its age", async (hours, shown) => {
    const old = {stationId: "main", artist: "Cassius", title: "Earlier song", sourceUrl: "", metadataConfidence: "SongRec fingerprint", observedAt: new Date(Date.now() - hours * 60 * 60_000 - 60_000).toISOString()};
    mocks.call.mockImplementation(async (command: string) => {
      if (command === "get_radio_stations") return stations;
      if (command === "get_station_details") return {stationId: "main", nowPlaying: old, history: [old], historyAvailable: true};
      if (command === "poll_radio_station") return {stationId: "main", nowPlaying: null, history: [old], historyAvailable: true, note: ""};
      if (command === "search_playback_history") return {items: [], total: 0};
      throw new Error(command);
    });
    const instance = mount(RadioView, {target: document.body, props: {onPlayStation: vi.fn(), onArtist: vi.fn(), selectedStationId: "main"}});
    cleanup = () => {void unmount(instance);};
    for (let i = 0; i < 16; i++) await Promise.resolve(); await tick();
    const eyebrow = document.querySelector(".radio-now-playing .eyebrow")?.textContent ?? "";
    if (shown) {
      expect(document.querySelector(".radio-track-copy h2")?.textContent).toBe("Earlier song");
      expect(eyebrow).toContain("LAST IDENTIFIED");
      expect(eyebrow).toContain(`Identified ${hours} h ago`);
    } else {
      expect(document.querySelector(".radio-track-copy")).toBeNull();
      expect(eyebrow).not.toContain("LAST IDENTIFIED");
    }
  });
  it("keeps the latest identified song in history when a later poll has no current match", async()=>{
    vi.useFakeTimers();
    const known={stationId:"main",artist:"Grupo Niche",title:"Gotas De Lluvia",sourceUrl:stations[0]!.sourceUrl,metadataConfidence:"SongRec fingerprint"};
    let polls=0;
    mocks.call.mockImplementation(async(command:string)=>{
      if(command==="get_radio_stations")return stations;
      if(command==="get_station_details")return {stationId:"main",history:[known],historyAvailable:true};
      if(command==="poll_radio_station")return {stationId:"main",nowPlaying:++polls===1?known:null,history:[known],historyAvailable:true,note:""};
      throw new Error(command);
    });
    const instance=mount(RadioView,{target:document.body,props:{onPlayStation:vi.fn(),onArtist:vi.fn(),playingStationId:"main"}});
    cleanup=()=>{void unmount(instance);};
    for(let i=0;i<8;i++)await Promise.resolve();
    await tick();
    expect(document.querySelector(".history")?.textContent).toContain("Gotas De Lluvia");
    await vi.advanceTimersByTimeAsync(30000);await tick();
    expect(document.querySelector(".radio-track-copy")?.textContent).toContain("Gotas De Lluvia");
    expect(document.querySelector(".radio-now-playing .eyebrow")?.textContent).toContain("LAST IDENTIFIED");
    expect(document.querySelector(".history")?.textContent).toContain("Gotas De Lluvia");
    expect(document.querySelector(".history")?.textContent).not.toContain("Songs identified while you listen will appear here");
  });

  it("pages the full saved station history and ignores an old station response", async () => {
    let finishOld: ((value: unknown) => void) | undefined;
    const entry = (index: number, stationId = "main") => ({ playedAt: "2026-10-18T12:00:00Z", track: {
      id: `song:${stationId}:${index}`, provider: "radio_song", providerId: String(index),
      artist: "History Artist", title: `Saved song ${index}`, sourceUrl: "", favorite: false,
    } });
    mocks.call.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "get_radio_stations") return stations;
      if (command === "get_station_details") return { stationId: args?.stationId };
      if (command === "search_playback_history") {
        const options = args?.options as {stationId: string; offset: number};
        if (options.stationId === "mellow") return { items: [entry(999, "mellow")], total: 1 };
        if (options.offset === 100) return new Promise(resolve => { finishOld = resolve; });
        return { items: Array.from({length: 50}, (_, i) => entry(options.offset + i)), total: 125 };
      }
      throw new Error(command);
    });
    const instance = mount(RadioView, {target: document.body, props: {onPlayStation: vi.fn(), onArtist: vi.fn()}});
    cleanup = () => { void unmount(instance); };
    const flush = async () => { for (let i = 0; i < 12; i++) await Promise.resolve(); await tick(); };
    await flush();
    expect(document.querySelectorAll(".shared-track-list li")).toHaveLength(50);
    expect(document.querySelector(".history-pagination")?.textContent).toContain("1–50 of 125 tracks");
    const next = () => [...document.querySelectorAll<HTMLButtonElement>(".history-pagination button")].find(button => button.textContent === "Next")!;
    next().click(); await flush();
    expect(document.querySelector(".history")?.textContent).toContain("Saved song 50");
    expect(document.querySelector(".history-pagination")?.textContent).toContain("51–100 of 125 tracks");
    next().click(); await flush();
    document.querySelectorAll<HTMLButtonElement>(".station-card :is(.ec-title, .phone-row-main)")[1]!.click(); await flush();
    expect(document.querySelector(".history")?.textContent).toContain("Saved song 999");
    finishOld?.({items: [entry(100)], total: 125}); await flush();
    expect(document.querySelector(".history")?.textContent).toContain("Saved song 999");
    expect(document.querySelector(".history")?.textContent).not.toContain("Saved song 100");
    expect(document.querySelector(".history-pagination")).toBeNull();
  });

  it("delegates manual identification to the playing-audio owner and only polls metadata", async () => {
    const onIdentifyPlayingStation = vi.fn(async () => {});
    mocks.call.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "get_radio_stations") return stations;
      if (command === "get_station_details") return {stationId: args?.stationId};
      if (command === "poll_radio_station") return {stationId: "main", nowPlaying: null, history: [], historyAvailable: false, note: ""};
      throw new Error(command);
    });
    const instance = mount(RadioView, {target: document.body, props: {onPlayStation: vi.fn(), onArtist: vi.fn(), playingStationId: "main", onIdentifyPlayingStation}});
    cleanup = () => { void unmount(instance); };
    const flush = async () => {for (let i = 0; i < 12; i++) await Promise.resolve(); await tick();};
    await flush();
    const pollsBefore = mocks.call.mock.calls.filter(([command]) => command === "poll_radio_station").length;
    document.querySelector<HTMLButtonElement>(".identify-button")!.click(); await flush();
    expect(onIdentifyPlayingStation).toHaveBeenCalledTimes(1);
    expect(mocks.call.mock.calls.filter(([command]) => command === "poll_radio_station").length).toBeGreaterThan(pollsBefore);
    expect(mocks.call.mock.calls.some(([command]) => command === "identify_radio_station")).toBe(false);
    expect(mocks.call.mock.calls.filter(([command]) => command === "poll_radio_station").every(([,args]) => args.recognize === false)).toBe(true);
  });

  it.each([true, false])("keeps the newest identification above stale station details independently of history filters (current audio: %s)", async (hasCurrentAudio) => {
    const old = {stationId: "main", artist: "Cassius", title: "Old station song", sourceUrl: "", metadataConfidence: "station-reported", observedAt: new Date(Date.now() - 60 * 60_000).toISOString()};
    const heard = {...old, artist: "Ruthee", title: "Zoblazo", metadataConfidence: "SongRec fingerprint", observedAt: new Date(Date.now() - 2 * 60 * 60_000).toISOString()};
    mocks.call.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "get_radio_stations") return stations;
      if (command === "get_station_details") return {stationId: "main", nowPlaying: old, history: [old], historyAvailable: true};
      if (command === "poll_radio_station") return {stationId: "main", nowPlaying: null, history: [old], historyAvailable: true, note: ""};
      if (command === "search_playback_history") {
        const options = args?.options as {limit: number; query?: string};
        return {items: options.limit === 1 ? [{track: {id: "heard", artist: heard.artist, title: heard.title, sourceUrl: "", provider: "radio_song", providerId: "heard", favorite: false, provenance: {radioMetadataConfidence: "SongRec fingerprint"}}, playedAt: heard.observedAt}] : [], total: options.limit === 1 ? 1 : 0};
      }
      throw new Error(command);
    });
    const instance = mount(RadioView, {target: document.body, props: {onPlayStation: vi.fn(), onArtist: vi.fn(), playingStationId: "main", currentStationMetadata: hasCurrentAudio ? heard : null}});
    cleanup = () => {void unmount(instance);};
    const flush = async () => {for (let i = 0; i < 16; i++) await Promise.resolve(); await tick();};
    await flush();
    expect(document.querySelector(".radio-track-copy h2")?.textContent).toBe("Zoblazo");
    if (!hasCurrentAudio) expect(document.querySelector(".radio-now-playing .eyebrow")?.textContent).toContain("LAST IDENTIFIED");
    const query = document.querySelector<HTMLInputElement>('[aria-label="Search station history"]')!;
    query.value = "Cassius"; query.dispatchEvent(new Event("input", {bubbles: true}));
    [...document.querySelectorAll<HTMLButtonElement>('.fp-extra[aria-label="Order"] .fp-chip')].find(button => button.textContent === "Oldest first")!.click();
    await flush();
    expect(document.querySelector(".radio-track-copy h2")?.textContent).toBe("Zoblazo");
    expect(mocks.call).toHaveBeenCalledWith("search_playback_history", {options: {provider: "radio", stationId: "main", sort: "newest", sortField: "sourceOrder", direction: "desc", limit: 1, offset: 0}});
  });

  it("silently retries stale station lookups without erasing the newest identified song", async () => {
    vi.useFakeTimers();
    const known = {stationId: "main", artist: "Ruthee", title: "Zoblazo", sourceUrl: "", metadataConfidence: "SongRec fingerprint"};
    const next = {...known, title: "Next current song"};
    const onNowPlaying = vi.fn();
    let polls = 0;
    mocks.call.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "get_radio_stations") return stations;
      if (command === "get_station_details") return {stationId: args?.stationId};
      if (command === "poll_radio_station") {
        polls++;
        if (polls === 2) throw new Error("Playback changed during station metadata lookup");
        return {stationId: "main", nowPlaying: polls === 1 ? known : next, history: [known], historyAvailable: true, note: ""};
      }
      throw new Error(command);
    });
    const instance = mount(RadioView, {target: document.body, props: {onPlayStation: vi.fn(), onArtist: vi.fn(), playingStationId: "main", onNowPlaying}});
    cleanup = () => {void unmount(instance);};
    for (let i = 0; i < 16; i++) await Promise.resolve(); await tick();
    expect(document.querySelector(".radio-track-copy h2")?.textContent).toBe("Zoblazo");
    await vi.advanceTimersByTimeAsync(30_000); await tick();
    expect(document.querySelector(".radio-track-copy h2")?.textContent).toBe("Zoblazo");
    expect(document.querySelector(".page-error")).toBeNull();
    expect(onNowPlaying.mock.calls.some(([, item]) => item === null)).toBe(false);
    await vi.advanceTimersByTimeAsync(30_000); await tick();
    expect(polls).toBe(3);
    expect(document.querySelector(".radio-track-copy h2")?.textContent).toBe("Next current song");
  });

  it("shows useful identification outcomes and real failures without technical station disclosures", async () => {
    let fail = false;
    mocks.call.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "get_radio_stations") return stations;
      if (command === "get_station_details") return {stationId: "main", note: "SongRec identity is not catalog verified"};
      if (command === "poll_radio_station") return {stationId: "main", nowPlaying: null, history: [], historyAvailable: false, note: "Showing observed station metadata and SongRec; catalog identity unverified"};
      if (command === "identify_radio_station") {
        if (fail) throw new Error("Recognition service unavailable");
        return {stationId: "main", nowPlaying: null, history: [], historyAvailable: false, note: "No SongRec fingerprint match"};
      }
      throw new Error(command);
    });
    const instance = mount(RadioView, {target: document.body, props: {onPlayStation: vi.fn(), onArtist: vi.fn(), playingStationId: "main"}});
    cleanup = () => {void unmount(instance);};
    const flush = async () => {for (let i = 0; i < 16; i++) await Promise.resolve(); await tick();};
    await flush();
    expect(document.querySelector(".radio-now-playing")?.textContent).not.toMatch(/SongRec|catalog|fingerprint/i);
    document.querySelector<HTMLButtonElement>(".identify-button")!.click(); await flush();
    expect(document.querySelector(".radio-now-playing [role=status]")?.textContent).toBe("No song identified. Try again during music.");
    fail = true; document.querySelector<HTMLButtonElement>(".identify-button")!.click(); await flush();
    expect(document.querySelector('[role="alert"]')?.textContent).toContain("Recognition service unavailable");
  });

});

it("persists station playlist capture only after explicit opt-in and offers local targets", async () => {
  mocks.call.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === "get_radio_playlist_option") return {enabled: false, collectionId: null};
    if (command === "list_radio_playlist_targets") return [{id: "local-target", name: "My local songs"}];
    if (command === "set_radio_playlist_option") return {enabled: args?.enabled, collectionId: "local-target"};
    if (command === "search_playback_history") return {items: [], total: 0};
    if (command === "get_station_details") return {stationId: args?.stationId};
    throw new Error(`Unexpected command ${command}`);
  });
  const instance = mount(RadioView, {target: document.body, props: {savedStations: stations, selectedStationId: "main", onPlayStation: vi.fn(), onArtist: vi.fn()}});
  cleanup = () => unmount(instance);
  for (let i = 0; i < 8; i++) {await tick(); await Promise.resolve();}
  const checkbox = document.querySelector<HTMLInputElement>('.radio-playlist-capture input[type="checkbox"]')!;
  expect(checkbox.checked).toBe(false);
  expect(mocks.call.mock.calls.some(([command]) => command === "set_radio_playlist_option")).toBe(false);
  const target = document.querySelector<HTMLSelectElement>('select[aria-label="Radio capture playlist"]')!;
  expect(target.textContent).toContain("New playlist: Main Mix");
  target.value = "local-target"; target.dispatchEvent(new Event("change", {bubbles: true}));
  checkbox.checked = true; checkbox.dispatchEvent(new Event("change", {bubbles: true}));
  for (let i = 0; i < 8; i++) {await tick(); await Promise.resolve();}
  expect(mocks.call).toHaveBeenCalledWith("set_radio_playlist_option", {stationId: "main", enabled: true, collectionId: "local-target"});
  expect(checkbox.checked).toBe(true);
});

it("selects radio history for playlists and keeps canonical song downloads", async () => {
  const metadata = {stationId: "main", artist: "Fixture Artist", title: "Heard Song", sourceUrl: "", metadataConfidence: "station"};
  const canonical = {id: "radio_song:heard", provider: "radio_song", providerId: "heard", title: "Heard Song", artist: "Fixture Artist", sourceUrl: "", provenance: {sourceKind: "radioSong"}};
  mocks.call.mockImplementation(async (command: string) => {
    if (command === "get_radio_playlist_option") return {enabled: false, collectionId: null};
    if (command === "list_radio_playlist_targets") return [];
    if (command === "get_station_details") return {stationId: "main", history: [metadata], historyAvailable: true};
    if (command === "search_playback_history") return {items: [], total: 0};
    if (command === "get_radio_song_track") return canonical;
    throw new Error(`Unexpected command ${command}`);
  });
  const onAddSelectedToPlaylist = vi.fn(), onDownloadTrack = vi.fn(), onQueueTracks = vi.fn();
  const instance = mount(RadioView, {target: document.body, props: {savedStations: stations, selectedStationId: "main", onPlayStation: vi.fn(), onArtist: vi.fn(), onAddSelectedToPlaylist, onDownloadTrack, onQueueTracks}});
  cleanup = () => unmount(instance);
  for (let i = 0; i < 12; i++) {await tick(); await Promise.resolve();}
  document.querySelector<HTMLButtonElement>('.history .start-selection')!.click(); await tick();
  document.querySelector<HTMLButtonElement>('.history .action-more')!.click(); await tick();
  [...document.querySelectorAll<HTMLButtonElement>('.history button')].find(button => button.textContent === "Select all")!.click(); await tick();
  document.querySelector<HTMLButtonElement>('.history .add-selected')!.click();
  for (let i = 0; i < 8; i++) {await tick(); await Promise.resolve();}
  expect(onAddSelectedToPlaylist).toHaveBeenCalledWith([expect.objectContaining({id: "radio_song:heard", sourceUrl: ""})]);
  document.querySelector<HTMLButtonElement>('.history .queue-selected')!.click();
  for (let i = 0; i < 8; i++) {await tick(); await Promise.resolve();}
  expect(onQueueTracks).toHaveBeenCalledTimes(1);
  expect(onQueueTracks).toHaveBeenCalledWith([expect.objectContaining({id: "radio_song:heard", sourceUrl: ""})], "append");
  document.querySelector<HTMLButtonElement>('[aria-label="Download Heard Song"]')!.click();
  for (let i = 0; i < 8; i++) {await tick(); await Promise.resolve();}
  expect(onDownloadTrack).toHaveBeenCalledWith(expect.objectContaining({id: "radio_song:heard", sourceUrl: ""}));


});

it.each(["offline recognition", "native track", "recognition on a native track"] as const)(
  "normalizes radio history identifiers from %s before download",
  async source => {
    const otherIsrc = "USBB40581216";
    const rows = [
      ...isrcNormalization.map(({ input, expected }) => ({
        nativeIsrc: source === "native track" ? input : undefined,
        recognitionIsrc: source === "native track" ? otherIsrc : input,
        expected: expected ?? (source === "native track" ? otherIsrc : undefined),
      })),
      { nativeIsrc: undefined, recognitionIsrc: undefined, expected: undefined },
      { nativeIsrc: source === "offline recognition" ? undefined : otherIsrc, recognitionIsrc: "USBB40581215" + "!".repeat(33), expected: source === "offline recognition" ? undefined : otherIsrc },
    ].map((row, index) => ({
      ...row,
      metadata: {
        stationId: "main",
        artist: "Fixture Artist",
        title: `Heard Song ${index + 1}`,
        sourceUrl: "",
        metadataConfidence: "station",
        identifiers: row.recognitionIsrc === undefined ? undefined : { isrc: row.recognitionIsrc },
      },
    }));
    mocks.call.mockImplementation(async (command: string, args?: { metadata?: RadioTrackMetadata }) => {
      if (command === "get_radio_playlist_option") return { enabled: false, collectionId: null };
      if (command === "list_radio_playlist_targets") return [];
      if (command === "get_station_details") return { stationId: "main", history: rows.map(row => row.metadata), historyAvailable: true };
      if (command === "search_playback_history") return { items: [], total: 0 };
      if (command === "get_radio_song_track") {
        if (source === "offline recognition") throw new Error("Radio song lookup unavailable");
        const row = rows.find(row => row.metadata.title === args?.metadata?.title)!;
        return {
          id: `radio_song:${row.metadata.title}`, provider: "radio_song", providerId: row.metadata.title,
          title: row.metadata.title, artist: row.metadata.artist, sourceUrl: "", isrc: row.nativeIsrc,
          provenance: { sourceKind: "radioSong" },
        };
      }
      throw new Error(`Unexpected command ${command}`);
    });
    const onDownloadTrack = vi.fn();
    const instance = mount(RadioView, {
      target: document.body,
      props: { savedStations: stations, selectedStationId: "main", onPlayStation: vi.fn(), onArtist: vi.fn(), onDownloadTrack },
    });
    cleanup = () => unmount(instance);
    await vi.waitFor(() => expect(document.querySelectorAll('.history [aria-label^="Download Heard Song "]')).toHaveLength(rows.length));
    for (const { metadata } of rows) {
      document.querySelector<HTMLButtonElement>(`.history [aria-label="Download ${metadata.title}"]`)!.click();
    }
    await vi.waitFor(() => expect(onDownloadTrack).toHaveBeenCalledTimes(rows.length));
    const downloaded = new Map(onDownloadTrack.mock.calls.map(([track]) => [track.title, track]));
    expect(rows.map(({ metadata }) => {
      const track = downloaded.get(metadata.title);
      return [track?.isrc, track?.provenance.recognitionIdentifiers?.isrc];
    })).toEqual(rows.map(row => [row.expected, (row.recognitionIsrc?.length ?? 0) <= 32 ? row.recognitionIsrc : undefined]));
  },
);

it.each([false, true])("updates an unhydrated radio favorite before lookup completes (clicked twice: %s)", async (clickedTwice) => {
  const metadata = {stationId: "main", artist: "Fixture Artist", title: "Heard Song", sourceUrl: "", metadataConfidence: "station"};
  const providerId = "a".repeat(64);
  const canonical = {id: `radio_song:${providerId}`, provider: "radio_song", providerId, title: metadata.title, artist: metadata.artist, sourceUrl: "", favorite: false, provenance: {sourceKind: "radioSong"}};
  let resolveLookup!: (track: typeof canonical) => void;
  const lookup = new Promise<typeof canonical>(resolve => { resolveLookup = resolve; });
  mocks.call.mockImplementation(async (command: string) => {
    if (command === "get_radio_playlist_option") return {enabled: false, collectionId: null};
    if (command === "list_radio_playlist_targets") return [];
    if (command === "get_station_details") return {stationId: "main", history: [metadata], historyAvailable: true};
    if (command === "search_playback_history") return {items: [], total: 0};
    if (command === "get_radio_song_track") return lookup;
    throw new Error(`Unexpected command ${command}`);
  });
  const onFavoriteTrack = vi.fn();
  const instance = mount(RadioView, {target: document.body, props: {savedStations: stations, selectedStationId: "main", onPlayStation: vi.fn(), onArtist: vi.fn(), onFavoriteTrack}});
  cleanup = () => unmount(instance);
  const heart = () => document.querySelector<HTMLButtonElement>(".history button.favorite")!;
  await vi.waitFor(() => expect(heart()).not.toBeNull());
  heart().click();
  await tick();
  expect(heart().getAttribute("aria-pressed")).toBe("true");
  expect(onFavoriteTrack).not.toHaveBeenCalled();
  if (clickedTwice) {
    heart().click();
    await tick();
    expect(heart().getAttribute("aria-pressed")).toBe("false");
  }
  resolveLookup(canonical);
  for (let i = 0; i < 8; i++) await tick();
  expect(onFavoriteTrack).toHaveBeenCalledTimes(clickedTwice ? 0 : 1);
  if (!clickedTwice) expect(onFavoriteTrack).toHaveBeenCalledWith(expect.objectContaining({ id: canonical.id, sourceUrl: "" }));
});

it("retries a radio favorite after a transient track lookup failure", async () => {
  const metadata = {stationId: "main", artist: "Fixture Artist", title: "Heard Song", sourceUrl: "", metadataConfidence: "station"};
  const providerId = "b".repeat(64);
  const canonical = {id: `radio_song:${providerId}`, provider: "radio_song", providerId, title: metadata.title, artist: metadata.artist, sourceUrl: "", favorite: false, provenance: {sourceKind: "radioSong"}};
  let rejectLookup!: (reason: Error) => void;
  const lookup = new Promise<typeof canonical>((_, reject) => { rejectLookup = reject; });
  let lookupAttempts = 0;
  mocks.call.mockImplementation(async (command: string) => {
    if (command === "get_radio_playlist_option") return {enabled: false, collectionId: null};
    if (command === "list_radio_playlist_targets") return [];
    if (command === "get_station_details") return {stationId: "main", history: [metadata], historyAvailable: true};
    if (command === "search_playback_history") return {items: [], total: 0};
    if (command === "get_radio_song_track") return ++lookupAttempts === 1 ? lookup : canonical;
    throw new Error(`Unexpected command ${command}`);
  });
  const onFavoriteTrack = vi.fn();
  const instance = mount(RadioView, {target: document.body, props: {savedStations: stations, selectedStationId: "main", onPlayStation: vi.fn(), onArtist: vi.fn(), onFavoriteTrack}});
  cleanup = () => unmount(instance);
  const heart = () => document.querySelector<HTMLButtonElement>(".history button.favorite")!;
  await vi.waitFor(() => expect(heart()).not.toBeNull());
  heart().click();
  rejectLookup(new Error("Radio service temporarily unavailable"));
  const error = "Could not look up this radio song to update Liked Songs.";
  await vi.waitFor(() => expect(document.body.textContent).toContain(error));
  expect(onFavoriteTrack).not.toHaveBeenCalled();

  heart().click();
  await vi.waitFor(() => expect(onFavoriteTrack).toHaveBeenCalledWith(expect.objectContaining({id: canonical.id})));
  expect(lookupAttempts).toBe(2);
  expect(document.body.textContent).not.toContain(error);
});

it("removes a saved station independently of the add dialog", async () => {
    mocks.call.mockImplementation(async (command: string, args?: Record<string,unknown>) => {
      if(command === "get_radio_stations") return stations;
      if(command === "get_station_details") return {stationId:args?.stationId};
      if(command === "remove_radio_station") return stations.slice(1);
      throw new Error(`Unexpected command ${command}`);
    });
    const onStationsChanged=vi.fn();
    const instance=mount(RadioView,{target:document.body,props:{onPlayStation:vi.fn(),onArtist:vi.fn(),onStationsChanged}});
    cleanup=()=>{void unmount(instance);};
    for(let i=0;i<8;i++)await Promise.resolve();
    await tick();
    document.querySelector<HTMLButtonElement>('[aria-label="More actions for Main Mix"]')!.click();
    await tick();
    document.querySelector<HTMLButtonElement>('.station-menu [aria-label="Remove Main Mix"]')!.click(); await tick();
    expect(mocks.call).not.toHaveBeenCalledWith("remove_radio_station",expect.anything());
    await commitRemoval(); await tick();
    expect(mocks.call).toHaveBeenCalledWith("remove_radio_station",{stationId:"main"});
    expect(onStationsChanged).toHaveBeenCalledWith(stations.slice(1));
    expect(document.querySelector("dialog")).toBeNull();
  });

it("keeps the station history card inside a 390 px phone page (CSS contract: wrapping, shrinkable children, no horizontal scroll)", async () => {
  const source: string = (await import("./RadioView.svelte?raw")).default;
  const css = source.slice(source.indexOf("<style>"));
  // The page never scrolls sideways; the capture rows shrink and wrap instead of overflowing the card.
  expect(css).toMatch(/\.radio-page\{[^}]*overflow-x:hidden/);
  expect(css).toMatch(/\.radio-page \.radio-playlist-capture label \{[^}]*min-width:0/);
  expect(css).toMatch(/\.radio-page \.radio-playlist-capture label > span \{[^}]*overflow-wrap:anywhere/);
  expect(css).toMatch(/\.radio-page \.radio-playlist-capture select \{[^}]*min-width:0[^}]*max-width:100%/);
  expect(css).toContain(".history { --list-bar-bg: var(--surface); }");
  // One compact row for the option; the hint is a single short line.
  expect(source).toContain("<span>Add identified songs to a playlist</span>");
  expect(source).not.toContain("Automatically add identified songs I hear");
});

it("gives saved station cards the station menu, with an Undo that keeps the station", async () => {
  mocks.call.mockImplementation(async (command: string, args?: Record<string,unknown>) => {
    if(command === "get_radio_stations") return stations;
    if(command === "get_station_details") return {stationId:args?.stationId};
    throw new Error(`Unexpected command ${command}`);
  });
  const instance=mount(RadioView,{target:document.body,props:{onPlayStation:vi.fn(),onArtist:vi.fn()}});
  cleanup=()=>{void unmount(instance);};
  for(let i=0;i<8;i++)await Promise.resolve();
  await tick();
  expect(document.querySelector(".stations button.danger")).toBeNull();
  const card=document.querySelector<HTMLElement>(".station-card")!;
  (card.querySelector("article")??card).dispatchEvent(new MouseEvent("contextmenu",{bubbles:true,cancelable:true}));
  const trigger=card.querySelector<HTMLButtonElement>('[aria-label="More actions for Main Mix"]')??document.querySelector<HTMLButtonElement>('.stations [aria-label="More actions for Main Mix"]')!;
  trigger.click(); await tick();
  document.querySelector<HTMLButtonElement>('.station-menu [aria-label="Remove Main Mix"]')!.click(); await tick();
  expect(document.querySelector(".stations")!.textContent).not.toContain("Main Mix");
  undoRemoval(); await tick();
  expect(document.querySelector(".stations")!.textContent).toContain("Main Mix");
  expect(mocks.call).not.toHaveBeenCalledWith("remove_radio_station",expect.anything());
});
