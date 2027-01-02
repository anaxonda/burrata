// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime lacks public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import AlbumDetailView from "./AlbumDetailView.svelte";
import AlbumDetailViewHarness from "./AlbumDetailViewHarness.svelte";
import { call } from "./lib/api";
import * as phoneLayout from "./lib/phone.svelte";
import { webDevice } from "./lib/web-device.svelte";
import type { Track } from "./lib/types";

vi.mock("./lib/api", () => ({ capabilities: () => ({}), call: vi.fn(async () => ({ status: "running", completed: 0, total: 2 })) }));

const trackA: Track = { id: "a", provider: "local", providerId: "a", sourceUrl: "local:a", artist: "Example", title: "A", durationSeconds: 100, favorite: false, provenance: {} };
const trackB: Track = { id: "b", provider: "local", providerId: "b", sourceUrl: "local:b", artist: "Example", title: "B", durationSeconds: 110, favorite: false, provenance: {} };
let cleanup: (() => void) | undefined;

beforeEach(() => {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
});
afterEach(() => { cleanup?.(); cleanup = undefined; document.body.innerHTML = ""; vi.clearAllMocks(); });
async function menuAction(target: HTMLElement, action: string) {
  target.querySelector<HTMLButtonElement>(".more-trigger")!.click(); await settle();
  document.querySelector<HTMLButtonElement>(`dialog.album-menu [data-action="${action}"]`)!.click(); await settle();
}
async function settle() { for (let index = 0; index < 8; index++) await Promise.resolve(); await tick(); }
function render(props: Record<string, unknown> = {}) {
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(AlbumDetailView, { target, props: {
    metadata: { title: "Example Album", artist: "Example Artist", sourceLabel: "Saved library", scopeLabel: "Saved album" },
    albumTracks: [trackA], analysisIdentity: "album:v1", trackListProps: { tracks: [trackA] },
    onPlayAlbum: vi.fn(), onQueueAlbum: vi.fn(), ...props,
  } as never });
  cleanup = () => unmount(instance);
  return target;
}

