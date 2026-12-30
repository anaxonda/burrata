// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime has no public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import LoudnessSettings from "./LoudnessSettings.svelte";
import { pickChoice } from "./test-choice";

const mocks = vi.hoisted(() => ({ call: vi.fn(async () => undefined) }));
vi.mock("./lib/api", () => ({ call: mocks.call }));

let destroy: (() => void) | undefined;
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; vi.restoreAllMocks(); });
async function settle() { for (let i = 0; i < 8; i++) await Promise.resolve(); await tick(); }

describe("LoudnessSettings", () => {
  it("does not report an applied gain before native playback selects normalization", async () => {
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(LoudnessSettings, { target, props: {
      settings: { mode: "track", targetLufs: -18, ceilingDbtp: -1, maximumBoostDb: 6, albumTrackFallback: true, analyzeWhenIdle: false },
      onSettingsSaved: vi.fn(),
      playbackStatus: { mode: "off", status: "off", appliedGainDb: 0 },
    } as never });
    destroy = () => unmount(instance); await settle();
    expect(target.querySelector('[role="status"]')?.textContent).toBe("Waiting for playback to select normalization.");
    expect(target.textContent).not.toContain("Applied 0.0 dB");
  });

  it("offers Off, Track, and Album and saves the selected mode", async () => {
    const onSettingsSaved = vi.fn();
    const target = document.createElement("div"); document.body.append(target);
    const settings = { mode: "off" as const, targetLufs: -18, ceilingDbtp: -1, maximumBoostDb: 6, albumTrackFallback: true, analyzeWhenIdle: false };
    const instance = mount(LoudnessSettings, { target, props: { settings, onSettingsSaved } as never });
    destroy = () => unmount(instance); await settle();
    expect(target.textContent).toContain("Good for playlists and shuffle.");
    expect(target.textContent).toContain("Good for whole albums.");
    expect(target.querySelector("#loudness-online-setting")).toBeNull();
    const control = target.querySelector<HTMLButtonElement>('[aria-label^="Loudness normalization mode"]')!;
    control.click(); await settle();
    expect(["Off", "Each track", "Album"].every(label => [...document.querySelectorAll("button")].some(button => button !== control && button.textContent?.trim().startsWith(label)))).toBe(true);
    control.click(); await settle();
    await pickChoice(control, "Album", settle);
    expect(mocks.call).toHaveBeenCalledWith("set_loudness_settings", { settings: { ...settings, mode: "album" } });
    expect(onSettingsSaved).toHaveBeenCalledWith({ ...settings, mode: "album" });
  });

  it.each([["Ahead on Wi-Fi", "wifi"], ["Always ahead", "always"]])("saves %s only in Album mode", async (label, measureOnlineSongs) => {
    const target = document.createElement("div"); document.body.append(target);
    const settings = { mode: "album", targetLufs: -18, ceilingDbtp: -1, maximumBoostDb: 6, albumTrackFallback: true, analyzeWhenIdle: true };
    const instance = mount(LoudnessSettings, { target, props: { settings, onSettingsSaved: vi.fn() } as never });
    destroy = () => unmount(instance); await settle();
    const control = target.querySelector<HTMLButtonElement>('[aria-label^="Measure online songs"]')!;
    expect(control.textContent).toContain("Only while played");
    expect(target.textContent).toContain("whole album (about 50 MB)");
    expect(target.textContent).toContain("Ahead on Wi-Fi waits if Burrata can’t tell whether the connection is metered.");
    await pickChoice(control, label, settle);
    expect(mocks.call).toHaveBeenCalledWith("set_loudness_settings", { settings: { ...settings, measureOnlineSongs } });
  });

  it("shows the explicit fallback, missing-measurement, route, and external-player states", async () => {
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(LoudnessSettings, { target, props: {
      settings: { mode: "album", targetLufs: -18, ceilingDbtp: -1, maximumBoostDb: 6, albumTrackFallback: true, analyzeWhenIdle: false }, onSettingsSaved: vi.fn(),
      playbackStatus: { appliedGainDb: 1.5, status: "album_fallback_track", measurementSource: "ReplayGain track tag" },
    } as never });
    destroy = () => unmount(instance); await settle();
    expect(target.textContent).toContain("Using track gain because trusted album analysis is unavailable +1.5 dB");
    expect(target.querySelector('[role="status"]')?.textContent).toContain("ReplayGain track tag");

    unmount(instance);
    const unavailable = mount(LoudnessSettings, { target, props: { settings: { mode: "track", targetLufs: -18, ceilingDbtp: -1, maximumBoostDb: 6, albumTrackFallback: true, analyzeWhenIdle: false }, onSettingsSaved: vi.fn(), playbackStatus:{status:"unavailable",appliedGainDb:0,reason:"Normalization is unavailable for this audio source."} } as never });
    destroy = () => { unmount(unavailable); };
    await settle();
    expect(target.textContent).toContain("unavailable for this audio source");
  });

  it("persists opt-in idle analysis and exposes progress, cancellation, and retry controls", async () => {
    const target = document.createElement("div"); document.body.append(target);
    const settings = { mode: "track" as const, targetLufs: -18, ceilingDbtp: -1, maximumBoostDb: 6, albumTrackFallback: true, analyzeWhenIdle: false };
    const onSettingsSaved = vi.fn();
    const onCancelAnalysis = vi.fn();
    const onRetryAnalysis = vi.fn();
    const instance = mount(LoudnessSettings, { target, props: {
      settings, onSettingsSaved, onCancelAnalysis, onRetryAnalysis, pendingAnalysisCount: 2,
      analysisJob: { jobId: "job-1", status: "running", total: 2, completed: 1, error: null },
    } as never });
    destroy = () => unmount(instance); await settle();
    expect(target.querySelector(".idle-option")).toBeNull();
    const idleTarget = document.createElement("div"); document.body.append(idleTarget);
    const idleInstance = mount(LoudnessSettings, { target: idleTarget, props: { part: "idle", settings, onSettingsSaved } as never });
    const previousDestroy = destroy;
    destroy = () => { unmount(idleInstance); previousDestroy?.(); };
    await settle();
    const idle = idleTarget.querySelector<HTMLInputElement>("input.idle-option")!;
    expect(idle.checked).toBe(false);
    expect(idleTarget.querySelector(".setting-row-label")?.textContent).toBe("Analyze loudness only while paused");
    expect(idleTarget.textContent).toContain("Whole-file analysis uses CPU and disk.");
    expect(idleTarget.querySelector('[aria-label^="Loudness normalization mode"]')).toBeNull();
    idle.checked = true; idle.dispatchEvent(new Event("change", { bubbles: true })); await settle();
    expect(mocks.call).toHaveBeenCalledWith("set_loudness_settings", { settings: { ...settings, analyzeWhenIdle: true } });
    expect(onSettingsSaved).toHaveBeenCalledWith({ ...settings, analyzeWhenIdle: true });
    expect(target.querySelector("progress")?.value).toBe(1);
    expect(target.textContent).toContain("2 explicitly selected tracks queued until playback is idle");
    [...target.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent?.includes("Cancel loudness analysis"))!.click();
    expect(onCancelAnalysis).toHaveBeenCalledTimes(1);
  });
});

it.each(["Macintosh", "Linux"])("explains the Wi-Fi limitation only on macOS (%s)", async agent => {
  vi.spyOn(navigator, "userAgent", "get").mockReturnValue(agent);
  const instance = mount(LoudnessSettings, { target: document.body, props: { settings: { mode: "album" }, onSettingsSaved: vi.fn() } });
  destroy = () => unmount(instance);
  await settle();
  expect(document.querySelector("#loudness-online-setting")?.textContent?.includes("macOS can’t confirm")).toBe(agent === "Macintosh");
});
