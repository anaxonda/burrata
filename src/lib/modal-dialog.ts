type Options = { onCancel: () => void; /** Phone sheets: focus the sheet, not its first field, so no keyboard opens by itself. */ noAutofocus?: boolean };

export function modalDialog(node: HTMLDialogElement, options: (() => void) | Options) {
  const onCancelRequest = typeof options === "function" ? options : options.onCancel;
  const noAutofocus = typeof options === "function" ? false : Boolean(options.noAutofocus);
  const restoreFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  const onCancel = (event: Event) => {
    event.preventDefault();
    onCancelRequest();
  };
  node.addEventListener("cancel", onCancel);
  if (typeof node.showModal === "function") node.showModal();
  else node.setAttribute("open", "");
  if (noAutofocus) { node.tabIndex = -1; node.focus(); }
  return {
    destroy() {
      node.removeEventListener("cancel", onCancel);
      if (node.open && typeof node.close === "function") node.close();
      if (restoreFocus?.isConnected) restoreFocus.focus();
    },
  };
}
