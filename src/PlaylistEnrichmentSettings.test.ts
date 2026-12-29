// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import PlaylistEnrichmentSettings from "./PlaylistEnrichmentSettings.svelte";

let cleanup: (() => void) | undefined;
afterEach(() => { cleanup?.(); cleanup = undefined; document.body.innerHTML = ""; });
const settle = async () => { for (let i = 0; i < 4; i++) { await Promise.resolve(); await tick(); } };

describe("PlaylistEnrichmentSettings", () => {
  it("shows progress and turns the job off and on", async () => {
    let enabled = true;
    const call = vi.fn(async (command: string, args?: Record<string, unknown>) => {
      if (command === "set_playlist_enrichment_enabled") enabled = Boolean(args?.enabled);
      return { enabled, paused: false, running: false, playlists: 26, tracks: 388, done: 12, remaining: 300, skipped: 4 };
    });
    const instance = mount(PlaylistEnrichmentSettings, { target: document.body, props: { call, desktop: true } as never });
    cleanup = () => unmount(instance);
    await settle();
    expect(call).toHaveBeenCalledWith("get_playlist_enrichment_status");
    expect(document.querySelector(".setting-row-text")?.textContent).toContain("Looks up songs in public catalogs");
    expect(document.body.textContent).toContain("12 done · 300 remaining · 4 skipped");
    const toggle = document.querySelector<HTMLInputElement>('input[aria-label="Enrich playlist tracks"]')!;
    expect(toggle.checked).toBe(true);
    toggle.click();
    await settle();
    expect(call).toHaveBeenCalledWith("set_playlist_enrichment_enabled", { enabled: false });
    expect(document.body.textContent).toContain("Playlist track enrichment is off.");
  });
});
