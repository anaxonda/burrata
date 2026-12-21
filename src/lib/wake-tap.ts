/**
 * Touch screens: while the playback controls are hidden, the first tap only brings them back. It never reaches a control
 * (the ones that just faded out, or the slim seek line), and the click it produces is dropped. Swipes that start on the
 * artwork still work: the artwork is visible, so a swipe there is not a blind press. Mouse input is left alone (moving
 * the pointer reveals the controls before any button is pressed).
 */
export function installWakeTap(options: {
  hidden: () => boolean;
  wake: () => void;
  /** Targets that are visible and usable while the controls are hidden. */
  ignore?: (target: Element) => boolean;
}, target: Window = window): () => void {
  let swallowing = false;
  let artworkGesture = false;
  let timer: ReturnType<typeof setTimeout> | null = null;
  const end = () => { if (timer) clearTimeout(timer); timer = null; swallowing = false; };
  const down = (event: Event) => {
    end();
    if ((event as PointerEvent).pointerType === "mouse" || !options.hidden()) return;
    const element = event.target instanceof Element ? event.target : null;
    if (element && options.ignore?.(element)) return;
    swallowing = true;
    artworkGesture = Boolean(element?.closest(".artwork-stage"));
    options.wake();
    if (!artworkGesture) event.stopPropagation();
  };
  const block = (event: Event) => { if (swallowing && !artworkGesture) event.stopPropagation(); };
  /** The click follows the release by a moment (a long press releases late): expire only after that. */
  const release = (event: Event) => { block(event); if (!swallowing) return; if (timer) clearTimeout(timer); timer = setTimeout(end, 600); };
  const swallow = (event: Event) => {
    if (!swallowing) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    if (event.type === "click") end();
  };
  const listeners: [string, (event: Event) => void][] = [
    ["pointerdown", down], ["touchstart", block], ["pointerup", release], ["pointercancel", release],
    ["click", swallow], ["dblclick", swallow], ["contextmenu", swallow],
  ];
  for (const [name, listener] of listeners) target.addEventListener(name, listener, { capture: true });
  return () => { end(); for (const [name, listener] of listeners) target.removeEventListener(name, listener, { capture: true }); };
}
