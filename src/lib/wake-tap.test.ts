// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { installWakeTap } from "./wake-tap";

let uninstall: (() => void) | undefined;
afterEach(() => { uninstall?.(); uninstall = undefined; document.body.innerHTML = ""; });

function setup(hidden = true, deferArtwork?: () => boolean) {
  document.body.innerHTML = `<div class="artwork-stage"></div><button>Play</button><div class="bgs"><button id="grid">t</button></div>`;
  const state = { hidden };
  const wake = vi.fn(() => { state.hidden = false; });
  uninstall = installWakeTap({ hidden: () => state.hidden, wake, deferArtwork, ignore: element => Boolean(element.closest(".bgs")) });
  const seen: string[] = [];
  for (const element of document.querySelectorAll("button, .artwork-stage"))
    for (const type of ["pointerdown", "click"]) element.addEventListener(type, () => seen.push(`${type}:${element.textContent || "art"}`));
  return { state, wake, seen };
}
const fire = (selector: string, type: string, pointerType = "touch") =>
  document.querySelector(selector)!.dispatchEvent(Object.assign(new MouseEvent(type, { bubbles: true, cancelable: true }), { pointerType }));
const tap = (selector: string, pointerType = "touch") => { fire(selector, "pointerdown", pointerType); fire(selector, "pointerup", pointerType); fire(selector, "click", pointerType); };

describe("waking tap", () => {
  it("only wakes: the control under the finger gets neither the press nor the click; the next tap works", () => {
    const { wake, seen } = setup();
    tap("button");
    expect(wake).toHaveBeenCalledTimes(1);
    expect(seen).toEqual([]);
    tap("button");
    expect(seen).toEqual(["pointerdown:Play", "click:Play"]);
  });
  it("lets an artwork gesture start (swipes) but drops its click", () => {
    const { seen } = setup();
    tap(".artwork-stage");
    expect(seen).toEqual(["pointerdown:art"]);
  });
  it("leaves the mouse and the ignored grid alone", () => {
    const { wake, seen } = setup();
    tap("#grid");
    expect(wake).not.toHaveBeenCalled();
    tap("button", "mouse");
    expect(seen).toEqual(["pointerdown:t", "click:t", "pointerdown:Play", "click:Play"]);
  });
  it("does not eat a later click when the waking gesture produced none (a swipe)", () => {
    vi.useFakeTimers();
    try {
      const { seen } = setup();
      fire("button", "pointerdown"); fire("button", "pointerup");
      vi.advanceTimersByTime(700);
      fire("button", "click");
      expect(seen).toEqual(["click:Play"]);
    } finally { vi.useRealTimers(); }
  });
  it("leaves the wake to the artwork's gestures when asked, still drops the click, and wakes at once for a pen or a button there", () => {
    const { wake, seen } = setup(true, () => true);
    document.querySelector(".artwork-stage")!.innerHTML = "<button id=\"menu\"></button>";
    tap(".artwork-stage"); tap(".artwork-stage");
    expect(wake).not.toHaveBeenCalled();
    expect(seen).toEqual(["pointerdown:art", "pointerdown:art"]);
    tap("#menu");
    expect(wake).toHaveBeenCalledOnce();
  });
});
