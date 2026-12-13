// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime lacks public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import ReleaseView from "./ReleaseView.svelte";
import ReleaseViewHarness from "./ReleaseViewHarness.svelte";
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
    const filter=target.querySelector<HTMLSelectElement>('[aria-label="Track availability"]')!;
    filter.value="downloaded";filter.dispatchEvent(new Event("change",{bubbles:true}));await settle();
    expect(target.querySelectorAll('.shared-track-list li')).toHaveLength(1);
    expect(target.querySelector('.shared-track-list')?.textContent).toContain("Zulu");
    filter.value="not-downloaded";filter.dispatchEvent(new Event("change",{bubbles:true}));await settle();
    expect(target.querySelectorAll('.shared-track-list li')).toHaveLength(1);
    expect(target.querySelector('.shared-track-list')?.textContent).toContain("Alpha");
  });

  it("opens the album playlist picker with source order and title, independent of filtering", async () => {
    const onAddAlbumToPlaylist = vi.fn();
    const target = render({onAddAlbumToPlaylist});
    const filter = target.querySelector<HTMLInputElement>("[aria-label='Filter tracks']")!;
    filter.value="Zulu";filter.dispatchEvent(new Event("input",{bubbles:true}));await settle();
    target.querySelector<HTMLButtonElement>(".add-album-playlist")!.click();
    await settle();
    expect(onAddAlbumToPlaylist).toHaveBeenCalledWith([tracks[1],tracks[0]],release.title);
    expect(target.querySelector(".save-album")).toBeNull();
  });

  it("plays and queues the album, with track playback using the displayed list and index", async () => {
    const onPlay = vi.fn(); const onQueue = vi.fn();
    const target = render({ onPlay, onQueue });
    target.querySelector<HTMLButtonElement>('[aria-label^="Play "].collection-play')!.click();
    target.querySelector<HTMLButtonElement>(".hero-actions button:not(.primary):not(.collection-shuffle)")!.click(); await settle();
    expect(onPlay).toHaveBeenCalledWith(tracks[1], [tracks[1], tracks[0]], 0);
    expect(onQueue).toHaveBeenCalledWith([tracks[1], tracks[0]], "append");
    target.querySelector<HTMLButtonElement>('[aria-label="Play Zulu"]')!.click();
    expect(onPlay).toHaveBeenLastCalledWith(tracks[0], [tracks[1], tracks[0]], 1);
  });

  it("runs the visible Download album button through its app callback in album order", async () => {
    const onDownloadAlbum=vi.fn(async()=>({status:"completed"}));
    const target=render({onDownloadAlbum});
    target.querySelector<HTMLButtonElement>(".download-menu .menu-content .download-album-action")?.click();
    await settle();
    expect(onDownloadAlbum).toHaveBeenCalledOnce();
    expect(onDownloadAlbum).toHaveBeenCalledWith([tracks[1],tracks[0]]);
  });

  it("opens album actions by keyboard, returns focus on Escape, and selects Soulseek search", async () => {
    const onSearchAlbumSoulseek = vi.fn();
    const target = render({ onSearchAlbumSoulseek, soulseekSearchAvailable: true });
    const menu = target.querySelector<HTMLDetailsElement>(".more-menu")!;
    const summary = menu.querySelector<HTMLElement>("summary")!;
    summary.focus(); summary.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    summary.click(); await settle();
    expect(menu.open).toBe(true);
    const action = menu.querySelector<HTMLButtonElement>('[aria-label^="Search album"]')!;
    action.focus(); action.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    expect(menu.open).toBe(false);
    expect(document.activeElement).toBe(summary);
    summary.click();
    target.querySelector<HTMLButtonElement>('[aria-label^="Search album"]')!.click();
    await settle();
    expect(onSearchAlbumSoulseek).toHaveBeenCalledOnce();
    expect(target.querySelector('[role="status"]')?.textContent).toContain("Opened Soulseek album search");
  });

  it("hides unconfigured Soulseek and still exposes download callback failures", async () => {
    const onDownloadAlbum = vi.fn().mockRejectedValue(new Error("music folder is unavailable"));
    const target = render({ onDownloadAlbum, onSearchAlbumSoulseek: vi.fn(), soulseekSearchAvailable: false });
    const menu = target.querySelector<HTMLDetailsElement>(".download-menu")!;
    menu.querySelector("summary")!.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    expect(target.querySelector('[aria-label^="Search album"]')).toBeNull();
    target.querySelector<HTMLButtonElement>(".download-album-action")!.click(); await settle();
    expect(onDownloadAlbum).toHaveBeenCalledOnce();
    expect(target.querySelector('[role="status"]')?.textContent).toContain("Album download failed: music folder is unavailable");
  });

  it("saves the full loaded album in track-number order, independent of filtering", async () => {
    const onSaveToLibrary = vi.fn(async () => {});
    const target = render({ onSaveToLibrary });
    expect(target.querySelector<HTMLButtonElement>(".save-album")?.textContent).toContain("Save album to Library");
    const filter = target.querySelector<HTMLInputElement>("[aria-label='Filter tracks']")!;
    filter.value = "Zulu"; filter.dispatchEvent(new Event("input", { bubbles: true })); await settle();
    target.querySelector<HTMLButtonElement>(".save-album")!.click(); await settle();
    expect(onSaveToLibrary).toHaveBeenCalledOnce();
    expect(onSaveToLibrary).toHaveBeenCalledWith([tracks[1], tracks[0]]);
    expect(target.querySelector('[role="status"]')?.textContent).toContain("Album tracks saved to Library.");
  });

  it("labels a partial release save with the loaded and expected counts", async () => {
    const partialRelease = { ...release, trackCount: 5 };
    const onSaveToLibrary = vi.fn(async () => {});
    const target = render({ release: partialRelease, onSaveToLibrary });
    expect(target.querySelector<HTMLButtonElement>(".save-album")?.textContent).toContain("Save loaded tracks (2 of 5) to Library");
  });

  it("keeps unknown-count and duplicate-ID saves honest", async () => {
    const unknownRelease = { ...release, trackCount: null };
    const onSaveToLibrary = vi.fn(async () => {});
    const repeated = { ...tracks[0], provenance: { position: "1" } };
    const target = render({ release: unknownRelease, tracks: [repeated, repeated], onSaveToLibrary });
    expect(target.querySelector<HTMLButtonElement>(".save-album")?.textContent).toContain("Save loaded tracks (2) to Library");
    target.querySelector<HTMLButtonElement>(".save-album")!.click(); await settle();
    expect(onSaveToLibrary).toHaveBeenCalledWith([repeated, repeated]);
    expect(target.querySelector('[role="status"]')?.textContent).toBe("Album tracks saved to Library.");
    expect(target.querySelector('[role="status"]')?.textContent).not.toMatch(/\b2\b/);
  });

  it("ignores a pending save result after navigating to another release", async () => {
    let finishSave!: () => void;
    const onSaveToLibrary = vi.fn(() => new Promise<void>((resolve) => { finishSave = resolve; }));
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(ReleaseViewHarness, { target, props: { release, tracks, onSaveToLibrary } }) as unknown as { setRelease: (next: ArtistReleaseRef) => void };
    destroy = () => unmount(instance);
    await settle();
    target.querySelector<HTMLButtonElement>(".save-album")!.click(); await settle();
    expect(target.querySelector<HTMLButtonElement>(".save-album")?.disabled).toBe(true);
    instance.setRelease({ ...release, release: { provider: "musicbrainz", id: "release-2" }, title: "Different Album", sourceUrl: "https://musicbrainz.org/release/release-2" });
    await settle();
    expect(target.querySelector<HTMLButtonElement>(".save-album")?.disabled).toBe(false);
    finishSave(); await settle();
    expect(target.querySelector('[role="status"]')).toBeNull();
    expect(target.querySelector('[role="alert"]')).toBeNull();
  });

  it("shows save failures and disables repeated saves while the callback is pending", async () => {
    let rejectSave!: (reason: Error) => void;
    const onSaveToLibrary = vi.fn(() => new Promise<void>((_resolve, reject) => { rejectSave = reject; }));
    const target = render({ onSaveToLibrary });
    const button = target.querySelector<HTMLButtonElement>(".save-album")!;
    button.click(); await settle();
    expect(button.disabled).toBe(true);
    rejectSave(new Error("Library write failed")); await settle();
    expect(button.disabled).toBe(false);
    expect(target.querySelector('[role="alert"]')?.textContent).toContain("Library write failed");
  });

  it("offers a whole-album download using track-number order", async () => {
    const onDownloadAlbum = vi.fn();
    const target = render({ onDownloadAlbum });
    target.querySelector<HTMLButtonElement>(".download-menu .menu-content .download-album-action")!.click();
    await settle();
    expect(onDownloadAlbum).toHaveBeenCalledWith([tracks[1], tracks[0]]);
  });

  it("keeps analysis and its local-file requirement in More, preserves preflight eligibility, progress, cancel, and Escape focus", async () => {
    vi.clearAllMocks();
    const onAnalyzeLoudness = vi.fn(async () => ({ jobId: "album-job", playbackTracks: tracks }));
    const localMatchCandidates = tracks.map(track => ({ ...track, localAvailability: "missing" as const }));
    const target = render({ tracks: localMatchCandidates, onAnalyzeLoudness, onDownloadAlbum: vi.fn() });
    expect(target.querySelector(".more-menu .album-loudness-analysis")).not.toBeNull();
    const more = target.querySelector<HTMLDetailsElement>(".more-menu")!;
    const summary = more.querySelector<HTMLElement>("summary")!;
    expect(target.querySelector(".download-menu summary")?.textContent).toContain("Download album");
    summary.focus(); summary.click(); await settle();
    expect(more.open).toBe(true);
    expect(more.textContent).toContain("Requires local files for every track");
    expect(more.textContent).toContain("Download or import the tracks first");
    const analyze = [...more.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent?.includes("Analyze album loudness"))!;
    analyze.click(); await settle();
    expect(onAnalyzeLoudness).toHaveBeenCalledWith(localMatchCandidates.slice().reverse(), 0);
    expect(more.textContent).toContain("1 of 2 tracks analyzed");
    expect(more.querySelector("button")?.textContent).toContain("Analyzing album");
    const cancel = [...more.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent?.includes("Cancel analysis"))!;
    cancel.click(); await settle();
    expect(call).toHaveBeenCalledWith("cancel_loudness_analysis", { jobId: "album-job" });
    more.open = true;
    more.querySelector<HTMLButtonElement>("button")!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    expect(more.open).toBe(false);
    expect(document.activeElement).toBe(summary);
  });

  it("does not analyze a known partial catalog programme", async () => {
    const onAnalyzeLoudness = vi.fn(async () => ({ jobId: "must-not-start", playbackTracks: tracks }));
    const target = render({ release: { ...release, trackCount: 10 }, onAnalyzeLoudness });
    const more = target.querySelector<HTMLDetailsElement>(".more-menu")!;
    more.querySelector<HTMLElement>("summary")!.click(); await settle();
    const analyze = [...more.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent?.includes("Analyze album loudness"))!;
    expect(analyze.disabled).toBe(true);
    expect(more.textContent).toContain("Album analysis requires all 10 release tracks. 2 are currently loaded.");
    analyze.click(); await settle();
    expect(onAnalyzeLoudness).not.toHaveBeenCalled();
  });

  it("filters and sorts track rows, and wires row actions while leaving navigation to the app toolbar", async () => {
    const onDownload = vi.fn(); const onArtist = vi.fn(); const onPlaylist = vi.fn(); const onContext = vi.fn();
    const target = render({ onDownload, onArtist, onPlaylist, onContext });
    const sort = target.querySelector<HTMLSelectElement>('[aria-label="Sort tracks"]')!;
    sort.value = "title"; sort.dispatchEvent(new Event("change", { bubbles: true })); await settle();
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
    const min = target.querySelector<HTMLInputElement>('[aria-label="Minimum track duration"]')!;
    min.value = "2:30"; min.dispatchEvent(new Event("input", { bubbles: true })); await settle();
    expect(target.querySelectorAll(".shared-track-list li")).toHaveLength(1);
    expect(target.querySelector(".track-title")?.textContent).toContain("Zulu");
    expect(target.querySelector(".current")).not.toBeNull();
    const sort = target.querySelector<HTMLSelectElement>('[aria-label="Sort tracks"]')!;
    sort.value = "sourceOrder"; sort.dispatchEvent(new Event("change", { bubbles: true })); await settle();
    expect(target.querySelector(".track-title")?.textContent).toContain("Zulu");
    min.value = ""; min.dispatchEvent(new Event("input", { bubbles: true })); await settle();
    const direction = target.querySelector<HTMLSelectElement>('[aria-label="Sort direction"]')!;
    direction.value = "desc"; direction.dispatchEvent(new Event("change", { bubbles: true })); await settle();
    expect(target.querySelector(".track-title")?.textContent).toContain("Zulu");
  });

  it("keeps fallback positions for repeated track occurrences after sorting", async () => {
    const repeated: Track = { id: "repeated", provider: "musicbrainz", providerId: "repeated", sourceUrl: "https://example.com/repeated", artist: "The Example", title: "Zulu", favorite: false, provenance: {} };
    const alpha: Track = { id: "alpha", provider: "musicbrainz", providerId: "alpha", sourceUrl: "https://example.com/alpha", artist: "The Example", title: "Alpha", favorite: false, provenance: {} };
    const onPlay = vi.fn();
    const target = render({ tracks: [repeated, alpha, repeated], onPlay });
    const sort = target.querySelector<HTMLSelectElement>('[aria-label="Sort tracks"]')!;
    sort.value = "title"; sort.dispatchEvent(new Event("change", { bubbles: true })); await settle();
    expect([...target.querySelectorAll<HTMLElement>(".track-position")].map(node => node.textContent?.trim())).toEqual(["2", "1", "3"]);
    sort.value = "sourceOrder"; sort.dispatchEvent(new Event("change", { bubbles: true })); await settle();
    const direction = target.querySelector<HTMLSelectElement>('[aria-label="Sort direction"]')!;
    direction.value = "desc"; direction.dispatchEvent(new Event("change", { bubbles: true })); await settle();
    expect([...target.querySelectorAll<HTMLElement>(".track-position")].map(node => node.textContent?.trim())).toEqual(["3", "2", "1"]);
    target.querySelector<HTMLButtonElement>('[aria-label="Play Zulu"]')!.click();
    expect(onPlay).toHaveBeenCalledWith(repeated, [repeated, alpha, repeated], 0);
  });

  it("adds selected repeated album occurrences without collapsing their identity", async () => {
    const repeated: Track = { ...tracks[0]!, provenance: { remoteEntryId: "album-entry-a" } };
    const third: Track = { ...tracks[0]!, provenance: { remoteEntryId: "album-entry-b" } };
    const onAddSelectedToPlaylist = vi.fn();
    const target = render({ tracks: [repeated, tracks[1]!, third], onAddSelectedToPlaylist });
    const sort = target.querySelector<HTMLSelectElement>('[aria-label="Sort tracks"]')!;
    sort.value = "title"; sort.dispatchEvent(new Event("change", { bubbles: true })); await settle();
    target.querySelector<HTMLButtonElement>('.start-selection')!.click(); await settle();
    const checks = [...target.querySelectorAll<HTMLInputElement>('[aria-label="Select Zulu for playlist"]')];
    checks[0]!.click(); checks[1]!.click();
    await settle();
    sort.value = "sourceOrder"; sort.dispatchEvent(new Event("change", { bubbles: true })); await settle();
    target.querySelector<HTMLButtonElement>(".add-selected")!.click();
    expect(onAddSelectedToPlaylist).toHaveBeenCalledWith([repeated, third]);
  });
});
