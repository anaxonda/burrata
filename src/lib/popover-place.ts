// Where a floating menu goes: below its trigger, else above it, never over it, and no taller than the free space.

export interface PlaceAnchor { top: number; bottom: number; right: number }

export function placePopover(anchor: PlaceAnchor, panel: { width: number; height: number }, view: { width: number; bottom: number }, gap = 8, max = 512) {
  const below = view.bottom - anchor.bottom - 2 * gap, above = anchor.top - 2 * gap;
  const wanted = Math.min(panel.height, max);
  const under = below >= wanted || (above < wanted && below >= above);
  const maxHeight = Math.max(0, Math.min(max, under ? below : above));
  const height = Math.min(panel.height, maxHeight);
  return {
    top: under ? anchor.bottom + gap : anchor.top - gap - height,
    left: Math.max(gap, Math.min(anchor.right - panel.width, view.width - gap - panel.width)),
    maxHeight,
  };
}

/** The lowest point a menu may reach: its dialog's edge (while that leaves usable room), else the player bar, else the window. */
export function popoverBottom(trigger: Element): number {
  const start = trigger.getBoundingClientRect().bottom;
  const dialog = trigger.closest("dialog");
  if (dialog) {
    const edge = dialog.getBoundingClientRect().bottom;
    return edge - start >= 240 ? Math.min(edge, window.innerHeight) : window.innerHeight;
  }
  const player = document.querySelector(".app-shell > footer")?.getBoundingClientRect();
  return player && player.height > 0 && player.top > start ? player.top : window.innerHeight;
}
