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
  const { height, top: place } = row.getBoundingClientRect(), offset = getScrollTop(scroller), before = keys();
  change();
  await tick();
  const moved = movedRows(before, keys(), first);
  if (moved) setScrollTop(scroller, Math.max(0, offset + moved * height));
  if (keys()[first + moved] !== before[first]) return;
  void holdRow(scroller, () => scroller.querySelector(`li[data-track-index="${first + moved - base()}"]`), place);
}

/**
 * Rows can differ in height, and change it once their file details are read. Keep the row where it was
 * for a moment, unless someone scrolls meanwhile.
 */
async function holdRow(scroller: HTMLElement, row: () => Element | null, place: number): Promise<void> {
  let at = getScrollTop(scroller);
  for (const until = performance.now() + 1_000; performance.now() < until;) {
    await new Promise(resolve => setTimeout(resolve, 16));
    if (!scroller.isConnected || Math.abs(getScrollTop(scroller) - at) > 1) return;
    const off = (row()?.getBoundingClientRect().top ?? place) - place;
    if (Math.abs(off) < 1) continue;
    setScrollTop(scroller, Math.max(0, at + off));
    at = getScrollTop(scroller);
  }
}
