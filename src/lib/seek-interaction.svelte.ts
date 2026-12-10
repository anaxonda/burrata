import { onDestroy } from "svelte";
import { seekPreviewTime } from "./seek-preview";

export function seekInteraction(
  identity: () => unknown,
  disabled: () => boolean,
  duration: () => number,
  seek: (position: number) => void,
) {
  let target = $state<number | null>(null);
  let hover = $state<number | null>(null);
  let dragging = false;
  let owner: { identity: unknown } | null = null;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let lastIdentity = identity();

  function clearPending() {
    clearTimeout(timer);
    owner = null;
    target = null;
    hover = null;
  }

  function isCurrent() {
    return owner !== null && owner.identity === identity() && !disabled();
  }

  $effect(() => {
    const currentIdentity = identity();
    const isDisabled = disabled();
    if (lastIdentity !== currentIdentity || isDisabled) clearPending();
    lastIdentity = currentIdentity;
  });

  function removeGlobalListeners() {
    if (typeof window === "undefined") return;
    window.removeEventListener("pointerup", onGlobalUp, true);
    window.removeEventListener("pointercancel", onGlobalCancel, true);
        window.removeEventListener("blur", onGlobalUp);
    document.removeEventListener("visibilitychange", onVisibility);
  }
  function addGlobalListeners() {
    if (typeof window === "undefined") return;
    removeGlobalListeners();
    window.addEventListener("pointerup", onGlobalUp, true);
    window.addEventListener("pointercancel", onGlobalCancel, true);
    window.addEventListener("blur", onGlobalUp);
    document.addEventListener("visibilitychange", onVisibility);
  }
  // Safety net: if the release happens off the element (pointer capture failed or lost),
  // the gesture must still end. All handlers are idempotent via the `dragging` flag.
  function onGlobalUp() { if (dragging) commit(); }
  function onGlobalCancel() { if (dragging) cancel(); }
  function onVisibility() { if (dragging && document.visibilityState === "hidden") commit(); }

  function cancel() {
    dragging = false;
    removeGlobalListeners();
    clearPending();
  }

  function commit() {
    const position = isCurrent() && target !== null && Number.isFinite(target)
      ? Math.max(0, Math.min(duration() || 1, target))
      : null;
    dragging = false;
    removeGlobalListeners();
    clearPending();
    if (position !== null) seek(position);
  }

  onDestroy(() => { clearTimeout(timer); removeGlobalListeners(); });

  return {
    get target() { return target; },
    get preview() { return target ?? hover; },
    pointerMove(event: PointerEvent & { currentTarget: HTMLInputElement }) {
      if (disabled() || (dragging && !isCurrent())) return;
      const { left, width } = event.currentTarget.getBoundingClientRect();
      hover = seekPreviewTime(event.clientX, left, width, duration());
    },
    pointerLeave() { if (!dragging) hover = null; },
    pointerDown(_event: PointerEvent & { currentTarget: HTMLInputElement }) {
      if (disabled()) return;
      clearPending();
      owner = { identity: identity() };
      dragging = true;
      addGlobalListeners();
      // Do NOT setPointerCapture here. The element is a native <input type="range">: WebKit tracks the
      // thumb drag by capturing mouse events on the shadow-DOM thumb, and DOM pointer capture on the
      // host input retargets every later mousemove away from the thumb, so the value freezes at the
      // press position (click seeks, drag never follows). The native drag already keeps receiving
      // moves/release outside the bar; the window-level listeners above end the gesture on release.
    },
    input(event: Event & { currentTarget: HTMLInputElement }) {
      if (!dragging && !disabled()) owner = { identity: identity() };
      if (!isCurrent()) return;
      target = event.currentTarget.valueAsNumber;
      clearTimeout(timer);
      if (!dragging) timer = setTimeout(commit, 150);
    },
    commit,
    lostPointerCapture() { if (dragging) commit(); },
    cancel,
  };
}
