// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import ArtistHistory from "./ArtistHistory.svelte";
import * as api from "./lib/api";

const row = (sessionId: string, playedAt: string, artist: string, id = sessionId) => ({
  sessionId, playedAt, provider: "local",
  track: { id, provider: "local", providerId: id, sourceUrl: "", artist, title: `Song ${id}`, favorite: false, provenance: {} },
});
let cleanup: (() => void) | undefined;
beforeEach(() => {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
});
afterEach(() => { cleanup?.(); cleanup = undefined; document.body.innerHTML = ""; vi.restoreAllMocks(); });

async function render(items: ReturnType<typeof row>[], key: string) {
  vi.spyOn(api, "call").mockImplementation((async (_cmd: string, args?: { options?: { limit?: number } }) =>
    ({ items: args?.options?.limit === 1 ? items.slice(0, 1) : items, total: items.length, hasMore: false })) as never);
  const target = document.body.appendChild(document.createElement("div"));
  const component = mount(ArtistHistory, { target, props: { artistKey: key, refs: [], names: ["Match Artist"] } });
  cleanup = () => unmount(component);
  for (let i = 0; i < 10; i++) await tick();
  await new Promise(resolve => setTimeout(resolve, 0)); await tick();
  return target;
}

describe("ArtistHistory", () => {
  it("shows only this artist's plays with a summary", async () => {
    const target = await render([row("1", new Date().toISOString(), "Match Artist"), row("2", new Date().toISOString(), "Other"), row("3", new Date().toISOString(), "Match Artist", "1")], "test:a");
    expect(target.textContent).toContain("Today");
    expect(target.textContent).toContain("Song 1");
    expect(target.textContent).not.toContain("Song 2");
    expect(target.querySelector(".history-summary")?.textContent).toContain("2 plays");
    const historyRequestCount = () => vi.mocked(api.call).mock.calls.filter(([name]) => name === "search_playback_history").length;
    const requestCount = historyRequestCount();
    const filter = target.querySelector<HTMLInputElement>('[aria-label="Filter artist history"]')!;
    expect(filter.closest(".sticky-toolbar")).toBe(target.querySelector(".artist-history")?.firstElementChild);
    filter.value = "No match";
    filter.dispatchEvent(new Event("input", { bubbles: true }));
    await tick();
    expect(target.textContent).toContain("No plays match this search.");
    expect(target.textContent).not.toContain("Song 1");
    filter.value = "song 1";
    filter.dispatchEvent(new Event("input", { bubbles: true }));
    await tick();
    expect(target.querySelector(".history-summary")?.textContent).toContain("2 plays");
    expect(historyRequestCount()).toBe(requestCount);
  });
  it("keeps the parent visible on a repeated chapter song", async () => {
    const item = row("1", new Date().toISOString(), "Match Artist");
    item.track.provenance = { chapter: { parentTrackId: "youtube:session", parentTitle: "Session" } };
    const target = await render([item, { ...item, sessionId: "2" }], "test:chapter");
    expect(target.querySelector(".most-played .chapter-link")?.textContent).toBe("from Session");
  });
  it("shows an empty state when never played", async () => {
    const target = await render([row("1", new Date().toISOString(), "Other")], "test:b");
    expect(target.textContent).toContain("haven't played this artist yet");
  });
});
