// @vitest-environment jsdom
// @ts-expect-error Svelte browser runtime.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Svelte browser runtime.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
vi.mock("./lib/phone.svelte", () => ({ isPhone: () => true, PHONE_MAX_WIDTH: 699, PHONE_QUERY: "" }));
import AlbumDetailView from "./AlbumDetailView.svelte";
import type { Track } from "./lib/types";

const tracks: Track[] = [1, 2].map(n => ({ id: `t${n}`, provider: "local", providerId: `${n}`, title: `Song ${n}`, artist: "Artist", album: "Album", sourceUrl: "", favorite: false, provenance: {} }));
let cleanup: (() => void) | undefined;
afterEach(() => { cleanup?.(); cleanup = undefined; document.body.innerHTML = ""; });
function render(extra: Record<string, unknown> = {}) {
  const calls: Record<string, unknown[]> = { queue: [], playlist: [], save: [], saveAll: [], download: [] };
  const props = {
    metadata: { title: "Love & Hate", artistNames: ["Artist"], trackCountLabel: "10 tracks", sourceUrl: "https://example.com/a", sourceLabel: "Spotify" },
    albumTracks: tracks, analysisIdentity: "album:1", ownershipTotal: 2,
    onPlayAlbum: vi.fn(), onQueueAlbum: (items: Track[]) => calls.queue!.push(items),
    onAddAlbumToPlaylist: (items: Track[]) => calls.playlist!.push(items),
    onSaveAlbum: (items: Track[]) => calls.save!.push(items), onSaveLoadedTracks: (items: Track[]) => calls.saveAll!.push(items),
    onDownloadAlbum: (items: Track[]) => calls.download!.push(items),
    trackListProps: { tracks, onSelect: vi.fn(), onAddSelectedToPlaylist: vi.fn() },
    sortOptions: [{ value: "sourceOrder", label: "Track number" }, { value: "title", label: "Title" }], onSortChange: vi.fn(), onFilterChange: vi.fn(),
    visibleTrackCount: 2, ...extra,
  };
  const instance = mount(AlbumDetailView, { target: document.body, props: props as never });
  cleanup = () => unmount(instance);
  return calls;
}
const sheet = () => document.querySelector<HTMLDialogElement>("dialog.phone-sheet");
const rows = () => [...(sheet()?.querySelectorAll<HTMLElement>(".sheet-row") ?? [])].map(row => row.textContent!.replace(/[›\s]+/g, " ").trim());
const row = (text: string) => [...sheet()!.querySelectorAll<HTMLElement>(".sheet-row")].find(item => item.textContent!.includes(text))!;
const flush = async () => { for (let i = 0; i < 6; i++) await Promise.resolve(); await tick(); };

describe("phone album action sheet", () => {
  it("opens a bottom sheet from the dots, lists plain action rows, and expands nothing inline", async () => {
    render(); await tick();
    expect(document.querySelector(".hero-actions")).toBeNull();
    expect(document.querySelector(".track-controls")).toBeNull();
    document.querySelector<HTMLButtonElement>('[aria-label="More album actions for Love & Hate"]')!.click(); await tick();
    expect(sheet()).not.toBeNull();
    expect(rows()).toEqual(["Add to queue", "Add to playlist…", "Save to Library", "Select tracks", "Open Spotify source", "Measure the whole album now", "Download album", "Add album note"]);
    expect(document.querySelector(".hero-actions")).toBeNull();
  });
  it("runs queue, playlist and save actions with the album tracks and closes the sheet", async () => {
    const calls = render(); await tick();
    for (const [label, key] of [["Add to queue", "queue"], ["Add to playlist…", "playlist"], ["Save to Library", "save"]] as const) {
      document.querySelector<HTMLButtonElement>('[aria-label="More album actions for Love & Hate"]')!.click(); await tick();
      row(label).click(); await flush();
      expect(calls[key], label).toHaveLength(1);
      expect(sheet()).toBeNull();
    }
  });
  it("never offers Save loaded tracks, even for a partial album", async () => {
    render({ analysisScopeComplete: false }); await tick();
    document.querySelector<HTMLButtonElement>('[aria-label="More album actions for Love & Hate"]')!.click(); await tick();
    expect(rows()).not.toContain("Save all tracks");
    expect(rows()).not.toContain("Save loaded tracks");
  });
  it("runs Download album directly with the album tracks and closes the sheet", async () => {
    const calls = render(); await tick();
    document.querySelector<HTMLButtonElement>('[aria-label="More album actions for Love & Hate"]')!.click(); await tick();
    row("Download album").click(); await flush();
    expect(calls.download).toHaveLength(1);
    expect(calls.download[0]).toHaveLength(2);
    expect(sheet()).toBeNull();
  });
  it("moves Select into the sheet and starts selecting", async () => {
    render(); await tick();
    expect(document.querySelector('[aria-label="Select tracks"]')).toBeNull();
    document.querySelector<HTMLButtonElement>('[aria-label="More album actions for Love & Hate"]')!.click(); await tick();
    row("Select tracks").click(); await flush();
    expect(document.querySelector(".playlist-selection-actions .cancel-selection")).not.toBeNull();
  });
  it("shows the shared search field and a Sort & filter sheet", async () => {
    render(); await tick();
    expect(document.querySelector('input[aria-label="Filter tracks"]')?.getAttribute("placeholder")).toBe("Filter 2 tracks…");
    document.querySelector<HTMLButtonElement>('[aria-label="Sort and filter"]')!.click(); await tick();
    expect(sheet()!.querySelector("h2")?.textContent).toBe("Sort & filter");
    // Sort has its own toolbar button (SortMenu); the Sort & filter sheet holds only the filters.
    expect(document.querySelector(".sort-menu-button")).not.toBeNull();
    expect(sheet()!.querySelector('[aria-label="Sort by"]')).toBeNull();
    expect([...sheet()!.querySelectorAll(".fp-chip")].some(chip => chip.textContent === "With notes")).toBe(true);
  });
});
