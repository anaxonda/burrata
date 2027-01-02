// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Match the component to the browser runtime used above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import RegionalSongChart from "./RegionalSongChart.svelte";
import { CHART_TRACK_ACTIONS } from "./lib/chart-track-actions";
import { applyChartFilter, chartFilterState, chartSongTrack } from "./lib/regional-song-chart";
import { initialRegionalChart, type RegionalChart } from "./lib/regional-song-chart-types";

const chart: RegionalChart = {
  countryCode: "CL", asOf: "2026-12-30", windowDays: 7, countryUrl: "", worldUrl: "",
  entries: Array.from({ length: 200 }, (_, index) => ({
    rank: index + 1, artist: "Fixture Artist", title: `Fixture ${index + 1}`,
    worldRank: index === 0 ? 12 : null, comparison: index === 0 ? "matched" : "unmatched",
  })),
};

let app: ReturnType<typeof mount> | undefined;
afterEach(async () => { if (app) await unmount(app); app = undefined; document.body.innerHTML = ""; });
const settle = async () => { for (let i = 0; i < 5; i++) await new Promise(resolve => setTimeout(resolve, 0)); };

function show(props: Record<string, unknown> = {}, actions: Record<string, unknown> = {}) {
  app = mount(RegionalSongChart, {
    target: document.body,
    props: { call: vi.fn(), selectedCountries: [], state: { ...initialRegionalChart(), countryCode: "CL", result: chart }, ...props } as never,
    context: new Map([[CHART_TRACK_ACTIONS, () => actions]]),
  });
}

it("shows the chart as songs that play, with the chart as the queue and the world rank beside each", async () => {
  const onPlay = vi.fn(), onFavorite = vi.fn();
  show({}, { onPlay, onFavorite });
  await settle();
  expect(document.body.textContent).toContain("World #12 · +11 places");
  expect(document.body.textContent).toContain("No world match");
  expect(document.body.textContent).not.toContain("Fixture 26");
  document.querySelector<HTMLButtonElement>('[aria-label="Play Fixture 3"]')!.click();
  await settle();
  const [track, list, index] = onPlay.mock.calls[0]!;
  expect(index).toBe(2);
  expect(list).toHaveLength(200);
  expect(track).toMatchObject({ provider: "radio_song", title: "Fixture 3", artist: "Fixture Artist" });
  document.querySelector<HTMLButtonElement>('[aria-label*="Fixture 1"][aria-label*="Liked Songs"]')!.click();
  expect(onFavorite.mock.calls[0]![0].id).toBe(chartSongTrack(chart.entries[0]!, "CL").id);
});

it("leaves country and order to the page's filter window when asked to", async () => {
  show({ externalFilters: true });
  await settle();
  expect(document.querySelector("select")).toBeNull();
  const state = { ...initialRegionalChart(), countryCode: "CL", result: chart, visible: 75 };
  const filters = chartFilterState(state);
  expect(applyChartFilter(state, { ...filters, sort: "higher" })).toMatchObject({ sort: "higher", visible: 25, result: chart });
  expect(applyChartFilter(state, { ...filters, extras: { country: "AR" } })).toMatchObject({ countryCode: "AR", result: null });
  expect(applyChartFilter(state, filters)).toBe(state);
});

it("names a chart song as a radio observation of it would", () => {
  const track = chartSongTrack({ artist: " Fixture Artist ", title: "Song" }, "CL");
  expect(track.id).toMatch(/^radio_song:[a-f0-9]{64}$/);
  expect(track.id).toBe(chartSongTrack({ artist: "fixture artist", title: "SONG" }, "AR").id);
});

it("takes the country from the page when it has one, without a chooser of its own", async () => {
  const props = $state({ call: vi.fn(), selectedCountries: ["AR"] as string[], state: { ...initialRegionalChart(), countryCode: "CL", result: chart } });
  app = mount(RegionalSongChart, { target: document.body, props: props as never });
  await settle();
  expect(document.querySelector('[aria-label="Chart country"], select option[value="AR"]')).toBeNull();
  expect(document.body.textContent).not.toContain("Fixture 3");
  props.selectedCountries = ["CL"];
  await settle();
  document.querySelector<HTMLFormElement>(".song-chart form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  await settle();
  expect(props.call).toHaveBeenCalledWith("get_regional_song_chart", { countryCode: "CL" });
});
