// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
// @ts-expect-error Node types are not part of the app build.
import { readFileSync } from "node:fs";
import { timingContext } from "./test-lyrics-timing.svelte";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime has no public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import { lyricsTiming } from "./lib/lyrics-timing.svelte";
import Harness from "./LyricsPanelScopeHarness.svelte";
import { radioSongTrackFromSnapshot } from "./lib/radio-song-identity";

const track = { id: "clock-song", provider: "youtube", providerId: "clock", sourceUrl: "https://youtube.test/watch?v=clock", title: "Clock", artist: "Synthetic", durationSeconds: 180, favorite: false, provenance: {} };
const lines = [{ id: "a", timeSeconds: 8, text: "First" }, { id: "b", timeSeconds: 10, text: "Second" }];

let destroy: (() => void) | undefined;
beforeEach(() => {
  vi.useFakeTimers({ toFake: ["performance", "setTimeout", "clearTimeout"] });
  vi.stubGlobal("requestAnimationFrame", vi.fn());
});
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; vi.useRealTimers(); vi.unstubAllGlobals(); vi.restoreAllMocks(); });
async function settle() { for (let i = 0; i < 8; i++) await Promise.resolve(); await tick(); await vi.advanceTimersByTimeAsync(0); await tick(); }
async function advance(ms: number) {
  await vi.advanceTimersByTimeAsync(ms);
  await tick();
}
async function render(extra: Record<string, unknown>) {
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(Harness, { target, context: timingContext(target), props: { initialTrack: track, loadLyrics: async () => ({ status: "synced" as const, provider: "lrclib" as const, lines }), ...extra } as never });
  destroy = () => unmount(instance);
  await settle();
  const active = () => target.querySelector("p.active")?.textContent?.trim();
  const show = async () => { target.querySelector<HTMLButtonElement>(".lyrics-open")!.click(); await settle(); };
  return { target, instance, active, show };
}

describe("lyrics clock", () => {
  it("advances between position reports and stops on pause and seek", async () => {
    const view = await render({ initialPosition: 9.7, initialPlaying: true });
    await view.show();
    expect(view.active()).toBe("First");
    await advance(290);
    expect(view.active()).toBe("First");
    await advance(20);
    expect(view.active()).toBe("Second");
    expect(requestAnimationFrame).not.toHaveBeenCalled();
    view.instance.replacePlaying(false); await settle();
    // Paused: the last report is the truth.
    expect(view.active()).toBe("First");
    await advance(1000);
    expect(view.active()).toBe("First");
    view.instance.replacePlaying(true); view.instance.seek(8.5); await settle();
    await advance(372);
    expect(view.active()).toBe("First");
  });

  it("does no per-frame work while lyrics are hidden or paused", async () => {
    const view = await render({ initialPosition: 9.7, initialPlaying: true });
    expect(requestAnimationFrame).not.toHaveBeenCalled();
    view.instance.replacePlaying(false);
    await view.show();
    expect(requestAnimationFrame).not.toHaveBeenCalled();
  });

  it("applies the output delay to the interpolated clock and seeks to the line's own time", async () => {
    const onSeek = vi.fn();
    const view = await render({ initialPosition: 11.7, initialPlaying: true, outputDelayMs: 2000, onSeek });
    await view.show();
    expect(view.active()).toBe("First");
    await advance(290);
    expect(view.active()).toBe("First");
    await advance(20);
    expect(view.active()).toBe("Second");
    expect(requestAnimationFrame).not.toHaveBeenCalled();
    view.target.querySelectorAll<HTMLButtonElement>(".lyrics-seek-line")[1]!.click();
    expect(onSeek).toHaveBeenCalledWith(10);
  });

  it("measures taps between reports on the same delayed clock as the highlight", async () => {
    const view = await render({ initialPosition: 9.9, initialPlaying: true, outputDelayMs: 200 });
    await view.show();
    view.target.querySelector<HTMLButtonElement>(".lyrics-timing-link")!.click(); await settle();
    view.target.querySelector<HTMLButtonElement>(".lyrics-align-action")!.click(); await settle();
    await advance(700);
    expect(view.active()).toBe("Second");
    view.target.querySelectorAll<HTMLButtonElement>(".lyrics-set-line")[1]!.click(); await settle();
    expect(view.target.querySelector(".lyrics-timing-notice span")?.textContent).toBe("1 tap · +0.4 s");
    expect(view.active()).toBe("Second");
  });

  it("gives every lyrics view the same delay and clock", () => {
    for (const file of ["src/App.svelte", "src/NowPlayingView.svelte"]) {
      const tags = readFileSync(file, "utf8").split("<LyricsPanel ").slice(1).map((rest: string) => rest.slice(0, rest.indexOf("loadLyrics")));
      expect(tags.length).toBeGreaterThan(0);
      for (const tag of tags) for (const prop of ["outputDelayMs", "playing", "playbackIdentity"]) expect(tag).toContain(prop);
    }
    expect(readFileSync("src/App.svelte", "utf8")).toMatch(/<NowPlayingView [^\n]*outputDelayMs=\{visualDelayMs\} playbackIdentity=\{lyricsClockIdentity\}/);
    expect(readFileSync("src/App.svelte", "utf8")).toContain("<LyricsPanel outputDelayMs={visualDelayMs}");
  });
});

