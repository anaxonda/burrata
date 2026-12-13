// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime lacks public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import AlbumDetailView from "./AlbumDetailView.svelte";
import AlbumDetailViewHarness from "./AlbumDetailViewHarness.svelte";
import { call } from "./lib/api";
import { webDevice } from "./lib/web-device.svelte";
import type { Track } from "./lib/types";

vi.mock("./lib/api", () => ({ call: vi.fn(async () => ({ status: "running", completed: 0, total: 2 })) }));

const trackA: Track = { id: "a", provider: "local", providerId: "a", sourceUrl: "local:a", artist: "Example", title: "A", durationSeconds: 100, favorite: false, provenance: {} };
const trackB: Track = { id: "b", provider: "local", providerId: "b", sourceUrl: "local:b", artist: "Example", title: "B", durationSeconds: 110, favorite: false, provenance: {} };
let cleanup: (() => void) | undefined;

beforeEach(() => {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
});
afterEach(() => { cleanup?.(); cleanup = undefined; document.body.innerHTML = ""; vi.clearAllMocks(); });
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
  it("shows one compact Play / Shuffle row with named, 44px-minimum controls and no sticky bar", async () => {
    const onPlayAlbum = vi.fn();
    const target = render({ actionTrackCount: 2, resolveAlbumTracks: async () => [trackA, trackB], onPlayAlbum });
    await settle();
    expect(target.querySelector(".phone-sticky-actions")).toBeNull();
    expect(target.querySelectorAll(".collection-actions")).toHaveLength(1);
    const play = target.querySelector<HTMLButtonElement>('[aria-label="Play Example Album"]')!;
    const shuffle = target.querySelector<HTMLButtonElement>('[aria-label="Shuffle Example Album"]')!;
    expect(play.closest(".artist-banner")).not.toBeNull();
    expect(play.classList.contains("collection-play")).toBe(true);
    vi.spyOn(Math, "random").mockReturnValue(0);
    play.click(); await settle();
    expect(onPlayAlbum).toHaveBeenLastCalledWith([trackA, trackB], null);
    shuffle.click(); await settle();
    expect(onPlayAlbum).toHaveBeenLastCalledWith([trackB, trackA], null);
  });

  it("offers Play in the top bar only while the action row is scrolled out of view", async () => {
    const { collectionPlay } = await import("./lib/collection-play.svelte");
    let notify: ((entries: Partial<IntersectionObserverEntry>[]) => void) | undefined;
    globalThis.IntersectionObserver = class { constructor(cb: never) { notify = cb; } observe() {} unobserve() {} disconnect() {} } as unknown as typeof IntersectionObserver;
    const onPlayAlbum = vi.fn();
    const target = render({ actionTrackCount: 1, onPlayAlbum });
    await settle();
    expect(collectionPlay.current).toBeNull();
    notify!([{ isIntersecting: false }]); await settle();
    expect(collectionPlay.current?.label).toBe("Example Album");
    collectionPlay.current!.play(); await settle();
    expect(onPlayAlbum).toHaveBeenCalled();
    notify!([{ isIntersecting: true }]); await settle();
    expect(collectionPlay.current).toBeNull();
    notify!([{ isIntersecting: false }]); await settle();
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
    const box = target.querySelector<HTMLInputElement>('input[aria-label="Has note"]')!;
    box.click();
    await vi.waitFor(() => expect(target.textContent).not.toContain("No tracks on this album have a note."));
    await vi.waitFor(() => expect(target.querySelector("h2.album-tracks-title")?.textContent).toContain("1"));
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
    const menu = target.querySelector<HTMLDetailsElement>(".more-menu")!;
    expect(menu.open).toBe(false);
    target.querySelector(".album-hero")!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    expect(menu.open).toBe(true);
    expect(menu.querySelector("a")?.getAttribute("href")).toBe(sourceUrl);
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
    const download = target.querySelector<HTMLDetailsElement>(".download-menu")!;
    download.querySelector("summary")!.click();
    expect([...download.querySelectorAll("button")].map(button => button.textContent?.trim())).toEqual(["Download saved tracks"]);
    const more = target.querySelector<HTMLDetailsElement>(".more-menu")!;
    const search = (label: string) => [...more.querySelectorAll("button")]
      .filter(button => button.textContent?.trim() === label);

    more.querySelector("summary")!.click();
    expect(search("Search YouTube")).toHaveLength(1);
    search("Search YouTube")[0]!.click();
    expect(onSearchAlbumYouTube).toHaveBeenCalledOnce();
    expect(more.open).toBe(false);

    more.querySelector("summary")!.click();
    expect(search("Search album on Soulseek")).toHaveLength(1);
    const soulseek = search("Search album on Soulseek")[0]!;
    expect(soulseek.getAttribute("aria-label")).toBe("Search album Example Album on Soulseek");
    soulseek.click();
    await settle();
    expect(onSearchAlbumSoulseek).toHaveBeenCalledOnce();
    expect(onDownloadAlbum).not.toHaveBeenCalled();
    expect(more.open).toBe(false);

    download.querySelector("summary")!.click();
    download.querySelector<HTMLButtonElement>(".download-album-action")!.click();
    await settle();
    expect(onDownloadAlbum).toHaveBeenCalledExactlyOnceWith([trackA]);
  });

  it.each([true, false])("shows only an eligible Soulseek search for an album with no download (available %s)", async available => {
    const target = render({ onSearchAlbumSoulseek: vi.fn(), soulseekSearchAvailable: available });
    await settle();
    expect(target.querySelector(".download-menu")).toBeNull();
    expect(Boolean(target.querySelector(".more-menu"))).toBe(available);
    expect(Boolean(target.querySelector('[aria-label="Search album Example Album on Soulseek"]'))).toBe(available);
  });

  it("shows a safe message when Soulseek search from More fails", async () => {
    const privateDetail = "fixture-provider-error: /private/provider/fixture.flac";
    const onSearchAlbumSoulseek = vi.fn().mockRejectedValue(new Error(privateDetail));
    const target = render({ onSearchAlbumSoulseek, soulseekSearchAvailable: true });
    const more = target.querySelector<HTMLDetailsElement>(".more-menu")!;
    more.querySelector("summary")!.click();
    more.querySelector<HTMLButtonElement>('[aria-label="Search album Example Album on Soulseek"]')!.click();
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
    target.querySelector<HTMLButtonElement>(".hero-actions button:not(.primary):not(.collection-shuffle)")!.click(); await settle();
    target.querySelector<HTMLButtonElement>(".download-menu .download-album-action")!.click(); await settle();
    expect(resolveAlbumTracks).toHaveBeenCalledTimes(3);
    expect(onPlayAlbum).toHaveBeenCalledWith([trackB, trackA], null);
    expect(onQueueAlbum).toHaveBeenCalledWith([trackB, trackA], null);
    expect(onDownloadAlbum).toHaveBeenCalledWith([trackB, trackA]);
  });

  it("shows stale-snapshot errors and never invokes album playback on a rejected full-scope read", async () => {
    const resolveAlbumTracks = vi.fn(async () => { throw new Error("The saved album changed while loading."); });
    const onPlayAlbum = vi.fn();
    const target = render({ actionTrackCount: 2, resolveAlbumTracks, onPlayAlbum });
    target.querySelector<HTMLButtonElement>(".hero-actions .primary")!.click(); await settle();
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
    target.querySelector<HTMLButtonElement>(".hero-actions .primary")!.click(); await settle();
    instance.updateAlbum({ identity: "album:new", tracks: [trackB], resolve: async () => [trackB], onPlay: vi.fn() }); await settle();
    finishRead([trackA, trackB]); await settle();
    expect(onPlayOld).not.toHaveBeenCalled();
    expect(target.querySelector('[role="status"]')?.textContent).toContain("This album changed while loading its tracks");
  });

  it("closes More with Escape and returns focus to its summary", async () => {
    const target = render({ onAnalyzeLoudness: vi.fn(async () => ({ jobId: "job", playbackTracks: [trackA, trackB] })) });
    const menu = target.querySelector<HTMLDetailsElement>(".more-menu")!;
    const summary = menu.querySelector<HTMLElement>("summary")!;
    summary.focus(); summary.click(); await settle();
    expect(menu.open).toBe(true);
    target.querySelector<HTMLButtonElement>(".more-menu button")!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    expect(menu.open).toBe(false);
    expect(document.activeElement).toBe(summary);
  });

  it("cancels an analysis job that resolves after the shared view unmounts", async () => {
    let finishStart!: (started: { jobId: string; playbackTracks: Track[] }) => void;
    const onAnalyzeLoudness = vi.fn(() => new Promise<{ jobId: string; playbackTracks: Track[] }>(resolve => { finishStart = resolve; }));
    const target = render({ albumTracks: [trackA, trackB], actionTrackCount: 2, trackListProps: { tracks: [trackA, trackB] }, onAnalyzeLoudness });
    const summary = target.querySelector<HTMLElement>(".more-menu summary")!;
    summary.click(); await settle();
    [...target.querySelectorAll<HTMLButtonElement>(".more-menu button")].find(button => button.textContent?.includes("Analyze album loudness"))!.click();
    await settle();
    expect(onAnalyzeLoudness).toHaveBeenCalledOnce();
    cleanup?.(); cleanup = undefined;
    finishStart({ jobId: "late-job", playbackTracks: [trackA, trackB] }); await settle();
    expect(call).toHaveBeenCalledWith("cancel_loudness_analysis", { jobId: "late-job" });
  });

  describe("connected to a server", () => {
    function connect(callTool: (tool: string, args: Record<string, unknown>) => unknown, guest = false) {
      const http = { callTool: vi.fn(async (tool: string, args: Record<string, unknown> = {}) => callTool(tool, args)) };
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
      const option = target.querySelector<HTMLButtonElement>(".download-album-action")!;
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
