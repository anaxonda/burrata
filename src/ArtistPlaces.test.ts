// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
// @ts-expect-error Match the component to the browser runtime used above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import ArtistPlaces from "./ArtistPlaces.svelte";
import { artistPictures } from "./lib/artist-pictures.svelte";
import musicBrainzCountries from "../crates/burrata-providers/src/artists/musicbrainz-countries.json";
import { emptyPlaceBrowse, initialArtistPlaces, stripArtistPlaces, type ArtistArea, type ArtistPlace } from "./lib/artist-places";
import type { RegionalChart } from "./lib/regional-song-chart-types";

const place = { mbid: "11111111-1111-4111-8111-111111111111", name: "Portland", type: "City", parent: "Oregon" };
const other = { mbid: "22222222-2222-4222-8222-222222222222", name: "Portland", type: "City", parent: "Maine" };
const country = { mbid: "33333333-3333-4333-8333-333333333333", name: "United States", type: "Country", countryCode: "US" };
const catalogA = "44444444-4444-4444-8444-444444444444";
const catalogB = "55555555-5555-4555-8555-555555555555";
const local = "66666666-6666-4666-8666-666666666666";
const artist = (id: string, name: string, begin: ArtistArea = place): ArtistPlace => ({
  artist: { provider: "musicbrainz", id }, name, artistType: "Group", beginArea: begin,
  associatedArea: other, associatedCountryCode: "US", matchedBegin: true, matchedAssociated: false,
});

let instance: ReturnType<typeof mount> | undefined;
async function close() {
  if (instance) await unmount(instance);
  instance = undefined;
  document.body.innerHTML = "";
}
afterEach(close);
// These count the place requests; pictures have their own tests.
beforeEach(() => { artistPictures.show = false; });

async function settle() {
  for (let cycle = 0; cycle < 8; cycle++) { await Promise.resolve(); await tick(); }
}

function setup(props: Record<string, unknown>) {
  const target = document.createElement("div");
  document.body.append(target);
  instance = mount(ArtistPlaces, { target, props: { onBack: vi.fn(), onNavigate: vi.fn(), onOpenArtist: vi.fn(), ...props } as never });
  return {
    target,
    api: instance as unknown as ReturnType<typeof ArtistPlaces>,
    button: (text: string) => [...target.querySelectorAll<HTMLButtonElement>("button")].find(node => node.textContent?.trim() === text),
    action: (name: string) => target.querySelector<HTMLButtonElement>(`button[aria-label="${name}"]`)!,
    rows: () => [...target.querySelectorAll<HTMLButtonElement>('[aria-label="Artists matching the selected place"] .phone-row-main')],
    submit: (form = "form") => target.querySelector(form)!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })),
    input: (selector: string, value: string) => {
      const input = target.querySelector<HTMLInputElement>(selector)!;
      input.value = value;
      input.dispatchEvent(new Event("input", { bubbles: true }));
    },
    choose: (name: string) => [...target.querySelectorAll<HTMLButtonElement>('[aria-label="Matching places"] button')].find(node => node.textContent?.includes(name))!.click(),
    sort: async (value: string) => {
      const button = target.querySelector<HTMLButtonElement>('.sort-menu-button[aria-label^="Sort artists"]')!;
      button.click();
      await tick();
      expect(button.getAttribute("aria-expanded")).toBe("true");
      document.querySelector<HTMLButtonElement>(`[data-sort="${value}"]`)!.click();
      await tick();
      expect(button.getAttribute("aria-expanded")).toBe("false");
    },
    select: (label: string, value: string) => {
      const select = [...target.querySelectorAll<HTMLSelectElement>("select")].find(node => node.parentElement?.textContent?.trim().startsWith(label))!;
      select.value = value;
      select.dispatchEvent(new Event("change", { bubbles: true }));
    },
  };
}

