// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime lacks public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import ReleaseView from "./ReleaseView.svelte";
import ReleaseViewHarness from "./ReleaseViewHarness.svelte";
import type { DiscogsHistoryPage, DiscogsHistoryVersion, LoadDiscogsHistory } from "./lib/discogs-release-history";
import type { ArtistReleaseRef } from "./lib/artist-types";
import type { Track } from "./lib/types";
import { call } from "./lib/api";

vi.mock("./lib/api", () => ({ call: vi.fn(async () => ({ status: "running", completed: 1, total: 2 })) }));

beforeEach(() => {
  globalThis.ResizeObserver = class {observe() {} unobserve() {} disconnect() {}} as unknown as typeof ResizeObserver;
  Object.defineProperty(HTMLDialogElement.prototype, "showModal", {configurable: true, value: function(this: HTMLDialogElement) {this.setAttribute("open", "");}});
});

const release: ArtistReleaseRef = {
  release: { provider: "musicbrainz", id: "release-1" }, title: "A Great Album", year: 2020, releaseDate: "2020-06-01", label: "Example Records", primaryType: "Album", trackCount: 2,
  sourceUrl: "https://musicbrainz.org/release/release-1", tracks: [], credits: [{ name: "The Example", role: "artist", sourceUrl: "https://musicbrainz.org/artist/example" }],
};
const tracks: Track[] = [
  { id: "t1", provider: "musicbrainz", providerId: "t1", sourceUrl: "https://example.com/1", artist: "The Example", title: "Zulu", durationSeconds: 180, favorite: false, provenance: { position: "2" } },
  { id: "t2", provider: "musicbrainz", providerId: "t2", sourceUrl: "https://example.com/2", artist: "The Example", title: "Alpha", durationSeconds: 120, favorite: false, provenance: { position: "1" } },
];
let destroy: (() => void) | undefined;
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; vi.restoreAllMocks(); });
async function settle() { for (let i = 0; i < 8; i++) await Promise.resolve(); await tick(); }
function render(props: Record<string, unknown> = {}) {
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(ReleaseView, { target, props: { release, tracks, ...props } as never });
  destroy = () => unmount(instance);
  return target;
}

const inBar = (root: ParentNode) => root.querySelector(".album-filter-bar")!;
const pickSort = (root: ParentNode, id: string) => inBar(root).querySelector<HTMLElement>(`[data-sort="${id}"]`)!.click();
const pickChip = (root: ParentNode, label: string) => [...inBar(root).querySelectorAll<HTMLButtonElement>(".fp-chip")].find(b => b.textContent === label)!.click();
const toggleDir = (root: ParentNode) => inBar(root).querySelector<HTMLButtonElement>('.sm-dir button[aria-pressed="false"]')!.click();
const heart = (root: ParentNode) => root.querySelector<HTMLButtonElement>(".collection-save")!;
const moreButton = (target: HTMLElement) => target.querySelector<HTMLButtonElement>(".more-trigger")!;
const albumMenu = () => document.querySelector<HTMLDialogElement>("dialog.album-menu");
const menuAction = (id: string) => albumMenu()?.querySelector<HTMLButtonElement>(`[data-action="${id}"]`) ?? null;

const master = (id: string): ArtistReleaseRef => ({
  release: { provider: "discogs", id }, title: `Master ${id}`, sourceUrl: `https://www.discogs.com/master/${id}`, tracks: [], credits: [],
});
const version = (id: string, year: number | null, market: string | null = "UK"): DiscogsHistoryVersion => ({
  id, title: `Pressing ${id}`, year, market, label: "Example Records", catalogNumber: "EX-1", format: "Vinyl",
  sourceUrl: `https://www.discogs.com/release/${id}`,
});
const historyToggle = (target: HTMLElement) => target.querySelector<HTMLButtonElement>(".history-toggle")!;
const historyPanel = (target: HTMLElement) => target.querySelector<HTMLElement>('[aria-label="Discogs release history"]');
const historyButton = (target: HTMLElement, text: string) =>
  [...target.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent?.trim() === text)!;

