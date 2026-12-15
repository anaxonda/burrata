// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { createEdgeSwipe, edgeSwipeBack, motionKind, pageKeyframes, playPageMotion, resist, slideOutPage, touchPageMotionEnabled } from "./phone-motion";

afterEach(() => { vi.unstubAllGlobals(); document.body.innerHTML = ""; });
const reduced = (on: boolean) => vi.stubGlobal("matchMedia", (query: string) => ({ matches: query === "(pointer: coarse)" || (on && query.includes("reduce")), media: query, addEventListener() {}, removeEventListener() {} }));

describe("page transitions", () => {
  it("pushes, pops and cross-fades tab switches without sliding", () => {
    expect(motionKind({ tab: "library", depth: 0 }, { tab: "library", depth: 1 })).toBe("push");
    expect(motionKind({ tab: "library", depth: 2 }, { tab: "library", depth: 1 })).toBe("pop");
    expect(motionKind({ tab: "library", depth: 3 }, { tab: "search", depth: 0 })).toBe("fade");
    expect(pageKeyframes("push")[0]).toMatchObject({ transform: expect.stringContaining("translate3d(28%") });
    expect(Object.keys(pageKeyframes("fade")[0]!)).toEqual(["opacity"]);
    for (const kind of ["push", "pop", "fade"] as const) for (const frame of pageKeyframes(kind)) expect(Object.keys(frame).every(key => key === "transform" || key === "opacity")).toBe(true);
  });
  it("animates the page container once within 150 ms, and not at all for reduced motion", () => {
    const element = document.createElement("main");
    const animate = vi.fn(); Object.assign(element, { animate });
    reduced(false);
    expect(playPageMotion(element, "push")).toBe(true);
    expect(animate).toHaveBeenCalledTimes(1);
    const { duration } = animate.mock.calls[0]![1] as { duration: number };
    expect(duration).toBeGreaterThanOrEqual(80); expect(duration).toBeLessThanOrEqual(150);
    animate.mockClear(); reduced(true);
    expect(playPageMotion(element, "push")).toBe(false);
    expect(animate).not.toHaveBeenCalled();
  });
  it("does not animate or wait for an animation on a narrow mouse/keyboard desktop", async () => {
    vi.stubGlobal("innerWidth", 500);
    vi.stubGlobal("matchMedia", (query: string) => ({ matches: query === "(pointer: fine)" }));
    const element = document.createElement("main");
    const animate = vi.fn(); Object.assign(element, { animate });
    expect(touchPageMotionEnabled()).toBe(false);
    for (const kind of ["push", "pop", "fade"] as const) expect(playPageMotion(element, kind)).toBe(false);
    const release = await slideOutPage(element);
    release();
    expect(animate).not.toHaveBeenCalled();
  });
  it("keeps touch Back's slide and release behavior", async () => {
    reduced(false);
    const animation = { onfinish: null as (() => void) | null, oncancel: null as (() => void) | null, cancel: vi.fn() };
    const element = document.createElement("main");
    const animate = vi.fn(() => animation); Object.assign(element, { animate });
    let finished = false;
    const pending = slideOutPage(element).then(release => { finished = true; return release; });
    await Promise.resolve();
    expect(finished).toBe(false);
    expect(animate).toHaveBeenCalledWith(expect.any(Array), expect.objectContaining({ duration: 90, fill: "forwards" }));
    animation.onfinish!();
    const release = await pending;
    expect(animation.cancel).not.toHaveBeenCalled();
    release();
    expect(animation.cancel).toHaveBeenCalledOnce();
  });
  it("skips touch Back motion for reduced motion and without animation support", async () => {
    const element = document.createElement("main");
    const animate = vi.fn(); Object.assign(element, { animate });
    reduced(true);
    (await slideOutPage(element))();
    expect(animate).not.toHaveBeenCalled();
    reduced(false);
    (await slideOutPage(document.createElement("main")))();
  });
  it("resists row swipes past the threshold and caps them", () => {
    expect(resist(40)).toBe(40);
    expect(resist(172)).toBeCloseTo(72 + 100 * 0.35);
    expect(resist(-1000)).toBe(-140);
  });
});

describe("edge-swipe back state machine", () => {
  const W = 400;
  it("ignores touches that do not start at the left edge", () => {
    const swipe = createEdgeSwipe();
    expect(swipe.start(80, 300, 0, W)).toBe(false);
    expect(swipe.state).toBe("idle");
    expect(swipe.end(300, 100)).toBe("none");
  });
  it("follows the finger and commits when released past 40% of the width", () => {
    const swipe = createEdgeSwipe();
    expect(swipe.start(5, 300, 0, W)).toBe(true);
    expect(swipe.move(30, 302, 100)).toEqual({ state: "dragging", offset: 25 });
    expect(swipe.move(200, 305, 600)).toEqual({ state: "dragging", offset: 195 });
    expect(swipe.end(200, 700)).toBe("commit");
  });
  it("cancels when released early and slowly", () => {
    const swipe = createEdgeSwipe();
    swipe.start(5, 300, 0, W);
    expect(swipe.move(100, 300, 800).offset).toBe(95);
    expect(swipe.end(100, 1500)).toBe("cancel");
    expect(swipe.state).toBe("idle");
  });
  it("commits a short fast flick but cancels a flick back to the left", () => {
    const flick = createEdgeSwipe();
    flick.start(5, 300, 0, W); flick.move(60, 300, 40); flick.move(120, 300, 80);
    expect(flick.end(120, 90)).toBe("commit");
    const back = createEdgeSwipe();
    back.start(5, 300, 0, W); back.move(200, 300, 400); back.move(150, 300, 440);
    expect(back.end(150, 450)).toBe("cancel");
  });
  it("gives a vertical scroll back to the page", () => {
    const swipe = createEdgeSwipe();
    swipe.start(5, 300, 0, W);
    expect(swipe.move(8, 340, 50).state).toBe("idle");
    expect(swipe.end(8, 100)).toBe("none");
  });
  it("moves the page with the finger, commits on a long drag and restores it on a short one", () => {
    reduced(true); // settle instantly
    vi.stubGlobal("innerWidth", 400);
    const page = document.createElement("main"); document.body.append(page);
    const onCommit = vi.fn();
    const stop = edgeSwipeBack(() => page, { enabled: () => true, onCommit });
    const touch = (type: string, x: number, y: number, t: number) => { const event = new MouseEvent(type, { clientX: x, clientY: y }); Object.defineProperties(event, { pointerId: { value: 1 }, pointerType: { value: "touch" }, timeStamp: { value: t } }); window.dispatchEvent(event); };
    touch("pointerdown", 5, 300, 0); touch("pointermove", 60, 300, 100); touch("pointermove", 120, 300, 700);
    expect(page.style.transform).toBe("translate3d(115px,0,0)");
    touch("pointerup", 120, 300, 1400);
    expect(onCommit).not.toHaveBeenCalled();
    expect(page.style.transform).toBe("");
    touch("pointerdown", 5, 300, 2000); touch("pointermove", 100, 300, 2200); touch("pointermove", 260, 300, 2800);
    touch("pointerup", 260, 300, 2900);
    expect(onCommit).toHaveBeenCalledTimes(1);
    expect(page.style.transform).toBe("");
    stop();
  });
});
