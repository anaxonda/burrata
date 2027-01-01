// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime has no public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import FilterPanelHarness from "./FilterPanelHarness.svelte";
import { fromLegacy, toLegacy, trackListSpec } from "./lib/list-filter-bridge";
import { applyFilters, defaultState, describe as chips, durationRange, loadState, sanitize, saveState, type ListFilterState } from "./lib/list-filters";
import { chip, durationInput, typeDuration } from "./test-list-controls";

const spec = trackListSpec({ id: "length-test", sorts: [{ id: "title", label: "Title" }], length: true });
let destroy: (() => void) | undefined;
const storage = new Map<string, string>();
Object.defineProperty(globalThis, "localStorage", { configurable: true, value: { getItem: (k: string) => storage.get(k) ?? null, setItem: (k: string, v: string) => storage.set(k, v), removeItem: (k: string) => storage.delete(k), clear: () => storage.clear() } });
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; storage.clear(); });

function panel(initial: ListFilterState = defaultState(spec)) {
  let state = initial;
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(FilterPanelHarness, { target, props: { spec, initial, onchange: (next: ListFilterState) => { state = next; } } });
  destroy = () => unmount(instance);
  return { target, state: () => state };
}
const seconds = [60, 150, 200, 360, 700];
const kept = (state: ListFilterState) => applyFilters(seconds, spec, state, { seconds: value => value });
const lengthChip = (state: ListFilterState) => chips(spec, state).find(entry => entry.id === "length")?.label;

describe("typed length", () => {
  it("fills the fields from a preset and deselects it when something else is typed", async () => {
    const { target, state } = panel();
    chip(target, "3–10 min")!.click(); await tick();
    expect(durationInput(target, "Minimum")!.value).toBe("3:00");
    expect(durationInput(target, "Maximum")!.value).toBe("10:00");
    await typeDuration(target, "Maximum", "6:00");
    expect(state().length).toBe("");
    expect(chip(target, "3–10 min")!.getAttribute("aria-pressed")).toBe("false");
    expect(state().bounds).toEqual({ min: "3:00", max: "6:00" });
    expect(lengthChip(state())).toBe("3:00–6:00");
    expect(kept(state())).toEqual([200, 360]);
  });

  it("selects the preset whose bounds are typed, and clearing both fields means any length", async () => {
    const { target, state } = panel();
    await typeDuration(target, "Minimum", "3:00");
    await typeDuration(target, "Maximum", "10:00");
    expect(state().length).toBe("medium");
    expect(state().bounds).toBeUndefined();
    await typeDuration(target, "Minimum", "");
    await typeDuration(target, "Maximum", "");
    expect(state()).toMatchObject({ length: "" });
    expect(state().bounds).toBeUndefined();
    expect(kept(state())).toEqual(seconds);
  });

  it("accepts seconds, and marks but does not apply invalid or reversed values", async () => {
    const { target, state } = panel();
    await typeDuration(target, "Minimum", "150");
    expect(kept(state())).toEqual([150, 200, 360, 700]);
    await typeDuration(target, "Maximum", "abc");
    expect(durationInput(target, "Maximum")!.getAttribute("aria-invalid")).toBe("true");
    expect(durationInput(target, "Minimum")!.getAttribute("aria-invalid")).toBe("false");
    expect(target.textContent).toContain("Use seconds or mm:ss");
    expect(kept(state())).toEqual([150, 200, 360, 700]);
    await typeDuration(target, "Maximum", "1:00");
    expect(target.textContent).toContain("From is longer than To");
    expect(durationInput(target, "Minimum")!.getAttribute("aria-invalid")).toBe("true");
    expect(kept(state())).toEqual(seconds);
    expect(lengthChip(state())).toBeUndefined();
    // Junk can still be reset.
    target.querySelector<HTMLButtonElement>(".fp-reset")!.click(); await tick();
    expect(state().bounds).toBeUndefined();
    expect(durationInput(target, "Minimum")!.value).toBe("");
  });

  it("survives the legacy page variables and saved states, old and new", () => {
    const custom = fromLegacy(spec, { sort: "title", dir: "asc", minDuration: "2:30", maxDuration: "6:00" });
    expect(toLegacy(custom)).toMatchObject({ minDuration: "2:30", maxDuration: "6:00" });
    expect(sanitize(spec, JSON.parse(JSON.stringify(custom))).bounds).toEqual({ min: "2:30", max: "6:00" });
    const old = sanitize(spec, { sort: "title", length: "short" });
    expect(old.bounds).toBeUndefined();
    expect(toLegacy(old)).toMatchObject({ minDuration: "", maxDuration: "3:00" });
    expect(durationRange("9:00", "1:00")).toEqual({});
    expect(durationRange("90", "")).toEqual({ minDurationSeconds: 90 });
  });
});