it("confirms the exact area, retains sparse continuation, and restores a guest page without requests", async () => {
  const accepted = artist(catalogA, "A Result");
  const wrongCity = artist(catalogB, "Wrong Portland", other);
  const call = vi.fn(async (tool: string, args: { offset: number }) => {
    if (tool === "search_artist_areas") return { items: [place, other], nextOffset: null };
    if (tool === "list_artists_by_area") return args.offset === 0
      ? { area: place, items: [wrongCity], nextOffset: 25 } : { area: place, items: [accepted], nextOffset: null };
    throw new Error("Only explicit public reads are allowed in this fixture");
  });
  const onOpenArtist = vi.fn();
  const props = { call, allowLibrary: false, allowPopularity: true, entry: { draft: "Portland" }, onOpenArtist };
  const view = setup(props);
  await settle();
  expect(call).not.toHaveBeenCalled();
  expect(view.target.textContent).not.toContain("In my library");
  view.submit();
  await settle();
  expect(call).toHaveBeenLastCalledWith("search_artist_areas", { query: "Portland", offset: 0, limit: 25 });
  expect(view.target.textContent).toContain("Maine");
  view.choose("Oregon");
  await settle();
  expect(view.rows()).toHaveLength(0);
  view.button("Show more artists")!.click();
  await settle();
  expect(call).toHaveBeenLastCalledWith("list_artists_by_area", { areaMbid: place.mbid, relationship: "any", offset: 25, limit: 25 });
  expect(view.rows()[0]!.textContent).toContain("Portland");
  expect(view.target.textContent).not.toContain("Wrong Portland");
  expect(view.button("Add country")).toBeUndefined();
  view.rows()[0]!.click();
  expect(onOpenArtist).toHaveBeenCalledExactlyOnceWith(accepted);
  view.target.querySelector<HTMLElement>(".places")!.scrollTop = 84;
  const snapshot = view.api.captureNavigation();
  await close();
  const restored = setup({ ...props, initialState: snapshot });
  await settle();
  expect(restored.rows()).toHaveLength(1);
  expect(restored.target.querySelector(".places")?.scrollTop).toBe(84);
  expect(call).toHaveBeenCalledTimes(3);
});

it("returns keyboard focus to Sort and allows A–Z while listener counts are pending", async () => {
  let finish!: (value: unknown) => void;
  const pending = new Promise(resolve => { finish = resolve; });
  const call = vi.fn().mockReturnValueOnce(pending);
  const initialState = { ...initialArtistPlaces(), places: [
    { ...emptyPlaceBrowse(place), catalog: { items: [artist(catalogA, "Alpha"), artist(catalogB, "Zulu")], nextOffset: null } },
  ] };
  const view = setup({ call, initialState, allowPopularity: true, allowLibrary: false });
  await settle();
  const trigger = view.target.querySelector<HTMLButtonElement>(".sort-menu-button")!;
  // The sort sits in the filter window (a popover jsdom will not focus into): watch the focus call instead.
  const focused = vi.spyOn(trigger, "focus");
  trigger.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
  await settle();
  const popular = document.querySelector<HTMLButtonElement>('[data-sort="popular"]')!;
  popular.focus();
  popular.click();
  await settle();
  expect(call).toHaveBeenCalledWith("get_artist_popularity", { artistMbids: [catalogA, catalogB] });
  expect(trigger.disabled).toBe(false);
  expect(focused).toHaveBeenCalled();
  await view.sort("name");
  finish({ items: [{ mbid: catalogB, listeners: 5 }] });
  await settle();
  expect(view.api.captureNavigation()).toMatchObject({ sort: "name", popularity: {} });
  expect(view.rows()[0]?.textContent).toContain("Alpha");
  expect(view.target.textContent).not.toContain("Looking up listener counts");
  expect(call).toHaveBeenCalledTimes(1);
});

