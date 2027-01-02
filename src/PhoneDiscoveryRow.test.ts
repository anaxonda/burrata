// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Match the components to the browser runtime used above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import ArtistPlaces from "./ArtistPlaces.svelte";
import LiveConcerts from "./LiveConcerts.svelte";
import WorksDiscovery from "./WorksDiscovery.svelte";
import StationSearch from "./StationSearch.svelte";
import { initialArtistPlaces } from "./lib/artist-places";
import * as phone from "./lib/phone.svelte";

let instance: ReturnType<typeof mount> | undefined;
afterEach(async () => {
  vi.restoreAllMocks();
  if (instance) await unmount(instance);
  instance = undefined;
  document.body.replaceChildren();
});

const types = [{ id: "concerts", label: "Concerts" }, { id: "works", label: "Works" }, { id: "places", label: "By place" }];
const call = vi.fn(async () => ({ items: [], artists: [], truncated: false, nextOffset: null }));

it.each([
  ["concerts", LiveConcerts, { allowed: true, entry: {}, request: call }, "Concerts"],
  ["works", WorksDiscovery, { call, onNavigate: () => {}, onBack: () => {} }, "Works"],
  ["places", ArtistPlaces, { call, entry: {}, initialState: initialArtistPlaces({}), onBack: () => {}, onNavigate: () => {}, onOpenArtist: () => {} }, "Artists by place"],
])("gives the phone %s page one row with its field and type button", async (type, component, props, label) => {
  vi.spyOn(phone, "isPhone").mockReturnValue(true);
  const chosen = vi.fn();
  const target = document.body.appendChild(document.createElement("div"));
  instance = mount(component as never, { target, props: { ...props, phoneNav: { types, type, onType: chosen } } as never });
  await tick();
  expect(target.querySelectorAll(".phone-search-row")).toHaveLength(1);
  expect(target.querySelector(".phone-search-row input")).not.toBeNull();
  const button = target.querySelector<HTMLButtonElement>(".phone-search-type")!;
  expect(button.getAttribute("aria-label")).toBe(`Show: ${label}`);
  button.click();
  await tick();
  const other = [...document.querySelectorAll<HTMLButtonElement>(".type-sheet button")].find(item => item.getAttribute("aria-pressed") === "false")!;
  other.click();
  await tick(); await tick();
  expect(chosen).toHaveBeenCalledTimes(1);
});

it("gives Radio on a phone one row with the station field, the type button and the filter button", async () => {
  vi.spyOn(phone, "isPhone").mockReturnValue(true);
  const target = document.body.appendChild(document.createElement("div"));
  instance = mount(StationSearch as never, { target, props: { results: () => {}, map: { onOpen: () => {} },
    phoneNav: { types, type: "radio", onType: () => {} } } as never });
  await tick();
  const row = target.querySelector(".phone-search-row")!;
  expect(row.querySelector('input[aria-label="Search internet radio"]')).not.toBeNull();
  expect(row.querySelector(".phone-search-type")).not.toBeNull();
  expect(row.querySelector(".list-header-options")).not.toBeNull();
  expect(target.querySelector(".station-toolbar")).toBeNull();
  // The view choice is with the station count, not in a row of its own.
  expect(target.querySelector('.station-results-heading [aria-label="Station directory view"]')).not.toBeNull();
});