describe("AlbumDetailView", () => {
  it("header uses the same artwork as the track rows when the album has no cover of its own", async () => {
    const covered = { ...trackA, artworkUrl: "https://example.test/cover.jpg" };
    const target = render({ albumTracks: [covered], trackListProps: { tracks: [covered] } });
    await settle();
    expect(target.querySelector(".artist-banner .portrait img")?.getAttribute("src")).toBe("https://example.test/cover.jpg");
    expect(target.querySelector(".artist-banner .portrait .placeholder")).toBeNull();
  });
  it("shows one compact Play / Shuffle row with named, 44px-minimum controls and no sticky bar", async () => {
    const onPlayAlbum = vi.fn();
    const target = render({ actionTrackCount: 2, resolveAlbumTracks: async () => [trackA, trackB], onPlayAlbum });
    await settle();
    expect(target.querySelector(".phone-sticky-actions")).toBeNull();
    expect(target.querySelectorAll(".collection-actions")).toHaveLength(1);
    const play = target.querySelector<HTMLButtonElement>('[aria-label="Play Example Album"]')!;
    const shuffle = target.querySelector<HTMLButtonElement>('[aria-label="Shuffle Example Album"]')!;
    expect(target.querySelector(".artist-name button")).toBeNull();
    expect(play.closest(".artist-banner")).not.toBeNull();
    expect(play.classList.contains("collection-play")).toBe(true);
    vi.spyOn(Math, "random").mockReturnValue(0);
    play.click(); await settle();
    expect(onPlayAlbum).toHaveBeenLastCalledWith([trackA, trackB], null);
    shuffle.click(); await settle();
    expect(onPlayAlbum).toHaveBeenLastCalledWith([trackB, trackA], null);
  });

  it("combines small-phone album facts and reveals the full title on tap without playing", async () => {
    vi.spyOn(phoneLayout, "isSmallPhone").mockReturnValue(true);
    vi.spyOn(phoneLayout, "isPhoneLandscape").mockReturnValue(false);
    try {
      const title = "A very long album title that won't fit beside the cover (Expanded Edition)";
      const onPlayAlbum = vi.fn();
      const target = render({ mobileBack: vi.fn(), onPlayAlbum,
        metadata: { title, artist: "Example", year: 2026, trackCountLabel: "12 tracks", scopeLabel: "Saved album" } });
      await settle();
      const hero = target.querySelector(".album-hero")!;
      expect(hero.querySelector(".release-meta")?.textContent).toBe("2026 · 12 tracks · Saved album");
      expect(hero.querySelector(".album-track-scope")).toBeNull();
      const heading = hero.querySelector<HTMLButtonElement>("h1 button")!;
      expect(heading.getAttribute("aria-expanded")).toBe("false");
      heading.click(); await settle();
      expect(heading.getAttribute("aria-expanded")).toBe("true");
      expect(heading.textContent).toBe(title);
      heading.click(); await settle();
      expect(heading.getAttribute("aria-expanded")).toBe("false");
      expect(onPlayAlbum).not.toHaveBeenCalled();
    } finally { vi.restoreAllMocks(); }
  });

  it("on a small phone keeps Play and more in the header and moves Shuffle into the menu", async () => {
    vi.spyOn(phoneLayout, "isSmallPhone").mockReturnValue(true);
    vi.spyOn(phoneLayout, "isPhoneLandscape").mockReturnValue(false);
    try {
      const target = render({ mobileBack: vi.fn() });
      await settle();
      const hero = target.querySelector(".album-hero")!;
      expect(hero.classList.contains("one-row")).toBe(true);
      expect(hero.querySelector('button[aria-label^="Shuffle"]')).toBeNull();
      hero.querySelector<HTMLButtonElement>(".more-trigger")!.click(); await settle();
      expect(document.querySelector('dialog.album-menu [data-action="shuffle"]')).not.toBeNull();
    } finally { vi.restoreAllMocks(); }
  });

  it("offers Play in the top bar only while the action row is scrolled out of view", async () => {
    const { collectionPlay } = await import("./lib/collection-play.svelte");
    const callbacks: ((entries: Partial<IntersectionObserverEntry>[]) => void)[] = [];
    const notify = (entries: Partial<IntersectionObserverEntry>[]) => callbacks.forEach(callback => callback(entries));
    globalThis.IntersectionObserver = class { constructor(cb: never) { callbacks.push(cb); } observe() {} unobserve() {} disconnect() {} } as unknown as typeof IntersectionObserver;
    const onPlayAlbum = vi.fn();
    const target = render({ actionTrackCount: 1, onPlayAlbum });
    await settle();
    expect(collectionPlay.current).toBeNull();
    notify([{ isIntersecting: false }]); await settle();
    expect(collectionPlay.current?.label).toBe("Example Album");
    collectionPlay.current!.play(); await settle();
    expect(onPlayAlbum).toHaveBeenCalled();
    notify([{ isIntersecting: true }]); await settle();
    expect(collectionPlay.current).toBeNull();
    notify([{ isIntersecting: false }]); await settle();
    cleanup?.(); cleanup = undefined; await settle();
    expect(collectionPlay.current).toBeNull();
    target.remove();
  });

  it("uses one evidence batch for an album count and track badges", async () => {
    vi.mocked(call).mockImplementation(async (command: string) => command === "local_ownership" ? [
      { kind: "track", status: "owned", localAssetId: "a-local", copies: 2 },
      { kind: "track", status: "ambiguous" },
    ] : undefined);
    const tracks = [trackA, trackB];
    const target = render({ albumTracks: tracks, trackListProps: { tracks } });
    await vi.waitFor(() => expect(target.textContent).toContain("1 of 2 owned"));
    expect(target.querySelectorAll('[aria-label="In library"]')).toHaveLength(1);
    expect(vi.mocked(call).mock.calls.filter(([command]) => command === "local_ownership")).toHaveLength(1);
  });

  it("filters the album's tracks to the ones with a note", async () => {
    vi.mocked(call).mockImplementation(async (command: string) => command === "notes_markers"
      ? [{ entry: false, track: false, album: false, artist: false }, { entry: false, track: true, album: false, artist: false }]
      : undefined);
    const tracks = [trackA, trackB];
    const target = render({ albumTracks: tracks, trackListProps: { tracks } });
    await settle();
    const rowTitles = () => [...target.querySelectorAll(".track-title, .title")].map(node => node.textContent?.trim());
    expect(target.textContent).toContain("A");
    const box = [...target.querySelectorAll<HTMLButtonElement>(".fp-chip")].find(b => b.textContent === "With notes")!;
    box.click();
    await vi.waitFor(() => expect(target.textContent).not.toContain("No tracks on this album have a note."));
    await vi.waitFor(() => expect(target.querySelectorAll(".shared-track-list > li:not(.virtual-spacer)").length).toBe(1));
    expect(rowTitles().join(" ")).not.toContain("A —");
    expect(vi.mocked(call)).toHaveBeenCalledWith("notes_markers", expect.objectContaining({ rows: expect.any(Array) }));
  });

  it("plays a tagged work's movements in order without changing individual track actions", async () => {
    const movements = [trackA, trackB].map((track, index): Track => ({
      ...track, album: "Example Album", localPath: `/music/example/${index + 1}.flac`,
      provenance: {
        source: "local file tags",
        embeddedClassical: { version: 1, work: "Symphony No. 5", movement: track.title, movementNumber: index + 1, movementTotal: 2 },
      },
    }));
    const tracks = [...movements, { ...trackA, id: "third", title: "Separate recording" }];
    const onPlayAlbum = vi.fn();
    const onPlay = vi.fn();
    const target = render({ albumTracks: tracks, onPlayAlbum, trackListProps: { tracks, onPlay } });
    await settle();
    const group = target.querySelector<HTMLButtonElement>('[aria-label="Play work: Symphony No. 5"]');
    expect(group).not.toBeNull();
    group!.click(); await settle();
    expect(onPlayAlbum).toHaveBeenCalledWith(movements, null);
    target.querySelector<HTMLButtonElement>('.track-title')!.click(); await settle();
    expect(onPlay).toHaveBeenCalledWith(movements[0], tracks, 0);
  });

  it("opens the album source from the header context menu", async () => {
    const sourceUrl = "https://musicbrainz.org/release/example";
    const target = render({ metadata: { title: "Example Album", artist: "Example Artist", sourceUrl } });
    await settle();
    expect(target.querySelector("dialog.album-menu")).toBeNull();
    target.querySelector(".album-hero")!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    await settle();
    expect(target.querySelector("dialog.album-menu")?.textContent).toContain("Open album source");
  });

  it.each(["owner", "guest", "party", "empty"] as const)("limits source management to a loaded owner album (%s)", async scope => {
    const onChooseSources = vi.fn();
    if (scope === "guest") webDevice.active = { guest: true, http: {} as never };
    if (scope === "party") webDevice.me = { kind: "party", permissions: null };
    try {
      const target = render({ albumTracks: scope === "empty" ? [] : [trackA], onChooseSources });
      await settle();
      target.querySelector<HTMLButtonElement>(".more-trigger")!.click();
      await settle();
      const action = target.querySelector<HTMLButtonElement>('[data-testid="album-choose-sources"]');
      if (scope === "owner") {
        expect(action?.textContent).toContain("Choose a source for missing songs…");
        action!.click();
        await settle();
        expect(onChooseSources).toHaveBeenCalledOnce();
        expect(target.querySelector("dialog.album-menu")).toBeNull();
      } else {
        expect(action).toBeNull();
        expect(onChooseSources).not.toHaveBeenCalled();
      }
    } finally {
      webDevice.active = null;
      webDevice.me = null;
    }
  });

  it("keeps saved-track download in Download and both searches in More", async () => {
    const onDownloadAlbum = vi.fn();
    const onSearchAlbumYouTube = vi.fn();
    const onSearchAlbumSoulseek = vi.fn();
    const target = render({
      downloadAlbumLabel: "Download saved tracks",
      onDownloadAlbum, onSearchAlbumYouTube, onSearchAlbumSoulseek, soulseekSearchAvailable: true,
    });
    await settle();
    const more = () => target.querySelector<HTMLButtonElement>(".more-trigger")!;
    const entries = () => [...document.querySelectorAll<HTMLButtonElement>("dialog.album-menu [data-action]")];
    more().click(); await settle();
    expect(entries().filter(button => button.dataset.action === "download").map(button => button.textContent?.trim())).toEqual(["Download saved tracks"]);
    expect(entries().filter(button => button.dataset.action === "searchYouTube")).toHaveLength(1);
    entries().find(button => button.dataset.action === "searchYouTube")!.click(); await settle();
    expect(onSearchAlbumYouTube).toHaveBeenCalledOnce();
    expect(document.querySelector("dialog.album-menu")).toBeNull();

    more().click(); await settle();
    const soulseek = entries().find(button => button.dataset.action === "soulseek")!;
    expect(soulseek.getAttribute("aria-label")).toBe("Search album Example Album on Soulseek");
    soulseek.click();
    await settle();
    expect(onSearchAlbumSoulseek).toHaveBeenCalledOnce();
    expect(onDownloadAlbum).not.toHaveBeenCalled();

    await menuAction(target, "download");
    expect(onDownloadAlbum).toHaveBeenCalledExactlyOnceWith([trackA]);
  });

  it.each([true, false])("shows only an eligible Soulseek search for an album with no download (available %s)", async available => {
    const target = render({ onSearchAlbumSoulseek: vi.fn(), soulseekSearchAvailable: available });
    await settle();
    target.querySelector<HTMLButtonElement>(".more-trigger")!.click(); await settle();
    expect(document.querySelector('dialog.album-menu [data-action="download"]')).toBeNull();
    expect(Boolean(target.querySelector('[aria-label="Search album Example Album on Soulseek"]'))).toBe(available);
  });

  it("shows a safe message when Soulseek search from More fails", async () => {
    const privateDetail = "fixture-provider-error: /private/provider/fixture.flac";
    const onSearchAlbumSoulseek = vi.fn().mockRejectedValue(new Error(privateDetail));
    const target = render({ onSearchAlbumSoulseek, soulseekSearchAvailable: true });
    target.querySelector<HTMLButtonElement>(".more-trigger")!.click(); await settle();
    target.querySelector<HTMLButtonElement>('[aria-label="Search album Example Album on Soulseek"]')!.click();
    await settle();

    expect(onSearchAlbumSoulseek).toHaveBeenCalledOnce();
    expect(target.textContent).not.toContain(privateDetail);
    expect(target.querySelector(".album-action-status")?.textContent).toBe("Could not open Soulseek album search.");
  });

  it("resolves full canonical scope for album-wide play, queue, and download despite a one-row page", async () => {
    const resolveAlbumTracks = vi.fn(async () => [trackB, trackA]);
    const onPlayAlbum = vi.fn(); const onQueueAlbum = vi.fn(); const onDownloadAlbum = vi.fn();
    const target = render({ actionTrackCount: 2, resolveAlbumTracks, onPlayAlbum, onQueueAlbum, onDownloadAlbum });
    await settle();
    target.querySelector<HTMLButtonElement>('[aria-label="Play Example Album"]')!.click(); await settle();
    await menuAction(target, "queue");
    await menuAction(target, "download");
    expect(resolveAlbumTracks).toHaveBeenCalledTimes(3);
    expect(onPlayAlbum).toHaveBeenCalledWith([trackB, trackA], null);
    expect(onQueueAlbum).toHaveBeenCalledWith([trackB, trackA], null);
    expect(onDownloadAlbum).toHaveBeenCalledWith([trackB, trackA]);
  });

  it("shows stale-snapshot errors and never invokes album playback on a rejected full-scope read", async () => {
    const resolveAlbumTracks = vi.fn(async () => { throw new Error("The saved album changed while loading."); });
    const onPlayAlbum = vi.fn();
    const target = render({ actionTrackCount: 2, resolveAlbumTracks, onPlayAlbum });
    target.querySelector<HTMLButtonElement>(".album-header-actions .primary")!.click(); await settle();
    expect(onPlayAlbum).not.toHaveBeenCalled();
    expect(target.querySelector('[role="status"]')?.textContent).toContain("Could not play album: The saved album changed while loading.");
  });

  it("drops a deferred old-album action when navigation changes the analysis identity", async () => {
    let finishRead!: (tracks: Track[]) => void;
    const resolveOldAlbum = vi.fn(() => new Promise<Track[]>(resolve => { finishRead = resolve; }));
    const onPlayOld = vi.fn();
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(AlbumDetailViewHarness, { target }) as unknown as { updateAlbum(next: { identity: string; tracks: Track[]; resolve: () => Promise<Track[]>; onPlay: (tracks: Track[]) => void }): void };
    cleanup = () => unmount(instance as never);
    instance.updateAlbum({ identity: "album:old", tracks: [trackA], resolve: resolveOldAlbum, onPlay: onPlayOld }); await settle();
    target.querySelector<HTMLButtonElement>(".album-header-actions .primary")!.click(); await settle();
    instance.updateAlbum({ identity: "album:new", tracks: [trackB], resolve: async () => [trackB], onPlay: vi.fn() }); await settle();
    finishRead([trackA, trackB]); await settle();
    expect(onPlayOld).not.toHaveBeenCalled();
    expect(target.querySelector('[role="status"]')?.textContent).toContain("This album changed while loading its tracks");
  });

  it("closes More with Escape", async () => {
    const target = render();
    const trigger = target.querySelector<HTMLButtonElement>(".more-trigger")!;
    trigger.click(); await settle();
    const menu = target.querySelector<HTMLDialogElement>("dialog.album-menu")!;
    expect(menu).not.toBeNull();
    menu.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })); await settle();
    expect(target.querySelector("dialog.album-menu")).toBeNull();
  });

  it("leaves measurement to playback", async () => {
    const target = render({ albumTracks: [trackA, trackB], actionTrackCount: 2, trackListProps: { tracks: [trackA, trackB] } });
    target.querySelector<HTMLButtonElement>(".more-trigger")!.click(); await settle();
    const menuText = target.querySelector("dialog.album-menu")!.textContent ?? "";
    expect(menuText).not.toContain("Measure the whole album now");
    expect(call).not.toHaveBeenCalledWith("measure_album_loudness", expect.anything());
  });

  describe("connected to a server", () => {
    function connect(callTool: (tool: string, args: Record<string, unknown>) => unknown, guest = false) {
      const http = { callTool: vi.fn(async (tool: string, args: Record<string, unknown> = {}) => callTool(tool, args)), listenServer: vi.fn(async () => () => undefined), setGuestPermissions: vi.fn(), setGuestCollections: vi.fn() };
      webDevice.attach({ otherSession: async () => null } as never, http as never, guest);
      return http;
    }
    afterEach(() => webDevice.detach());

    it("downloads the album on the server and shows where it stands in Lidarr", async () => {
      const group = "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
      const http = connect((tool) => tool === "get_lidarr_status" ? { lidarr: { configured: true, reachable: true } }
        : tool === "lidarr_album_status" ? { album: { inLidarr: true, monitored: true, wanted: true } }
        : { operationId: "o1", kind: "album", name: "Example Album", state: "matching" });
      const onDownloadAlbum = vi.fn();
      const tracks = [{ ...trackA, provenance: { musicbrainzReleaseGroupId: group } }, trackB];
      const target = render({ albumTracks: tracks, trackListProps: { tracks }, onDownloadAlbum });
      await vi.waitFor(() => expect(target.querySelector(".lidarr-badge")?.textContent).toBe("Wanted in Lidarr"));
      expect(http.callTool).toHaveBeenCalledWith("lidarr_album_status", { releaseGroupId: group });
      target.querySelector<HTMLButtonElement>(".more-trigger")!.click(); await settle();
      const option = document.querySelector<HTMLButtonElement>('dialog.album-menu [data-action="download"]')!;
      expect(option.textContent?.trim()).toBe("Download on the server");
      option.click(); await settle();
      const started = http.callTool.mock.calls.find(([tool]) => tool === "download_album")!;
      expect(started[1]).toMatchObject({ trackIds: ["a", "b"], destination: "server", name: "Example Album" });
      expect(onDownloadAlbum).not.toHaveBeenCalled();
      expect(target.querySelector(".album-action-status")?.textContent).toContain("on the server");
    });

    it("has no Lidarr badge when Lidarr is not set up and no download menu for a guest", async () => {
      connect((tool) => tool === "get_lidarr_status" ? { lidarr: { configured: false } } : {});
      const target = render({ onDownloadAlbum: vi.fn() });
      await settle();
      expect(target.querySelector(".lidarr-badge")).toBeNull();
      cleanup?.(); cleanup = undefined; webDevice.detach();
      connect(() => ({}), true);
      const guest = render({ onDownloadAlbum: vi.fn() });
      await settle();
      expect(guest.querySelector(".download-menu")).toBeNull();
    });
  });
});

