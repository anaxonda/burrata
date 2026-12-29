import { resizeLyrics } from "./lyrics-size";

/**
 * Presses in the lyrics while words can be looked up: a click or tap, or a press held in place. What each does is the
 * caller's (`lyricsAction`). Selecting text is never a press: neither a drag that ends, nor the click that clears a selection.
 */
export const HOLD_MS = 450;
const SLOP = { mouse: 4, touch: 10 };
export type LyricsPressOptions = {
  enabled: () => boolean;
  /** Whether holding here does anything. */
  canHold: (target: HTMLElement) => boolean;
  /** The press is held long enough (true), or that is over (false). */
  holding: (target: HTMLElement, on: boolean, touch: boolean) => void;
  /** A held touch that then moved or scrolled: nothing is to come of it. */
  dropped?: (target: HTMLElement) => void;
  /** `cancelled`: the finger was held long enough, but the browser took the touch over, as for its own selection or to scroll. */
  act: (target: HTMLElement, held: boolean, touch: boolean, cancelled?: boolean) => void;
};
const selecting = () => !(window.getSelection()?.isCollapsed ?? true);

export function lyricsPress(node: HTMLElement, options: LyricsPressOptions) {
  type Press = { id: number; x: number; y: number; target: HTMLElement; touch: boolean; moved: boolean; held: boolean; selected: boolean };
  let press: Press | null = null, timer: ReturnType<typeof setTimeout> | undefined;
  /** The click that ends this press does nothing. */
  let spent = false;
  /** This touch was held. */
  let rested = false;
  const hold = () => {
    clearTimeout(timer);
    if (!press || press.held || press.moved || !press.target.isConnected || !options.canHold(press.target)) return;
    press.held = true; spent = true; rested = press.touch;
    options.holding(press.target, true, press.touch);
  };
  const end = (event: PointerEvent, completed: boolean) => {
    if (!press || event.pointerId !== press.id) return;
    const last = press;
    press = null; clearTimeout(timer);
    if (last.held) options.holding(last.target, false, last.touch);
    // A finger that rests on text gives the browser's own selection, which cancels the press instead of ending it.
    if (last.held && !last.moved && (completed || last.touch)) options.act(last.target, true, last.touch, !completed);
    else if (last.held && last.touch) options.dropped?.(last.target);
    else if (completed && last.selected && !last.moved) window.getSelection()?.removeAllRanges();
  };
  let resizing = false, lastWheel = -Infinity;
  let pinchDistance: number | null = null;
  const cancelPress = () => {
    clearTimeout(timer);
    if (press?.held) {
      options.holding(press.target, false, press.touch);
      if (press.touch) options.dropped?.(press.target);
    }
    press = null;
    rested = false;
    resizing = true;
  };
  const wheel = (event: WheelEvent) => {
    if (!event.ctrlKey) return;
    event.preventDefault();
    event.stopPropagation();
    cancelPress();
    const now = performance.now();
    if (!event.deltaY || now - lastWheel < 140) return;
    lastWheel = now;
    resizeLyrics(event.deltaY < 0 ? 1 : -1);
  };
  // Cancel native panning from the second contact through the last lift.
  const pinch = (event: TouchEvent) => {
    // Touch.target stays at the original element, even when fingers move across words.
    const [a, b] = Array.from(event.touches).filter(touch => touch.target instanceof Node && node.contains(touch.target));
    if (event.type === "touchstart" && b) cancelPress();
    if (pinchDistance === null && !b) return;
    event.preventDefault();
    event.stopPropagation();
    if (!a || !b) { pinchDistance = a ? 0 : null; return; }
    const distance = Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY);
    if (!pinchDistance || event.type === "touchstart") pinchDistance = distance;
    else if (distance > pinchDistance * 1.3 || distance < pinchDistance * 0.77) {
      resizeLyrics(distance > pinchDistance ? 1 : -1);
      pinchDistance = distance;
    }
  };
  const down = (event: PointerEvent) => {
    spent = rested = false;
    if (press || pinchDistance !== null || (event.pointerType === "touch" && !event.isPrimary)) { cancelPress(); return; }
    resizing = false;
    if (!options.enabled() || event.button || !(event.target instanceof HTMLElement)) return;
    const selected = selecting();
    press = { id: event.pointerId, x: event.clientX, y: event.clientY, target: event.target, touch: event.pointerType !== "mouse", moved: false, held: false, selected };
    spent = selected;
    if (!selected) timer = setTimeout(hold, HOLD_MS);
  };
  const move = (event: PointerEvent) => {
    if (press?.id !== event.pointerId || press.moved || Math.hypot(event.clientX - press.x, event.clientY - press.y) <= (press.touch ? SLOP.touch : SLOP.mouse)) return;
    press.moved = true; clearTimeout(timer);
  };
  const up = (event: PointerEvent) => end(event, true), cancelled = (event: PointerEvent) => end(event, false);
  const scrolled = () => { if (press) { press.moved = true; clearTimeout(timer); } };
  // The system may call a touch held sooner than we do; its own selection of the word is welcome.
  const context = () => { if (press?.touch) hold(); };
  // The mouse events a browser makes of a touch would clear the word that holding selected.
  const lifted = (event: TouchEvent) => { if (rested) { rested = false; if (event.cancelable) event.preventDefault(); } };
  const click = (event: MouseEvent) => {
    // Also guard the underlying seek button when word lookup is off.
    if (resizing && event.detail) { event.preventDefault(); event.stopPropagation(); return; }
    if (!options.enabled() || !(event.target instanceof HTMLElement)) return;
    // Not a press: a key on a button (detail 0).
    if (event.detail && (spent || selecting())) { spent = false; event.preventDefault(); event.stopPropagation(); return; }
    if (!event.button && !event.target.closest("button, a")) options.act(event.target, false, false);
  };
  const touches = ["touchstart", "touchmove", "touchend", "touchcancel"] as const;
  for (const type of touches) node.addEventListener(type, pinch, { passive: false });
  node.addEventListener("wheel", wheel, { passive: false });
  node.addEventListener("pointerdown", down);
  node.addEventListener("contextmenu", context);
  node.addEventListener("click", click, true);
  node.addEventListener("touchend", lifted, { passive: false });
  window.addEventListener("pointermove", move, true);
  window.addEventListener("pointerup", up, true);
  window.addEventListener("pointercancel", cancelled, true);
  window.addEventListener("scroll", scrolled, true);
  return { destroy() {
    clearTimeout(timer);
    for (const type of touches) node.removeEventListener(type, pinch);
    node.removeEventListener("wheel", wheel);
    node.removeEventListener("pointerdown", down);
    node.removeEventListener("contextmenu", context);
    node.removeEventListener("click", click, true);
    node.removeEventListener("touchend", lifted);
    window.removeEventListener("pointermove", move, true);
    window.removeEventListener("pointerup", up, true);
    window.removeEventListener("pointercancel", cancelled, true);
    window.removeEventListener("scroll", scrolled, true);
  } };
}
