/**
 * Canvas plumbing shared by the playback bar and the full-screen beat grid: a cached strip of tiles for the scrolling window, a redraw gate for the
 * whole-track canvases, and CSS colour lookups (canvas cannot use var()). Everything draws only when its inputs change, never per frame.
 */
import { drawTile, tileSignature, TILE_SECONDS, type TileRequest } from "./beat-strip-render";
import type { WaveformSnapshot } from "./waveform-data";

export interface TileStripFrame {
  /** Element the tile canvases are appended to (the scrolling track). */
  host: HTMLElement;
  /** Effective playback position (s) at the centre of the window. */
  centreSec: number; windowSec: number; pps: number; height: number;
  /** Changes whenever the look of a tile changes (scale, colours, grid ...); a changed key redraws every cached tile. */
  key: string;
  waveform: WaveformSnapshot | null;
  request: (startSec: number) => Omit<TileRequest, "startSec" | "pps" | "height" | "waveform">;
  nowMs: number;
}
/** The tiles of the scrolling window: created when they come into reach, redrawn only when their key or the observed bins under them change, dropped when far away. */
export function createTileStrip() {
  const tiles = new Map<number, { canvas: HTMLCanvasElement; sig: string; key: string }>();
  let lastCheck = 0;
  return {
    get size() { return tiles.size; },
    clear() { for (const t of tiles.values()) t.canvas.remove(); tiles.clear(); },
    ensure(f: TileStripFrame): void {
      if (f.pps <= 0 || f.height <= 0) return;
      const lo = Math.floor((f.centreSec - f.windowSec / 2 - 1) / TILE_SECONDS), hi = Math.floor((f.centreSec + f.windowSec / 2 + 1) / TILE_SECONDS);
      const recheck = f.nowMs - lastCheck > 600; if (recheck) lastCheck = f.nowMs;
      for (let i = Math.max(0, lo); i <= hi; i++) {
        let t = tiles.get(i);
        if (!t) {
          const canvas = document.createElement("canvas");
          canvas.style.position = "absolute"; canvas.style.top = "0";
          f.host.appendChild(canvas); t = { canvas, sig: "", key: "" }; tiles.set(i, t);
        }
        const sig = recheck || !t.sig || t.key !== f.key ? tileSignature(f.waveform, i * TILE_SECONDS) : t.sig;
        if (t.key !== f.key || t.sig !== sig) {
          t.canvas.style.left = `${i * TILE_SECONDS * f.pps}px`;
          drawTile(t.canvas, { ...f.request(i * TILE_SECONDS), startSec: i * TILE_SECONDS, pps: f.pps, height: f.height, waveform: f.waveform });
          t.sig = sig; t.key = f.key;
        }
      }
      for (const [i, t] of tiles) if (i < lo - 1 || i > hi + 1) { t.canvas.remove(); tiles.delete(i); }
    },
  };
}

/** True the first time it sees a key (and optional data reference), and again only when either changes: wrap a whole-track canvas draw in it. `reset()` forces the next draw. */
export function createRedrawGate() {
  let last: string | null = null, lastRef: unknown;
  return { changed(key: string, ref?: unknown): boolean { if (key === last && ref === lastRef) return false; last = key; lastRef = ref; return true; }, reset() { last = null; lastRef = undefined; } };
}

/** Resolved CSS custom properties of an element, with fallbacks (the canvas draws real colours, not var()). */
export function readCssColors<T extends Record<string, string>>(el: Element, spec: T): { [K in keyof T]: string } {
  const cs = getComputedStyle(el);
  const out = {} as { [K in keyof T]: string };
  for (const k of Object.keys(spec) as (keyof T)[]) {
    const [name, fallback] = (spec[k] as string).split("|");
    out[k] = cs.getPropertyValue(name!).trim() || fallback || "currentColor";
  }
  return out;
}

/** Calls `onChange` when something that can alter resolved CSS colours changes: theme class or inline style on the root, the app shell or the player footer, or the OS scheme. */
export function watchThemeColors(onChange: () => void): () => void {
  if (typeof document === "undefined") return () => {};
  const targets = [document.documentElement, document.querySelector(".app-shell"), document.querySelector("footer.player")].filter(Boolean) as Element[];
  const mo = typeof MutationObserver !== "undefined" ? new MutationObserver(onChange) : null;
  for (const t of targets) mo?.observe(t, { attributes: true, attributeFilter: ["class", "style", "data-theme"] });
  const mq = typeof matchMedia !== "undefined" ? matchMedia("(prefers-color-scheme: dark)") : null;
  mq?.addEventListener?.("change", onChange);
  return () => { mo?.disconnect(); mq?.removeEventListener?.("change", onChange); };
}
