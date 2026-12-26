import { pushLayer } from "./back-stack";
import { closeWhenHidden, openModal } from "./modal-stack";
import { restoreFocusTo } from "./restore-focus";

type Options = { onCancel: () => void; /** Close when the backdrop is clicked (menu-like dialogs; not for forms with unsaved input). */ outside?: boolean; /** Phone sheets: focus the sheet, not its first field, so no keyboard opens by itself. */ noAutofocus?: boolean };

export function modalDialog(node: HTMLDialogElement, options: (() => void) | Options) {
  const onCancelRequest = typeof options === "function" ? options : options.onCancel;
  const noAutofocus = typeof options === "function" ? false : Boolean(options.noAutofocus);
  const restoreFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  const onCancel = (event: Event) => {
    event.preventDefault();
    onCancelRequest();
  };
  const outside = typeof options === "function" ? false : Boolean(options.outside);
  const onBackdrop = (event: MouseEvent) => {
    if (!outside || event.target !== node) return;
    const box = node.getBoundingClientRect();
    if (event.clientX < box.left || event.clientX > box.right || event.clientY < box.top || event.clientY > box.bottom) onCancelRequest();
  };
  node.addEventListener("cancel", onCancel);
  node.addEventListener("click", onBackdrop);
  const releaseBack = pushLayer(onCancelRequest);
  openModal(node);
  const releaseHidden = closeWhenHidden(node, onCancelRequest);
  if (noAutofocus) { node.tabIndex = -1; node.focus(); }
  return {
    destroy() {
      node.removeEventListener("cancel", onCancel);
      node.removeEventListener("click", onBackdrop);
      releaseBack();
      releaseHidden();
      if (node.open && typeof node.close === "function") node.close();
      restoreFocusTo(restoreFocus);
    },
  };
}