it("highlights a cross-provider recording after filtering and sorting the album", async () => {
  const playingTrack = { ...trackB, provider: "youtube", providerId: "abcdefghijk", id: "youtube:abcdefghijk" };
  const second = { ...trackB, title: "Different spelling", provenance: { albumAudioVideoId: playingTrack.providerId } };
  const target = render({ albumTracks: [trackA, second], trackListProps: { tracks: [second], playingTrack } });
  await settle();
  expect(target.querySelectorAll("li.current")).toHaveLength(1);
  expect(target.querySelector("li.current")?.textContent).toContain("Different spelling");
});

it("keeps ambiguous recordings unmarked even when a duplicate is filtered out", async () => {
  const playingTrack = { ...trackA, provider: "youtube", id: "youtube:1", isrc: "USABC1234567" };
  const row = { ...trackA, isrc: playingTrack.isrc };
  const target = render({ albumTracks: [row, { ...row, id: "duplicate" }], trackListProps: { tracks: [row], playingTrack } });
  await settle();
  expect(target.querySelector("li.current")).toBeNull();
});

describe("an album already in the library", () => {
  it("shows the check after saving and offers Remove from Library, which removes it", async () => {
    let saved = false;
    vi.mocked(call).mockImplementation(async (command: string) => {
      if (command === "remove_library_entity_save") { saved = false; return {} as never; }
      return (command === "get_library_entity" ? { explicitlySaved: saved } : { status: "running", completed: 0, total: 2 }) as never;
    });
    vi.spyOn(webDevice, "hostTool").mockReturnValue(true);
    const target = render({ libraryRelease: { provider: "spotify", id: "al1" }, onSaveAlbum: () => { saved = true; window.dispatchEvent(new Event("library-changed")); } });
    await settle();
    expect(target.querySelector('[aria-label="Remove from Library"]')).toBeNull();
    await menuAction(target, "save");
    expect(call).toHaveBeenCalledWith("get_library_entity", expect.anything());
    expect(target.querySelector('[aria-label="Remove from Library"]')).not.toBeNull();
    await menuAction(target, "save");
    expect(call).toHaveBeenCalledWith("remove_library_entity_save", { id: "album:ref:spotify:al1" });
    expect(target.querySelector('[aria-label="Remove from Library"]')).toBeNull();
    vi.mocked(call).mockImplementation(async () => ({ status: "running", completed: 0, total: 2 }) as never);
  });
});
