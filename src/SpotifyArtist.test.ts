// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import SpotifyArtist from "./SpotifyArtist.svelte";
import { providerNavigationSnapshots } from "./lib/provider-navigation-snapshots";

beforeEach(() => {
  globalThis.ResizeObserver = class {observe() {} unobserve() {} disconnect() {}} as unknown as typeof ResizeObserver;
  Object.defineProperty(HTMLDialogElement.prototype, "showModal", {configurable: true, value: function(this: HTMLDialogElement) {this.setAttribute("open", "");}});
});

let destroy: (() => void) | undefined;
let activeInstance: {captureNavigationSnapshot:(key:string)=>string;restoreNavigationSnapshot:(key:string)=>Promise<void>};
beforeEach(() => {
  providerNavigationSnapshots.clear();
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => { callback(0); return 1; });
});
afterEach(() => { vi.unstubAllGlobals(); destroy?.(); destroy = undefined; document.body.innerHTML = ""; });
async function settle() { for (let i = 0; i < 10; i++) await Promise.resolve(); await tick(); }
function deferred<T = unknown>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(done => { resolve = done; });
  return { promise, resolve };
}
const album = (id: string, title: string) => ({ id, title, url: `https://open.spotify.com/album/${id}`, artists: ["Fixture Artist"] });
const track = (id: string, title: string) => ({ id, title, artist: "Fixture Artist", album: "Release", durationSeconds: 180, source: "spotify" });
function render(call: (command: string, args: Record<string, unknown>) => Promise<unknown>, onPlay?: (track: unknown, list: unknown[], index: number) => void, artistId = "artist-id", extra: Record<string, unknown> = {}) {
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(SpotifyArtist, { target, props: { artistId, call, onPlay, ...extra } });
  activeInstance = instance;
  destroy = () => unmount(instance);
  return target;
}

const sortRow = (root: ParentNode, scope: string, id: string) => root.querySelector<HTMLElement>(`${scope} [data-sort="${id}"]`)!;
const pickSort = (root: ParentNode, scope: string, id: string) => sortRow(root, scope, id).click();
const sortChecked = (root: ParentNode, scope: string) => root.querySelector<HTMLElement>(`${scope} [data-sort][aria-checked="true"]`)?.getAttribute("data-sort");
const pickChip = (root: ParentNode, scope: string, label: string) => [...root.querySelectorAll<HTMLButtonElement>(`${scope} .fp-chip`)].find(button => button.textContent === label)!.click();
const bpmEnabled = (root: ParentNode, scope: string) => sortRow(root, scope, "bpm")?.getAttribute("aria-disabled") !== "true";
async function openAlbumMenu(target: HTMLElement) {
  target.querySelector<HTMLButtonElement>('[aria-label^="More album actions"]')!.click();
  await settle();
}
function menuItem(label: string) {
  return [...document.body.querySelectorAll<HTMLElement>("button, a")].find(b => b.textContent?.trim() === label)!;
}

