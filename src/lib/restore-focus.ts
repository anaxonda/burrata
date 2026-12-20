/**
 * Returning focus to the control that opened a menu or dialog: right for keyboard users (ring and visible controls), wrong after a pointer
 * interaction, where the returned focus would show a focus ring and hold auto-hiding controls open (:focus-within) until a click elsewhere.
 * The last input modality is tracked once for the whole document.
 */
type Modality = "pointer" | "keyboard";
let last: Modality = "pointer";
let installed = false;
function install() {
  if (installed || typeof document === "undefined") return;
  installed = true;
  document.addEventListener("pointerdown", () => { last = "pointer"; }, true);
  document.addEventListener("keydown", () => { last = "keyboard"; }, true);
}
install();
export const lastInputModality = (): Modality => last;
/** Keyboard: focus the trigger again. Pointer: leave nothing focused on it (blur it if the browser already put focus there). */
export function restoreFocusTo(element: HTMLElement | null | undefined) {
  if (!element?.isConnected) return;
  install();
  if (last === "keyboard") element.focus();
  else if (document.activeElement === element) element.blur();
}