describe("Discogs release history", () => {
  it("loads only on request, shows partial coverage and uses one explicit request per page", async () => {
    const next = "opaque-page-2";
    const loadDiscogsHistory = vi.fn<LoadDiscogsHistory>()
      .mockResolvedValueOnce({ items: [version("11", 1974), version("12", 1974)], nextCursor: next, total: 4, partial: true })
      .mockResolvedValueOnce({ items: [version("12", 1974), version("15", 2004, "US"), version("16", null, null)], nextCursor: null, total: 4, partial: false });
    const target = render({ release: master("7"), tracks: [], loadDiscogsHistory });
    await settle();
    expect(loadDiscogsHistory).not.toHaveBeenCalled();
    historyToggle(target).click(); await settle();
    expect(loadDiscogsHistory).toHaveBeenCalledExactlyOnceWith({ masterId: "7", sourceUrl: "https://www.discogs.com/master/7" }, null, expect.any(AbortSignal));
    expect(historyPanel(target)?.textContent).toContain("2 unique versions loaded");
    expect(historyPanel(target)?.textContent).toContain("1974 · United Kingdom");
    expect(historyPanel(target)?.textContent).toContain("1 edition group");
    expect(historyPanel(target)?.textContent).not.toContain("2000s");
    expect(historyPanel(target)?.querySelector("a")?.getAttribute("href")).toBe("https://www.discogs.com/master/7");

    historyButton(target, "Load more versions").click(); await settle();
    expect(loadDiscogsHistory).toHaveBeenCalledTimes(2);
    expect(loadDiscogsHistory.mock.calls[1]?.[1]).toBe(next);
    expect(historyPanel(target)?.textContent).toContain("4 unique versions loaded");
    expect(historyPanel(target)?.textContent).toContain("2000s");
    expect(historyPanel(target)?.textContent).toContain("Versions without a year: 1");
    expect(historyPanel(target)?.textContent).toContain("Versions without a market: 1");
    expect(historyPanel(target)?.textContent).toContain("Some versions may be missing");
    const versions = historyPanel(target)!.querySelector<HTMLDetailsElement>("details")!;
    versions.open = true;
    // A native details toggle is queued separately from the DOM mutation in jsdom.
    versions.dispatchEvent(new Event("toggle"));
    await settle();
    expect(versions.querySelectorAll("li")).toHaveLength(4);
    expect(versions.querySelector("a")?.getAttribute("href")).toBe("https://www.discogs.com/release/11");

    historyToggle(target).click(); await settle();
    historyToggle(target).click(); await settle();
    expect(loadDiscogsHistory).toHaveBeenCalledTimes(2);
  });

  it("reports a confirmed zero in the live status after an explicit request", async () => {
    const loadDiscogsHistory = vi.fn<LoadDiscogsHistory>().mockResolvedValue({ items: [], total: 0, nextCursor: null, partial: false });
    const target = render({ release: master("7"), tracks: [], loadDiscogsHistory });
    await settle();
    historyToggle(target).click(); await settle();
    expect(historyPanel(target)?.querySelector('.coverage[role="status"]')?.textContent).toContain("No versions available in Discogs for this master");
    expect(historyPanel(target)?.textContent).not.toContain("Earliest listed year");
    expect(historyButton(target, "Load more versions")).toBeUndefined();
  });

  it.each([
    { partial: true, total: 0, items: [], reason: "Coverage is incomplete." },
    { partial: false, total: 1, items: [{ ...version("11", 1974), sourceUrl: "https://www.discogs.com/release/12" }], reason: "Coverage is incomplete." },
    { partial: false, total: null, items: [], reason: "The total number of versions is unknown." },
  ])("qualifies an empty terminal result (partial $partial, reported total $total)", async ({ partial, total, items, reason }) => {
    const loadDiscogsHistory = vi.fn<LoadDiscogsHistory>().mockResolvedValue({ items, total, nextCursor: null, partial });
    const target = render({ release: master("7"), tracks: [], loadDiscogsHistory });
    await settle();
    historyToggle(target).click(); await settle();
    const panel = historyPanel(target);
    const status = panel?.querySelector('.coverage[role="status"]')?.textContent;
    expect(status).toContain("No usable versions were loaded.");
    expect(status).toContain(reason);
    if (total === 1) expect(status).toContain("Discogs reports 1 version.");
    expect(panel?.textContent).not.toContain("No versions available in Discogs");
    expect(panel?.querySelector("a")?.getAttribute("href")).toBe("https://www.discogs.com/master/7");
    expect(historyButton(target, "Load more versions")).toBeUndefined();
  });

  it("keeps the control off concrete Discogs releases and MusicBrainz albums", async () => {
    const loadDiscogsHistory = vi.fn<LoadDiscogsHistory>();
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(ReleaseViewHarness, { target, props: { release, tracks: [], loadDiscogsHistory } }) as unknown as { setRelease: (next: ArtistReleaseRef) => void };
    destroy = () => unmount(instance);
    await settle();
    expect(historyToggle(target)).toBeNull();
    instance.setRelease({ ...master("7"), sourceUrl: "https://www.discogs.com/release/7" });
    await settle();
    expect(historyToggle(target)).toBeNull();
    expect(loadDiscogsHistory).not.toHaveBeenCalled();
  });

  it("discards an earlier master's late result after navigation", async () => {
    let finishFirst!: (page: DiscogsHistoryPage) => void;
    const loadDiscogsHistory = vi.fn<LoadDiscogsHistory>()
      .mockImplementationOnce(() => new Promise(resolve => { finishFirst = resolve; }))
      .mockResolvedValueOnce({ items: [version("22", 1999)], nextCursor: null, total: 1, partial: false });
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(ReleaseViewHarness, { target, props: { release: master("7"), tracks: [], loadDiscogsHistory } }) as unknown as { setRelease: (next: ArtistReleaseRef) => void };
    destroy = () => unmount(instance);
    await settle();
    historyToggle(target).click(); await settle();
    expect(historyPanel(target)?.textContent).toContain("Loading Discogs versions");
    instance.setRelease(master("8")); await settle();
    expect(loadDiscogsHistory.mock.calls[0]![2].aborted).toBe(true);
    expect(historyPanel(target)).toBeNull();
    historyToggle(target).click(); await settle();
    finishFirst({ items: [version("21", 1965)], nextCursor: null, total: 1, partial: false });
    await settle();
    expect(loadDiscogsHistory.mock.calls[1]?.[0].masterId).toBe("8");
    expect(historyPanel(target)?.textContent).toContain("1999");
    expect(historyPanel(target)?.textContent).not.toContain("1965");
  });

  it.each(["NOT_ALLOWED_FOR_THIS_DEVICE", "TOKEN_SCOPE_DENIED"])("keeps the Discogs source available after a device refusal (%s)", async code => {
    const loadDiscogsHistory = vi.fn<LoadDiscogsHistory>().mockRejectedValue({ code, message: "Private provider detail" });
    const target = render({ release: master("7"), tracks: [], loadDiscogsHistory });
    await settle();
    historyToggle(target).click(); await settle();
    expect(historyPanel(target)?.querySelector('[role="status"]')?.textContent).toContain("Release history is unavailable to this device");
    expect(historyPanel(target)?.querySelector("a")?.getAttribute("href")).toBe("https://www.discogs.com/master/7");
    expect(historyButton(target, "Retry")).toBeUndefined();
    expect(historyPanel(target)?.textContent).not.toContain("Private provider detail");
    historyToggle(target).click(); await settle();
    historyToggle(target).click(); await settle();
    expect(loadDiscogsHistory).toHaveBeenCalledOnce();
  });

  it("offers retry after a failure and leaves a Discogs link when the server is older", async () => {
    const loadDiscogsHistory = vi.fn<LoadDiscogsHistory>()
      .mockRejectedValueOnce(new Error("Private provider detail"))
      .mockRejectedValueOnce({ code: "UNKNOWN_TOOL" });
    const target = render({ release: master("7"), tracks: [], loadDiscogsHistory });
    await settle();
    historyToggle(target).click(); await settle();
    expect(historyPanel(target)?.textContent).toContain("Could not load Discogs versions");
    expect(historyPanel(target)?.textContent).not.toContain("Private provider detail");
    historyButton(target, "Retry").click(); await settle();
    expect(historyPanel(target)?.textContent).toContain("Release history is unavailable on this server");
    expect(historyPanel(target)?.querySelector("a")?.getAttribute("href")).toBe("https://www.discogs.com/master/7");
    expect(historyButton(target, "Retry")).toBeUndefined();
  });
});

