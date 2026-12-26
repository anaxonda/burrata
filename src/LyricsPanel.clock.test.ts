// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
// @ts-expect-error Node types are not part of the app build.
import { readFileSync } from "node:fs";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime has no public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import Harness from "./LyricsPanelScopeHarness.svelte";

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
  const instance = mount(Harness, { target, props: { initialTrack: track, loadLyrics: async () => ({ status: "synced" as const, provider: "lrclib" as const, lines }), ...extra } as never });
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
