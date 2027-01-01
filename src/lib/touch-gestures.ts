import { pageScrollOn, pageTop } from "./page-scroll";
/**
 * Touch gestures for the phone layout, as a Svelte action. Pointer-based, touch
 * only (mouse and pen keep their desktop behaviour).
 *
 * - long press (no movement for `longPressMs`) -> onLongPress
 * - horizontal swipe past `threshold` px -> onSwipeRight / onSwipeLeft
 * - while swiping, `--swipe-x` follows the finger so rows can reveal the action
 * - double tap (opt-in) -> doubleTap.onDoubleTap with the third of the node that was tapped
 *
 * A gesture that fired suppresses the click that follows it.
 */
export type TouchGestureOptions = {
  onLongPress?: (point: { x: number; y: number; rect: DOMRect }) => void;
  onSwipeDown?: () => void;
  onSwipeRight?: () => void;
  onSwipeLeft?: () => void;
  /** Return false to ignore a gesture that starts here (for example on a slider or a handle). */
  accepts?: (target: EventTarget | null) => boolean;
  longPressMs?: number;
  threshold?: number;
  doubleTap?: DoubleTapOptions;
};

export type TapZone = "left" | "middle" | "right";
export type DoubleTapOptions = {
  /** The second tap in one third calls this (`extra` false); every further quick tap there calls it with `extra` true. */
  onDoubleTap: (zone: TapZone, extra: boolean) => void;
  /** What a lone tap does. Only when set is a touch tap held back, until a second one can no longer come. */
  onSingleTap?: () => void;
  /** The touch is decided: 1 = a lone tap, 2 or more = a double tap and its further taps, 0 = no tap after all (swipe, long press, second finger). */
  onSettled?: (taps: number) => void;
};

export const DOUBLE_TAP_MS = 300;
/** Controls lying on a double-tap surface keep their own taps. */
export const OWN_TAPS = "button, a[href], input, select, textarea, label, summary, [role='button'], [role='slider'], [role='menu']";

export function tapZone(x: number, rect: { left: number; width: number }): TapZone {
  const third = rect.width / 3;
  return x < rect.left + third ? "left" : x < rect.left + 2 * third ? "middle" : "right";
}

export const SWIPE_THRESHOLD = 72;
export const LONG_PRESS_MS = 500;
const MOVE_SLOP = 10;
/**
 * A horizontal swipe only starts after the finger has travelled this far sideways. A finger resting on a row
 * drifts a few millimetres during an ordinary tap (about 10 to 15 CSS px on a phone); that must stay a tap and
 * must not slide the row. The row then follows the finger from zero (the dead zone is subtracted), so it never jumps.
 */
export const SWIPE_START = 24;
import { EASING, MOTION_MS, prefersReducedMotion, resist } from "./phone-motion";

const RELEASE_CLICK_MS = 450;
// If a platform loses the release entirely, do not keep the document listeners forever.
const LOST_RELEASE_MS = 30_000;
const releaseGuards = new WeakMap<Document, () => void>();

function guardReleaseClick(doc: Document, clearConsumed: () => void, pointerId?: number) {
  releaseGuards.get(doc)?.();
  let expiry = setTimeout(stop, pointerId === undefined ? RELEASE_CLICK_MS : LOST_RELEASE_MS);

  function stop() {
    clearTimeout(expiry);
    doc.removeEventListener("click", block, true);
    doc.removeEventListener("pointerdown", stop, true);
    doc.removeEventListener("keydown", stop, true);
    doc.removeEventListener("pointerup", released, true);
    doc.removeEventListener("pointercancel", released, true);
    releaseGuards.delete(doc);
    clearConsumed();
  }
  function block(event: MouseEvent) {
    stop();
    event.preventDefault();
    event.stopImmediatePropagation();
  }
  function released(event: PointerEvent) {
    if (event.pointerId !== pointerId) return;
    clearTimeout(expiry);
    expiry = setTimeout(stop, RELEASE_CLICK_MS);
  }

  releaseGuards.set(doc, stop);
  doc.addEventListener("click", block, true);
  doc.addEventListener("pointerdown", stop, true);
  doc.addEventListener("keydown", stop, true);
  if (pointerId !== undefined) {
    doc.addEventListener("pointerup", released, true);
    doc.addEventListener("pointercancel", released, true);
  }
}

