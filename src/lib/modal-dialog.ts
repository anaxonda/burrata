import { pushLayer } from "./back-stack";
import { dismissable } from "./dismiss";
import { closeWhenHidden, openModal, openOverPage } from "./modal-stack";
import { restoreFocusTo } from "./restore-focus";

type Options = { /** May answer "kept" when the dialog stays open (unsaved input). */ onCancel: () => unknown; /** Close when the backdrop is clicked (menu-like dialogs; not for forms with unsaved input). */ outside?: boolean; /** Phone sheets: focus the sheet, not its first field, so no keyboard opens by itself. */ noAutofocus?: boolean };

export function modalDialog(node: HTMLDialogElement, options: (() => unknown) | Options) {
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
  // Back used up its history entry: a dialog that stays open needs a new one.
  const back = () => void Promise.resolve(onCancelRequest()).then(answer => {
    if (answer !== "kept" || !node.isConnected) return;
    releaseBack();
    releaseBack = pushLayer(back);
  });
  let releaseBack = pushLayer(back);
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

/** A sheet over a page that stays in reach (see `openOverPage`). It takes no focus, so that a selection keeps its handles. */
export function overPage(node: HTMLDialogElement, onCancel: () => void) {
  openOverPage(node);
  const dismiss = dismissable(node, { onDismiss: onCancel });
  const releaseHidden = closeWhenHidden(node, onCancel);
  return { destroy() { releaseHidden(); dismiss.destroy(); } };
}
