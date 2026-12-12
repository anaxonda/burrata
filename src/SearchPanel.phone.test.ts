// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime has no public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
const apiCall = vi.hoisted(() => vi.fn());
vi.mock("./lib/api", () => ({ call: apiCall, desktop: () => true }));
vi.mock("./lib/phone.svelte", () => ({ isPhone: () => true, PHONE_MAX_WIDTH: 700, PHONE_QUERY: "(max-width: 700px)" }));
import SearchPanel from "./SearchPanel.svelte";

let destroy: (() => void) | undefined;
const storage = new Map<string, string>();
Object.defineProperty(globalThis, "localStorage", { configurable: true, value: { getItem: (k: string) => storage.get(k) ?? null, setItem: (k: string, v: string) => storage.set(k, v), removeItem: (k: string) => storage.delete(k), clear: () => storage.clear() } });
const realMatchMedia = window.matchMedia;
beforeEach(() => {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
  window.matchMedia = ((query: string) => ({ matches: true, media: query, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {}, onchange: null, dispatchEvent: () => false })) as never;
  apiCall.mockResolvedValue({});
});
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; storage.clear(); apiCall.mockReset(); window.matchMedia = realMatchMedia; });
async function settle() { for (let i = 0; i < 8; i++) await Promise.resolve(); await tick(); }
function render(props: Record<string, unknown> = {}) {
  const target = document.createElement("div"); document.body.append(target);
  const searchSource = vi.fn(async () => ({ complete: true, results: [] }));
  const instance = mount(SearchPanel, { target, props: { initialSources: ["bandcamp"], availableSources: [{ id: "bandcamp", name: "Bandcamp", kinds: ["track"] }], searchSource, ...props } as never });
  destroy = () => unmount(instance);
  return { target, searchSource };
}

describe("SearchPanel on a phone", () => {
  it("submits the search when Enter (the keyboard's Go key) is pressed in the box", async () => {
    const { target, searchSource } = render();
    await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.value = "night"; input.dispatchEvent(new Event("input", { bubbles: true }));
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
    await settle();
    expect(searchSource).toHaveBeenCalled();
    expect(input.getAttribute("enterkeyhint")).toBe("search");
  });

  it("focuses the search box on open", async () => {
    const { target } = render();
    await settle();
    expect(document.activeElement).toBe(target.querySelector('[aria-label="Search music"]'));
  });

  it("keeps scope, sources, result type and sort in one Filters sheet with an active count", async () => {
    const { target } = render();
    await settle();
    const toolbar = target.querySelector<HTMLElement>(".search-toolbar")!;
    expect(toolbar.classList.contains("phone-sheet-open")).toBe(false);
    const count = () => Number(target.querySelector(".phone-filters-badge")?.textContent ?? 0);
    const before = count();
    target.querySelector<HTMLButtonElement>(".phone-filters-open")!.click();
    await settle();
    expect(toolbar.classList.contains("phone-sheet-open")).toBe(true);
    expect(target.querySelector(".phone-sheet-scrim")).not.toBeNull();
    target.querySelector<HTMLButtonElement>('[aria-label="Merged catalogs"]')?.click();
    await settle();
    expect(count()).toBe(before + 1);
    toolbar.querySelector<HTMLButtonElement>(".phone-sheet-head button")!.click();
    await settle();
    expect(toolbar.classList.contains("phone-sheet-open")).toBe(false);
  });

  it("shows recent searches as chips before typing", async () => {
    storage.set("burrata.discovery.search-history.v1", JSON.stringify({ version: 1, entries: [{ query: "aurora", mode: "online", sourceChoice: "all", kind: "all", customSourceIds: [], savedAt: Date.now() }] }));
    const { target } = render();
    await settle();
    const chips = [...target.querySelectorAll(".phone-recent-chip")].map(c => c.textContent);
    expect(chips).toContain("aurora");
    expect(target.querySelector("#search-history-menu")).toBeNull();
  });
});
