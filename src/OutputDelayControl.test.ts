// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime has no public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import OutputDelayControl from "./OutputDelayControl.svelte";

let destroy: (() => void) | undefined;
afterEach(() => { destroy?.(); document.body.innerHTML = ""; });
const record = { deviceKey: "k", label: "Living room", kind: "airplay", systemDelayMs: 1500, measuredDelayMs: 1840, measuredAt: 1, manualAdjustMs: 0 };
function render(props: Record<string, unknown>) {
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(OutputDelayControl, { target, props: props as never });
  destroy = () => unmount(instance);
  return target;
}

it("shows the device delay with its source and offers Test sound and Reset", async () => {
  const onMeasure = vi.fn(), onReset = vi.fn();
  const target = render({ record, onMeasure, onReset });
  await tick();
  expect(target.querySelector(".od-line")?.textContent).toBe("Playing on: AirPlay Living room · 1.84 s late (measured)");
  const all = [...target.querySelectorAll<HTMLButtonElement>(".od-actions button")];
  const measure = all.find((b) => b.textContent === "Test sound")!, reset = target.querySelector<HTMLButtonElement>(".timing-reset")!;
  measure.click(); reset.click();
  expect(target.textContent).toContain("Music");
  expect(onMeasure).toHaveBeenCalledWith("signal");
  expect(onMeasure).toHaveBeenCalledOnce(); expect(onReset).toHaveBeenCalledOnce();
  all.find(b => b.textContent === "Music")!.click();
  expect(onMeasure).toHaveBeenLastCalledWith("music");
});

it("asks before saving a result and shows weak-signal errors", async () => {
  const onAccept = vi.fn(), onDiscard = vi.fn();
  const target = render({ record, pending: { delayMs: 1790, confidence: 12.3 }, onAccept, onDiscard });
  await tick();
  expect(target.querySelector(".od-confirm")?.textContent).toContain("+1.79 s");
  expect(target.querySelector(".od-confirm")?.textContent).toContain("+1.50 s");
  expect(target.querySelector(".od-confirm")?.textContent).toContain("+1.84 s");
  target.querySelectorAll<HTMLButtonElement>(".od-confirm button")[0].click();
  expect(onAccept).toHaveBeenCalledOnce();
  destroy?.(); document.body.innerHTML = "";
  const weak = render({ record, error: "Too quiet or too noisy — try again" });
  await tick();
  expect(weak.querySelector(".od-error")?.textContent).toContain("Too quiet or too noisy");
});

it("disables measuring where the browser blocks the microphone", async () => {
  const target = render({ record, measureNote: "Microphone measurement needs a secure connection." });
  await tick();
  expect([...target.querySelectorAll<HTMLButtonElement>(".od-actions button")].find(b => b.textContent === "Test sound")!.disabled).toBe(true);
  expect(target.textContent).toContain("secure connection");
});

it("offers tapping without a microphone, even where measuring is blocked", async () => {
  const onTapBeat = vi.fn(), onTapClicks = vi.fn();
  const target = render({ record, measureNote: "Microphone measurement needs a secure connection.", onTapBeat, onTapClicks });
  await tick();
  const buttons = [...target.querySelectorAll<HTMLButtonElement>(".od-actions button")];
  const beat = buttons.find((b) => b.textContent === "Tap to the beat")!, clicks = buttons.find((b) => b.textContent === "Tapping")!;
  beat.click(); clicks.click();
  expect(onTapBeat).toHaveBeenCalledOnce(); expect(onTapClicks).toHaveBeenCalledOnce();
  destroy?.(); document.body.innerHTML = "";
  const none = render({ record, onTapBeat: vi.fn(), tapBeatNote: "Start the song first." });
  await tick();
  expect([...none.querySelectorAll<HTMLButtonElement>(".od-actions button")].find((b) => b.textContent === "Tap to the beat")!.disabled).toBe(true);
});

it("confirms a tapped result with its steadiness", async () => {
  const target = render({ record, pending: { delayMs: 1840, spreadMs: 12 } });
  await tick();
  expect(target.querySelector(".od-confirm")?.textContent).toContain("Tapped +1.84 s (taps within ±12 ms)");
});

it("groups methods under speaker delay, then shows song actions with one explanation each", async () => {
  const target = render({ record, onTapBeat: vi.fn(), onRemoveBeat: vi.fn() });
  await tick();
  expect([...target.querySelectorAll("h3")].map(h => h.textContent)).toEqual(["Speaker delay all songs on this speaker", "Beat only this song"]);
  expect([...target.querySelectorAll(".od-actions button")].map(b => b.textContent)).toEqual(["Test sound", "Music", "Tapping", "Tap to the beat", "Remove beat correction"]);
  const help = target.querySelectorAll(".info-content");
  expect(help).toHaveLength(2);
  expect(help[0].textContent).toContain("Applies to every song on this speaker.");
  expect(help[0].textContent).toContain("beats you tapped stay");
  expect(help[1].textContent).toContain("Changes only this song's beat");
  expect(target.querySelector('input[type=range]')).toBeNull();
});

it("disables only unavailable methods and hides the beat section without beat views", async () => {
  const target = render({ record, clicksNote: "No clicks", musicNote: "Play music", onTapBeat: null });
  await tick();
  expect(target.querySelectorAll("section")).toHaveLength(1);
  expect([...target.querySelectorAll<HTMLButtonElement>(".od-actions button")].map(b => b.disabled)).toEqual([false,true,true]);
  expect(target.textContent).toContain("No clicks");
  expect(target.textContent).toContain("Play music");
});
