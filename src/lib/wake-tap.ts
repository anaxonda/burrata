import { OWN_TAPS } from "./touch-gestures";

/**
 * Touch screens: while the playback controls are hidden, the first tap only brings them back. It never reaches a control
 * (the ones that just faded out, or the slim seek line), and the click it produces is dropped. Swipes that start on the
 * artwork still work: the artwork is visible, so a swipe there is not a blind press. Mouse input is left alone (moving
 * the pointer reveals the controls before any button is pressed).
 *
 * With double tap on, a finger on the artwork wakes nothing yet (`deferArtwork`): controls that appear between two taps
 * would lie over the artwork and take the second one. The artwork's gestures decide what the touch was; only then does
 * the caller wake the controls.
 */
export function installWakeTap(options: {
  hidden: () => boolean;
  wake: () => void;
  /** Asked when a finger lands on the artwork; true: the caller wakes the controls itself once the taps are decided. */
  deferArtwork?: () => boolean;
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
    if (artworkGesture && (event as PointerEvent).pointerType === "touch" && !element!.closest(OWN_TAPS) && options.deferArtwork?.()) return;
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
