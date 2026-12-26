/**
 * Returning focus to the control that opened a menu or dialog: right for keyboard users (ring and visible controls), wrong after a pointer
 * interaction, where the returned focus would show a focus ring and hold auto-hiding controls open (:focus-within) until a click elsewhere.
 * The last input modality is tracked once for the whole document.
 */
type Modality = "pointer" | "keyboard";
let last: Modality = "pointer";
let installed = false;
const NAVIGATION = new Set(["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Home", "End", "PageUp", "PageDown"]);
function install() {
  if (installed || typeof document === "undefined") return;
  installed = true;
  // `html[data-input]` decides whether focus rings are drawn (style.css). Stricter than `last`: only Tab, or a navigation key
  // that really moved focus, counts as keyboard use, so a shortcut (space, arrows to seek) does not light up a clicked button.
  const rings = (modality: Modality) => { document.documentElement.dataset.input = modality; };
  let navigating = false;
  rings("pointer");
  document.addEventListener("pointerdown", () => { last = "pointer"; navigating = false; rings("pointer"); }, true);
  document.addEventListener("keydown", event => {
    last = "keyboard";
    const key = (event as KeyboardEvent).key;
    navigating = NAVIGATION.has(key);
    if (key === "Tab") rings("keyboard");
  }, true);
  document.addEventListener("keyup", () => { navigating = false; }, true);
  document.addEventListener("focusin", () => { if (navigating) rings("keyboard"); }, true);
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
