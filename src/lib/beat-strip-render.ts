/**
 * Grid strip drawing. A tile is a few seconds of waveform plus beat and bar lines, drawn ONCE to a canvas at devicePixelRatio;
 * the strip then only translates the tiles (compositor), nothing is redrawn per frame.
 */
import type { WaveformSnapshot } from "./waveform-data";
import { gridBeatPosition, gridBeatTimeMs, gridDownbeatBeat, type BeatGrid } from "./beat-source";

export const TILE_SECONDS = 12;

export interface StripColors { accent: string; tint: string; line: string; barLine: string }
export interface TileRequest {
  startSec: number; pps: number; height: number; dpr: number;
  variant: "a" | "b" | "c";
  colors: StripColors;
  waveform: WaveformSnapshot | null; gain: number;
  grid: BeatGrid | null; cum: number[];
}

const usable = (b: WaveformSnapshot["bins"][number]) => Boolean(b && Number.isFinite(b.min) && Number.isFinite(b.max));

/** Display gain for quiet files: a bounded multiplier so the loudest bin reaches ~90 % of the height. */
export function waveformGain(w: WaveformSnapshot | null): number {
  if (!w) return 1;
  let peak = 0;
  for (const b of w.bins) if (b && usable(b)) peak = Math.max(peak, Math.abs(b.min), Math.abs(b.max));
  return peak > 0.02 ? Math.max(1, Math.min(4, 0.92 / peak)) : 1;
}

/** Peak amplitude 0..1 at time tSec, interpolated between bin centres; null where nothing was observed. */
export function amplitudeAt(w: WaveformSnapshot, tSec: number): number | null {
  const n = w.bins.length;
  if (!n || !(w.durationSeconds > 0) || tSec < 0 || tSec > w.durationSeconds) return null;
  const x = tSec / w.durationSeconds * n - 0.5;
  const i0 = Math.max(0, Math.min(n - 1, Math.floor(x))), i1 = Math.min(n - 1, i0 + 1), f = Math.max(0, Math.min(1, x - i0));
  const a = w.bins[i0], b = w.bins[i1];
  const va = a && usable(a) ? Math.max(Math.abs(a.min), Math.abs(a.max)) : null;
  const vb = b && usable(b) ? Math.max(Math.abs(b.min), Math.abs(b.max)) : null;
  if (va == null && vb == null) return null;
  if (va == null) return vb! * f;
  if (vb == null) return va * (1 - f);
  return va + (vb - va) * f;
}

/** Cheap fingerprint of the observed bins in a tile so a growing observed waveform only redraws tiles that changed. */
export function tileSignature(w: WaveformSnapshot | null, startSec: number): string {
  if (!w || !w.bins.length) return "none";
  const per = w.durationSeconds / w.bins.length;
  const from = Math.max(0, Math.floor(startSec / per)), to = Math.min(w.bins.length, Math.ceil((startSec + TILE_SECONDS) / per));
  let seen = 0;
  for (let i = from; i < to; i++) if (usable(w.bins[i])) seen++;
  return `${seen}/${Math.max(0, to - from)}`;
}

export function drawTile(canvas: HTMLCanvasElement, r: TileRequest): void {
  const w = Math.ceil(TILE_SECONDS * r.pps), h = r.height;
  canvas.width = Math.ceil(w * r.dpr); canvas.height = Math.ceil(h * r.dpr);
  canvas.style.width = `${w}px`; canvas.style.height = `${h}px`;
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  ctx.setTransform(r.dpr, 0, 0, r.dpr, 0, 0);
  ctx.clearRect(0, 0, w, h);
  const mid = h / 2, usableH = h * 0.5 - 5;
  // Beat and bar lines first so the waveform sits on top of them.
  if (r.grid) {
    const g = r.grid, endSec = r.startSec + TILE_SECONDS;
    const first = Math.ceil(gridBeatPosition(g, r.startSec * 1000, r.cum) - 1e-6), last = Math.floor(gridBeatPosition(g, endSec * 1000, r.cum));
    const down = gridDownbeatBeat(g, r.cum);
    for (let n = first; n <= last; n++) {
      const x = Math.round((gridBeatTimeMs(g, n, r.cum) / 1000 - r.startSec) * r.pps * r.dpr) / r.dpr + 0.5 / r.dpr;
      const bar = ((n - down) % g.beatsPerBar + g.beatsPerBar) % g.beatsPerBar === 0;
      ctx.beginPath();
      if (r.variant === "b") { // Teenage-Engineering style ticks: short marks at top and bottom edges, taller on the bar
        const t = bar ? 9 : 4;
        ctx.moveTo(x, 1); ctx.lineTo(x, 1 + t); ctx.moveTo(x, h - 1); ctx.lineTo(x, h - 1 - t);
      } else {
        const inset = bar ? 3 : 8;
        ctx.moveTo(x, inset); ctx.lineTo(x, h - inset);
      }
      ctx.strokeStyle = bar ? r.colors.barLine : r.colors.line;
      ctx.lineWidth = bar ? 1.4 : 1;
      ctx.lineCap = "round";
      ctx.stroke();
    }
  }
  const wf = r.waveform;
  const amp = (px: number) => {
    const a = wf ? amplitudeAt(wf, r.startSec + px / r.pps) : null;
    return a == null ? 0 : Math.min(1, a * r.gain);
  };
  const grad = ctx.createLinearGradient(0, mid - usableH, 0, mid + usableH);
  if (r.variant === "c") {
    grad.addColorStop(0, withAlpha(r.colors.tint, 0.28)); grad.addColorStop(0.5, withAlpha(r.colors.accent, 0.95)); grad.addColorStop(1, withAlpha(r.colors.tint, 0.28));
    const step = 2, pts: number[] = [];
    for (let x = 0; x <= w + step; x += step) pts.push(Math.max(0.6, amp(x) ** 0.85 * usableH));
    ctx.beginPath(); ctx.moveTo(0, mid);
    pts.forEach((a, i) => ctx.lineTo(i * step, mid - a));
    for (let i = pts.length - 1; i >= 0; i--) ctx.lineTo(i * step, mid + pts[i]!);
    ctx.closePath(); ctx.fillStyle = grad; ctx.fill();
    ctx.beginPath(); pts.forEach((a, i) => (i ? ctx.lineTo(i * step, mid - a) : ctx.moveTo(0, mid - a)));
    ctx.strokeStyle = withAlpha(r.colors.accent, 0.9); ctx.lineWidth = 1; ctx.lineJoin = "round"; ctx.stroke();
    return;
  }
  const pitch = r.variant === "b" ? 2.2 : 3.8, width = r.variant === "b" ? 1.1 : 2.3;
  grad.addColorStop(0, r.colors.tint); grad.addColorStop(0.5, r.colors.accent); grad.addColorStop(1, r.colors.tint);
  ctx.strokeStyle = grad; ctx.lineWidth = width; ctx.lineCap = "round";
  ctx.beginPath();
  for (let x = pitch / 2; x < w; x += pitch) {
    const a = amp(x);
    const half = Math.max(0.8, a ** 0.85 * usableH);
    ctx.moveTo(x, mid - half); ctx.lineTo(x, mid + half);
  }
  ctx.stroke();
}

/** "#rrggbb" + alpha as rgba(). */
export function withAlpha(hex: string, alpha: number): string {
  const n = Number.parseInt(hex.slice(1), 16);
  return `rgba(${(n >> 16) & 255}, ${(n >> 8) & 255}, ${n & 255}, ${alpha})`;
}
