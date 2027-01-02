// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, unmount } from "../node_modules/svelte/src/index-client.js";
import { expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime lacks public declarations.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import SubsonicLibrary from "./SubsonicLibrary.svelte";
import source from "./SubsonicLibrary.svelte?raw";

it("renders catalog tracks with the Library's array of favorite IDs", async () => {
  const target = document.createElement("div");
  document.body.append(target);
  const call = vi.fn(async () => ({
    tracks: [
      { id: "subsonic:test:one", provider: "subsonic", artist: "Example", title: "First" },
      { id: "subsonic:test:two", provider: "subsonic", artist: "Example", title: "Second" },
    ],
    total: 2,
  }));
  const view = mount(SubsonicLibrary, {
    target,
    props: {
      call,
      status: { trackCount: 2 },
      favoriteIds: ["subsonic:test:one"],
      onStatus: vi.fn(),
      onPlay: vi.fn(),
      onFavorite: vi.fn(),
      onPlaylist: vi.fn(),
      onQueue: vi.fn(),
    } as never,
  });
  try {
    await vi.waitFor(() => {
      expect(target.querySelector('[aria-label="Remove First from Liked Songs"]')).not.toBeNull();
      expect(target.querySelector('[aria-label="Add Second to Liked Songs"]')).not.toBeNull();
    });
    expect(call).toHaveBeenCalledWith("browse_subsonic", { query: "", offset: 0, limit: 100 });
    const library = target.querySelector(".subsonic-library")!;
    expect(library.firstElementChild?.classList.contains("catalog-tools")).toBe(true);
    expect(library.firstElementChild?.querySelector('[aria-label="Filter Subsonic tracks"]')).not.toBeNull();
    expect(library.firstElementChild?.classList.contains("sticky-bar")).toBe(true);
  } finally {
    await unmount(view);
    target.remove();
  }
});

it("keeps the Jellyfin artist context scrolling and resets pagination from the sticky search", async () => {
  const target = document.createElement("div");
  document.body.append(target);
  const onClearScope = vi.fn();
  const call = vi.fn(async () => ({
    tracks: [{ id: "jellyfin:test", provider: "jellyfin", artist: "Example", title: "A track" }],
    total: 101,
  }));
  const scope = { kind: "artist", trackId: "jellyfin:test", label: "Example" };
  const view = mount(SubsonicLibrary, { target, props: {
    call, provider: "jellyfin", status: { trackCount: 101 }, scope, onClearScope, favoriteIds: [],
    onStatus: vi.fn(), onPlay: vi.fn(), onFavorite: vi.fn(), onPlaylist: vi.fn(), onQueue: vi.fn(),
  } as never });
  try {
    const library = target.querySelector(".subsonic-library")!;
    const banner = library.firstElementChild;
    expect(banner?.classList.contains("artist-banner")).toBe(true);
    expect(banner?.nextElementSibling?.classList.contains("catalog-tools")).toBe(true);
    banner?.querySelector("button")?.click();
    expect(onClearScope).toHaveBeenCalledOnce();

    const next = () => [...target.querySelectorAll("button")].find(button => button.textContent?.trim() === "Next")!;
    await vi.waitFor(() => expect(next().disabled).toBe(false));
    next().click();
    await vi.waitFor(() => expect(call).toHaveBeenCalledWith("browse_jellyfin", {
      query: "", offset: 100, limit: 100, scope: { kind: "artist", trackId: "jellyfin:test" },
    }));
    const filter = target.querySelector<HTMLInputElement>('[aria-label="Filter Jellyfin tracks"]')!;
    filter.value = "needle";
    filter.dispatchEvent(new Event("input", { bubbles: true }));
    await vi.waitFor(() => expect(call).toHaveBeenCalledWith("browse_jellyfin", {
      query: "needle", offset: 0, limit: 100, scope: { kind: "artist", trackId: "jellyfin:test" },
    }));
  } finally {
    await unmount(view);
    target.remove();
  }
});

it("uses the full account-scoped album's ordered track list for queue and playlist actions", async () => {
  const target = document.createElement("div");
  document.body.append(target);
  const tracks = Array.from({ length: 101 }, (_, index) => ({
    id: `subsonic:track-${index}`, provider: "subsonic", title: `Track ${index + 1}`,
    artist: "Performer", albumArtist: "Performer", trackNumber: index + 1, album: "Edition",
  }));
  let refreshed = false;
  const call = vi.fn(async (command, args: { offset: number; limit: number }) => command === "browse_subsonic"
    ? { tracks: tracks.slice(args.offset, args.offset + args.limit), total: tracks.length, snapshotId: refreshed ? "new-catalog" : "original-catalog" }
    : null);
  const onQueue = vi.fn(), onAddAlbumToPlaylist = vi.fn();
  const view = mount(SubsonicLibrary, { target, props: {
    call, status: { trackCount: 101 }, scope: { kind: "album", trackId: tracks[0].id, label: "Edition" },
    favoriteIds: [], onStatus: vi.fn(), onPlay: vi.fn(), onFavorite: vi.fn(), onPlaylist: vi.fn(),
    onQueue, onAddAlbumToPlaylist,
  } as never });
  try {
    await vi.waitFor(() => expect(target.querySelector('.album-detail h1')?.textContent).toBe("Edition"));
    const button = (label: string) => [...target.querySelectorAll("button")].find(node => node.textContent?.trim() === label)!;
    const menuRows = () => [...document.querySelectorAll<HTMLElement>("dialog.album-menu button")];
    const sheetRow = async (label: string) => {
      target.querySelector<HTMLButtonElement>('[aria-label="More album actions for Edition"]')!.click();
      await vi.waitFor(() => expect(menuRows().some(node => node.textContent?.includes(label))).toBe(true));
      menuRows().find(node => node.textContent?.includes(label))!.click();
    };
    await vi.waitFor(() => expect(target.querySelector('[aria-label="More album actions for Edition"]')).not.toBeNull());
    const filter = target.querySelector<HTMLInputElement>('[aria-label="Filter tracks"]')!;
    filter.value = "Track 89";
    filter.dispatchEvent(new Event("input", { bubbles: true }));
    await vi.waitFor(() => expect(target.querySelector(".shared-track-list")?.textContent).toContain("Track 89"));
    expect(target.querySelector(".shared-track-list")?.textContent).not.toContain("Track 90");
    await sheetRow("Add to queue");
    await vi.waitFor(() => expect(onQueue).toHaveBeenCalledOnce());
    expect(onQueue.mock.calls[0][0].map((row: { id: string }) => row.id)).toEqual(tracks.map(row => row.id));
    expect(call).toHaveBeenCalledWith("browse_subsonic", { query: "", offset: 100, limit: 100, scope: { kind: "album", trackId: tracks[0].id } });
    await sheetRow("Add to playlist");
    await vi.waitFor(() => expect(onAddAlbumToPlaylist).toHaveBeenCalledOnce());
    expect(onAddAlbumToPlaylist.mock.calls[0][0]).toHaveLength(101);
    expect(onAddAlbumToPlaylist.mock.calls[0][1]).toBe("Edition");
    refreshed = true;
    await sheetRow("Add to queue");
    await vi.waitFor(() => expect(target.textContent).toContain("The Subsonic album changed while loading. Try again."));
    expect(onQueue).toHaveBeenCalledOnce();
  } finally {
    await unmount(view);
    target.remove();
  }
});
