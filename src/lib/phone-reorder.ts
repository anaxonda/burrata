import { dropIndex } from "./phone-navigation";

/**
 * Drag a row by its handle to reorder (Settings > Tab bar). Attach to the handle; every row of the
 * list needs `data-reorder-row`, in order, inside one parent. The row follows the finger with a
 * transform only; on release `onMove(from, to)` reports the new place.
 */
export function dragReorder(node: HTMLElement, options: { onMove: (from: number, to: number) => void }) {
  let current = options;
  let pointer = -1, startY = 0, row: HTMLElement | null = null, rows: HTMLElement[] = [], from = 0;
  const down = (event: PointerEvent) => {
    if (pointer !== -1) return;
    row = node.closest<HTMLElement>("[data-reorder-row]");
    if (!row?.parentElement) return;
    rows = [...row.parentElement.querySelectorAll<HTMLElement>(":scope > [data-reorder-row]")];
    from = rows.indexOf(row);
    pointer = event.pointerId; startY = event.clientY;
    try { node.setPointerCapture(pointer); } catch { /* synthetic pointers */ }
    row.dataset.dragging = "true";
  };
  const move = (event: PointerEvent) => {
    if (event.pointerId !== pointer || !row) return;
    row.style.transform = `translateY(${event.clientY - startY}px)`;
  };
  const finish = (event: PointerEvent, commit: boolean) => {
    if (event.pointerId !== pointer || !row) return;
    if (commit) {
      const centres = rows.map(item => { const box = item.getBoundingClientRect(); return box.top + box.height / 2; });
      // Rows other than the dragged one keep their place while it moves, so compare against their own centres.
      const others = centres.filter((_, index) => index !== from);
      const target = Math.min(dropIndex(others, event.clientY), rows.length - 1);
      if (target !== from) current.onMove(from, target);
    }
    row.style.removeProperty("transform");
    delete row.dataset.dragging;
    row = null; pointer = -1;
  };
  const up = (event: PointerEvent) => finish(event, true);
  const cancel = (event: PointerEvent) => finish(event, false);
  node.addEventListener("pointerdown", down);
  node.addEventListener("pointermove", move);
  node.addEventListener("pointerup", up);
  node.addEventListener("pointercancel", cancel);
  return {
    update(next: { onMove: (from: number, to: number) => void }) { current = next; },
    destroy() {
      node.removeEventListener("pointerdown", down); node.removeEventListener("pointermove", move);
      node.removeEventListener("pointerup", up); node.removeEventListener("pointercancel", cancel);
    },
  };
}