describe("ReleaseView", () => {
  it("opens the selected release credit even before the tracks load", async () => {
    const composer = { provider: "musicbrainz" as const, id: "composer" };
    const onReleaseArtist = vi.fn();
    const onArtist = vi.fn();
    const target = render({
      release: {
        ...release,
        credits: [...release.credits, {
          name: "The Composer", artist: composer, role: "composer",
          sourceUrl: "https://musicbrainz.org/artist/composer",
        }],
      },
      tracks: [],
      loading: true,
      onReleaseArtist,
      onArtist,
    });
    await settle();
    const buttons = [...target.querySelectorAll<HTMLButtonElement>("button.artist-credit")];
    buttons.find(button => button.textContent?.trim() === "The Composer")!.click();
    expect(onReleaseArtist).toHaveBeenCalledWith("The Composer", composer);
    expect(onArtist).not.toHaveBeenCalled();
  });

  it("spells out the worldwide territory in the album header without modifying source metadata", async()=>{
    const worldwide={...release,country:"XW"};const target=render({release:worldwide});await settle();expect(target.querySelector(".release-meta")?.textContent).toContain("Worldwide");expect(target.querySelector(".release-meta")?.textContent).not.toContain("XW");expect(worldwide.country).toBe("XW");
  });
  it("filters downloaded and missing tracks without changing album order or identity", async () => {
    const downloaded={...tracks[0],localAvailability:"available"};
    const missing={...tracks[1],localAvailability:"missing",localPath:"/music/missing.flac"};
    const target=render({tracks:[downloaded,missing]});await settle();
    pickChip(target,"Downloaded");await settle();
    expect(target.querySelectorAll('.shared-track-list li')).toHaveLength(1);
    expect(target.querySelector('.shared-track-list')?.textContent).toContain("Zulu");
    pickChip(target,"Not downloaded");await settle();
    expect(target.querySelectorAll('.shared-track-list li')).toHaveLength(1);
    expect(target.querySelector('.shared-track-list')?.textContent).toContain("Alpha");
  });

  it("opens the album playlist picker with source order and title, independent of filtering", async () => {
    const onAddAlbumToPlaylist = vi.fn();
    const target = render({onAddAlbumToPlaylist});
    const filter = target.querySelector<HTMLInputElement>("[aria-label='Filter tracks']")!;
    filter.value="Zulu";filter.dispatchEvent(new Event("input",{bubbles:true}));await settle();
    moreButton(target).click(); await settle();
    menuAction("playlist")!.click();
    await settle();
    expect(onAddAlbumToPlaylist).toHaveBeenCalledWith([tracks[1],tracks[0]],release.title);
  });

  it("plays and queues the album, with track playback using the displayed list and index", async () => {
    const onPlay = vi.fn(); const onQueue = vi.fn();
    const target = render({ onPlay, onQueue });
    target.querySelector<HTMLButtonElement>('[aria-label^="Play "].collection-play')!.click();
    await settle();
    moreButton(target).click(); await settle();
    menuAction("queue")!.click(); await settle();
    expect(onPlay).toHaveBeenCalledWith(tracks[1], [tracks[1], tracks[0]], 0);
    expect(onQueue).toHaveBeenCalledWith([tracks[1], tracks[0]], "append");
    target.querySelector<HTMLButtonElement>('[aria-label="Play Zulu"]')!.click();
    expect(onPlay).toHaveBeenLastCalledWith(tracks[0], [tracks[1], tracks[0]], 1);
  });

  it("runs Download album from the one album ActionSheet through its app callback in album order", async () => {
    const onDownloadAlbum=vi.fn(async()=>({status:"completed"}));
    const target=render({onDownloadAlbum});
    moreButton(target).click(); await settle();
    menuAction("download")!.click();
    await settle();
    expect(onDownloadAlbum).toHaveBeenCalledOnce();
    expect(onDownloadAlbum).toHaveBeenCalledWith([tracks[1],tracks[0]]);
    expect(albumMenu()).toBeNull();
  });

  it("opens album actions by keyboard, returns focus on Escape, and selects Soulseek search", async () => {
    const onSearchAlbumSoulseek = vi.fn();
    const target = render({ onSearchAlbumSoulseek, soulseekSearchAvailable: true });
    const trigger = moreButton(target);
    trigger.focus(); trigger.click(); await settle();
    expect(albumMenu()).not.toBeNull();
    const action = menuAction("soulseek")!;
    expect(action.getAttribute("aria-label")).toMatch(/^Search album/);
    action.focus(); action.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    await settle();
    expect(albumMenu()).toBeNull();
    expect(document.activeElement).toBe(trigger);
    trigger.click(); await settle();
    menuAction("soulseek")!.click();
    await settle();
    expect(onSearchAlbumSoulseek).toHaveBeenCalledOnce();
    expect(target.querySelector('[role="status"]')?.textContent).toContain("Opened Soulseek album search");
  });

  it("hides unconfigured Soulseek and still exposes download callback failures", async () => {
    const onDownloadAlbum = vi.fn().mockRejectedValue(new Error("music folder is unavailable"));
    const target = render({ onDownloadAlbum, onSearchAlbumSoulseek: vi.fn(), soulseekSearchAvailable: false });
    moreButton(target).click(); await settle();
    expect(menuAction("soulseek")).toBeNull();
    menuAction("download")!.click(); await settle();
    expect(onDownloadAlbum).toHaveBeenCalledOnce();
    expect(target.querySelector('[role="status"]')?.textContent).toContain("Album download failed: music folder is unavailable");
  });

  it("saves the full loaded album in track-number order, independent of filtering", async () => {
    const onSaveCompleteAlbum = vi.fn(async () => {});
    const target = render({ onSaveCompleteAlbum, onSaveToLibrary: vi.fn(async () => {}) });
    const filter = target.querySelector<HTMLInputElement>("[aria-label='Filter tracks']")!;
    filter.value = "Zulu"; filter.dispatchEvent(new Event("input", { bubbles: true })); await settle();
    heart(target).click(); await settle();
    expect(onSaveCompleteAlbum).toHaveBeenCalledOnce();
    expect(onSaveCompleteAlbum).toHaveBeenCalledWith([tracks[1], tracks[0]], release);
    expect(target.textContent).toContain("Album saved to Library.");
  });

  it("never offers a partial release save", async () => {
    const partialRelease = { ...release, trackCount: 5 };
    const target = render({ release: partialRelease, onSaveToLibrary: vi.fn(async () => {}) });
    moreButton(target).click(); await settle();
    expect(albumMenu()!.textContent).not.toContain("Save loaded tracks");
  });

  it("keeps unknown-count and duplicate-ID saves honest", async () => {
    const unknownRelease = { ...release, trackCount: null };
    const onSaveCompleteAlbum = vi.fn(async () => {});
    const repeated = { ...tracks[0], provenance: { position: "1" } };
    const target = render({ release: unknownRelease, tracks: [repeated, repeated], onSaveCompleteAlbum });
    heart(target).click(); await settle();
    expect(onSaveCompleteAlbum).toHaveBeenCalledWith([repeated, repeated], unknownRelease);
    expect(target.textContent).toContain("Album saved to Library.");
  });

  it("ignores a pending save result after navigating to another release", async () => {
    let finishSave!: () => void;
    const onSaveCompleteAlbum = vi.fn(() => new Promise<void>((resolve) => { finishSave = resolve; }));
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(ReleaseViewHarness, { target, props: { release, tracks, onSaveCompleteAlbum } }) as unknown as { setRelease: (next: ArtistReleaseRef) => void };
    destroy = () => unmount(instance);
    await settle();
    heart(target).click(); await settle();
    expect(heart(target).disabled).toBe(true);
    instance.setRelease({ ...release, release: { provider: "musicbrainz", id: "release-2" }, title: "Different Album", sourceUrl: "https://musicbrainz.org/release/release-2" });
    await settle();
    expect(heart(target).disabled).toBe(false);
    finishSave(); await settle();
    expect(target.textContent).not.toContain("Album saved to Library.");
    expect(target.querySelector('[role="alert"]')).toBeNull();
  });

  it("shows save failures and disables repeated saves while the callback is pending", async () => {
    let rejectSave!: (reason: Error) => void;
    const onSaveCompleteAlbum = vi.fn(() => new Promise<void>((_resolve, reject) => { rejectSave = reject; }));
    const target = render({ onSaveCompleteAlbum });
    const button = heart(target);
    button.click(); await settle();
    expect(button.disabled).toBe(true);
    rejectSave(new Error("Library write failed")); await settle();
    expect(button.disabled).toBe(false);
    expect(target.querySelector('[role="alert"]')?.textContent).toContain("Library write failed");
  });

  it("offers a whole-album download using track-number order", async () => {
    const onDownloadAlbum = vi.fn();
    const target = render({ onDownloadAlbum });
    moreButton(target).click(); await settle();
    menuAction("download")!.click();
    await settle();
    expect(onDownloadAlbum).toHaveBeenCalledWith([tracks[1], tracks[0]]);
  });

  it("omits manual measurement and restores focus on Escape", async () => {
    vi.clearAllMocks();
    const localMatchCandidates = tracks.map(track => ({ ...track, localAvailability: "missing" as const }));
    const target = render({ tracks: localMatchCandidates, onDownloadAlbum: vi.fn() });
    const trigger = moreButton(target);
    trigger.focus(); trigger.click(); await settle();
    const menu = albumMenu()!;
    expect(menu).not.toBeNull();
    expect(menuAction("analyze")).toBeNull();
    albumMenu()!.querySelector<HTMLButtonElement>("button:not(.action-menu-close)")!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    await settle();
    expect(albumMenu()).toBeNull();
    expect(document.activeElement).toBe(trigger);
  });

  it("does not measure a known partial catalog tracklist", async () => {
    vi.clearAllMocks();
    const target = render({ release: { ...release, trackCount: 10 } });
    moreButton(target).click(); await settle();
    expect(menuAction("analyze")).toBeNull();
    expect(call).not.toHaveBeenCalledWith("measure_album_loudness", expect.anything());
  });

  it("filters and sorts track rows, and wires row actions while leaving navigation to the app toolbar", async () => {
    const onDownload = vi.fn(); const onArtist = vi.fn(); const onPlaylist = vi.fn(); const onContext = vi.fn();
    const target = render({ onDownload, onArtist, onPlaylist, onContext });
    pickSort(target, "title"); await settle();
    expect([...target.querySelectorAll<HTMLButtonElement>(".track-title")].map(button => button.textContent?.trim())).toEqual(["Alpha", "Zulu"]);
    target.querySelector<HTMLButtonElement>('[aria-label="Download Alpha"]')!.click();
    target.querySelector<HTMLButtonElement>('[aria-label="Actions for Alpha"]')!.click();
    expect(onContext).toHaveBeenCalledWith(tracks[1], expect.any(MouseEvent));
    expect(target.querySelector(".track-menu")).toBeNull();
    target.querySelector<HTMLButtonElement>(".artist-link")!.click();
    const row = target.querySelector(".shared-track-list li")!;
    const contextEvent = new MouseEvent("contextmenu", { bubbles: true, cancelable: true }); row.dispatchEvent(contextEvent);
    expect(target.querySelector(".back")).toBeNull();
    expect(onDownload).toHaveBeenCalledWith(tracks[1]);
    expect(onPlaylist).not.toHaveBeenCalled();
    expect(onArtist).toHaveBeenCalledWith(tracks[1]);
    expect(onContext).toHaveBeenCalledWith(tracks[1], expect.any(MouseEvent));
    expect(contextEvent.defaultPrevented).toBe(true);
    const filter = target.querySelector<HTMLInputElement>('[aria-label="Filter tracks"]')!;
    filter.value = "Zulu"; filter.dispatchEvent(new Event("input", { bubbles: true })); await settle();
    expect(target.querySelectorAll(".shared-track-list li")).toHaveLength(1);
    expect(target.querySelector(".track-title")?.textContent).toContain("Zulu");
  });

  it("applies duration bounds to the release rows without changing album order", async () => {
    const target = render({ playingTrack: { ...tracks[0], title: "Updated title" }, playingTrackId: "stale-id" });
    expect(target.querySelectorAll(".current")).toHaveLength(1);
    pickChip(target, "3–10 min"); await settle();
    expect(target.querySelectorAll(".shared-track-list li")).toHaveLength(1);
    expect(target.querySelector(".track-title")?.textContent).toContain("Zulu");
    expect(target.querySelector(".current")).not.toBeNull();
    const sort = target.querySelector<HTMLSelectElement>('[aria-label="Sort tracks"]')!;
    // Original order is already the active sort here: choosing it again would flip the direction.
    expect(target.querySelector(".track-title")?.textContent).toContain("Zulu");
    pickChip(target, "3–10 min"); await settle();
    toggleDir(target); await settle();
    expect(target.querySelector(".track-title")?.textContent).toContain("Zulu");
  });

  it("keeps fallback positions for repeated track occurrences after sorting", async () => {
    const repeated: Track = { id: "repeated", provider: "musicbrainz", providerId: "repeated", sourceUrl: "https://example.com/repeated", artist: "The Example", title: "Zulu", favorite: false, provenance: {} };
    const alpha: Track = { id: "alpha", provider: "musicbrainz", providerId: "alpha", sourceUrl: "https://example.com/alpha", artist: "The Example", title: "Alpha", favorite: false, provenance: {} };
    const onPlay = vi.fn();
    const target = render({ tracks: [repeated, alpha, repeated], onPlay });
    pickSort(target, "title"); await settle();
    expect([...target.querySelectorAll<HTMLElement>(".track-position")].map(node => node.textContent?.trim())).toEqual(["2", "1", "3"]);
    pickSort(target, "sourceOrder"); await settle();
    toggleDir(target); await settle();
    expect([...target.querySelectorAll<HTMLElement>(".track-position")].map(node => node.textContent?.trim())).toEqual(["3", "2", "1"]);
    target.querySelector<HTMLButtonElement>('[aria-label="Play Zulu"]')!.click();
    expect(onPlay).toHaveBeenCalledWith(repeated, [repeated, alpha, repeated], 0);
  });

  it("adds selected repeated album occurrences without collapsing their identity", async () => {
    const repeated: Track = { ...tracks[0]!, provenance: { remoteEntryId: "album-entry-a" } };
    const third: Track = { ...tracks[0]!, provenance: { remoteEntryId: "album-entry-b" } };
    const onAddSelectedToPlaylist = vi.fn();
    const target = render({ tracks: [repeated, tracks[1]!, third], onAddSelectedToPlaylist });
    pickSort(target, "title"); await settle();
    target.querySelector<HTMLButtonElement>('.start-selection')!.click(); await settle();
    const checks = [...target.querySelectorAll<HTMLInputElement>('[aria-label="Select Zulu for playlist"]')];
    checks[0]!.click(); checks[1]!.click();
    await settle();
    pickSort(target, "sourceOrder"); await settle();
    target.querySelector<HTMLButtonElement>(".add-selected")!.click();
    expect(onAddSelectedToPlaylist).toHaveBeenCalledWith([repeated, third]);
  });
});