export function touchGestures(node: HTMLElement, initial: TouchGestureOptions) {
  let options = initial;
  let pointerId = -1;
  let startX = 0;
  let startY = 0;
  let mode: "idle" | "pending" | "swipe" | "scroll" = "idle";
  let timer: ReturnType<typeof setTimeout> | undefined;
  let consumed = false;
  // Double tap: the run of quick taps in one third, and the press that may continue it.
  let taps = 0;
  let tapAt: TapZone = "middle";
  let tapTimer: ReturnType<typeof setTimeout> | undefined;
  let holdTimer: ReturnType<typeof setTimeout> | undefined;
  let pressIsTap = false;
  let swallowTap = false;

  const endTaps = (from = options) => { clearTimeout(tapTimer); taps = 0; from.doubleTap?.onSettled?.(0); };

  function tapped(zone: TapZone) {
    const double = options.doubleTap!;
    taps = taps && zone === tapAt ? taps + 1 : 1;
    tapAt = zone;
    swallowTap = Boolean(double.onSingleTap);
    tapTimer = setTimeout(() => {
      const count = taps;
      taps = 0;
      if (count === 1) options.doubleTap?.onSingleTap?.();
      options.doubleTap?.onSettled?.(count);
    }, DOUBLE_TAP_MS);
    if (taps >= 2) double.onDoubleTap(zone, taps > 2);
  }

  const reset = () => {
    clearTimeout(holdTimer);
    clearTimeout(timer);
    timer = undefined;
    mode = "idle";
    pointerId = -1;
    node.style.removeProperty("--swipe-x");
    node.removeAttribute("data-swipe");
  };

  function down(event: PointerEvent) {
    swallowTap = false;
    if (event.pointerType !== "touch") return;
    // A second finger makes this a pinch or a mistake, never a tap.
    if (pointerId !== -1) { pressIsTap = false; endTaps(); return; }
    if (options.accepts && !options.accepts(event.target)) return;
    pointerId = event.pointerId;
    startX = event.clientX;
    startY = event.clientY;
    mode = "pending";
    consumed = false;
    pressIsTap = Boolean(options.doubleTap) && !(event.target instanceof Element && event.target.closest(OWN_TAPS));
    if (pressIsTap) {
      clearTimeout(tapTimer); // wait with the single tap while the finger is down
      holdTimer = setTimeout(() => { pressIsTap = false; endTaps(); }, options.longPressMs ?? LONG_PRESS_MS);
    }
    if (options.onLongPress) {
      timer = setTimeout(() => {
        if (mode !== "pending") return;
        consumed = true;
        // The callback may replace this node with a menu before pointerup.
        // End local tracking now and guard the release on the document.
        guardReleaseClick(node.ownerDocument, () => { consumed = false; }, pointerId);
        reset();
        options.onLongPress?.({ x: startX, y: startY, rect: node.getBoundingClientRect() });
      }, options.longPressMs ?? LONG_PRESS_MS);
    }
  }

  function move(event: PointerEvent) {
    if (event.pointerId !== pointerId) return;
    const dx = event.clientX - startX;
    const dy = event.clientY - startY;
    if (mode === "pending") {
      if (Math.abs(dx) < MOVE_SLOP && Math.abs(dy) < MOVE_SLOP) return;
      clearTimeout(timer);
      const horizontal = Math.abs(dx) > Math.abs(dy) * 1.4;
      const wanted = dx > 0 ? options.onSwipeRight : options.onSwipeLeft;
      // Mostly sideways but still inside the dead zone: keep waiting, the row stays where it is and a release is a tap.
      if (horizontal && wanted && Math.abs(dx) < SWIPE_START && Math.abs(dy) < MOVE_SLOP * 2) return;
      if (horizontal && wanted) {
        mode = "swipe";
        try { node.setPointerCapture(event.pointerId); } catch { /* synthetic pointers */ }
      } else mode = "scroll";
      if (pressIsTap) { pressIsTap = false; clearTimeout(holdTimer); endTaps(); }
    }
    if (mode === "swipe") {
      const allowed = dx > 0 ? options.onSwipeRight : options.onSwipeLeft;
      const limited = allowed ? resist(dx - Math.sign(dx) * Math.min(SWIPE_START, Math.abs(dx)), options.threshold ?? SWIPE_THRESHOLD) : 0;
      node.style.setProperty("--swipe-x", `${limited}px`);
      node.dataset.swipe = limited > 0 ? "right" : limited < 0 ? "left" : "";
    }
  }

  function up(event: PointerEvent) {
    if (event.pointerId !== pointerId) return;
    const dx = event.clientX - startX;
    const fire = mode === "swipe" && Math.abs(dx) >= (options.threshold ?? SWIPE_THRESHOLD);
    const dy = event.clientY - startY;
    if (options.onSwipeDown && mode === "scroll" && !consumed && dy >= (options.threshold ?? SWIPE_THRESHOLD) && dy > Math.abs(dx) * 1.4) {
      consumed = true;
      options.onSwipeDown();
    } else if (fire) {
      consumed = true;
      (dx > 0 ? options.onSwipeRight : options.onSwipeLeft)?.();
    } else if (mode === "swipe") consumed = true;
    if (consumed && mode === "scroll" && options.onLongPress) {
      guardReleaseClick(node.ownerDocument, () => { consumed = false; });
    }
    if (pressIsTap && options.doubleTap) {
      if (mode === "pending" && Math.abs(dx) < SWIPE_START && Math.abs(dy) < SWIPE_START) tapped(tapZone(event.clientX, node.getBoundingClientRect()));
      else endTaps();
    }
    reset();
  }

  function cancel(event: PointerEvent) { if (event.pointerId === pointerId) { if (pressIsTap) endTaps(); reset(); } }
  // A long press or swipe must not also fire the tap, nor the browser's own context menu.
  // A counted tap's own click is held back too: the single tap fires from the timer above.
  function click(event: MouseEvent) { if (consumed || swallowTap) { event.preventDefault(); event.stopPropagation(); consumed = false; swallowTap = false; } }
  function contextmenu(event: MouseEvent) { if (consumed && options.onLongPress) event.preventDefault(); }

  node.addEventListener("pointerdown", down);
  node.addEventListener("pointermove", move);
  node.addEventListener("pointerup", up);
  node.addEventListener("pointercancel", cancel);
  node.addEventListener("click", click, true);
  node.addEventListener("contextmenu", contextmenu, true);
  return {
    update(next: TouchGestureOptions) { const before = options; options = next; if (!next.doubleTap) endTaps(before); },
    destroy() {
      endTaps();
      reset();
      node.removeEventListener("pointerdown", down);
      node.removeEventListener("pointermove", move);
      node.removeEventListener("pointerup", up);
      node.removeEventListener("pointercancel", cancel);
      node.removeEventListener("click", click, true);
      node.removeEventListener("contextmenu", contextmenu, true);
    },
  };
}

