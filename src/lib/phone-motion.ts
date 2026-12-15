/**
 * Phone-layout motion. Everything here animates transform and opacity only (GPU compositing, no relayout),
 * at most 150 ms, and does nothing at all when the user prefers reduced motion.
 *
 * Page changes animate the page container (`main`) once; the virtualized track list inside is never animated
 * on its own, so long lists do not re-layout while a page slides.
 */
export const MOTION_MS = 150;
export const FADE_MS = 100;
/** The button Back slide-out is waited for before the page changes: keep it short. */
export const BACK_OUT_MS = 90;
export const EASING = "cubic-bezier(0.2, 0, 0, 1)";

export function prefersReducedMotion(): boolean {
  return typeof window !== "undefined" && typeof window.matchMedia === "function" && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}

/** Layout width alone must not add page animation latency to mouse/keyboard navigation.
 * Touch phones keep their transitions; actual edge swipes are handled separately.
 */
export function touchPageMotionEnabled(): boolean {
  return typeof window !== "undefined" && typeof window.matchMedia === "function"
    && window.matchMedia("(pointer: coarse)").matches && !prefersReducedMotion();
}

export type PageMotion = "push" | "pop" | "fade";

/** Keyframes for the incoming page. Push slides in from the right, pop from slightly left, tab switches cross-fade. */
export function pageKeyframes(kind: PageMotion): Keyframe[] {
  if (kind === "push") return [{ transform: "translate3d(28%, 0, 0)", opacity: 0.4 }, { transform: "translate3d(0, 0, 0)", opacity: 1 }];
  if (kind === "pop") return [{ transform: "translate3d(-16%, 0, 0)", opacity: 0.5 }, { transform: "translate3d(0, 0, 0)", opacity: 1 }];
  return [{ opacity: 0 }, { opacity: 1 }];
}

/** Play the page transition on `element`. Returns false for a fine pointer, reduced motion or unavailable animations. */
export function playPageMotion(element: HTMLElement | null, kind: PageMotion, reduced = prefersReducedMotion()): boolean {
  if (!element || reduced || !touchPageMotionEnabled() || typeof element.animate !== "function") return false;
  element.animate(pageKeyframes(kind), { duration: kind === "fade" ? FADE_MS : MOTION_MS, easing: EASING });
  return true;
}

/** Which transition a route change gets. Tab switches never slide; deeper history pushes, shallower pops. */
export function motionKind(previous: { tab: string | null; depth: number }, next: { tab: string | null; depth: number }): PageMotion {
  if (previous.tab !== next.tab) return "fade";
  if (next.depth > previous.depth) return "push";
  if (next.depth < previous.depth) return "pop";
  return "fade";
}

/** Rubber-band: follows the finger 1:1 up to `limit`, then at a third of the speed, never beyond `max`. */
export function resist(delta: number, limit = 72, max = 140): number {
  const size = Math.abs(delta);
  const shown = size <= limit ? size : limit + (size - limit) * 0.35;
  return Math.sign(delta) * Math.min(shown, max);
}

// ---- Edge-swipe back -------------------------------------------------------------------------------------------

export type EdgeSwipeOptions = { edge?: number; slop?: number; commitFraction?: number; velocity?: number };
export type EdgeSwipeResult = { state: "idle" | "tracking" | "dragging"; offset: number };

/**
 * State machine for the swipe-from-the-left-edge back gesture. Pure: feed it pointer positions and times.
 *
 *   idle --start inside the edge zone--> tracking --mostly horizontal, rightward--> dragging --end--> commit | cancel
 *                                           \--mostly vertical--> idle (it was a scroll)
 *
 * A drag commits when released past `commitFraction` of the width, or flicked rightward faster than `velocity` px/ms;
 * releasing early, or flicking back left, cancels and the page returns.
 */