describe("SpotifyArtist album page (shared AlbumDetailView)", () => {
  it("opens each album header artist using the loaded credit or a Spotify artist search", async () => {
    const release = { ...album("album-header", "The Final Kiss"), artists: ["In Strict Confidence", "Guest Artist"] };
    const first = { ...track("first", "Fever"), artist: "In Strict Confidence" };
    const onArtist = vi.fn(), onBrowseArtistProvider = vi.fn(), onPlay = vi.fn();
    const call = vi.fn(async () => ({ album: release, tracks: [first], total: 1 }));
    const target = render(call, onPlay, release.id, { initialAlbumId: release.id, onArtist, onBrowseArtistProvider });
    await settle();
    const credits = target.querySelectorAll<HTMLButtonElement>(".artist-banner .album-artist-link");
    expect([...credits].map(button => button.textContent)).toEqual(release.artists);
    credits[0].click();
    credits[1].click();
    expect(onArtist).toHaveBeenCalledExactlyOnceWith(first);
    expect(onBrowseArtistProvider).toHaveBeenCalledExactlyOnceWith("Guest Artist", "spotify");
    expect(onPlay).not.toHaveBeenCalled();
  });

  it("fetches every album page before saving and keeps playlist and partial-save actions available", async () => {
    const release = album("whole-album", "Whole album");
    const first = track("first", "First"), second = track("second", "Second");
    const save = vi.fn(async () => {}), playlist = vi.fn(), partial = vi.fn();
    const call = vi.fn(async (command: string, args: Record<string, unknown>) => {
      if (command === "browse_remote_album_tracks") return { album: release, tracks: args.cursor ? [second] : [first], total: 2, nextCursor: args.cursor ? null : "next" };
      throw new Error(`Unexpected command ${command}`);
    });
    const target = render(call, undefined, "whole-album", { initialAlbumId: "whole-album", onSaveCompleteAlbum: save, onSaveToLibrary: partial, onAddAlbumToPlaylist: playlist });
    await settle();
    const saveButton = target.querySelector<HTMLButtonElement>('[aria-label="Save album to library"]')!;
    expect(saveButton).toBeTruthy();
    await openAlbumMenu(target);
    expect(menuItem("Add to playlist…")).toBeTruthy();
    expect(menuItem("Save all tracks")).toBeTruthy();
    document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })); await settle();
    saveButton.click(); await settle();
    expect(save).toHaveBeenCalledWith(expect.objectContaining({ providerId: 'whole-album', totalTracks: 2 }), [first, second], 2);
    expect(partial).not.toHaveBeenCalled();
    expect(playlist).not.toHaveBeenCalled();
  });

  it("leaves the library unchanged when a full album save receives a repeated page", async () => {
    const release = album("repeated-album", "Repeated album");
    const first = track("first", "First");
    const save = vi.fn(async () => {});
    const call = vi.fn(async () => ({ album: release, tracks: [first], total: 3, nextCursor: "same-cursor" }));
    const target = render(call, undefined, release.id, { initialAlbumId: release.id, onSaveCompleteAlbum: save });
    await settle();
    target.querySelector<HTMLButtonElement>('[aria-label="Save album to library"]')!.click(); await settle();
    await settle(); await settle();
    expect(save).not.toHaveBeenCalled();
    expect(target.querySelector('[role="alert"]')?.textContent).toContain('repeated or invalid tracks page');
  });

  it("saves all loaded source-order album rows even when filtered, and labels an incomplete page honestly", async () => {
    const id = "save-loaded-artist";
    const release = album("partial-save", "Partial album");
    const first = { ...track("first", "First"), durationSeconds: 170 };
    const second = { ...track("second", "Second"), durationSeconds: 240 };
    const save = vi.fn(async (_tracks: unknown[]) => {});
    const call = vi.fn(async (command: string, args: Record<string, unknown>) => {
      if (command === "browse_remote_artist") return { artist: { id, name: "Save Artist", url: `https://open.spotify.com/artist/${id}`, genres: [] }, albums: [release] };
      if (command === "browse_remote_artist_tracks") return { provider: "spotify", artistId: id, tracks: [] };
      if (command === "browse_remote_album_tracks") return { album: release, tracks: args.cursor ? [] : [first, second], nextCursor: args.cursor ? null : "page-2", total: 3 };
      throw new Error(`Unexpected command ${command}`);
    });
    const target = render(call, undefined, "partial-save", { initialAlbumId: "partial-save", onSaveToLibrary: save }); await settle();
    pickChip(target, ".album-filter-bar", "3–10 min"); await settle();
    expect(target.querySelectorAll(".shared-track-list li")).toHaveLength(1);
    const saveButton = target.querySelector<HTMLButtonElement>('[aria-label="Save loaded tracks to library"]')!;
    expect(saveButton.title).toBe("Save loaded tracks to library");
    saveButton.click(); await settle();
    expect(save).toHaveBeenCalledOnce();
    expect(save).toHaveBeenCalledWith([first, second]);
    await settle();
    expect(target.querySelector('[role="status"]')?.textContent).toContain("Saved 2 loaded tracks");
    expect(target.querySelector('[aria-label="Save album to library"]')).toBeNull();
  });

  it("restores the artist album, loaded track pages, sort controls, and scroll for the same account revision", async () => {
    const id = "navigation-artist";
    const status = { accountRevisions: { spotify: 12 }, spotifyAccountId: "fixture-account" };
    const call = vi.fn(async (command: string, args: Record<string, unknown>) => {
      if (command === "get_managed_provider_session_status") return status;
      if (command === "browse_remote_artist") return { artist: { id, name: "Fixture Artist", url: `https://open.spotify.com/artist/${id}`, genres: [] }, albums: [album("snapshot-album", "Snapshot album")], topTracksUnavailable: "Unavailable" };
      if (command === "browse_remote_album_tracks") return args.cursor
        ? { album: album("snapshot-album", "Snapshot album"), tracks: [track("snapshot-track-2", "Second track")], total: 2 }
        : { album: album("snapshot-album", "Snapshot album"), tracks: [track("snapshot-track-1", "First track")], nextCursor: "tracks-2", total: 2 };
      throw new Error(`Unexpected ${command}`);
    });
    const target = render(call, undefined, "snapshot-album", { initialAlbumId: "snapshot-album" }); await settle();
    [...target.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent?.includes("Load more tracks"))!.click(); await settle();
    pickSort(target, ".album-filter-bar", "title"); await settle();
    const page = target.querySelector<HTMLElement>(".spotify-artist")!;
    page.scrollTop = 41; page.dispatchEvent(new Event("scroll"));
    destroy?.(); destroy = undefined;

    const restoredCall = vi.fn(async (command: string) => {
      if (command === "get_managed_provider_session_status") return status;
      throw new Error(`Unexpected ${command}`);
    });
    const restored = render(restoredCall, undefined, "snapshot-album", { initialAlbumId: "snapshot-album" }); await settle();
    expect(restoredCall).not.toHaveBeenCalledWith("browse_remote_artist", expect.anything());
    expect(restoredCall).not.toHaveBeenCalledWith("browse_remote_album_tracks", expect.anything());
    expect(restored.textContent).toContain("Snapshot album");
    expect(restored.querySelectorAll(".shared-track-list > li:not(.virtual-spacer)")).toHaveLength(2);
    expect(sortChecked(restored, ".album-filter-bar")).toBe("title");
    expect(restored.querySelector<HTMLElement>(".spotify-artist")?.scrollTop).toBe(41);
  });

  it("deduplicates overlapping album occurrences and plays the selected index after sorting", async () => {
    const occurrence = (title: string, position: number) => ({
      ...track("same-recording", title),
      provenance: { remoteEntryId: "album:a1:" + (position - 1), position, positionScope: "album" },
    });
    const played = vi.fn();
    const call = vi.fn(async (command: string, args: Record<string, unknown>) => {
      if (command === "browse_remote_artist") return { artist: { id: "artist-id", name: "Fixture Artist", url: "https://open.spotify.com/artist/artist-id", genres: [] }, albums: [album("a1", "First")], topTracksUnavailable: "Unavailable" };
      if (command === "browse_remote_album_tracks") return args.cursor
        ? { album: album("a1", "First"), tracks: [occurrence("Alpha", 2), occurrence("Aardvark", 4)], total: 4 }
        : { album: album("a1", "First"), tracks: [occurrence("Zulu", 1), occurrence("Alpha", 2), occurrence("Beta", 3)], nextCursor: "3", total: 4 };
      throw new Error("Unexpected command " + command);
    });
    const target = render(call, played, "a1", { initialAlbumId: "a1" }); await settle();
    [...target.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent?.includes("Load more tracks"))!.click(); await settle();
    const rows = () => [...target.querySelectorAll(".shared-track-list > li:not(.virtual-spacer)")];
    expect(rows()).toHaveLength(4);
    expect(rows().map(row => row.querySelector(".track-title")?.textContent)).toEqual(["Zulu", "Alpha", "Beta", "Aardvark"]);
    pickSort(target, ".album-filter-bar", "title"); await settle();
    expect(rows().map(row => row.querySelector(".track-title")?.textContent)).toEqual(["Aardvark", "Alpha", "Beta", "Zulu"]);
    rows()[1].querySelector<HTMLButtonElement>(".track-title")!.click();
    expect(played).toHaveBeenCalledWith(expect.objectContaining({ title: "Alpha" }), expect.any(Array), 1);
  });
  it("stops a multi-page album cursor cycle without discarding collected tracks", async () => {
    const call = vi.fn(async (command: string, args: Record<string, unknown>) => {
      if (command === "browse_remote_artist") return { artist: { id: "artist-id", name: "Fixture Artist", url: "https://open.spotify.com/artist/artist-id", genres: [] }, albums: [album("a1", "First")], topTracksUnavailable: "Unavailable" };
      if (command === "browse_remote_album_tracks") {
        if (!args.cursor) return { album: album("a1", "First"), tracks: [track("t1", "First")], nextCursor: "cursor-a", total: 3 };
        if (args.cursor === "cursor-a") return { album: album("a1", "First"), tracks: [track("t2", "Second")], nextCursor: "cursor-b", total: 3 };
        return { album: album("a1", "First"), tracks: [track("t1", "Repeated first")], nextCursor: "cursor-a", total: 3 };
      }
      throw new Error("Unexpected command " + command);
    });
    const target = render(call, undefined, "a1", { initialAlbumId: "a1" }); await settle();
    const more = () => [...target.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent?.includes("Load more tracks"));
    more()!.click(); await settle();
    more()!.click(); await settle();
    expect(more()).toBeUndefined();
    expect(target.querySelectorAll(".shared-track-list > li:not(.virtual-spacer)")).toHaveLength(3);
    expect(target.textContent).toContain("repeated a tracks page");
    expect(call.mock.calls.filter(([command]) => command === "browse_remote_album_tracks")).toHaveLength(3);
  });
  it("sorts all collected album pages with shared fields and whole-second duration bounds", async () => {
    const call = vi.fn(async (command: string, args: Record<string, unknown>) => {
      if (command === "browse_remote_artist") return { artist: { id: "artist-id", name: "Fixture Artist", url: "https://open.spotify.com/artist/artist-id", genres: [] }, albums: [album("a1", "First")], topTracksUnavailable: "Unavailable" };
      if (command === "browse_remote_album_tracks") return args.cursor
        ? { album: album("a1", "First"), tracks: [{ ...track("t3", "Fast"), bpm: 140, durationSeconds: 180.9 }], total: 3 }
        : { album: album("a1", "First"), tracks: [{ ...track("t1", "Unknown"), durationSeconds: 181 }, { ...track("t2", "Slow"), bpm: 80, durationSeconds: 180.1 }], nextCursor: "page-2", total: 3 };
      throw new Error(`Unexpected command ${command}`);
    });
    const target = render(call, undefined, "a1", { initialAlbumId: "a1" }); await settle();
    expect([...target.querySelectorAll(".album-filter-bar [data-sort]")].map(row => row.getAttribute("data-sort"))).toEqual(["sourceOrder", "title", "artist", "album", "duration", "releaseDate", "dateAdded", "bpm", "key", "plays", "views"]);
    pickSort(target, ".album-filter-bar", "bpm");
    if (target.querySelector(".album-filter-bar .fp-dir")?.getAttribute("aria-pressed") !== "true") target.querySelector<HTMLButtonElement>(".album-filter-bar .fp-dir")!.click();
    await settle();
    [...target.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent?.includes("Load more tracks"))!.click(); await settle();
    const rows = () => [...target.querySelectorAll(".shared-track-list > li:not(.virtual-spacer)")].map(row => row.textContent);
    expect(rows()[0]).toContain("Fast"); expect(rows()[1]).toContain("Slow"); expect(rows()[2]).toContain("Unknown");
    expect(target.textContent).not.toContain("Sorting and duration filters apply");
    pickChip(target, ".album-filter-bar", "Under 3 min");
    await settle(); expect(rows()).toHaveLength(2); expect(rows().join(" ")).not.toContain("Unknown");
  });

});

