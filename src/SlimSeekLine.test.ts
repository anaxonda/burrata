// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { flushSync, mount, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime has no public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import SlimSeekLine from "./SlimSeekLine.svelte";

let destroy: (() => void) | undefined;
const hide = (hidden: boolean) => {
  Object.defineProperty(document, "visibilityState", { configurable: true, get: () => hidden ? "hidden" : "visible" });
  document.dispatchEvent(new Event("visibilitychange")); flushSync();
};
afterEach(() => { destroy?.(); hide(false); document.body.innerHTML = ""; delete (HTMLElement.prototype as any).animate; });

function setup(props: Record<string, unknown>) {
  const cancel = vi.fn(), animate = vi.fn(() => ({ cancel, currentTime: 0 }));
  (HTMLElement.prototype as any).animate = animate;
  const instance = mount(SlimSeekLine, { target: document.body, props: { positionSec: 10, duration: 100, ...props } as never });
  destroy = () => { void unmount(instance); destroy = undefined; };
  flushSync();
  return { animate, cancel };
}

it("runs no animation while paused", () => {
  expect(setup({ playing: false }).animate).not.toHaveBeenCalled();
});
it("stops the animation when the page is hidden and resumes when it is shown", () => {
  const { animate, cancel } = setup({ playing: true });
  expect(animate).toHaveBeenCalledTimes(1);
  hide(true);
  expect(cancel).toHaveBeenCalledTimes(1);
  expect(animate).toHaveBeenCalledTimes(1);
  expect(document.documentElement.classList.contains("page-hidden")).toBe(true);
  hide(false);
  expect(animate).toHaveBeenCalledTimes(2);
});
it("draws the running segment only while loading, also without a length", () => {
  setup({ playing: true });
  expect(document.querySelector(".slim-loading")).toBeNull();
  destroy?.();
  setup({ loading: true, duration: 0, positionSec: 0 });
  expect(document.querySelector(".slim-loading i")).not.toBeNull();
  expect(document.querySelector(".knob")).toBeNull();
});

it("follows the reports without an animation in the Linux desktop's WebKit, which would redraw 60 times a second", () => {
  const agent = vi.spyOn(navigator, "userAgent", "get").mockReturnValue("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15");
  try {
    expect(setup({ playing: true, positionSec: 25 }).animate).not.toHaveBeenCalled();
    expect(document.querySelector<HTMLElement>(".fill")!.style.transform).toBe("scaleX(0.2500)");
  } finally { agent.mockRestore(); }
});
