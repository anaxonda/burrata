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
  const [measure, reset] = [...target.querySelectorAll<HTMLButtonElement>(".od-actions button")];
  measure.click(); reset.click();
  expect(onMeasure).toHaveBeenCalledOnce(); expect(onReset).toHaveBeenCalledOnce();
});

it("asks before saving a result and shows weak-signal errors", async () => {
  const onAccept = vi.fn(), onDiscard = vi.fn();
  const target = render({ record, pending: { delayMs: 1790, confidence: 12.3 }, onAccept, onDiscard });
  await tick();
  expect(target.querySelector(".od-confirm")?.textContent).toContain("+1.79 s");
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
  expect(target.querySelector<HTMLButtonElement>(".od-actions button")!.disabled).toBe(true);
  expect(target.textContent).toContain("use the slider");
});
