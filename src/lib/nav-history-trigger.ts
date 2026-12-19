/** Svelte action: opens `open(x, y)` on right-click, the ContextMenu key / Shift+F10 (both fire contextmenu) and a touch long press. A long press swallows the click that follows it. */
export function navHistoryTrigger(node: HTMLElement, open: (x: number, y: number) => void) {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let fired = false;
  const cancel = () => { if (timer) clearTimeout(timer); timer = undefined; };
  const context = (event: MouseEvent) => {
    event.preventDefault();
    const rect = node.getBoundingClientRect();
    const keyboard = event.clientX === 0 && event.clientY === 0;
    open(keyboard ? rect.left : event.clientX, keyboard ? rect.bottom + 4 : event.clientY);
  };
  const down = (event: PointerEvent) => {
    if (event.pointerType !== "touch") return;
    fired = false;
    cancel();
    timer = setTimeout(() => { fired = true; const rect = node.getBoundingClientRect(); open(rect.left, rect.bottom + 4); }, 500);
  };
  const click = (event: MouseEvent) => { if (fired) { fired = false; event.preventDefault(); event.stopImmediatePropagation(); } };
  node.addEventListener("contextmenu", context);
  node.addEventListener("pointerdown", down);
  node.addEventListener("pointerup", cancel);
  node.addEventListener("pointercancel", cancel);
  node.addEventListener("pointermove", cancel);
  node.addEventListener("click", click, true);
  return { destroy() { cancel(); node.removeEventListener("contextmenu", context); node.removeEventListener("pointerdown", down); node.removeEventListener("pointerup", cancel); node.removeEventListener("pointercancel", cancel); node.removeEventListener("pointermove", cancel); node.removeEventListener("click", click, true); } };
}
