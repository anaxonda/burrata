// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Match the component to the browser runtime used above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import ArtistPlaces from "./ArtistPlaces.svelte";
import { initialArtistPlaces, stripArtistPlaces, type ArtistArea, type ArtistPlace } from "./lib/artist-places";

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
    rows: () => [...target.querySelectorAll<HTMLButtonElement>('[aria-label="Artists matching the selected place"] button')],
    submit: () => target.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })),
    choose: (name: string) => [...target.querySelectorAll<HTMLButtonElement>('[aria-label="Matching places"] button')].find(node => node.textContent?.includes(name))!.click(),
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
  expect(view.rows()[0]!.textContent).toContain("Formed in Portland");
  expect(view.target.textContent).not.toContain("Wrong Portland");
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
  view.select("Sort", "popular");
  await settle();
  expect(call).toHaveBeenLastCalledWith("get_artist_popularity", { artistMbids: [catalogA, catalogB] });
  expect(view.rows()[0]!.textContent).toContain("Zulu");
  view.select("Sort", "name");
  view.select("Artist source", "library");
  await settle();
  expect(view.rows().map(row => row.querySelector("strong")?.textContent)).toEqual(["Private Row", "Zulu"]);
  expect(call).toHaveBeenCalledTimes(4);
  expect(stripArtistPlaces(view.api.captureNavigation())).toMatchObject({
    area: place, source: "library", members: {}, popularity: {}, library: { items: [] },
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
  expect(view.rows()[0]!.textContent).toContain("Main association · Portland");
  expect(view.rows()[0]!.textContent).toContain("Recorded country association · United States");
  expect(view.target.textContent).toContain("artists with known locations");
  expect(call).toHaveBeenCalledTimes(2);
  await close();
  const guest = setup({ call, allowLibrary: false, allowPopularity: false, initialState: initialArtistPlaces({ source: "library" }, true) });
  await settle();
  expect(guest.target.querySelector("select")).toBeNull();
  expect(call).toHaveBeenCalledTimes(2);
});