/**
 * Drag a sheet's handle down to dismiss it. Attach to the handle (give it
 * `touch-action: none`); `sheet` is the element that follows the finger, found
 * with `closest(sheetSelector)`.
 */
export function dragToDismiss(node: HTMLElement, options: { onDismiss: () => void; sheetSelector: string; distance?: number; onTap?: () => void; /** False: the sheet goes back to its place and `onDismiss` decides. */ slideOut?: boolean; enabled?: () => boolean }) {
  let current = options;
  let pointer = -1;
  let startY = 0;
  let sheet: HTMLElement | null = null;
  let dragging = false;
  const TAP_SLOP = 8;
  // A finger that drifted past TAP_SLOP but ended close to where it began is still a tap: capture retargeted its click away from the button.
  const TAP_MAX = 24;
  const down = (event: PointerEvent) => {
    if (event.pointerType !== "touch" || pointer !== -1 || current.enabled?.() === false) return;
    pointer = event.pointerId; startY = event.clientY; dragging = false;
    sheet = node.closest<HTMLElement>(current.sheetSelector);
  };
  const move = (event: PointerEvent) => {
    if (event.pointerId !== pointer) return;
    const dy = event.clientY - startY;
    // A short tap must stay a tap: capturing the pointer on pointerdown retargets the click away from the button inside the handle.
    if (!dragging) {
      if (Math.abs(dy) < TAP_SLOP) return;
      dragging = true;
      try { node.setPointerCapture(pointer); } catch { /* synthetic pointers */ }
      sheet?.style.setProperty("transition", "none");
    }
    sheet?.style.setProperty("--sheet-y", `${Math.max(0, dy)}px`);
  };
  const end = (event: PointerEvent, cancelled: boolean) => {
    if (event.pointerId !== pointer) return;
    const dy = event.clientY - startY;
    pointer = -1;
    sheet?.style.removeProperty("transition");
    sheet?.style.removeProperty("--sheet-y");
    const leaving = sheet;
    sheet = null;
    const wasDragging = dragging;
    dragging = false;
    if (!cancelled && wasDragging && Math.abs(dy) < TAP_MAX && current.onTap) { current.onTap(); return; }
    if (!cancelled && wasDragging && dy >= (current.distance ?? 96)) {
      // Continue the drag off the bottom before dismissing, so the sheet leaves along the finger's path.
      if (leaving && current.slideOut !== false && !prefersReducedMotion() && typeof leaving.animate === "function") {
        const animation = leaving.animate([{ transform: `translate3d(0, ${dy}px, 0)` }, { transform: "translate3d(0, 100%, 0)" }], { duration: MOTION_MS - 40, easing: EASING, fill: "forwards" });
        animation.onfinish = () => current.onDismiss();
        animation.oncancel = () => current.onDismiss();
      } else current.onDismiss();
    }
  };
  const up = (event: PointerEvent) => end(event, false);
  const cancel = (event: PointerEvent) => end(event, true);
  node.addEventListener("pointerdown", down); node.addEventListener("pointermove", move);
  node.addEventListener("pointerup", up); node.addEventListener("pointercancel", cancel);
  return {
    update(next: typeof options) { current = next; },
    destroy() { node.removeEventListener("pointerdown", down); node.removeEventListener("pointermove", move); node.removeEventListener("pointerup", up); node.removeEventListener("pointercancel", cancel); },
  };
}

