/** Mouse side buttons: 3 = Back, 4 = Forward. Back closes the top sheet or dialog first; Forward is ignored while one is open. */
export function handleSideButton(
  event: Pick<MouseEvent, "button" | "type" | "preventDefault">,
  actions: { closeLayer: () => boolean; back: () => void; forward: () => void; layerOpen: () => boolean },
): void {
  if (event.button !== 3 && event.button !== 4) return;
  event.preventDefault(); // the browser would otherwise navigate on its own
  if (event.type !== "mouseup") return;
  if (event.button === 3) { if (!actions.closeLayer()) actions.back(); }
  else if (!actions.layerOpen()) actions.forward();
}