it("merges exact local membership and sends only public artist IDs to optional popularity", async () => {
  const call = vi.fn(async (tool: string) => {
    if (tool === "search_artist_areas") return { items: [place], nextOffset: null };
    if (tool === "list_artists_by_area") return { area: place, items: [artist(catalogA, "Alpha"), artist(catalogB, "Zulu")], nextOffset: null };
    if (tool === "library_artists_by_area") return { items: [artist(local, "Private Row")], members: [{ mbid: catalogB, plays: null }, { mbid: local, plays: null }], nextOffset: null };
    if (tool === "get_artist_popularity") return { items: [{ mbid: catalogB, listeners: 2, listens: 5 }] };
    throw new Error("Unexpected tool");
  });
  const view = setup({ call, allowLibrary: true, allowPopularity: true, entry: { draft: "Portland" } });
  await settle();
  view.submit();
  await settle();
  view.choose("Oregon");
  await settle();
  expect(call).toHaveBeenCalledTimes(3);
  expect(call).toHaveBeenLastCalledWith("library_artists_by_area", { areaMbid: place.mbid, relationship: "any", limit: 25, offset: 0, artistMbids: [catalogA, catalogB] });
  expect(view.rows().map(row => row.querySelector("strong")?.textContent)).toEqual(["Alpha", "Private Row", "Zulu"]);
  await view.sort("popular");
  await settle();
  expect(call).toHaveBeenLastCalledWith("get_artist_popularity", { artistMbids: [catalogA, catalogB] });
  expect(view.rows()[0]!.textContent).toContain("Zulu");
  await view.sort("name");
  view.select("Artist source", "library");
  await settle();
  expect(view.rows().map(row => row.querySelector("strong")?.textContent)).toEqual(["Private Row", "Zulu"]);
  expect(call).toHaveBeenCalledTimes(4);
  expect(stripArtistPlaces(view.api.captureNavigation())).toMatchObject({
    places: [{ area: place, members: {}, library: { items: [] } }], source: "library", popularity: {},
  });
});

it("starts Library Artists in its partial local scope and displays recorded country association separately", async () => {
  const localRow = { ...artist(local, "Fixture Group"), matchedBegin: false, matchedAssociated: true };
  const call = vi.fn(async (tool: string) => {
    if (tool === "search_artist_areas") return { items: [country], nextOffset: null };
    if (tool === "library_artists_by_area") return { items: [localRow], members: [], nextOffset: null };
    throw new Error("The Library view must not query MusicBrainz artist matches");
  });
  const view = setup({ call, allowLibrary: true, allowPopularity: true, entry: { draft: "US", source: "library" } });
  await settle();
  view.submit();
  await settle();
  view.choose("United States");
  await settle();
  expect(call).toHaveBeenLastCalledWith("library_artists_by_area", {
    areaMbid: country.mbid, countryCode: "US", relationship: "any", limit: 25, offset: 0,
  });
  expect(view.rows()[0]!.textContent).toContain("Portland");
  expect(view.target.textContent).toContain("artists with known locations");
  expect(call).toHaveBeenCalledTimes(2);
  await close();
  const guest = setup({ call, allowLibrary: false, allowPopularity: false, initialState: initialArtistPlaces({ source: "library" }, true) });
  await settle();
  expect(guest.target.querySelector("select")).toBeNull();
  expect(call).toHaveBeenCalledTimes(2);
});

const chile = { mbid: "77777777-7777-4777-8777-777777777777", name: "Chile", type: "Country", countryCode: "CL" };
const argentina = { mbid: "88888888-8888-4888-8888-888888888888", name: "Argentina", type: "Country", countryCode: "AR" };
const chileanGroup = {
  ...artist(catalogA, "Fixture Ensemble", argentina), associatedCountryCode: "CL", matchedBegin: false,
  matchedAssociated: true, genres: ["chilean folk"],
};

it("adds no Back step for choosing places or filters and has no second Back button", async () => {
  const call = vi.fn(async (tool: string) => {
    if (tool === "search_artist_areas") return { items: [chile], nextOffset: null };
    return { area: chile, items: [chileanGroup], nextOffset: null };
  });
  const onNavigate = vi.fn();
  const view = setup({ call, entry: { draft: "Chile" }, allowLibrary: false, allowPopularity: false, onNavigate });
  await settle();
  view.submit();
  await settle();
  view.choose("Chile");
  await settle();
  view.button("Folk")!.click();
  await settle();
  view.select("Place relationship", "born");
  await settle();
  view.button("Change place")?.click();
  view.action("Remove Chile")?.click();
  await settle();
  expect(onNavigate).not.toHaveBeenCalled();
  expect(view.button("Back")).toBeUndefined();
});

