// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createArtworkDoubleTap, type ArtworkTransport } from "./artwork-double-tap";
import { artworkGesturePrefs } from "./artwork-gesture-prefs.svelte";
import { tapZone, touchGestures } from "./touch-gestures";

function player(position = 100, duration = 200) {
  const state = { position, duration, canSeek: true, identity: "a" };
  return {
    state,
    togglePlay: vi.fn(), previous: vi.fn(), next: vi.fn(), seek: vi.fn<(seconds: number) => void>(),
    transport(): ArtworkTransport {
      return { togglePlay: this.togglePlay, previous: this.previous, next: this.next, seek: this.seek,
        position: () => state.position, duration: () => state.duration, canSeek: () => state.canSeek, identity: () => state.identity };
    },
  };
}

describe("artwork double tap actions", () => {
  const prefs = { sides: "skip" as "skip" | "track", skipSeconds: 10 };
  const make = (p: ReturnType<typeof player>) => { const t = p.transport(); return createArtworkDoubleTap(() => t, () => prefs); };
  beforeEach(() => { prefs.sides = "skip"; prefs.skipSeconds = 10; });

  it("plays or pauses once in the middle, however many taps follow", () => {
    const p = player(), tap = make(p);
    expect(tap("middle", false)).toBeNull();
    tap("middle", true); tap("middle", true);
    expect(p.togglePlay).toHaveBeenCalledOnce();
    expect(p.seek).not.toHaveBeenCalled();
  });

  it("adds up further taps on one side, even before the position catches up", () => {
    const p = player(), tap = make(p);
    expect(tap("right", false)).toEqual({ side: "right", text: "+10 s" });
    expect(tap("right", true)?.text).toBe("+20 s");
    expect(tap("right", true)?.text).toBe("+30 s");
    expect(p.seek.mock.calls).toEqual([[110], [120], [130]]);
    expect(tap("left", false)?.text).toBe("-10 s");
    expect(p.seek).toHaveBeenLastCalledWith(90);
  });

  it("clamps to the start and the end and says nothing when nothing moves", () => {
    const p = player(15, 200), tap = make(p);
    expect(tap("left", false)?.text).toBe("-10 s");
    expect(tap("left", true)?.text).toBe("-20 s");
    expect(p.seek).toHaveBeenLastCalledWith(0);
    expect(tap("left", true)).toBeNull();
    expect(p.seek).toHaveBeenCalledTimes(2);
    p.state.position = 195; prefs.skipSeconds = 30;
    tap("right", false);
    expect(p.seek).toHaveBeenLastCalledWith(200);
    p.state.position = 200;
    expect(tap("right", false)).toBeNull();
  });

  it("does nothing on the sides without a duration or seeking, but still toggles", () => {
    for (const change of [{ duration: 0 }, { canSeek: false }]) {
      const p = player(); Object.assign(p.state, change);
      const tap = make(p);
      expect(tap("left", false)).toBeNull();
      expect(tap("right", false)).toBeNull();
      tap("middle", false);
      expect(p.seek).not.toHaveBeenCalled();
      expect(p.togglePlay).toHaveBeenCalledOnce();
    }
  });

  it("never carries a run over to another song", () => {
    const p = player(), tap = make(p);
    tap("right", false);
    p.state.identity = "b";
    expect(tap("right", true)).toBeNull();
    expect(p.seek).toHaveBeenCalledOnce();
  });

  it("changes one track per double tap in track mode", () => {
    prefs.sides = "track";
    const p = player(0, 0), tap = make(p);
    tap("right", false); tap("right", true); tap("right", true);
    tap("left", false);
    expect(p.next).toHaveBeenCalledOnce();
    expect(p.previous).toHaveBeenCalledOnce();
    expect(p.seek).not.toHaveBeenCalled();
  });
});