describe("page-kept fields", () => {
  const own = { id: "year-test", sorts: [{ id: "name", label: "Name" }], extras: [{ id: "year", label: "Year", section: "show" as const, input: "number" as const, maxLength: 4, transient: true, choices: [] }] };

  it("takes up to four digits for a year and never saves it with the panel", async () => {
    let state = defaultState(own);
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(FilterPanelHarness, { target, props: { spec: own, initial: state, onchange: (next: ListFilterState) => { state = next; saveState(own, next); } } });
    destroy = () => unmount(instance);
    const input = target.querySelector<HTMLInputElement>('input[aria-label="Year"]')!;
    input.value = "19a98 7"; input.dispatchEvent(new Event("input", { bubbles: true })); await tick();
    expect(input.value).toBe("1998");
    expect(state.extras.year).toBe("1998");
    // Restoring saved panel state must leave the page's own value alone.
    expect("year" in loadState(own).extras).toBe(false);
    expect(localStorage.getItem("burrata.list-filter.year-test")).not.toContain("1998");
  });

  it("offers a default for all lists only where there is a sort or view to save", () => {
    expect(panel().target.textContent).toContain("Use this sort and view for all lists");
    destroy?.(); document.body.innerHTML = "";
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(FilterPanelHarness, { target, props: { spec: { id: "no-order", length: true }, initial: defaultState({ id: "no-order" }), onchange: () => {} } });
    destroy = () => unmount(instance);
    expect(target.querySelector(".fp-link")).toBeNull();
  });
});

it("applies validated release bounds together and clears them with Reset", async () => {
  const releaseSpec = { ...spec, release: true };
  const onchange = vi.fn();
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(FilterPanelHarness, { target, props: { spec: releaseSpec, initial: defaultState(releaseSpec), onchange } });
  destroy = () => unmount(instance);
  const from = target.querySelector<HTMLInputElement>('[aria-label="Released from"]')!;
  const through = target.querySelector<HTMLInputElement>('[aria-label="Released through"]')!;
  const apply = target.querySelector<HTMLButtonElement>(".fp-release-apply")!;
  async function type(input: HTMLInputElement, value: string) {
    input.value = value;
    input.dispatchEvent(new Event("input", { bubbles: true }));
    await tick();
  }

  await type(from, "1900-02-29");
  expect(from.getAttribute("aria-invalid")).toBe("true");
  expect(apply.disabled).toBe(true);
  await type(from, "1985");
  await type(through, "1996-11");
  expect(onchange).not.toHaveBeenCalled();

  through.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  await tick();
  const applied = onchange.mock.lastCall?.[0];
  expect(applied).toMatchObject({ releaseFrom: "1985", releaseTo: "1996-11" });
  expect(chips(releaseSpec, applied)).toEqual(expect.arrayContaining([expect.objectContaining({ id: "released" })]));

  target.querySelector<HTMLButtonElement>(".fp-reset")!.click();
  await tick();
  expect(onchange.mock.lastCall?.[0].releaseFrom).toBeUndefined();
  expect(onchange.mock.lastCall?.[0].releaseTo).toBeUndefined();
  expect(from.value).toBe("");
  expect(through.value).toBe("");
});