it("adds Argentina to Chile without reloading Chile, keeping Folk, worldwide popularity and per-country evidence", async () => {
  const call = vi.fn(async (tool: string, args: Record<string, unknown>) => {
    if (tool === "search_artist_areas") return { items: args.query === "Chile" ? [chile] : [argentina, place], nextOffset: null };
    if (tool === "get_artist_popularity") return { items: [{ mbid: catalogA, listeners: 15 }, { mbid: catalogB, listeners: 34 }] };
    if (tool === "list_artists_by_area" && args.areaMbid === chile.mbid) return { area: chile, items: [chileanGroup], nextOffset: null };
    if (tool === "list_artists_by_area" && args.areaMbid === argentina.mbid) return {
      area: argentina, nextOffset: args.offset === 0 ? 25 : null,
      items: args.offset === 0 ? [
        { ...chileanGroup, matchedBegin: true, matchedAssociated: false, genres: ["folk rock"] },
        { ...artist(catalogB, "Fixture Duo", argentina), genres: ["contemporary folk"] },
      ] : [],
    };
    throw new Error("Unexpected artist place request");
  });
  const props = { call, entry: { draft: "Chile" }, allowLibrary: false, allowPopularity: true };
  const view = setup(props);
  await settle();
  view.submit();
  await settle();
  view.choose("Chile");
  await settle();
  view.button("Folk")!.click();
  await settle();
  expect(call).toHaveBeenLastCalledWith("list_artists_by_area", {
    areaMbid: chile.mbid, relationship: "any", genre: "Folk", offset: 0, limit: 25,
  });
  await view.sort("popular");
  await settle();
  expect(call).toHaveBeenLastCalledWith("get_artist_popularity", { artistMbids: [catalogA] });
  view.button("Add country")!.click();
  await settle();
  view.input('input[placeholder="Country"]', "Argentina");
  view.submit();
  await settle();
  expect(view.target.querySelector('[aria-label="Matching places"]')?.textContent).not.toContain("Portland");
  expect(view.rows().map(row => row.querySelector("strong")?.textContent)).toEqual(["Fixture Ensemble"]);
  view.choose("Argentina");
  await settle();
  expect(call).toHaveBeenLastCalledWith("get_artist_popularity", { artistMbids: [catalogB] });
  expect(view.rows().map(row => row.querySelector("strong")?.textContent)).toEqual(["Fixture Duo", "Fixture Ensemble"]);
  expect(view.rows()[1]?.textContent).toContain("chilean folk, folk rock");
  expect(view.target.textContent).toContain("lifetime worldwide ListenBrainz listeners");
  expect(view.target.querySelector(".coverage > span:last-of-type")?.textContent).toContain("Worldwide listeners");
  expect(view.target.querySelector(".coverage details")?.hasAttribute("open")).toBe(false);
  expect(view.rows()[0]!.closest("details")).toBeNull();
  expect(call.mock.calls.filter(([tool, args]) => tool === "list_artists_by_area" && args.areaMbid === chile.mbid)).toHaveLength(2);
  view.button("Show more artists · Argentina")!.click();
  await settle();
  expect(call).toHaveBeenLastCalledWith("list_artists_by_area", {
    areaMbid: argentina.mbid, relationship: "any", genre: "Folk", offset: 25, limit: 25,
  });

  const snapshot = view.api.captureNavigation();
  const calls = call.mock.calls.length;
  await close();
  const restored = setup({ ...props, initialState: snapshot });
  await settle();
  expect(restored.rows()).toHaveLength(2);
  expect(restored.api.captureNavigation()).toMatchObject({ genre: "Folk", sort: "popular" });
  expect(call).toHaveBeenCalledTimes(calls);
  restored.action("Remove Argentina").click();
  await settle();
  expect(restored.rows().map(row => row.querySelector("strong")?.textContent)).toEqual(["Fixture Ensemble"]);
  expect(restored.rows()[0]?.textContent).not.toContain("Argentina · Formation");
  expect(restored.rows()[0]?.textContent).toContain("Argentina");
  expect(call).toHaveBeenCalledTimes(calls);
});