describe("double tap detection", () => {
  let node: HTMLElement;
  const send = (type: string, target: Element, x: number, y: number, pointerType = "touch", pointerId = 1) => {
    const event = new MouseEvent(type, { bubbles: true, cancelable: true, clientX: x, clientY: y });
    Object.assign(event, { pointerId, pointerType });
    target.dispatchEvent(event);
  };
  const tap = (x: number, pointerType = "touch", target: Element = node) => {
    send("pointerdown", target, x, 100, pointerType); send("pointerup", target, x, 100, pointerType);
    target.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
  };
  let double: ReturnType<typeof vi.fn<(zone: string, extra: boolean) => void>>;
  let single: ReturnType<typeof vi.fn<() => void>>;
  let clicked: ReturnType<typeof vi.fn<() => void>>;
  beforeEach(() => {
    vi.useFakeTimers();
    node = document.createElement("div"); document.body.append(node);
    node.getBoundingClientRect = () => ({ left: 0, width: 300, top: 0, height: 300 }) as DOMRect;
    double = vi.fn(); single = vi.fn(); clicked = vi.fn();
    // Stands for the component's own click handler, which Svelte delegates further up.
    document.body.onclick = clicked;
  });
  afterEach(() => { vi.useRealTimers(); document.body.innerHTML = ""; document.body.onclick = null; });
  const on = (extra: object = {}) => touchGestures(node, { doubleTap: { onDoubleTap: double, onSingleTap: single }, ...extra });

  it("splits the width into thirds", () => {
    const rect = { left: 30, width: 300 };
    expect([30, 129, 130, 229, 230, 330].map(x => tapZone(x, rect))).toEqual(["left", "left", "middle", "middle", "right", "right"]);
  });

  it("fires on the second tap, then reports further ones as extra, and never the single tap", () => {
    on();
    tap(50); vi.advanceTimersByTime(200); tap(60); vi.advanceTimersByTime(200); tap(55);
    expect(double.mock.calls).toEqual([["left", false], ["left", true]]);
    vi.advanceTimersByTime(1000);
    expect(single).not.toHaveBeenCalled();
    expect(clicked).not.toHaveBeenCalled();
    tap(250); tap(250);
    expect(double).toHaveBeenLastCalledWith("right", false);
    tap(150); vi.advanceTimersByTime(400);
    expect(single).toHaveBeenCalledOnce();
  });

  it("holds the single tap back until a second one can no longer come", () => {
    on();
    tap(150);
    vi.advanceTimersByTime(299);
    expect(single).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1);
    expect(single).toHaveBeenCalledOnce();
    tap(150); vi.advanceTimersByTime(300); tap(150); vi.advanceTimersByTime(300);
    expect(double).not.toHaveBeenCalled();
    expect(single).toHaveBeenCalledTimes(3);
  });

  it("says once how each touch ended: lone tap, double tap, or no tap", () => {
    const settled = vi.fn();
    const action = touchGestures(node, { onSwipeLeft: vi.fn(), doubleTap: { onDoubleTap: double, onSingleTap: single, onSettled: settled } });
    tap(150); expect(settled).not.toHaveBeenCalled();
    vi.advanceTimersByTime(300); expect(settled.mock.calls).toEqual([[1]]);
    tap(150); tap(150); tap(150); vi.advanceTimersByTime(300);
    expect(settled.mock.calls).toEqual([[1], [3]]);
    tap(50); tap(250); vi.advanceTimersByTime(300); // two places: a new lone tap
    expect(settled).toHaveBeenLastCalledWith(1);
    settled.mockClear();
    send("pointerdown", node, 200, 100); send("pointermove", node, 120, 100); // a swipe says so as soon as it is one
    expect(settled.mock.calls).toEqual([[0]]);
    send("pointerup", node, 100, 100);
    send("pointerdown", node, 200, 100); vi.advanceTimersByTime(600); // long press
    expect(settled.mock.calls).toEqual([[0], [0]]);
    send("pointerup", node, 200, 100);
    tap(150); action.destroy();
    expect(settled.mock.calls).toEqual([[0], [0], [0]]);
  });

  it("leaves clicks alone when there is no single-tap action, and when off", () => {
    const action = touchGestures(node, { doubleTap: { onDoubleTap: double } });
    tap(150);
    expect(clicked).toHaveBeenCalledTimes(1);
    action.update({});
    tap(150); tap(150);
    expect(clicked).toHaveBeenCalledTimes(3);
    expect(double).not.toHaveBeenCalled();
  });

  it("ignores mouse and pen", () => {
    on();
    for (const type of ["mouse", "pen"]) { tap(150, type); tap(150, type); }
    vi.advanceTimersByTime(1000);
    expect(double).not.toHaveBeenCalled();
    expect(single).not.toHaveBeenCalled();
    expect(clicked).toHaveBeenCalledTimes(4);
  });

  it("does not count swipes, drags, long presses, pinches or cancelled touches", () => {
    const left = vi.fn(), downSwipe = vi.fn();
    on({ onSwipeLeft: left, onSwipeDown: downSwipe });
    send("pointerdown", node, 200, 100); send("pointermove", node, 80, 100); send("pointerup", node, 80, 100);
    tap(150);
    expect(left).toHaveBeenCalledOnce();
    expect(double).not.toHaveBeenCalled();
    send("pointerdown", node, 150, 100); send("pointermove", node, 150, 250); send("pointerup", node, 150, 250);
    expect(downSwipe).toHaveBeenCalledOnce();
    send("pointerdown", node, 150, 100); vi.advanceTimersByTime(600); send("pointerup", node, 150, 100);
    send("pointerdown", node, 150, 100); send("pointerdown", node, 170, 100, "touch", 2); send("pointerup", node, 150, 100);
    send("pointerdown", node, 150, 100); send("pointercancel", node, 150, 100);
    tap(150);
    vi.advanceTimersByTime(1000);
    expect(double).not.toHaveBeenCalled();
    expect(single).toHaveBeenCalledOnce();
  });

  it("leaves controls over the surface to themselves", () => {
    on();
    const button = document.createElement("button"); node.append(button);
    tap(150, "touch", button); tap(150, "touch", button);
    vi.advanceTimersByTime(1000);
    expect(double).not.toHaveBeenCalled();
    expect(single).not.toHaveBeenCalled();
    expect(clicked).toHaveBeenCalledTimes(2);
  });
});

describe("artwork gesture preferences", () => {
  const key = "burrata.artwork-gestures.v1";
  afterEach(() => { localStorage.removeItem(key); artworkGesturePrefs.reload(); });
  const read = () => [artworkGesturePrefs.doubleTap, artworkGesturePrefs.sides, artworkGesturePrefs.skipSeconds];

  it("defaults to on, skipping 10 seconds, and rejects what it does not know", () => {
    expect(read()).toEqual([true, "skip", 10]);
    for (const stored of ["{", "null", JSON.stringify({ doubleTap: "no", sides: "album", skipSeconds: 7 }), JSON.stringify({ skipSeconds: "30" })]) {
      localStorage.setItem(key, stored); artworkGesturePrefs.reload();
      expect(read()).toEqual([true, "skip", 10]);
    }
    artworkGesturePrefs.set({ doubleTap: false, sides: "track", skipSeconds: 30 });
    artworkGesturePrefs.reload();
    expect(read()).toEqual([false, "track", 30]);
  });
});
