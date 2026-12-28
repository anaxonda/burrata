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

it("shows the device delay with its source and offers Measure exactly and Reset", async () => {
  const onMeasure = vi.fn(), onReset = vi.fn();
  const target = render({ record, onMeasure, onReset });
  await tick();
  expect(target.querySelector(".od-line")?.textContent).toBe("AirPlay Living room: +1.84 s (measured)");
  const all = [...target.querySelectorAll<HTMLButtonElement>(".od-actions button")];
  const measure = all.find((b) => b.textContent === "Measure exactly")!, reset = all.find((b) => b.textContent === "Reset")!;
  measure.click(); reset.click();
  expect(target.textContent).toContain("Measure with the music");
  expect(onMeasure).toHaveBeenCalledWith("signal");
  expect(onMeasure).toHaveBeenCalledOnce(); expect(onReset).toHaveBeenCalledOnce();
  all.find(b => b.textContent === "Measure with the music")!.click();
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
  const target = render({ record, measureNote: "Measuring needs a secure connection — use the slider" });
  await tick();
  expect([...target.querySelectorAll<HTMLButtonElement>(".od-actions button")].find(b => b.textContent === "Measure exactly")!.disabled).toBe(true);
  expect(target.textContent).toContain("use the slider");
});

it("offers tapping without a microphone, even where measuring is blocked", async () => {
  const onTapBeat = vi.fn(), onTapClicks = vi.fn();
  const target = render({ record, measureNote: "Measuring needs a secure connection — use the slider", onTapBeat, onTapClicks });
  await tick();
  const buttons = [...target.querySelectorAll<HTMLButtonElement>(".od-actions button")];
  const beat = buttons.find((b) => b.textContent === "Tap to the beat")!, clicks = buttons.find((b) => b.textContent === "Fix a late speaker")!;
  beat.click(); clicks.click();
  expect(onTapBeat).toHaveBeenCalledOnce(); expect(onTapClicks).toHaveBeenCalledOnce();
  destroy?.(); document.body.innerHTML = "";
  const none = render({ record, tapBeatNote: "Start the song first." });
  await tick();
  expect([...none.querySelectorAll<HTMLButtonElement>(".od-actions button")].find((b) => b.textContent === "Tap to the beat")!.disabled).toBe(true);
});

it("confirms a tapped result with its steadiness", async () => {
  const target = render({ record, pending: { delayMs: 1840, spreadMs: 12 } });
  await tick();
  expect(target.querySelector(".od-confirm")?.textContent).toContain("Tapped +1.84 s (taps within ±12 ms)");
});

it("explains every action with an info button", async () => {
  const target = render({ record, onTapBeat: () => {} });
  await tick();
  const rows = [...target.querySelectorAll<HTMLElement>(".od-action")];
  expect(rows.map((row) => row.querySelector("button")!.textContent)).toEqual(["Tap to the beat", "Measure exactly", "Measure with the music", "Fix a late speaker", "Reset"]);
  for (const row of rows) {
    expect(row.querySelector("summary")!.getAttribute("aria-label")).toBe(`About ${row.querySelector("button")!.textContent}`);
    expect(row.querySelector(".info-content")!.textContent!.length).toBeGreaterThan(40);
  }
  expect(rows[0].textContent).toContain("Only this song's beat changes");
  expect(rows[3].textContent).toContain("not for a song's beat");
  // The song comes first and stands out.
  expect([...target.querySelectorAll("button.primary")].map(b => b.textContent)).toEqual(["Tap to the beat"]);
});
