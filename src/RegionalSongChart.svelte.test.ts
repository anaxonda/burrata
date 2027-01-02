// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Match the component to the browser runtime used above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import RegionalSongChart from "./RegionalSongChart.svelte";
import { CHART_TRACK_ACTIONS } from "./lib/chart-track-actions";
import { applyChartFilter, chartFilterSpec, chartFilterState, chartRankText, chartSongTrack } from "./lib/regional-song-chart";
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
  expect(document.body.textContent).toContain("#12 worldwide");
  expect(document.body.textContent).not.toMatch(/No world match|places/);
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

it("changes order and country through the filter values, and Reset keeps the country", () => {
  const state = { ...initialRegionalChart(), countryCode: "CL", result: chart, visible: 75 };
  const filters = chartFilterState(state);
  expect(applyChartFilter(state, { ...filters, sort: "higher" })).toMatchObject({ sort: "higher", visible: 25, result: chart });
  expect(applyChartFilter(state, { ...filters, extras: { country: "AR" } })).toMatchObject({ countryCode: "AR", result: null });
  expect(applyChartFilter(state, { ...filters, extras: { country: "" } })).toBe(state);
  expect(applyChartFilter(state, filters)).toBe(state);
});

it("offers no direction for the chart's orders", () => {
  expect(chartFilterSpec.sorts!.every(sort => sort.fixed)).toBe(true);
});

it("names a chart song as a radio observation of it would", () => {
  const track = chartSongTrack({ artist: " Fixture Artist ", title: "Song" }, "CL");
  expect(track.id).toMatch(/^radio_song:[a-f0-9]{64}$/);
  expect(track.id).toBe(chartSongTrack({ artist: "fixture artist", title: "SONG" }, "AR").id);
});

it("loads the list when shown, follows the page's countries and keeps a country picked since", async () => {
  const props = $state({ call: vi.fn(async (_command: string, args: { countryCode: string }) => ({ ...chart, countryCode: args.countryCode })), selectedCountries: ["AR"] as string[], state: { ...initialRegionalChart(), countryCode: "CL", result: chart as RegionalChart | null } });
  app = mount(RegionalSongChart, { target: document.body, props: props as never });
  await settle();
  expect(props.call.mock.calls.map(call => call[1])).toEqual([{ countryCode: "AR", worldRanks: false }, { countryCode: "AR" }]);
  expect(document.body.querySelector("select, form")).toBeNull();
  props.state = { ...props.state, countryCode: "FI", result: null };
  await settle();
  expect(props.state.countryCode).toBe("FI");
  props.selectedCountries = ["CL"];
  await settle();
  expect(props.state.countryCode).toBe("CL");
  expect(props.call.mock.calls.map(call => call[1].countryCode)).toEqual(["AR", "AR", "FI", "FI", "CL", "CL"]);
});

it("shows the country's list at once and adds the worldwide ranks to the same rows", async () => {
  const bare: RegionalChart = { ...chart, worldAvailable: false, entries: chart.entries.map(row => ({ ...row, worldRank: null, comparison: "unmatched" as const })) };
  let finish: (value: RegionalChart) => void = () => {};
  const call = vi.fn((_command: string, args: { worldRanks?: boolean }) => args.worldRanks === false ? Promise.resolve(bare) : new Promise<RegionalChart>(resolve => { finish = resolve; }));
  show({ call, state: { ...initialRegionalChart(), countryCode: "CL" } });
  await settle();
  const titles = () => [...document.querySelectorAll(".song-chart li[data-track-index] strong")].map(node => node.textContent);
  const first = titles();
  expect(first).toHaveLength(25);
  expect(document.body.textContent).not.toContain("worldwide");
  finish({ ...chart, worldAvailable: true });
  await settle();
  expect(titles()).toEqual(first);
  expect(document.body.textContent).toContain("#12 worldwide");
  expect(call).toHaveBeenCalledTimes(2);
});

it("shows no worldwide part for a song without a rank there, and offers Retry when the list fails", async () => {
  expect(chartRankText(chart.entries[0]!)).toBe("#12 worldwide");
  expect(chartRankText(chart.entries[1]!)).toBeNull();
  let offline = true;
  const call = vi.fn(async () => { if (offline) throw new Error("offline"); return chart; });
  show({ call, state: { ...initialRegionalChart(), countryCode: "CL" } });
  await settle();
  expect(call).toHaveBeenCalledTimes(2);
  offline = false;
  [...document.querySelectorAll("button")].find(button => button.textContent?.trim() === "Retry")!.click();
  await settle();
  expect(document.body.textContent).toContain("Fixture 2");
  expect(call).toHaveBeenCalledTimes(4);
});
