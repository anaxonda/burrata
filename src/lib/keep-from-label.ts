/**
 * A menu dialog is often rendered next to its trigger, and in a settings row that is inside the row's `<label>`.
 * A click in the menu then also "clicks the label", which presses the trigger again and reopens the menu just closed.
 * Chromium does that for the backdrop and the plain parts of the menu; WebKitGTK does it for its buttons too.
 * Cancelling the click stops it. Form fields, links and labels of the menu's own keep their default action.
 */
export function keepFromLabel(dialog: HTMLElement, event: Event) {
  if (!dialog.parentElement?.closest("label")) return;
  const own = event.target instanceof Element ? event.target.closest("input, select, textarea, a[href], label, summary") : null;
  if (!own || !dialog.contains(own)) event.preventDefault();
}
