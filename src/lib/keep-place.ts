import { tick } from "svelte";
import { getScrollTop, setScrollTop, viewportTopOf } from "./page-scroll";

/** How far the row at `first` (or the nearest one after it that is still there) moved in the new list. */
export function movedRows(before: string[], after: string[], first: number): number {
  if (before[first] === after[first]) return 0;
  const places = new Map(after.map((key, index) => [key, index]));
  for (let index = first; index < before.length; index++) {
    const now = places.get(before[index]!);
    if (now !== undefined) return now - index;
  }
  return 0;
}

/**
 * Change a long list without moving what is on screen: rows added or removed above the first visible one
 * move the scroll position along. A list at its top stays there, so new rows are seen.
 * `base` is the list position of the first rendered row (virtual lists).
 */
export async function keepPlace(scroller: HTMLElement | undefined, base: () => number, keys: () => string[], change: () => void): Promise<void> {
  const top = scroller ? viewportTopOf(scroller) : 0;
  const row = scroller && [...scroller.querySelectorAll<HTMLElement>("li[data-track-index]")]
    .find(item => item.getBoundingClientRect().bottom > top + 1);
  const first = row ? base() + Number(row.dataset.trackIndex) : 0;
  if (!scroller || !row || first <= 0) { change(); return; }
  const height = row.getBoundingClientRect().height, offset = getScrollTop(scroller), before = keys();
  change();
  await tick();
  const moved = movedRows(before, keys(), first);
  if (moved) setScrollTop(scroller, Math.max(0, offset + moved * height));
}
