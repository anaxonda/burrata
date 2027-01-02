import {
  limitMapView, zoomMapAt, type MapPoint, type MapProjection, type MapView,
} from "./radio-map";

const dragSlop = 10; // CSS pixels
const tapInterval = 300;
const tapRadius = 28;

interface Options {
  projection: MapProjection;
  expanded: boolean;
  getView: () => MapView;
  onView: (view: MapView) => void;
  onMoving: (moving: boolean) => void;
  onTapPin: (id: string) => void;
  /** A single tap beside the pins, as a fraction of the picture. */
  onTap?: (at: MapPoint) => void;
}

interface Drag {
  origin: MapPoint;
  view: MapView;
  id: number;
}

interface Contact {
  point: MapPoint;
  target: EventTarget | null;
  inside: boolean;
}

function position(event: MouseEvent): MapPoint {
  return { x: event.clientX, y: event.clientY };
}

function distance(first: MapPoint, second: MapPoint): number {
  return Math.hypot(first.x - second.x, first.y - second.y);
}

function pinchBetween(first: MapPoint, second: MapPoint) {
  return {
    center: { x: (first.x + second.x) / 2, y: (first.y + second.y) / 2 },
    span: Math.max(1, distance(first, second)),
  };
}

export function installMapGestures(viewport: HTMLElement, canvas: HTMLCanvasElement, options: Options) {
  const { projection, expanded, getView, onView, onMoving, onTapPin, onTap } = options;
  const touches = new Map<number, Contact>();
  let rect: DOMRect;
  let drag: Drag | undefined;
  let touchIntent: "tap" | "drag" | "scroll" | "pinch" | "blocked" = "blocked";
  let touchDrag: (Drag & { pin?: string }) | undefined;
  let pinch: { origin: ReturnType<typeof pinchBetween>; view: MapView } | undefined;
  let pendingTap: { point: MapPoint; time: number; pin?: string; timer: number } | undefined;
  let lastTouch: (Contact & { id: number; time: number }) | undefined;
  let lastView: MapView | undefined;
  let moving = false;

  function normalized(point: MapPoint): MapPoint {
    return { x: (point.x - rect.left) / rect.width, y: (point.y - rect.top) / rect.height };
  }

  function setMoving(next: boolean) {
    if (next === moving) return;
    moving = next;
    onMoving(next);
  }

  function changeView(next: MapView) {
    const previous = lastView ?? getView();
    if (Math.abs(next.x - previous.x) < 1e-9 && Math.abs(next.y - previous.y) < 1e-9 &&
        Math.abs(next.zoom - previous.zoom) < 1e-9) return;
    lastView = next;
    onView(next);
  }

  function begin() {
    rect = canvas.getBoundingClientRect();
    lastView = undefined;
    return rect.width > 0 && rect.height > 0;
  }

  function pan(start: Drag, dx: number, dy: number) {
    if (projection === "map" && start.view.zoom <= 1) return;
    setMoving(true);
    changeView(limitMapView({
      ...start.view,
      x: start.view.x - dx / (rect.width * start.view.zoom),
      y: start.view.y - dy / (rect.height * start.view.zoom),
    }, projection));
  }

  function capture(event: PointerEvent) {
    if (event.isTrusted) viewport.setPointerCapture?.(event.pointerId);
  }

  function release(id: number) {
    if (viewport.hasPointerCapture?.(id)) viewport.releasePointerCapture(id);
  }

  function clearTap() {
    if (pendingTap) window.clearTimeout(pendingTap.timer);
    pendingTap = undefined;
  }

  function finishTap() {
    const pending = pendingTap;
    clearTap();
    if (pending?.pin) onTapPin(pending.pin);
    else if (pending) onTap?.(normalized(pending.point));
  }

  function tap(point: MapPoint, time: number, pin?: string) {
    if (pendingTap && time - pendingTap.time <= tapInterval && distance(pendingTap.point, point) <= tapRadius) {
      clearTap();
      const anchor = normalized(point);
      const view = getView();
      lastView = undefined;
      changeView(zoomMapAt(view, view.zoom * 2, anchor, anchor, projection, rect.width / rect.height));
      return;
    }
    finishTap();
    pendingTap = { point, time, pin, timer: window.setTimeout(finishTap, tapInterval) };
  }

  function isInside(target: EventTarget | null): boolean {
    return target instanceof Node && viewport.contains(target);
  }

  function start(event: PointerEvent) {
    if (event.button !== 0) return;
    const point = position(event);
    if (event.pointerType !== "touch") {
      if (drag || touches.size || (projection === "map" && getView().zoom <= 1) ||
          !(event.target === canvas || event.target instanceof Element && event.target.classList.contains("map-points")) || !begin()) return;
      clearTap();
      drag = { id: event.pointerId, origin: point, view: getView() };
      capture(event);
      return;
    }
    if (touches.size || drag || !begin()) return;
    const pin = event.target instanceof Element ? event.target.closest<HTMLButtonElement>(".map-pin") : null;
    touches.set(event.pointerId, { point, target: event.target, inside: true });
    touchIntent = event.isPrimary ? "tap" : "blocked";
    touchDrag = { id: event.pointerId, origin: point, view: getView(), pin: pin?.dataset.locationId };
    // Keeping capture on the viewport lets pins move or disappear during a gesture.
    capture(event);
    window.addEventListener("pointerdown", addTouch, true);
    window.addEventListener("pointerup", end, true);
    window.addEventListener("pointercancel", cancel, true);
  }

  function addTouch(event: PointerEvent) {
    if (event.pointerType !== "touch" || touches.has(event.pointerId)) return;
    const inside = isInside(event.target);
    touches.set(event.pointerId, { point: position(event), target: event.target, inside });
    if (inside) capture(event);
    clearTap();
    if (touches.size === 2 && inside && (touchIntent === "tap" || touchIntent === "drag")) {
      const [first, second] = touches.values();
      if (first?.inside && second) {
        pinch = { origin: pinchBetween(first.point, second.point), view: lastView ?? getView() };
        touchIntent = "pinch";
        window.addEventListener("touchmove", keepPinch, { passive: false });
        return;
      }
    }
    blockTouch();
  }

  function keepPinch(event: TouchEvent) {
    // The inline surface otherwise allows native vertical scrolling.
    if (touchIntent === "pinch" && event.touches.length === 2 && event.cancelable) event.preventDefault();
  }

  function blockTouch() {
    touchIntent = "blocked";
    touchDrag = undefined;
    pinch = undefined;
    setMoving(false);
    window.removeEventListener("touchmove", keepPinch);
  }

  function move(event: PointerEvent) {
    const point = position(event);
    if (drag?.id === event.pointerId) {
      pan(drag, point.x - drag.origin.x, point.y - drag.origin.y);
      return;
    }
    const contact = touches.get(event.pointerId);
    if (!contact) return;
    contact.point = point;
    if (touchIntent === "pinch" && pinch) {
      const [first, second] = touches.values();
      if (!first || !second) return;
      const current = pinchBetween(first.point, second.point);
      if (!moving && Math.abs(current.span - pinch.origin.span) < dragSlop &&
          distance(current.center, pinch.origin.center) < dragSlop) return;
      setMoving(true);
      changeView(zoomMapAt(pinch.view, pinch.view.zoom * current.span / pinch.origin.span,
        normalized(pinch.origin.center), normalized(current.center), projection, rect.width / rect.height));
      return;
    }
    if (!touchDrag || touchDrag.id !== event.pointerId || (touchIntent !== "tap" && touchIntent !== "drag")) return;
    const dx = point.x - touchDrag.origin.x, dy = point.y - touchDrag.origin.y;
    if (touchIntent === "tap") {
      if (Math.max(Math.abs(dx), Math.abs(dy)) < dragSlop) return;
      clearTap();
      touchIntent = !expanded && Math.abs(dy) >= Math.abs(dx) ? "scroll" : "drag";
    }
    if (touchIntent === "drag") pan(touchDrag, dx, dy);
  }

  function end(event: PointerEvent) {
    if (drag?.id === event.pointerId) {
      drag = undefined;
      setMoving(false);
      return;
    }
    const contact = touches.get(event.pointerId);
    if (!contact) return;
    const point = position(event);
    const ending = touchDrag;
    const tapped = touchIntent === "tap" && ending?.id === event.pointerId && distance(ending.origin, point) < dragSlop;
    touches.delete(event.pointerId);
    lastTouch = { ...contact, point, time: event.timeStamp, id: event.pointerId };
    blockTouch();
    if (!touches.size) stopWatchingTouches();
    if (tapped) tap(point, event.timeStamp, ending?.pin);
  }

  function cancel(event: PointerEvent) {
    if (drag?.id === event.pointerId) {
      drag = undefined;
      setMoving(false);
      release(event.pointerId);
    }
    const contact = touches.get(event.pointerId);
    if (!contact) return;
    lastTouch = { ...contact, point: position(event), time: event.timeStamp, id: event.pointerId };
    touches.delete(event.pointerId);
    blockTouch();
    clearTap();
    release(event.pointerId);
    if (!touches.size) stopWatchingTouches();
  }

  function suppressTouchClick(event: MouseEvent) {
    if (event.detail === 0) return; // Keyboard and assistive activation.
    const pointerType = (event as PointerEvent).pointerType;
    if (pointerType && pointerType !== "touch") return;
    const recent = lastTouch;
    const sameTouch = recent && event.timeStamp - recent.time <= tapInterval &&
      ((event as PointerEvent).pointerId === recent.id || distance(position(event), recent.point) < dragSlop);
    if ((isInside(event.target) && (pointerType === "touch" || sameTouch)) ||
        (recent && sameTouch && !recent.inside && event.target === recent.target)) {
      event.preventDefault();
      event.stopPropagation();
    }
  }

  function stopWatchingTouches() {
    window.removeEventListener("pointerdown", addTouch, true);
    window.removeEventListener("pointerup", end, true);
    window.removeEventListener("pointercancel", cancel, true);
  }

  viewport.addEventListener("pointerdown", start);
  viewport.addEventListener("pointermove", move);
  viewport.addEventListener("pointerup", end);
  viewport.addEventListener("pointercancel", cancel);
  viewport.addEventListener("lostpointercapture", cancel);
  window.addEventListener("click", suppressTouchClick, true);

  return () => {
    stopWatchingTouches();
    clearTap();
    const ids = [...touches.keys()];
    if (drag) ids.push(drag.id);
    touches.clear();
    drag = undefined;
    blockTouch();
    for (const id of ids) release(id);
    viewport.removeEventListener("pointerdown", start);
    viewport.removeEventListener("pointermove", move);
    viewport.removeEventListener("pointerup", end);
    viewport.removeEventListener("pointercancel", cancel);
    viewport.removeEventListener("lostpointercapture", cancel);
    window.removeEventListener("click", suppressTouchClick, true);
  };
}
