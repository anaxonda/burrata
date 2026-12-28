/** The open modal dialogs in the order they were opened (their order in the browser's top layer). */
let opened: HTMLDialogElement[] = [];

/** Every modal dialog of the app opens here, so that `topModal` knows which one is on top. */
export function openModal(node: HTMLDialogElement): void {
  if (typeof node.showModal === "function") node.showModal();
  else node.setAttribute("open", "");
  opened = [...opened.filter(other => other !== node), node];
}

/** Opens on top like a modal dialog, but the page stays in reach: text that is selected there can still be extended. */
export function openOverPage(node: HTMLDialogElement): void {
  if (typeof node.showPopover !== "function") { openModal(node); return; }
  node.popover = "manual";
  node.showPopover();
  node.setAttribute("open", "");
}

/**
 * The modal dialog on top, whether or not it holds the focus: a sheet opened without focusing a field leaves the focus on
 * <body>, and everything behind the dialog is out of reach all the same. Keys belong to it, not to the page.
 */
export function topModal(): HTMLDialogElement | null {
  opened = opened.filter(node => node.isConnected && node.hasAttribute("open"));
  return opened[opened.length - 1] ?? null;
}

/**
 * A modal dialog whose surroundings are hidden (Now Playing closes under its own menu) stays modal but cannot be seen, and
 * the page ignores every click. Closes it when it was on screen and no longer is.
 */
export function closeWhenHidden(node: HTMLDialogElement, close: () => void): () => void {
  if (typeof ResizeObserver !== "function") return () => {};
  let seen = false;
  const observer = new ResizeObserver(() => {
    const shown = node.getClientRects().length > 0;
    if (seen && !shown && node.isConnected && node.hasAttribute("open")) close();
    seen ||= shown;
  });
  observer.observe(node);
  return () => observer.disconnect();
}
