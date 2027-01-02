import { modalDialog } from "./modal-dialog";
import { isPhone } from "./phone.svelte";

/** How far a finger pulls a sheet down before it closes, as in `PhoneSheet`. */
const CLOSE_AFTER = 64;
type Options = Exclude<Parameters<typeof modalDialog>[1], () => unknown>;

/**
 * A modal dialog that is the shared bottom sheet on a phone: same close rules as `modalDialog` (Escape, Android Back),
 * plus a pull down on its title row. A close that keeps the dialog (unsaved input) lets it slide back.
 */
export function sheetDialog(node: HTMLDialogElement, options: (() => unknown) | Options) {
  const close = typeof options === "function" ? options : options.onCancel;
  const modal = modalDialog(node, options);
  if (!isPhone()) return modal;
  node.classList.add("pull-sheet");
  let pointer = -1, from = 0;
  const title = (target: EventTarget | null) => target instanceof Element && !target.closest("button, input, select, textarea, a")
    && Boolean(target.closest("header, h2"));
  const move = (by: number) => { node.style.translate = by > 0 ? `0 ${by}px` : ""; };
  const down = (event: PointerEvent) => {
    if (pointer !== -1 || event.pointerType !== "touch" || !title(event.target)) return;
    pointer = event.pointerId;
    from = event.clientY;
    (event.target as Element).setPointerCapture?.(pointer);
  };
  const drag = (event: PointerEvent) => { if (event.pointerId === pointer) move(event.clientY - from); };
  const end = (event: PointerEvent) => {
    if (event.pointerId !== pointer) return;
    pointer = -1;
    move(0);
    if (event.type === "pointerup" && event.clientY - from >= CLOSE_AFTER) close();
  };
  node.addEventListener("pointerdown", down);
  node.addEventListener("pointermove", drag);
  node.addEventListener("pointerup", end);
  node.addEventListener("pointercancel", end);
  return {
    destroy() {
      node.removeEventListener("pointerdown", down);
      node.removeEventListener("pointermove", drag);
      node.removeEventListener("pointerup", end);
      node.removeEventListener("pointercancel", end);
      modal.destroy();
    },
  };
}