describe("SpotifyArtist playback row actions", () => {
  it("uses the shared TrackList play, queue, favorite, download, artist, and context actions for album tracks", async () => {
    const id = "playback-action-artist";
    const release = album("playback-actions-album", "Playback actions");
    const song = track("playback-actions-track", "Playback action song");
    const call = vi.fn(async (command: string) => {
      if (command === "browse_remote_artist") return { artist: { id, name: "Playback Artist", url: `https://open.spotify.com/artist/${id}`, genres: [] }, albums: [release], topTracksUnavailable: "Unavailable" };
      if (command === "browse_remote_artist_tracks") return { tracks: [], total: 0 };
      if (command === "browse_remote_album_tracks") return { album: release, tracks: [song], total: 1, complete: true };
      throw new Error(`Unexpected command ${command}`);
    });
    const onPlay = vi.fn(), onPlaylist = vi.fn(), onNext = vi.fn(), onQueue = vi.fn();
    const onFavorite = vi.fn(), onDownload = vi.fn(), onArtist = vi.fn();
    const target = render(call, onPlay, release.id, { initialAlbumId: release.id, onPlaylist, onNext, onQueue, onFavorite, onDownload, onArtist });
    await settle();
    await settle();

    const row = target.querySelector<HTMLLIElement>(".shared-track-list li")!;
    row.querySelector<HTMLButtonElement>('.track-title[aria-label="Play Playback action song"]')!.click();
    row.querySelector<HTMLButtonElement>('.icon-action.favorite[aria-label="Add Playback action song to favorites"]')!.click();
    row.querySelector<HTMLButtonElement>('.icon-action[aria-label="Download Playback action song"]')!.click();
    row.querySelector<HTMLButtonElement>('.more-trigger')!.click(); await settle();
    const actions = [...target.querySelectorAll<HTMLButtonElement>(".track-menu button")];
    actions.find(button => button.textContent?.includes("Play next"))!.click();
    row.querySelector<HTMLButtonElement>('.more-trigger')!.click(); await settle();
    [...target.querySelectorAll<HTMLButtonElement>(".track-menu button")].find(button => button.textContent?.includes("Add to queue"))!.click();
    row.querySelector<HTMLButtonElement>('.more-trigger')!.click(); await settle();
    [...target.querySelectorAll<HTMLButtonElement>(".track-menu button")].find(button => button.textContent?.includes("Add to playlist"))!.click();
    row.querySelector<HTMLButtonElement>('.more-trigger')!.click(); await settle();
    [...target.querySelectorAll<HTMLButtonElement>(".track-menu button")].find(button => button.textContent?.includes("Go to artist"))!.click();
    row.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));

    expect(onPlay).toHaveBeenCalledWith(song, [song], 0);
    expect(onFavorite).toHaveBeenCalledWith(song);
    expect(onDownload).toHaveBeenCalledWith(song);
    expect(onNext).toHaveBeenCalledWith(song);
    expect(onQueue).toHaveBeenCalledWith(song);
    expect(onPlaylist).toHaveBeenCalledWith(song);
    expect(onArtist).toHaveBeenCalledWith(song);
    await settle(); expect(target.querySelector(".track-menu")).not.toBeNull();
  });
});


