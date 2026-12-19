/**
 * View options for every album/artist grid (Library, artist discography, search): card size and "Detailed cards".
 * Stored beside the list/grid choice. UI hook for the Sort & filter panel:
 *   import { gridCardPrefs } from "./lib/grid-card-prefs.svelte";
 *   gridCardPrefs.size = "small" | "medium" | "large";   gridCardPrefs.detailed = true | false;
 * Grids read `gridCardPrefs.minWidth` (px) for their column minimum; cards read `gridCardPrefs.detailed`.
 */
export type GridCardSize = "small" | "medium" | "large";
const SIZE_KEY = "burrata.grid-card-size.v1";
const DETAILED_KEY = "burrata.grid-card-detailed.v1";
const MIN_WIDTH: Record<GridCardSize, number> = { small: 140, medium: 190, large: 250 };

function read(key: string): string | null { try { return globalThis.localStorage?.getItem(key) ?? null; } catch { return null; } }
function write(key: string, value: string) { try { globalThis.localStorage?.setItem(key, value); } catch { /* optional preference */ } }

class GridCardPrefs {
  #size = $state<GridCardSize>((() => { const v = read(SIZE_KEY); return v === "small" || v === "large" ? v : "medium"; })());
  #detailed = $state(read(DETAILED_KEY) === "1");
  get size(): GridCardSize { return this.#size; }
  set size(value: GridCardSize) { this.#size = value; write(SIZE_KEY, value); }
  get detailed(): boolean { return this.#detailed; }
  set detailed(value: boolean) { this.#detailed = value; write(DETAILED_KEY, value ? "1" : "0"); }
  /** Column minimum in px for the current size. */
  get minWidth(): number { return MIN_WIDTH[this.#size]; }
}
export const gridCardPrefs = new GridCardPrefs();
