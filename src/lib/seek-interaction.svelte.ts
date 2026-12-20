import { onDestroy } from "svelte";
import { seekPreviewTime } from "./seek-preview";

export function seekInteraction(
  identity: () => unknown,
  disabled: () => boolean,
  duration: () => number,
  seek: (position: number) => void,
  onActive?: (active: boolean) => void,
  /** Beat-grid mode: dragged, clicked and stepped times snap to this (the nearest beat). The playback bar leaves it out. */
  snap?: (position: number) => number,
) {
  let target = $state<number | null>(null);
  let hover = $state<number | null>(null);
  let pointer: number | null = null;
  // Native range input events have no pointerId. After invalidation wait for
  // a matching release on the control, a fresh press or a range key.
  let invalidated: number | null = null;
  const id = (event: PointerEvent) => event.pointerId ?? 0;
  let owner: { identity: unknown } | null = null;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let lastIdentity = identity();

  function clearPending() {
    clearTimeout(timer);
    if (owner) onActive?.(false);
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
    if (lastIdentity !== currentIdentity || isDisabled) cancel();
    lastIdentity = currentIdentity;
  });

  function removeGlobalListeners() {
    if (typeof window === "undefined") return;
    window.removeEventListener("pointerup", pointerUp, true);
    window.removeEventListener("pointercancel", pointerCancel, true);
    window.removeEventListener("blur", commit);
    document.removeEventListener("visibilitychange", onVisibility);
  }
  function addGlobalListeners() {
    if (typeof window === "undefined") return;
    removeGlobalListeners();
    window.addEventListener("pointerup", pointerUp, true);
    window.addEventListener("pointercancel", pointerCancel, true);
    window.addEventListener("blur", commit);
    document.addEventListener("visibilitychange", onVisibility);
  }
  function pointerUp(event: PointerEvent) {
    if (id(event) === invalidated) invalidated = null;
    if (id(event) === pointer) commit();
  }
  function pointerCancel(event: PointerEvent) {
    if (id(event) === pointer) cancel();
  }
  function onVisibility() { if (document.visibilityState === "hidden") commit(); }

  function cancel() {
    if (pointer !== null) invalidated = pointer;
    pointer = null;
    removeGlobalListeners();
    clearPending();
  }

  function commit() {
    const position = isCurrent() && target !== null && Number.isFinite(target)
      ? Math.max(0, Math.min(duration() || 1, target))
      : null;
    pointer = null;
    removeGlobalListeners();
    clearPending();
    if (position !== null) seek(position);
  }

  onDestroy(cancel);

  const clampTime = (t: number) => Math.max(0, Math.min(duration() || 1, snap ? snap(t) : t));
  /** Surface mode (the beat grid's own pointer handling, no native range input): the same owner, identity and release rules as the range input path. */
  function begin(pointerId: number): boolean {
    if (disabled() || (pointer !== null && pointer !== pointerId)) return false;
    invalidated = null;
    clearPending();
    owner = { identity: identity() };
    pointer = pointerId;
    onActive?.(true);
    addGlobalListeners();
    return true;
  }
  function drag(time: number) {
    if (!isCurrent() || !Number.isFinite(time)) return;
    target = clampTime(time);
  }
  /** A whole gesture in one go: click on a whole-track surface, a keyboard step, a marker. */
  function seekTo(time: number) {
    if (disabled() || !Number.isFinite(time)) return;
    pointer = null;
    removeGlobalListeners();
    clearPending();
    owner = { identity: identity() };
    onActive?.(true);
    target = clampTime(time);
    commit();
  }

  return {
    get target() { return target; },
    get preview() { return target ?? hover; },
    pointerMove(event: PointerEvent & { currentTarget: HTMLInputElement }) {
      if (disabled() || event.isPrimary === false || (pointer !== null && (id(event) !== pointer || !isCurrent()))) return;
      const { left, width } = event.currentTarget.getBoundingClientRect();
      hover = seekPreviewTime(event.clientX, left, width, duration());
    },
    pointerLeave() { if (pointer === null) hover = null; },
    pointerDown(event: PointerEvent & { currentTarget: HTMLInputElement }) {
      if (disabled() || event.isPrimary === false || event.button > 0 || (pointer !== null && pointer !== id(event))) {
        event.preventDefault();
        return;
      }
      invalidated = null;
      clearPending();
      owner = { identity: identity() };
      pointer = id(event);
      onActive?.(true);
      addGlobalListeners();
      // Do NOT setPointerCapture here. The element is a native <input type="range">: WebKit tracks the
      // thumb drag by capturing mouse events on the shadow-DOM thumb, and DOM pointer capture on the
      // host input retargets every later mousemove away from the thumb, so the value freezes at the
      // press position (click seeks, drag never follows). The native drag already keeps receiving
      // moves/release outside the bar; the window-level listeners above end the gesture on release.
    },
    keyDown(event: KeyboardEvent) {
      if (!disabled() && /^(Arrow(Left|Right|Up|Down)|Page(Up|Down)|Home|End)$/.test(event.key)) {
        if (pointer !== null) cancel();
        invalidated = null;
      }
    },
    input(event: Event & { currentTarget: HTMLInputElement }) {
      if (invalidated !== null || disabled()) return;
      if (pointer === null) {
        owner = { identity: identity() };
        onActive?.(true);
      }
      if (!isCurrent()) return;
      target = event.currentTarget.valueAsNumber;
      clearTimeout(timer);
      if (pointer === null) timer = setTimeout(commit, 150);
    },
    begin,
    drag,
    seekTo,
    /** Move relative to `from` (keyboard arrows). */
    step(from: number, delta: number) { seekTo(from + delta); },
    commit,
    pointerUp,
    pointerCancel,
    cancel,
  };
}
