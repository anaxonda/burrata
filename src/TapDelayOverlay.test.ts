// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime has no public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import TapDelayOverlay from "./TapDelayOverlay.svelte";

let destroy: (() => void) | undefined;
afterEach(() => { destroy?.(); document.body.innerHTML = ""; });

async function open(props: Record<string, unknown> = {}) {
  const onTap = vi.fn(), onCancel = vi.fn();
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(TapDelayOverlay, { target, props: { title: "Tap to the beat", hint: "h", onTap, onCancel, ...props } as never });
  destroy = () => { unmount(instance); destroy = undefined; };
  await tick();
  return { target, onTap, onCancel, overlay: target.querySelector<HTMLElement>("[data-tap-delay]")!, cancel: target.querySelector<HTMLElement>("[data-tap-cancel]")! };
}
function press(on: Element, at: number, more: Record<string, unknown> = {}) {
  const event = new MouseEvent("pointerdown", { bubbles: true, cancelable: true });
  for (const [key, value] of Object.entries({ timeStamp: at, isPrimary: true, ...more })) Object.defineProperty(event, key, { value });
  on.dispatchEvent(event);
  return event;
}

it("counts a tap anywhere with the time the finger went down, but not on Cancel or from a second finger", async () => {
  const { target, onTap, onCancel, overlay, cancel } = await open({ count: 4, wanted: 12 });
  expect(target.textContent).toContain("4 of 12");
  expect(press(overlay, 1234.5).defaultPrevented).toBe(true);
  press(target.querySelector("h2")!, 2000);
  press(target.querySelector(".tap-pad")!, 2500);
  press(overlay, 2510, { isPrimary: false });
  press(cancel, 3000);
  expect(onTap.mock.calls).toEqual([[1234.5], [2000], [2500]]);
  cancel.click();
  expect(onCancel).toHaveBeenCalledOnce();
});

it("counts Space and T once per press, and cancels with Escape", async () => {
  const { onTap, onCancel, cancel } = await open();
  const key = (init: KeyboardEventInit, on: EventTarget = window) => { const event = new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...init }); on.dispatchEvent(event); return event; };
  key({ code: "Space", key: " " }); key({ code: "KeyT", key: "t" });
  expect(key({ code: "Space", key: " ", repeat: true }).defaultPrevented).toBe(true);
  expect(onTap).toHaveBeenCalledTimes(2);
  // Space on the focused Cancel button presses that button.
  expect(key({ code: "Space", key: " " }, cancel).defaultPrevented).toBe(false);
  expect(onTap).toHaveBeenCalledTimes(2);
  key({ key: "Escape" });
  expect(onCancel).toHaveBeenCalledOnce();
});

it("does not pass the click of the last tap on to a button underneath, only that one", async () => {
  const under = document.createElement("button"), clicked = vi.fn();
  under.onclick = clicked; document.body.append(under);
  const { overlay } = await open();
  press(overlay, 1);
  destroy!();
  under.click();
  expect(clicked).not.toHaveBeenCalled();
  under.click();
  expect(clicked).toHaveBeenCalledOnce();
});