export function createEdgeSwipe(options: EdgeSwipeOptions = {}) {
  const edge = options.edge ?? 24, slop = options.slop ?? 10, fraction = options.commitFraction ?? 0.4, flick = options.velocity ?? 0.5;
  let state: EdgeSwipeResult["state"] = "idle";
  let startX = 0, startY = 0, width = 1, lastX = 0, lastT = 0, speed = 0;
  const result = (offset = 0): EdgeSwipeResult => ({ state, offset });
  return {
    get state() { return state; },
    start(x: number, y: number, t: number, viewportWidth: number): boolean {
      if (state !== "idle" || x > edge || x < 0) return false;
      state = "tracking"; startX = lastX = x; startY = y; lastT = t; width = Math.max(1, viewportWidth); speed = 0;
      return true;
    },
    move(x: number, y: number, t: number): EdgeSwipeResult {
      if (state === "idle") return result();
      const dx = x - startX, dy = y - startY;
      if (state === "tracking") {
        if (Math.abs(dx) < slop && Math.abs(dy) < slop) return result();
        if (dx > 0 && dx > Math.abs(dy) * 1.2) state = "dragging";
        else { state = "idle"; return result(); }
      }
      if (t > lastT) speed = (x - lastX) / (t - lastT);
      lastX = x; lastT = t;
      return result(Math.max(0, Math.min(width, dx)));
    },
    end(x: number, t: number): "commit" | "cancel" | "none" {
      const was = state;
      state = "idle";
      if (was !== "dragging") return "none";
      const offset = Math.max(0, Math.min(width, x - startX));
      const velocity = t > lastT && x !== lastX ? (x - lastX) / (t - lastT) : speed;
      if (velocity <= -flick) return "cancel";
      return offset >= width * fraction || (velocity >= flick && offset > edge) ? "commit" : "cancel";
    },
    cancel() { state = "idle"; },
  };
}

/**
 * Wire the gesture to a page element. The page follows the finger with a transform; release animates it out (commit) or back (cancel).
 * `onCommit` runs once the page has left; the caller navigates back and the previous page appears.
 */
export function edgeSwipeBack(page: () => HTMLElement | null, handlers: { enabled: () => boolean; onCommit: () => void }, options: EdgeSwipeOptions = {}) {
  const machine = createEdgeSwipe(options);
  let pointer = -1;
  const settle = (el: HTMLElement, from: number, to: number, done: () => void) => {
    if (prefersReducedMotion() || typeof el.animate !== "function") { done(); return; }
    const animation = el.animate([{ transform: `translate3d(${from}px,0,0)` }, { transform: `translate3d(${to}px,0,0)` }], { duration: MOTION_MS, easing: EASING });
    animation.onfinish = done; animation.oncancel = done;
  };
  const clear = (el: HTMLElement) => { el.style.removeProperty("transform"); el.style.removeProperty("will-change"); };
  function down(event: PointerEvent) {
    if (event.pointerType !== "touch" || pointer !== -1 || !handlers.enabled()) return;
    if (machine.start(event.clientX, event.clientY, event.timeStamp, window.innerWidth)) pointer = event.pointerId;
  }
  function move(event: PointerEvent) {
    if (event.pointerId !== pointer) return;
    const el = page();
    const { state, offset } = machine.move(event.clientX, event.clientY, event.timeStamp);
    if (state === "idle") { pointer = -1; if (el) clear(el); return; }
    if (state === "dragging" && el) { el.style.willChange = "transform"; el.style.transform = `translate3d(${offset}px,0,0)`; }
  }
  function up(event: PointerEvent) {
    if (event.pointerId !== pointer) return;
    pointer = -1;
    const el = page();
    const outcome = machine.end(event.clientX, event.timeStamp);
    if (!el || outcome === "none") { if (el) clear(el); return; }
    const offset = Math.max(0, event.clientX);
    if (outcome === "commit") settle(el, offset, window.innerWidth, () => { clear(el); handlers.onCommit(); });
    else settle(el, offset, 0, () => clear(el));
  }
  function cancel(event: PointerEvent) {
    if (event.pointerId !== pointer) return;
    pointer = -1; machine.cancel();
    const el = page(); if (el) clear(el);
  }
  window.addEventListener("pointerdown", down, true);
  window.addEventListener("pointermove", move, true);
  window.addEventListener("pointerup", up, true);
  window.addEventListener("pointercancel", cancel, true);
  return () => {
    window.removeEventListener("pointerdown", down, true); window.removeEventListener("pointermove", move, true);
    window.removeEventListener("pointerup", up, true); window.removeEventListener("pointercancel", cancel, true);
  };
}

/**
 * Slide the current page out to the right (button Back, matching the edge-swipe). Resolves when it has left, with a
 * `release` function to call once the previous page is in place (the page stays out until then, so it never flashes back).
 */
export function slideOutPage(element: HTMLElement | null, reduced = prefersReducedMotion()): Promise<() => void> {
  if (!element || reduced || !touchPageMotionEnabled() || typeof element.animate !== "function") return Promise.resolve(() => {});
  return new Promise(resolve => {
    const animation = element.animate([{ transform: "translate3d(0,0,0)", opacity: 1 }, { transform: "translate3d(100%,0,0)", opacity: 0.6 }], { duration: BACK_OUT_MS, easing: EASING, fill: "forwards" });
    const release = () => animation.cancel();
    animation.onfinish = () => resolve(release); animation.oncancel = () => resolve(release);
  });
}