/**
 * Swipe up on a bar (the phone mini-player) to open what it summarises. Touch only; the bar needs `touch-action: pan-x`
 * so the browser leaves vertical drags to us. The tap that ends a fired swipe is swallowed.
 */
export function swipeUp(node: HTMLElement, options: { onSwipeUp: () => void; enabled?: boolean; distance?: number }) {
  let current = options;
  let pointer = -1;
  let startX = 0;
  let startY = 0;
  let fired = false;
  const down = (event: PointerEvent) => {
    if (event.pointerType !== "touch" || pointer !== -1 || current.enabled === false) return;
    pointer = event.pointerId; startX = event.clientX; startY = event.clientY; fired = false;
  };
  const move = (event: PointerEvent) => {
    if (event.pointerId !== pointer || fired) return;
    const dx = event.clientX - startX; const dy = event.clientY - startY;
    if (dy <= -(current.distance ?? 36) && Math.abs(dy) > Math.abs(dx) * 1.4) { fired = true; current.onSwipeUp(); }
  };
  const end = (event: PointerEvent) => { if (event.pointerId === pointer) pointer = -1; };
  const click = (event: MouseEvent) => { if (fired) { event.preventDefault(); event.stopPropagation(); fired = false; } };
  node.addEventListener("pointerdown", down); node.addEventListener("pointermove", move);
  node.addEventListener("pointerup", end); node.addEventListener("pointercancel", end);
  node.addEventListener("click", click, true);
  return {
    update(next: typeof options) { current = next; },
    destroy() {
      node.removeEventListener("pointerdown", down); node.removeEventListener("pointermove", move);
      node.removeEventListener("pointerup", end); node.removeEventListener("pointercancel", end);
      node.removeEventListener("click", click, true);
    },
  };
}

/**
 * Pull to refresh for the phone layout. Attach to a container (the page); the gesture works on whichever scrollable
 * element the finger is on, and only when that element is scrolled to the top. Uses touch events (they keep
 * arriving while the browser scrolls). `--pull` (px) follows the finger on the node for an indicator.
 */
export function pullToRefresh(node: HTMLElement, options: { onRefresh: () => void | Promise<void>; enabled?: () => boolean; distance?: number }) {
  let current = options;
  let startY = 0;
  let startX = 0;
  let active = false;
  const scrollParent = (from: EventTarget | null): HTMLElement | null => {
    let element = from instanceof HTMLElement ? from : null;
    while (element && element !== node.parentElement) {
      const overflow = getComputedStyle(element).overflowY;
      if ((overflow === "auto" || overflow === "scroll") && element.scrollHeight > element.clientHeight) return element;
      element = element.parentElement;
    }
    return null;
  };
  const start = (event: TouchEvent) => {
    active = false;
    if (current.enabled && !current.enabled()) return;
    if (event.touches.length !== 1) return;
    const parent = scrollParent(event.target);
    if (parent && parent.scrollTop > 0) return;
    if (!parent && pageScrollOn() && pageTop() > 0) return;
    startY = event.touches[0]!.clientY; startX = event.touches[0]!.clientX;
    active = true;
  };
  const move = (event: TouchEvent) => {
    if (!active) return;
    const dy = event.touches[0]!.clientY - startY;
    const dx = event.touches[0]!.clientX - startX;
    if (dy < 0 || Math.abs(dx) > dy) { active = false; node.style.removeProperty("--pull"); return; }
    node.style.setProperty("--pull", `${Math.min(dy, 120)}px`);
  };
  const end = (event: TouchEvent) => {
    if (!active) return;
    active = false;
    const dy = (event.changedTouches[0]?.clientY ?? startY) - startY;
    node.style.removeProperty("--pull");
    if (dy >= (current.distance ?? 90)) void current.onRefresh();
  };
  node.addEventListener("touchstart", start, { passive: true });
  node.addEventListener("touchmove", move, { passive: true });
  node.addEventListener("touchend", end, { passive: true });
  node.addEventListener("touchcancel", end, { passive: true });
  return {
    update(next: typeof options) { current = next; },
    destroy() {
      node.removeEventListener("touchstart", start); node.removeEventListener("touchmove", move);
      node.removeEventListener("touchend", end); node.removeEventListener("touchcancel", end);
    },
  };
}
