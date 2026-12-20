// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime has no public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import TapDelayOverlay from "./TapDelayOverlay.svelte";

let destroy: (() => void) | undefined;
afterEach(() => { destroy?.(); document.body.innerHTML = ""; });

it("counts a tap from the pad, Space and T, and cancels with Escape", async () => {
  const onTap = vi.fn(), onCancel = vi.fn();
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(TapDelayOverlay, { target, props: { title: "Tap", hint: "h", onTap, onCancel } as never });
  destroy = () => unmount(instance);
  await tick();
  target.querySelector(".tap-pad")!.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true }));
  window.dispatchEvent(new KeyboardEvent("keydown", { code: "Space", key: " " }));
  window.dispatchEvent(new KeyboardEvent("keydown", { code: "KeyT", key: "t" }));
  window.dispatchEvent(new KeyboardEvent("keydown", { code: "Space", key: " ", repeat: true }));
  expect(onTap).toHaveBeenCalledTimes(3);
  window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
  expect(onCancel).toHaveBeenCalledOnce();
});
