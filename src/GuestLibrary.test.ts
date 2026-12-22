// @vitest-environment jsdom
// @ts-expect-error Use Svelte's browser runtime for the DOM fixture.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
// @ts-expect-error Match the Svelte runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import GuestLibrary from "./GuestLibrary.svelte";
import type { GuestLibraryAccess } from "./lib/my-permissions";

let cleanup: () => void = () => {};
beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  HTMLDialogElement.prototype.showModal ??= function () { this.setAttribute("open", ""); };
  HTMLDialogElement.prototype.close ??= function () { this.removeAttribute("open"); };
});
afterEach(() => { cleanup(); document.body.innerHTML = ""; vi.unstubAllGlobals(); });

const track = { id: "recording", provider: "jellyfin", providerId: "item", title: "Shared song", artist: "Artist", sourceUrl: "", favorite: false, provenance: {} };

async function library(access: GuestLibraryAccess, extras: Record<string, unknown> = {}) {
  const call = vi.fn(async (command: string) => command === "list_collections"
    ? [{ id: "chosen", name: "Shared mix", trackCount: 1 }, { id: "private", name: "Private mix", trackCount: 1 }]
    : { tracks: [track], total: 1 });
  const onPlay = vi.fn();
  const instance = mount(GuestLibrary, { target: document.body, props: { access, call, onPlay, ...extras } });
  cleanup = () => { void unmount(instance); };
  await settled();
  return { call, onPlay };
}

async function settled() {
  await tick();
  await new Promise(resolve => setTimeout(resolve, 10));
  await tick();
}

it("shows only granted source and playlist views and requests the selected library through its own tool", async () => {
  const { call, onPlay } = await library({
    jellyfin: true,
    playlists: { mode: "selected", playlists: ["chosen"] },
  });
  const sourceButtons = [...document.querySelectorAll<HTMLButtonElement>('[role="tablist"][aria-label="Shared library sources"] button')];
  expect(sourceButtons.map(button => button.textContent?.trim())).toEqual(["Playlists", "Jellyfin"]);
  expect(document.body.textContent).toContain("Shared mix");
  expect(document.body.textContent).not.toContain("Private mix");
  document.querySelector<HTMLButtonElement>(".guest-playlist-row")!.click();
  await settled();
  expect(call).toHaveBeenLastCalledWith("list_tracks_page",
    expect.objectContaining({ view: "collections", collectionId: "chosen" }));
  sourceButtons[1]!.click();
  await settled();
  expect(call).toHaveBeenLastCalledWith("browse_jellyfin", { query: "", offset: 0, limit: 100 });
  expect(document.body.textContent).not.toContain("Refresh catalog");
  document.querySelector<HTMLButtonElement>('button.track-title[aria-label="Play Shared song"]')!.click();
  expect(onPlay).toHaveBeenCalledWith(expect.objectContaining({ id: track.id }), expect.any(Array), 0);
  expect(call.mock.calls.map(([command]) => command)).toEqual(["list_collections", "list_tracks_page", "browse_jellyfin"]);
});

it("loads a saved-only library and issues no requests for an empty grant", async () => {
  let mounted = await library({ savedLibrary: true, playlists: { mode: "none" } });
  expect(mounted.call).toHaveBeenCalledOnce();
  expect(mounted.call).toHaveBeenCalledWith("list_tracks_page", expect.objectContaining({ view: "library" }));
  cleanup();
  mounted = await library({});
  expect(mounted.call).not.toHaveBeenCalled();
});

