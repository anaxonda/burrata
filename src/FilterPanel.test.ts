// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import FilterPanel from "./FilterPanel.svelte";
import ListStatusLine from "./ListStatusLine.svelte";
import { gridCardPrefs } from "./lib/grid-card-prefs.svelte";
import { defaultState, type ListFilterSpec, type ListFilterState } from "./lib/list-filters";

const full: ListFilterSpec = { id: "p", sorts: [{ id: "recent" }, { id: "title" }], defaultSort: "recent", defaultDir: "desc", show: ["liked", "downloaded"], sources: [{ id: "spotify", label: "Spotify" }], types: ["live"], length: true, views: ["list", "grid"], groups: ["none", "album"] };

/** Mount with a plain bound value; every change remounts so the DOM reflects the new state (no rune needed in a .ts test). */
function setup(spec: ListFilterSpec, count?: number) {
  const box = { filter: defaultState(spec), changes: 0, instance: undefined as unknown };
  const render = () => {
    if (box.instance) void unmount(box.instance);
    document.body.innerHTML = "";
    box.instance = mount(FilterPanel, { target: document.body, props: { spec, filter: box.filter, count, onchange: (next: ListFilterState) => { box.filter = next; box.changes++; render(); } } });
  };
  render();
  return { box, done: () => { void unmount(box.instance); document.body.innerHTML = ""; } };
}
const headings = () => [...document.querySelectorAll("h3")].map(h => h.textContent);
const chip = (label: string) => [...document.querySelectorAll<HTMLButtonElement>(".fp-chip")].find(b => b.textContent === label)!;

describe("FilterPanel", () => {
  it("offers card size and Detailed cards in the View section for grid-capable lists", async () => {
    const a = setup({ id: "g", views: ["list", "grid"], gridCards: true });
    expect(headings()).toEqual(["View"]);
    chip("Large").click();
    expect(gridCardPrefs.size).toBe("large");
    await tick();
    expect(document.querySelector('[aria-label="Card size"] [aria-checked="true"]')?.textContent).toBe("Large");
    gridCardPrefs.size = "medium";
    chip("Detailed cards").click();
    expect(gridCardPrefs.detailed).toBe(true);
    gridCardPrefs.detailed = false;
    a.done();
    const b = setup({ id: "n", views: ["list", "grid"] });
    expect(document.querySelector(".fp-detailed")).toBeNull();
    b.done();
  });
  it("shows only the supported sections in fixed order, with the live count", () => {
    const a = setup(full, 312);
    expect(headings()).toEqual(["Sort", "Show", "Source", "Type", "Length", "View", "Group"]);
    expect(document.querySelector(".fp-count")?.textContent).toBe("312 tracks");
    a.done();
    const b = setup({ id: "q", show: ["liked"] });
    expect(headings()).toEqual(["Show"]);
    b.done();
  });
  it("applies immediately, exposes aria state, and resets", () => {
    const a = setup(full);
    expect(chip("Liked").getAttribute("aria-pressed")).toBe("false");
    chip("Liked").click();
    expect(a.box.filter.show).toEqual(["liked"]); expect(chip("Liked").getAttribute("aria-pressed")).toBe("true");
    const radios = document.querySelectorAll('[role="radiogroup"][aria-label="Sort by"] [role="radio"]');
    expect(radios).toHaveLength(2); expect(radios[0].getAttribute("aria-checked")).toBe("true");
    (radios[1] as HTMLElement).click();
    expect(a.box.filter).toMatchObject({ sort: "title", dir: "asc" });
    document.querySelector<HTMLButtonElement>(".fp-dir")!.click();
    expect(a.box.filter.dir).toBe("desc");
    chip("Under 3 min").click(); chip("Spotify").click(); chip("Live").click();
    expect(a.box.filter).toMatchObject({ length: "short", sources: ["spotify"], types: ["live"] });
    document.querySelector<HTMLButtonElement>(".fp-reset")!.click();
    expect(a.box.filter).toEqual(defaultState(full)); expect(document.querySelector<HTMLButtonElement>(".fp-reset")!.disabled).toBe(true);
    a.done();
  });
  it("Reset stays enabled for page filters outside the spec and clears them", () => {
    let external = true;
    document.body.innerHTML = "";
    const instance = mount(FilterPanel, { target: document.body, props: { spec: full, filter: defaultState(full), externalActive: true, onExternalReset: () => { external = false; } } });
    const reset = document.querySelector<HTMLButtonElement>(".fp-reset")!;
    expect(reset.disabled).toBe(false);
    reset.click();
    expect(external).toBe(false);
    void unmount(instance); document.body.innerHTML = "";
  });

  it("Downloaded and Not downloaded exclude each other", () => {
    const spec: ListFilterSpec = { id: "d", show: ["downloaded", "not-downloaded"] };
    const a = setup(spec);
    chip("Downloaded").click(); chip("Not downloaded").click();
    expect(a.box.filter.show).toEqual(["not-downloaded"]);
    a.done();
  });
});

describe("ListStatusLine", () => {
  const status = () => document.querySelector('[data-testid="list-status-line"]');
  const show = (filter: ListFilterState) => { document.body.innerHTML = ""; return mount(ListStatusLine, { target: document.body, props: { spec: full, filter, shown: 312, total: 1840 } }); };
  it("is hidden by default and for sort-only changes, and shown with counts when filtered", async () => {
    let i = show(defaultState(full)); expect(status()).toBeNull(); void unmount(i);
    i = show({ ...defaultState(full), sort: "title", dir: "asc" }); expect(status()).toBeNull(); void unmount(i);
    i = show({ ...defaultState(full), show: ["liked"], sources: ["spotify"] }); await tick();
    expect(status()?.textContent).toMatch(/312 of 1,840 tracks · 2 filters\s*·\s*Reset/);
    expect(status()?.closest("header,.list-header")).toBeNull();
    void unmount(i); document.body.innerHTML = "";
  });
  it("Reset restores defaults", async () => {
    const props = { spec: full, filter: { ...defaultState(full), show: ["liked" as const] }, shown: 3, onReset: (s: ListFilterState) => { got = s; } };
    let got: ListFilterState | undefined;
    const i = mount(ListStatusLine, { target: document.body, props });
    document.querySelector<HTMLButtonElement>(".list-status-line button")!.click(); await tick();
    expect(got).toEqual(defaultState(full));
    void unmount(i); document.body.innerHTML = "";
  });
});
