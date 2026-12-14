// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));

const calls: { command: string; args?: Record<string, unknown> }[] = [];
let saveAllowed = false;
vi.mock("./lib/api", () => ({
  capabilities: () => ({}),
  call: async (command: string, args?: Record<string, unknown>) => { calls.push({ command, args }); return command === "create_playlist" ? { playlistId: "srv1" } : {}; },
}));
vi.mock("./lib/web-device.svelte", () => ({ webDevice: { get allowed() { return { savePlaylistsOnServer: saveAllowed }; } } }));
import GuestPlaylistsPanel from "./GuestPlaylistsPanel.svelte";
import { GuestPlaylists, MemoryBackend } from "./lib/guest-playlists";

let instance: unknown;
afterEach(() => { if (instance) unmount(instance); instance = undefined; document.body.innerHTML = ""; calls.length = 0; saveAllowed = false; });
async function settle() { for (let i = 0; i < 8; i++) await Promise.resolve(); await new Promise((r) => setTimeout(r, 0)); await tick(); }
const byId = (id: string) => document.querySelector<HTMLElement>(`[data-testid="${id}"]`);
async function open(detail?: object) {
  const target = document.createElement("div");
  document.body.append(target);
  instance = mount(GuestPlaylistsPanel, { target, props: { store: new GuestPlaylists(new MemoryBackend()) } });
  await settle();
  window.dispatchEvent(new CustomEvent("burrata:guest-playlists", { detail }));
  await settle();
}

describe("GuestPlaylistsPanel", () => {
  it("shows the address note, creates a playlist with the chosen song and exports", async () => {
    await open({ trackId: "t1" });
    expect(byId("guest-playlists-note")!.textContent).toContain("If the address changes, export your playlists first");
    const input = document.querySelector<HTMLInputElement>("input")!;
    input.value = "Mine"; input.dispatchEvent(new Event("input", { bubbles: true }));
    byId("guest-playlist-create")!.click();
    await settle();
    expect(byId("guest-playlist")!.textContent).toContain("Mine · 1 song");
    expect(byId("guest-playlist-export")).not.toBeNull();
  });

  it("offers Save on the host only with the permission, and saves through the shared tools", async () => {
    await open();
    expect(byId("guest-playlist-save")).toBeNull();
    instance && unmount(instance); document.body.innerHTML = "";
    saveAllowed = true;
    await open({ trackId: "t1" });
    const input = document.querySelector<HTMLInputElement>("input")!;
    input.value = "Mine"; input.dispatchEvent(new Event("input", { bubbles: true }));
    byId("guest-playlist-create")!.click();
    await settle();
    byId("guest-playlist-save")!.click();
    await settle();
    expect(calls.map((c) => c.command)).toEqual(["create_playlist", "add_tracks_to_playlist"]);
  });
});