describe("lyrics on radio", () => {
  const station = { ...track, id: "radio:station", provider: "radio", durationSeconds: undefined, provenance: { sourceKind: "radio" } };
  const plain = { status: "unsynced" as const, provider: "lrclib" as const, plainLyrics: "First", lines: [{ id: "p", timeSeconds: null, text: "First" }] };
  const synced = { status: "synced" as const, provider: "lrclib" as const, lines };
  const recording = { artist: "Synthetic", title: "Clock", durationSeconds: 180, clock: null };
  // Stream second 500 is song second 7.
  const clock = { position: 500, songSeconds: 7, speed: 1.018, easeSeconds: 0, easeOver: 5 };

  it("replaces plain text by the recording's synced lyrics and follows the station's speed", async () => {
    const loadLyrics = vi.fn().mockResolvedValueOnce(plain).mockResolvedValue(synced), onRadioLyricsShown = vi.fn(), onSeek = vi.fn();
    const view = await render({ initialTrack: station, loadLyrics, initialPosition: 499, initialPlaying: true, initialRadio: null, onRadioLyricsShown, onSeek });
    expect(onRadioLyricsShown).not.toHaveBeenCalled();
    await view.show();
    expect(onRadioLyricsShown).toHaveBeenCalled();
    expect(view.target.textContent).toContain("Timing lyrics…");
    view.instance.replaceRadio(recording); await settle();
    expect(loadLyrics).toHaveBeenCalledTimes(2);
    expect(view.target.textContent).toContain("Second");
    // Readable and unmoving until the place in the song is known.
    expect(view.active()).toBeUndefined();
    view.instance.replaceRadio({ ...recording, clock }); view.instance.seek(500.5); await settle();
    expect(view.target.textContent).not.toContain("Timing lyrics…");
    // Line one: (8 - 7) / 1.018 = 0.982 s after second 500.
    await advance(470);
    expect(view.active()).toBeUndefined();
    await advance(30);
    expect(view.active()).toBe("First");
    // Line two: 3 / 1.018 = 2.947 s after second 500.
    view.instance.seek(502.5); await settle();
    await advance(435);
    expect(view.active()).toBe("First");
    await advance(30);
    expect(view.active()).toBe("Second");
    expect(view.target.querySelector(".lyrics-seek-line")).toBeNull();
    // The recording is over and the next song not known yet: no line is current.
    view.instance.seek(500 + 174 / 1.018); await settle();
    expect(view.active()).toBeUndefined();
    // Two conflicting recognitions: the timing goes, the text stays.
    view.instance.replaceRadio(recording); await settle();
    expect(view.active()).toBeUndefined();
    expect(view.target.textContent).toContain("Second");
    expect(loadLyrics).toHaveBeenCalledTimes(2);
  });

  it("keeps shifts and line alignment only for this radio play", async () => {
    const shown = (stationId: string) => radioSongTrackFromSnapshot({
      id: `radio_song:${"b".repeat(64)}`, metadata: { stationId, title: "Clock", artist: "Synthetic" },
    })!;
    const song = shown("first");
    const key = JSON.stringify([song.provider, song.providerId, "hash", 0]);
    lyricsTiming.set(key, 2);
    try {
      const view = await render({ initialTrack: song, onStation: true, initialRadio: { ...recording, clock }, initialPosition: 502,
        loadLyrics: async () => ({ ...synced, sourceHash: "hash" }) });
      await view.show();
      view.target.querySelector<HTMLButtonElement>(".lyrics-timing-link")!.click(); await settle();
      const shift = () => view.target.querySelector(".timing-stepper span")?.textContent;
      const click = async (selector: string) => { view.target.querySelector<HTMLButtonElement>(selector)!.click(); await settle(); };
      expect(shift()).toBe("0.0 s");
      await click('[aria-label="Shift lyrics earlier by 0.1 seconds"]');
      expect(shift()).toBe("−0.1 s");
      expect(view.target.textContent).not.toContain("Remembered for this song");
      view.instance.replacePlaybackIdentity("other"); await settle();
      expect(shift()).toBe("0.0 s");
      await click(".lyrics-align-action");
      await click(".lyrics-set-line");
      await click(".lyrics-timing-notice button");
      expect(shift()).toBe("+1.0 s");
      view.instance.replaceRadio({ ...recording, clock, shazamId: "another" }); await settle();
      expect(shift()).toBe("0.0 s");
      await click('[aria-label="Shift lyrics later by 0.1 seconds"]');
      view.instance.replaceRadio(null); await settle();
      expect(view.target.querySelector(".lyrics-timing")).toBeNull();
      view.instance.replaceRadio({ ...recording, clock }); await settle();
      expect(shift()).toBe("0.0 s");
      expect(lyricsTiming.get(key)).toBe(2);
    } finally { lyricsTiming.clear(); }
  });

  it("subtracts 500 ms before mapping the stream at 1.02x", async () => {
    const position = (seconds: number) => 500.5 + (seconds - 7) / 1.02;
    const view = await render({ initialTrack: station, initialRadio: { ...recording, clock: { ...clock, speed: 1.02 } },
      initialPosition: position(7.995), outputDelayMs: 500 });
    await view.show();
    view.target.querySelector<HTMLButtonElement>(".lyrics-timing-link")!.click(); await settle();
    view.target.querySelector<HTMLButtonElement>(".lyrics-align-action")!.click(); await settle();
    expect(view.active()).toBeUndefined();
    expect(view.target.querySelector(".lyrics-timing-preview")?.textContent).toBe("Next line in 0.0 s");
    view.instance.replacePosition(position(8.045)); await settle();
    expect(view.active()).toBe("First");
    expect(view.target.querySelector(".lyrics-timing-preview")?.textContent).toBe("Next line in 1.9 s");
    view.target.querySelector<HTMLButtonElement>(".lyrics-set-line")!.click(); await settle();
    view.target.querySelector<HTMLButtonElement>(".lyrics-timing-notice button")!.click(); await settle();
    expect(view.target.querySelector(".timing-stepper span")?.textContent).toBe("0.0 s");
    view.instance.replacePosition(position(179.995)); await settle();
    expect(view.active()).toBe("Second");
    view.instance.replacePosition(position(180.005)); await settle();
    expect(view.active()).toBeUndefined();
  });

  it("only offers live timing with a clock and forgets taps when the radio song changes", async () => {
    const loadLyrics = async () => ({...synced, sourceHash:"radio-taps"});
    const view = await render({ onStation:true, initialRadio:recording, loadLyrics, initialPosition:500, outputDelayMs:200 });
    await view.show();
    expect(view.target.querySelector(".lyrics-timing")).toBeNull();
    view.instance.replaceRadio({...recording,clock}); await settle();
    const saved = localStorage.getItem("burrata.lyrics-timing.v1");
    view.target.querySelector<HTMLButtonElement>(".lyrics-timing-link")!.click(); await settle();
    view.target.querySelector<HTMLButtonElement>(".lyrics-align-action")!.click(); await settle();
    view.target.querySelector<HTMLButtonElement>(".lyrics-set-line")!.click(); await settle();
    expect(view.target.querySelector(".lyrics-timing-notice")?.textContent).toContain("1 tap · −1.2 s");
    expect(localStorage.getItem("burrata.lyrics-timing.v1")).toBe(saved);
    view.instance.replaceRadio(recording); await settle();
    expect(view.target.querySelector(".lyrics-timing-notice")).toBeNull();
    const space = new KeyboardEvent("keydown", {key:" ", code:"Space", cancelable:true});
    window.dispatchEvent(space);
    expect(space.defaultPrevented).toBe(false);
    view.instance.replaceRadio({...recording,clock}); await settle();
    view.target.querySelector<HTMLButtonElement>(".lyrics-timing-link")!.click(); await settle();
    view.target.querySelector<HTMLButtonElement>(".lyrics-align-action")!.click(); await settle();
    view.instance.replaceRadio({...recording,clock,title:"Another"}); await settle();
    expect(view.target.querySelector(".lyrics-timing-notice")).toBeNull();
    expect(view.target.querySelector(".timing-value")?.textContent).toBe("0.0 s");
  });

  it("times the song the desktop shows, which is no radio track by its provider", async () => {
    const id = `radio_song:${"a".repeat(64)}`;
    const shown = radioSongTrackFromSnapshot({ id, title: "Clock", artist: "Synthetic", stationName: "Station",
      metadata: { stationId: "station", title: "Clock", artist: "Synthetic" } } as never)!;
    expect(shown.provider).toBe("radio_song");
    const loadLyrics = vi.fn().mockResolvedValue(synced), onRadioLyricsShown = vi.fn(), onSeek = vi.fn();
    const view = await render({ initialTrack: shown, onStation: true, loadLyrics, initialPosition: 499, initialPlaying: true, initialRadio: { ...recording, clock }, onRadioLyricsShown, onSeek });
    await view.show(); await settle();
    expect(onRadioLyricsShown).toHaveBeenCalled();
    expect(loadLyrics).toHaveBeenCalledTimes(1);
    // Stream second 500 is song second 7: the line of second 8 comes about a second later.
    view.instance.seek(500); await settle();
    await advance(970);
    expect(view.active()).toBeUndefined();
    view.instance.seek(500.97); await settle();
    await advance(20);
    expect(view.active()).toBe("First");
    expect(view.target.querySelector(".lyrics-seek-line")).toBeNull();
    // A saved radio song played by itself is an ordinary track.
    destroy?.(); document.body.innerHTML = "";
    const alone = await render({ initialTrack: { ...shown, durationSeconds: 180 }, initialPosition: 9, onSeek });
    await alone.show();
    expect(alone.active()).toBe("First");
    expect(alone.target.querySelector(".lyrics-seek-line")).not.toBeNull();
  });

  it("takes the lyrics of the other version when the station plays that one", async () => {
    const other = { ...synced, lines: [{ id: "o", timeSeconds: 8, text: "Long version" }] };
    const loadLyrics = vi.fn().mockResolvedValueOnce(synced).mockResolvedValueOnce(other).mockResolvedValue(plain);
    const view = await render({ initialTrack: station, onStation: true, loadLyrics, initialPosition: 499, initialPlaying: true, initialRadio: { ...recording, clock } });
    await view.show(); await settle();
    expect(view.target.textContent).toContain("Second");
    view.instance.replaceRadio({ ...recording, durationSeconds: 420, clock }); await settle();
    expect(view.target.textContent).toContain("Long version");
    // No synced lyrics fit this one: the old times must not stay.
    view.instance.replaceRadio({ ...recording, durationSeconds: 300, clock }); await settle();
    expect(view.target.textContent).not.toContain("Long version");
    expect(view.target.textContent).toContain("First");
  });

  it("only highlights the current equal-length recording, even after late and failed answers", async () => {
    const version = (shazamId: string) => ({ ...recording, clock, shazamId });
    const answer = (text: string) => ({ ...synced, lines: [{ timeSeconds: 8, text }] });
    let late!: (value: ReturnType<typeof answer>) => void;
    const loadLyrics = vi.fn().mockResolvedValueOnce(synced)
      .mockImplementationOnce(() => new Promise(resolve => { late = resolve; }))
      .mockResolvedValueOnce(answer("Current")).mockRejectedValueOnce(new Error("offline"))
      .mockResolvedValueOnce({ status: "notFound" });
    const view = await render({ initialTrack: station, initialPosition: 502, initialRadio: version("1"), loadLyrics });
    await view.show();
    expect(view.active()).toBe("First");
    view.instance.replaceRadio({ ...version("2"), durationSeconds: null }); await settle();
    expect(view.active()).toBeUndefined();
    expect(loadLyrics).toHaveBeenCalledTimes(1);
    view.instance.replaceRadio(version("2")); await settle();
    expect(view.active()).toBeUndefined();
    expect(view.target.textContent).toContain("First");
    view.instance.replaceRadio(version("3")); await settle();
    expect(view.active()).toBe("Current");
    late(answer("Stale")); await settle();
    expect(view.active()).toBe("Current");
    for (const id of ["4", "5"]) {
      view.instance.replaceRadio(version(id)); await settle();
      expect(view.active()).toBeUndefined();
      expect(view.target.textContent).toContain("Current");
    }
    expect(loadLyrics).toHaveBeenCalledTimes(5);
  });

  it("replaces an unfinished initial lookup when the recording changes", async () => {
    let late!: (value: typeof synced) => void;
    const loadLyrics = vi.fn().mockImplementationOnce(() => new Promise(resolve => { late = resolve; }))
      .mockResolvedValue({ ...synced, lines: [{ timeSeconds: 8, text: "New" }] });
    const view = await render({ initialTrack: station, initialPosition: 502, initialRadio: { ...recording, clock, shazamId: "1" }, loadLyrics });
    await view.show();
    view.instance.replaceRadio({ ...recording, clock, shazamId: "2" }); await settle();
    expect(view.active()).toBe("New");
    late(synced); await settle();
    expect(view.active()).toBe("New");
  });

  it("is told by the app that a station plays, in every lyrics view", () => {
    const app = readFileSync("src/App.svelte", "utf8");
    expect(app).toContain("const stationPlaying = $derived(isStationPlaybackTrack(playingTrack));");
    for (const view of ["<NowPlayingView ", "<LyricsPanel "]) expect(app.split(view)[1]!.split("loadLyrics")[0]).toContain("onStation={stationPlaying}");
    expect(readFileSync("src/NowPlayingView.svelte", "utf8")).toMatch(/<LyricsPanel [^>]*\{onStation\}/);
  });

  it("keeps plain text without fitting synced lyrics and then asks for nothing more", async () => {
    vi.useFakeTimers({ toFake: ["performance", "setTimeout", "clearTimeout", "setInterval", "clearInterval"] });
    const loadLyrics = vi.fn().mockResolvedValue(plain), onRadioLyricsShown = vi.fn();
    const view = await render({ initialTrack: station, loadLyrics, initialPlaying: true, initialRadio: { ...recording, clock }, onRadioLyricsShown });
    await view.show(); await settle();
    expect(loadLyrics).toHaveBeenCalledTimes(1);
    expect(view.target.textContent).toContain("First");
    expect(view.target.textContent).not.toContain("Timing lyrics…");
    const asked = onRadioLyricsShown.mock.calls.length;
    await advance(60000);
    expect(onRadioLyricsShown).toHaveBeenCalledTimes(asked);
  });

  it("asks nothing while the setting is off, and gives up on a song nobody recognizes", async () => {
    vi.useFakeTimers({ toFake: ["performance", "setTimeout", "clearTimeout", "setInterval", "clearInterval"] });
    const onRadioLyricsShown = vi.fn(), loadLyrics = vi.fn().mockResolvedValue(plain);
    let view = await render({ initialTrack: station, loadLyrics, initialPlaying: true, onRadioLyricsShown });
    await view.show();
    expect(onRadioLyricsShown).not.toHaveBeenCalled();
    expect(view.target.textContent).not.toContain("Timing lyrics…");
    destroy?.(); document.body.innerHTML = "";
    view = await render({ initialTrack: station, loadLyrics, initialPlaying: true, initialRadio: null, onRadioLyricsShown });
    await view.show();
    await advance(12000 * 8); await settle();
    expect(view.target.textContent).not.toContain("Timing lyrics…");
    const asked = onRadioLyricsShown.mock.calls.length;
    await advance(60000);
    expect(onRadioLyricsShown).toHaveBeenCalledTimes(asked);
  });
});