it("applies custom genre only on submit and ignores an obsolete result after genre or country changes", async () => {
  let finishInitial: (value: unknown) => void = () => {};
  let finishArgentina: (value: unknown) => void = () => {};
  const pendingInitial = new Promise(resolve => { finishInitial = resolve; });
  const pendingArgentina = new Promise(resolve => { finishArgentina = resolve; });
  const call = vi.fn(async (tool: string, args: Record<string, unknown>) => {
    if (tool === "search_artist_areas") return { items: args.query === "Chile" ? [chile] : [argentina], nextOffset: null };
    if (args.areaMbid === chile.mbid) return args.genre ? { area: chile, items: [chileanGroup], nextOffset: null } : pendingInitial;
    return pendingArgentina;
  });
  const view = setup({ call, entry: { draft: "Chile" }, allowLibrary: false, allowPopularity: false });
  await settle();
  view.submit();
  await settle();
  view.choose("Chile");
  await settle();
  view.input('[aria-label="Filter artists by genre"] input', "música folk");
  await settle();
  expect(call).toHaveBeenCalledTimes(2);
  view.submit('[aria-label="Filter artists by genre"]');
  await settle();
  expect(call).toHaveBeenLastCalledWith("list_artists_by_area", {
    areaMbid: chile.mbid, relationship: "any", genre: "música folk", offset: 0, limit: 25,
  });
  finishInitial({ area: chile, items: [{ ...chileanGroup, name: "Old filters" }], nextOffset: null });
  await settle();
  expect(view.rows().map(row => row.querySelector("strong")?.textContent)).toEqual(["Fixture Ensemble"]);
  view.button("Add country")!.click();
  await settle();
  view.input('input[placeholder="Country"]', "Argentina");
  view.submit();
  await settle();
  view.choose("Argentina");
  await settle();
  view.action("Remove Argentina").click();
  finishArgentina({ area: argentina, items: [{ ...artist(catalogB, "Removed country", argentina) }], nextOffset: null });
  await settle();
  expect(view.rows().map(row => row.querySelector("strong")?.textContent)).toEqual(["Fixture Ensemble"]);
  expect(view.target.textContent).not.toContain("Removed country");
});

it("lists the artists of a confirmed linked area at once", async () => {
  const call = vi.fn().mockResolvedValue({ area: other, items: [], nextOffset: null });
  const view = setup({ call, allowLibrary: false, allowPopularity: false, entry: { area: other } });
  await settle();
  expect(view.target.querySelector("h2")?.textContent).toContain("Portland");
  expect(view.target.querySelector("h2")?.textContent).toContain("Maine");
  expect(call).toHaveBeenCalledExactlyOnceWith("list_artists_by_area", { areaMbid: other.mbid, relationship: "any", offset: 0, limit: 25 });
});

const testChart = (countryCode = "CL", title = "Fixture title"): RegionalChart => ({
  countryCode, asOf: "2026-12-30", windowDays: 7,
  countryUrl: `https://www.shazam.com/charts/top-200/${countryCode === "CL" ? "chile" : "argentina"}`,
  worldUrl: "https://www.shazam.com/charts/top-200/world",
  entries: Array.from({ length: 200 }, (_, index) => ({
    rank: index + 1, artist: "Fixture Artist", title: `${title} ${index + 1}`,
    worldRank: index === 0 ? 12 : index === 2 ? 1 : null,
    comparison: index === 0 || index === 2 ? "matched" : index === 1 ? "ambiguous" : "unmatched",
  })),
});

