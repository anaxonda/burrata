// @vitest-environment jsdom
// @ts-expect-error Use the browser runtime to mount the Svelte view in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the component imports.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import ArtistPlaces from "./ArtistPlaces.svelte";
import { initialArtistPlaces, stripArtistPlaces, artistPlacesSnapshotRows } from "./lib/artist-places";
import { defaultPopularFilters, mergePopular, periodLabel, periodYears, popularRelease } from "./lib/popular-albums";

const album = (n: number) => ({ rank: n, releaseGroupMbid: `00000000-0000-4000-8000-00000000000${n}`, title: `Record ${n}`, artist: "Band", artistMbid: null, firstReleased: "1975-03-01", type: "album", listeners: 100 - n });
const page = (items: unknown[], nextOffset: number | null = null) => ({ items, nextOffset, asOf: "2027-01-01T00:00:00+00:00", leftOut: 2, incomplete: false });
let cleanup: (() => void) | undefined;
afterEach(() => { cleanup?.(); cleanup = undefined; document.body.replaceChildren(); });

async function settle() { for (let i = 0; i < 6; i++) { await tick(); await Promise.resolve(); } }
const rows = { open: vi.fn(), play: vi.fn(async () => undefined), actions: () => ({ queue: () => undefined }) };

async function view(call: unknown) {
  const target = document.createElement("main");
  document.body.append(target);
  const instance = mount(ArtistPlaces, { target, props: { call: call as never, allowLibrary: false, allowPopularity: false, albumRows: rows,
    initialState: { ...initialArtistPlaces(), mode: "popular" }, onOpenArtist: () => undefined } });
  cleanup = () => { void unmount(instance); };
  await settle();
  return { target, instance: instance as unknown as { captureNavigation: () => ReturnType<typeof initialArtistPlaces> } };
}
const titles = () => [...document.querySelectorAll(".popular .phone-row-title")].map(node => node.textContent);
const press = async (text: string) => {
  const button = [...document.querySelectorAll("button")].find(element => element.textContent?.trim() === text || element.getAttribute("aria-label") === text);
  expect(button, text).toBeDefined();
  button!.click();
  await settle();
};

it("opens with the 2020s worldwide, and a decade chip asks again while the old list stays", async () => {
  let answer!: (value: unknown) => void;
  const call = vi.fn().mockResolvedValueOnce(page([album(1), album(2)])).mockImplementationOnce(() => new Promise(resolve => { answer = resolve; }));
  await view(call);
  expect(call).toHaveBeenCalledWith("get_period_popularity", { fromYear: 2020, toYear: Math.min(2029, new Date().getFullYear()), type: "album", includeCompilations: false, offset: 0, limit: 50 });
  expect(titles()).toEqual(["Record 1", "Record 2"]);
  await press("1970s");
  expect(call).toHaveBeenLastCalledWith("get_period_popularity", expect.objectContaining({ fromYear: 1970, toYear: 1979 }));
  expect(document.body.textContent).toContain("Looking up albums ...");
  expect(titles()).toEqual(["Record 1", "Record 2"]);
  answer(page([album(3)]));
  await settle();
  expect(titles()).toEqual(["Record 3"]);
  document.querySelector<HTMLButtonElement>(".popular button.phone-row-main")!.click();
  expect(rows.open).toHaveBeenCalledWith(expect.objectContaining({ sourceUrl: `https://musicbrainz.org/release-group/${album(3).releaseGroupMbid}` }));
});

it("Cancel goes back to the period of the list that stayed; an error offers Retry", async () => {
  const call = vi.fn().mockResolvedValueOnce(page([album(1)])).mockImplementationOnce(() => new Promise(() => undefined))
    .mockRejectedValueOnce(new Error("down")).mockResolvedValueOnce(page([album(4)]));
  const { instance } = await view(call);
  await press("1970s");
  await press("Cancel");
  expect(instance.captureNavigation().popular!.filters.fromYear).toBe(2020);
  expect(titles()).toEqual(["Record 1"]);
  await press("1980s");
  expect(document.body.textContent).toContain("could not be loaded");
  expect(titles()).toEqual([]);
  await press("Retry");
  expect(titles()).toEqual(["Record 4"]);
});

it("lists each release group once when pages overlap, and keeps only the filters in a stripped snapshot", async () => {
  expect(mergePopular([album(1), album(2)], [album(2), album(3)]).map(item => item.rank)).toEqual([1, 2, 3]);
  const call = vi.fn().mockResolvedValueOnce(page([album(1), album(2)], 2)).mockResolvedValueOnce(page([album(2), album(3)]));
  const { instance } = await view(call);
  await press("Show more albums");
  expect(titles()).toEqual(["Record 1", "Record 2", "Record 3"]);
  const state = instance.captureNavigation();
  expect(artistPlacesSnapshotRows(state)).toBe(3);
  expect(stripArtistPlaces(state).popular).toEqual({ filters: defaultPopularFilters() });
});

it("is the shared list row: rank, artist and year, play on the cover and a ⋯ menu", async () => {
  await view(vi.fn().mockResolvedValue(page([album(1)])));
  const row = document.querySelector(".popular li.list-row")!;
  expect(row.textContent).toMatch(/1.*Record 1.*Band.*· 1975/);
  await press("Play album Record 1");
  expect(rows.play).toHaveBeenCalledWith(expect.objectContaining({ releaseGroupId: album(1).releaseGroupMbid }));
  await press("More actions for Record 1");
  expect(document.querySelector('.album-menu')?.textContent).toContain("Add to queue");
});

it("names periods and builds the ordinary release-group reference", () => {
  expect(periodLabel({ ...defaultPopularFilters(), ...periodYears("earlier") })).toBe("Before 1950");
  expect(periodLabel({ ...defaultPopularFilters(), fromYear: 1972, toYear: 1981 })).toBe("1972–1981");
  expect(popularRelease(album(1))).toMatchObject({ releaseGroupId: album(1).releaseGroupMbid, year: 1975, credits: [{ name: "Band", artist: null }] });
});