it("never creates a host playlist: the add sheet makes a browser one and groups both kinds", async () => {
  const playlistTool = vi.fn(async () => ({}));
  const { call } = await yours({ canCreate: true, playlistTool, editPlaylists: { mode: "selected", playlists: ["chosen"] } });
  expect(document.body.textContent).not.toContain("New host playlist");
  button("Shared mix")!.click();
  await settled();
  await addFirstRow();
  const select = document.querySelector<HTMLSelectElement>("dialog select")!;
  expect([...select.querySelectorAll("optgroup")].map(group => [group.label, group.textContent?.trim()])).toEqual([["Yours", "My mix"], ["Shared by the host", "Shared mix"]]);
  select.value = "";
  select.dispatchEvent(new Event("change", { bubbles: true }));
  await settled();
  const input = document.querySelector<HTMLInputElement>("dialog input")!;
  input.value = "Another";
  input.dispatchEvent(new Event("input", { bubbles: true }));
  call.mockImplementation(async (command: string) => command === "create_collection" ? { id: "guest:b", name: "Another", trackCount: 0 } as never : ([] as never));
  document.querySelector("dialog form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  await settled();
  expect(call).toHaveBeenCalledWith("create_collection", { name: "Another" });
  expect(call).toHaveBeenCalledWith("append_playlist_entries", { collectionId: "guest:b", tracks: [track] });
  expect(playlistTool).not.toHaveBeenCalled();
});

it("adds a recording only to a visible playlist covered by the edit grant", async () => {
  const playlistTool = vi.fn(async () => ({}));
  await library({ savedLibrary: true, playlists: { mode: "all" } }, {
    playlistTool, editPlaylists: { mode: "selected", playlists: ["chosen"] },
  });
  document.querySelector<HTMLButtonElement>('[aria-label="Actions for Shared song"]')!.click();
  await settled();
  const action = [...document.querySelectorAll<HTMLButtonElement>("button")]
    .find(button => button.textContent?.trim().startsWith("Add to playlist"));
  action!.click();
  await settled();
  const form = document.querySelector("dialog form")!;
  expect([...form.querySelectorAll("option")].map(row => row.textContent)).toEqual(["Shared mix"]);
  form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  await settled();
  expect(playlistTool).toHaveBeenCalledExactlyOnceWith("add_tracks_to_playlist", {
    playlistId: "chosen", trackIds: [track.id],
  });
});

it("exports just the open shared playlist through the browser’s file action", async () => {
  const { call } = await library({ playlists: { mode: "selected", playlists: ["chosen"] } }, { canExport: true });
  expect(document.body.textContent).not.toContain("Export playlist");
  document.querySelector<HTMLButtonElement>(".guest-playlist-row")!.click();
  await settled();
  await openActions();
  [...document.querySelectorAll<HTMLButtonElement>("button")]
    .find(button => button.textContent?.trim() === "Export playlist")!.click();
  await settled();
  expect(call).toHaveBeenLastCalledWith("export_portable_playlist", { collectionId: "chosen" });
});

async function yours(extras: Record<string, unknown> = {}) {
  const call = vi.fn(async (command: string) => command === "list_collections"
    ? [{ id: "chosen", name: "Shared mix", trackCount: 1 }, { id: "guest:a", name: "My mix", trackCount: 1 }]
    : { tracks: [track], total: 1 });
  const instance = mount(GuestLibrary, { target: document.body, props: {
    access: { playlists: { mode: "selected", playlists: ["chosen"] } }, call, onPlay: vi.fn(), browserPlaylists: true, ...extras } });
  cleanup = () => { void unmount(instance); };
  await settled();
  return { call };
}
const button = (text: string) => [...document.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent?.trim() === text);
const openActions = async (label = "Playlist actions") => { document.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`)!.click(); await settled(); };
async function addFirstRow() {
  document.querySelector<HTMLButtonElement>('[aria-label="Actions for Shared song"]')!.click();
  await settled();
  [...document.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent?.trim().startsWith("Add to playlist"))!.click();
  await settled();
}

it("lists shared and own playlists in two groups and opens one of the guest's own", async () => {
  const { call } = await yours();
  expect(document.body.textContent).toContain("Shared by the host");
  expect(document.body.textContent).toContain("Yours");
  expect(document.body.textContent).toContain("Saved on this device");
  button("My mix")!.click();
  await settled();
  expect(call).toHaveBeenLastCalledWith("list_tracks_page", expect.objectContaining({ collectionId: "guest:a" }));
  await openActions();
  expect([...document.querySelectorAll('[role="menuitem"]')].map(item => item.textContent?.trim())).toEqual(["Export", "Rename", "Delete"]);
});

it("offers Save to host only when the host allows saving playlists", async () => {
  await yours();
  button("My mix")!.click();
  await settled();
  await openActions();
  expect(button("Save to host")).toBeUndefined();
  cleanup(); document.body.innerHTML = "";
  await yours({ canCreate: true, playlistTool: vi.fn() });
  button("My mix")!.click();
  await settled();
  await openActions();
  expect(button("Save to host")).toBeTruthy();
});

it("imports from the Yours section menu", async () => {
  await yours();
  const chooser = document.querySelector<HTMLInputElement>('input[type="file"]')!;
  const opened = vi.spyOn(chooser, "click").mockImplementation(() => {});
  expect(button("Import")).toBeUndefined();
  await openActions("Your playlists actions");
  button("Import")!.click();
  expect(opened).toHaveBeenCalledOnce();
});