it("compares one selected country only after a click and retains artists and chart navigation state", async () => {
  const call = vi.fn().mockResolvedValue(testChart());
  const onOpenChartSong = vi.fn();
  const initialState = {
    ...initialArtistPlaces(), genre: "Folk", genreDraft: "Folk", sort: "popular" as const,
    places: [
      { ...emptyPlaceBrowse(chile), catalog: { items: [chileanGroup], nextOffset: null } },
      emptyPlaceBrowse(argentina),
    ],
  };
  const props = { call, allowLibrary: false, allowPopularity: true, allowChart: true, onOpenChartSong };
  const view = setup({ ...props, initialState });
  await settle();
  expect(view.target.textContent).toContain("Genre filter · Folk");
  view.button("Top songs")!.click();
  await settle();
  expect(view.target.querySelector<HTMLSelectElement>(".song-chart form select")?.value).toBe("CL");
  expect(call).not.toHaveBeenCalled();
  view.submit();
  await settle();
  expect(call).toHaveBeenCalledExactlyOnceWith("get_regional_song_chart", { countryCode: "CL" });
  expect(view.target.textContent).toContain("2026-12-30");
  expect(view.target.textContent).toContain("200 rank positions in each chart");
  const method = view.target.querySelector<HTMLDetailsElement>(".song-chart details")!;
  expect(method.open).toBe(false);
  expect(method.textContent).toContain("share of listeners");
  expect(view.target.querySelector('[aria-label="Chart songs"] li')!.closest("details")).toBeNull();
  expect(view.target.textContent).toContain("Ambiguous global match");
  expect(view.target.querySelector(".sources a")?.getAttribute("href")).toBe(testChart().countryUrl);
  expect(view.target.querySelectorAll('[aria-label="Chart songs"] li')).toHaveLength(25);
  view.button("Show more songs")!.click();
  await settle();
  expect(view.target.querySelectorAll('[aria-label="Chart songs"] li')).toHaveLength(50);
  view.select("Chart order", "higher");
  await settle();
  expect(view.target.querySelectorAll('[aria-label="Chart songs"] li')).toHaveLength(1);
  expect(view.target.textContent).toContain("+11 places");
  const descriptionId = view.action("Search for Fixture title 1 by Fixture Artist").getAttribute("aria-describedby");
  expect(document.getElementById(descriptionId!)?.textContent).toBe("Chile #1 · World #12 · +11 places");
  view.action("Search for Fixture title 1 by Fixture Artist").click();
  expect(onOpenChartSong).toHaveBeenCalledExactlyOnceWith(testChart().entries[0]);
  view.select("Chart order", "unmatched");
  await settle();
  expect(view.target.textContent).toContain("No exact global text match");
  expect(view.target.textContent).not.toContain("Ambiguous global match");

  const snapshot = view.api.captureNavigation();
  await close();
  const restored = setup({ ...props, initialState: snapshot });
  await settle();
  expect(restored.target.textContent).toContain("No exact global text match");
  restored.button("Artists")!.click();
  await settle();
  expect(restored.target.textContent).toContain("Genre filter · Folk");
  expect(restored.rows()[0]?.textContent).toContain("Fixture Ensemble");
  expect(call).toHaveBeenCalledTimes(1);
});

it("omits the chart tab without permission and discards a stale comparison after a country change", async () => {
  let finishChile: (value: RegionalChart) => void = () => {};
  const pending = new Promise<RegionalChart>(resolve => { finishChile = resolve; });
  const call = vi.fn((_tool: string, args: { countryCode: string }) =>
    args.countryCode === "CL" ? pending : Promise.resolve(testChart("AR", "New chart")));
  const unavailable = setup({ call, allowLibrary: false, allowPopularity: false });
  await settle();
  expect(unavailable.button("Top songs")).toBeUndefined();
  expect(call).not.toHaveBeenCalled();
  await close();

  const view = setup({ call, allowLibrary: false, allowPopularity: false, allowChart: true,
    initialState: { ...initialArtistPlaces(), mode: "charts", places: [emptyPlaceBrowse(chile)] } });
  await settle();
  view.submit();
  await settle();
  expect(view.button("Compare with world")?.disabled).toBe(true);
  view.select("Chart country", "AR");
  await settle();
  expect(view.button("Compare with world")?.disabled).toBe(false);
  expect(call).toHaveBeenCalledTimes(1);
  view.submit();
  await settle();
  finishChile(testChart("CL", "Old chart"));
  await settle();
  expect(view.target.textContent).toContain("New chart");
  expect(view.target.textContent).not.toContain("Old chart");
  expect(call.mock.calls).toEqual([
    ["get_regional_song_chart", { countryCode: "CL" }], ["get_regional_song_chart", { countryCode: "AR" }],
  ]);
});

it("keeps same-name place search available and hides the shortcut only when the country is already listed", async () => {
  const georgia = musicBrainzCountries.find(area => area.countryCode === "GE")!;
  const town = { ...place, name: "Georgia", parent: "Vermont" };
  const call = vi.fn(async (tool: string) => tool === "search_artist_areas"
    ? { items: [town, georgia], nextOffset: null }
    : { area: town, items: [], nextOffset: null });
  const view = setup({ call, allowLibrary: false, allowPopularity: false });
  await settle();
  const input = 'input[placeholder="City, region, or country"]';
  view.input(input, "Georg");
  await settle();
  expect(view.target.querySelector(".country-shortcut")).toBeNull();
  view.input(input, "  geORgia  ");
  await settle();
  expect(view.target.querySelector(".country-shortcut")?.textContent).toContain("Country · GE · MusicBrainz");
  expect(view.button("Find places")?.disabled).toBe(false);
  expect(call).not.toHaveBeenCalled();

  view.submit();
  await settle();
  expect(view.target.querySelector(".country-shortcut")).toBeNull();
  expect(view.target.querySelector('[aria-label="Matching places"]')?.textContent).toContain("Vermont");
  view.choose("Vermont");
  await settle();
  expect(call.mock.calls).toEqual([
    ["search_artist_areas", { query: "geORgia", offset: 0, limit: 25 }],
    ["list_artists_by_area", { areaMbid: town.mbid, relationship: "any", offset: 0, limit: 25 }],
  ]);
});

it("allows a direct country choice while a previous place lookup is stalled and ignores the late response", async () => {
  let finish: (value: unknown) => void = () => {};
  const pending = new Promise(resolve => { finish = resolve; });
  const call = vi.fn().mockReturnValueOnce(pending);
  const view = setup({ call, entry: { draft: "Portland" }, allowLibrary: false, allowPopularity: false });
  await settle();
  view.submit();
  await settle();
  view.input('input[placeholder="City, region, or country"]', "Chile");
  await settle();
  const shortcut = view.target.querySelector<HTMLButtonElement>(".country-shortcut")!;
  expect(shortcut.disabled).toBe(false);
  finish({ items: [other], nextOffset: null });
  await settle();
  expect(view.target.querySelector('[aria-label="Matching places"]')).toBeNull();
  expect(shortcut.textContent).toContain("Chile");
  expect(call).toHaveBeenCalledTimes(1);
});

it("loads a bundled country on selection and can add a second country with the genre intact after a search failure", async () => {
  const chile = musicBrainzCountries.find(area => area.countryCode === "CL")!;
  const argentina = musicBrainzCountries.find(area => area.countryCode === "AR")!;
  const call = vi.fn(async (tool: string, args: Record<string, unknown>) => {
    if (tool === "search_artist_areas") throw new Error("503");
    return { area: args.areaMbid === chile.mbid ? chile : argentina, items: [], nextOffset: null };
  });
  const view = setup({ call, allowLibrary: false, allowPopularity: false });
  await settle();
  const shortcut = () => view.target.querySelector<HTMLButtonElement>(".country-shortcut");
  view.input('input[placeholder="City, region, or country"]', " cL ");
  await settle();
  expect(shortcut()?.textContent).toContain("Country · CL · MusicBrainz");
  expect(call).not.toHaveBeenCalled();
  shortcut()!.click();
  await settle();
  expect(call).toHaveBeenCalledExactlyOnceWith("list_artists_by_area", {
    areaMbid: chile.mbid, relationship: "any", offset: 0, limit: 25,
  });
  view.button("Folk")!.click();
  await settle();

  view.button("Add country")!.click();
  await settle();
  view.input('input[placeholder="Country"]', "Chile");
  await settle();
  expect(shortcut()).toBeNull();
  view.input('input[placeholder="Country"]', "Argentina");
  await settle();
  expect(shortcut()?.textContent).toContain("Country · AR · MusicBrainz");
  expect(call).toHaveBeenCalledTimes(2);
  view.submit();
  await settle();
  expect(view.target.textContent).toContain("Could not find places on MusicBrainz");
  expect(shortcut()?.disabled).toBe(false);
  shortcut()!.click();
  await settle();
  expect(call).toHaveBeenLastCalledWith("list_artists_by_area", {
    areaMbid: argentina.mbid, relationship: "any", genre: "Folk", offset: 0, limit: 25,
  });
  expect(view.api.captureNavigation().places.map(place => place.area.mbid)).toEqual([chile.mbid, argentina.mbid]);
  expect(call).toHaveBeenCalledTimes(4);
});

it("says when MusicBrainz is busy and marks a saved country answer", async () => {
  const chile = musicBrainzCountries.find(area => area.countryCode === "CL")!;
  let busy = true;
  const call = vi.fn(async () => {
    if (busy) throw new Error("MusicBrainz is busy. Try again in a moment.");
    return { area: chile, items: [], nextOffset: null, savedAt: new Date(Date.now() - 2 * 86_400_000).toISOString() };
  });
  const view = setup({ call, allowLibrary: false, allowPopularity: false });
  await settle();
  view.input('input[placeholder="City, region, or country"]', "Chile");
  await settle();
  view.target.querySelector<HTMLButtonElement>(".country-shortcut")!.click();
  await settle();
  expect(view.target.textContent).toContain("MusicBrainz is busy. Try again in a moment.");
  busy = false;
  view.button("Retry")!.click();
  await settle();
  expect(view.target.textContent).toContain("Saved 2 days ago");
});

it("lists artists as shared rows with a picture per linked identity, and compact rows without pictures", async () => {
  const group = { artist: { provider: "musicbrainz", id: "10000000-0000-4000-8000-000000000009" }, name: "Fixture Group", artistType: "Group",
    beginDate: "1998-03", endDate: "2015", genres: ["folk", "cueca", "rock"], matchedBegin: false, matchedAssociated: true,
    associatedArea: { mbid: "55555555-5555-4555-8555-555555555555", name: "Chile", areaType: "Country", countryCode: "CL" },
    beginArea: { mbid: "44444444-4444-4444-8444-444444444444", name: "Santiago", areaType: "City", countryCode: "CL" } };
  artistPictures.show = true;
  const call = vi.fn(async (command: string) => command === "get_artist_artwork" ? { imageUrl: null, source: null }
    : command === "search_artist_areas" ? { items: [{ mbid: "55555555-5555-4555-8555-555555555555", name: "Chile", areaType: "Country", countryCode: "CL" }], nextOffset: null, sourceTotal: 1 }
    : { area: { mbid: "55555555-5555-4555-8555-555555555555", name: "Chile", areaType: "Country", countryCode: "CL" }, items: [group], nextOffset: null, sourceTotal: 1 });
  const view = setup({ call, allowLibrary: false, allowPopularity: false, entry: { draft: "Chile" } });
  await settle();
  view.submit();
  await settle();
  view.choose("Chile");
  await settle();
  const row = view.target.querySelector(".artist-row")!;
  expect(row.textContent).toContain("Group · Santiago · 1998–2015 · folk, cueca");
  expect(row.querySelector(".phone-row-art")).not.toBeNull();
  expect(row.querySelector('[aria-label="More actions for Fixture Group"]')).not.toBeNull();
  expect(call).toHaveBeenCalledWith("get_artist_artwork", { artist: group.artist });
  artistPictures.show = false;
  await settle();
  expect(view.target.querySelector(".artist-row.compact .image-frame")).toBeNull();
});
