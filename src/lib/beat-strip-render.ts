/**
 * Grid strip drawing. A tile is a few seconds of waveform plus beat and bar lines, drawn ONCE to a canvas at devicePixelRatio;
 * the strip then only translates the tiles (compositor), nothing is redrawn per frame.
 */
import type { WaveformSnapshot } from "./waveform-data";
import { gridBeatPosition, gridBeatTimeMs, gridDownbeatBeat, levelBetween, type BeatGrid, type BeatLevels } from "./beat-source";

export const TILE_SECONDS = 12;

export interface StripColors { accent: string; tint: string; line: string; barLine: string }
export interface TileRequest {
  startSec: number; pps: number; height: number; dpr: number;
  variant: "a" | "b" | "c";
  colors: StripColors;
  waveform: WaveformSnapshot | null; gain: number;
  /** Fine levels of this song; drawn instead of `waveform`, whose bins are longer than a drum hit. */
  levels?: BeatLevels | null;
  grid: BeatGrid | null; cum: number[];
  /** Soft outline for lines drawn straight over the artwork ("dark": under light ink, "light": under dark ink). */
  halo?: TileHalo;
}

export type TileHalo = "dark" | "light";
/** Room around a tile for the halo, so neighbouring tiles join without a seam and the glow is not cut off (CSS px). */
export const HALO_PAD = 16;
/** Two stacked shadows, as `drop-shadow(0 0 2px …) drop-shadow(0 0 8px …)` drew them: [standard deviation in CSS px, colour]. */
const HALOS: Record<TileHalo, [number, string][]> = {
  dark: [[2, "rgba(0,0,0,.6)"], [8, "rgba(0,0,0,.35)"]],
  light: [[2, "rgba(255,255,255,.75)"], [7, "rgba(255,255,255,.4)"]],
};

const usable = (b: WaveformSnapshot["bins"][number]) => Boolean(b && Number.isFinite(b.min) && Number.isFinite(b.max));

function level(bin: NonNullable<WaveformSnapshot["bins"][number]>): number {
  const rms = bin.rms;
  return rms !== undefined && Number.isFinite(rms) && rms >= 0 && rms <= 1
    ? rms : Math.max(Math.abs(bin.min), Math.abs(bin.max));
}

// The upper tail is the reference, so a single transient cannot set the scale.
// While a song is still being analysed the gain moves in coarse steps (x1.4), so quiet
// songs are readable at once and the display does not rescale on each playback poll.
function levelGain(w: WaveformSnapshot): number | null {
  const levels: number[] = [];
  for (const bin of w.bins) if (bin && bin.rms !== undefined && usable(bin)) levels.push(level(bin));
  if (!levels.length) return null;
  levels.sort((a, b) => a - b);
  const reference = levels[Math.floor(levels.length * 0.98)] || levels[levels.length - 1];
  if (!reference) return 1;
  const gain = Math.min(32, 0.88 / reference);
  return w.complete ? gain : 2 ** (Math.floor(Math.log2(gain) * 2) / 2);
}

export function waveformGain(w: WaveformSnapshot | null): number {
  if (!w) return 1;
  const gain = levelGain(w);
  if (gain !== null) return gain;
  let peak = 0;
  for (const b of w.bins) if (b && usable(b)) peak = Math.max(peak, level(b));
  return peak > 0.02 ? Math.max(1, Math.min(4, 0.92 / peak)) : 1;
}

/** Level 0..1 at time tSec, interpolated between bin centres; null where nothing was observed. */
export function amplitudeAt(w: WaveformSnapshot, tSec: number): number | null {
  const n = w.bins.length;
  if (!n || !(w.durationSeconds > 0) || tSec < 0 || tSec > w.durationSeconds) return null;
  const x = tSec / w.durationSeconds * n - 0.5;
  const i0 = Math.max(0, Math.min(n - 1, Math.floor(x))), i1 = Math.min(n - 1, i0 + 1), f = Math.max(0, Math.min(1, x - i0));
  const a = w.bins[i0], b = w.bins[i1];
  const va = a && usable(a) ? level(a) : null;
  const vb = b && usable(b) ? level(b) : null;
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
  // Coverage plus a hash of the quantised amplitudes, so a better analysis with identical coverage still redraws.
  let seen = 0, hash = 2166136261;
  for (let i = from; i < to; i++) {
    const bin = w.bins[i];
    if (!bin || !usable(bin)) continue;
    seen++;
    hash = Math.imul(hash ^ Math.round(bin.min * 1000), 16777619);
    hash = Math.imul(hash ^ Math.round((bin.rms ?? -1) * 10000), 16777619);
    hash = Math.imul(hash ^ Math.round(bin.max * 1000), 16777619);
  }
  return `${seen}/${Math.max(0, to - from)}/${(hash >>> 0).toString(36)}`;
}

export function drawTile(canvas: HTMLCanvasElement, r: TileRequest): void {
  const w = Math.ceil(TILE_SECONDS * r.pps), h = r.height, pad = r.halo ? HALO_PAD : 0;
  canvas.width = Math.ceil(w * r.dpr); canvas.height = Math.ceil((h + 2 * pad) * r.dpr);
  canvas.style.width = `${w}px`; canvas.style.height = `${h + 2 * pad}px`; canvas.style.top = `${-pad}px`;
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  if (!r.halo) { ctx.setTransform(r.dpr, 0, 0, r.dpr, 0, 0); ctx.clearRect(0, 0, w, h); paintTile(ctx, r, w, 0); return; }
  // The halo is part of the bitmap: a CSS filter on the moving strip would run again on every frame.
  // The tile is painted with its neighbours' edges included, shadowed, and the canvas keeps only its own width.
  const layer = () => { const c = document.createElement("canvas"); c.width = Math.ceil((w + 2 * pad) * r.dpr); c.height = canvas.height; return c; };
  let image = layer();
  const base = image.getContext("2d");
  if (!base) return;
  base.setTransform(r.dpr, 0, 0, r.dpr, pad * r.dpr, pad * r.dpr);
  paintTile(base, r, w, pad);
  HALOS[r.halo].forEach(([sigma, color], i, all) => {
    const last = i === all.length - 1, target = last ? canvas : layer(), out = last ? ctx : target.getContext("2d");
    if (!out) return;
    out.setTransform(1, 0, 0, 1, 0, 0); out.clearRect(0, 0, target.width, target.height);
    out.shadowColor = color; out.shadowBlur = 2 * sigma * r.dpr;
    out.drawImage(image, last ? -pad * r.dpr : 0, 0);
    out.shadowColor = "transparent"; out.shadowBlur = 0;
    image = target;
  });
}

/** Lines and waveform of one tile in CSS px, x = 0 at the tile's start; `pad` also paints that far beyond both edges. */
function paintTile(ctx: CanvasRenderingContext2D, r: TileRequest, w: number, pad: number): void {
  const h = r.height;
  const mid = h / 2, usableH = h * 0.5 - 5;
  // Beat and bar lines first so the waveform sits on top of them.
  if (r.grid) {
    const g = r.grid, endSec = r.startSec + TILE_SECONDS;
    const padSec = pad / r.pps;
    const first = Math.ceil(gridBeatPosition(g, (r.startSec - padSec) * 1000, r.cum) - 1e-6), last = Math.floor(gridBeatPosition(g, (endSec + padSec) * 1000, r.cum));
    const down = gridDownbeatBeat(g, r.cum);
    for (let n = first; n <= last; n++) {
      if (g.bounded && (n < 0 || n >= g.beatCount)) continue;
      const x = Math.round((gridBeatTimeMs(g, n, r.cum) / 1000 - r.startSec) * r.pps * r.dpr) / r.dpr + 0.5 / r.dpr;
      const rel = n - down, bar = (rel % g.beatsPerBar + g.beatsPerBar) % g.beatsPerBar === 0;
      const phrase = bar && (((rel / g.beatsPerBar) % 8) + 8) % 8 === 0;
      ctx.beginPath();
      if (r.variant === "b") { // Teenage-Engineering style ticks: short marks at top and bottom edges, taller on the bar
        const t = bar ? 9 : 4;
        ctx.moveTo(x, 1); ctx.lineTo(x, 1 + t); ctx.moveTo(x, h - 1); ctx.lineTo(x, h - 1 - t);
      } else {
        const inset = phrase ? 1 : bar ? 4 : 11;
        ctx.moveTo(x, inset); ctx.lineTo(x, h - inset);
      }
      ctx.strokeStyle = phrase ? r.colors.accent : bar ? r.colors.barLine : r.colors.line;
      ctx.lineWidth = phrase ? 1.6 : bar ? 1.3 : 1;
      ctx.lineCap = "round";
      ctx.stroke();
    }
  }
  const wf = r.waveform, fine = r.levels;
  // A narrow window needs thinner bars: a wide one would span two hits.
  const thin = Boolean(fine) && r.pps < 60;
  const pitch = r.variant === "b" ? 2.2 : r.variant === "c" ? 2 : thin ? 2.4 : 3.8;
  const amp = (px: number) => {
    // The strongest hit under a bar, so none falls between two bars.
    if (fine) return levelBetween(fine, r.startSec + (px - pitch / 2) / r.pps, r.startSec + (px + pitch / 2) / r.pps - 1e-6) ?? 0;
    const a = wf ? amplitudeAt(wf, r.startSec + px / r.pps) : null;
    return a == null ? 0 : Math.min(1, a * r.gain);
  };
  const grad = ctx.createLinearGradient(0, mid - usableH, 0, mid + usableH);
  if (r.variant === "c") {
    grad.addColorStop(0, withAlpha(r.colors.tint, 0.28)); grad.addColorStop(0.5, withAlpha(r.colors.accent, 0.95)); grad.addColorStop(1, withAlpha(r.colors.tint, 0.28));
    const step = pitch, pts: number[] = [];
    const from = -Math.ceil(pad / step) * step;
    for (let x = from; x <= w + pad + step; x += step) pts.push(Math.max(0.6, amp(x) ** 0.85 * usableH));
    ctx.beginPath(); ctx.moveTo(from, mid);
    pts.forEach((a, i) => ctx.lineTo(from + i * step, mid - a));
    for (let i = pts.length - 1; i >= 0; i--) ctx.lineTo(from + i * step, mid + pts[i]!);
    ctx.closePath(); ctx.fillStyle = grad; ctx.fill();
    ctx.beginPath(); pts.forEach((a, i) => (i ? ctx.lineTo(from + i * step, mid - a) : ctx.moveTo(from, mid - a)));
    ctx.strokeStyle = withAlpha(r.colors.accent, 0.9); ctx.lineWidth = 1; ctx.lineJoin = "round"; ctx.stroke();
    return;
  }
  const width = r.variant === "b" ? 1.1 : thin ? 1.4 : 2.3;
  grad.addColorStop(0, r.colors.tint); grad.addColorStop(0.5, r.colors.accent); grad.addColorStop(1, r.colors.tint);
  ctx.strokeStyle = grad; ctx.lineWidth = width; ctx.lineCap = "round";
  ctx.beginPath();
  for (let x = pitch / 2 - Math.ceil(pad / pitch) * pitch; x < w + pad; x += pitch) {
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

export interface WholeRequest {
  width: number; height: number; dpr: number; waveform: WaveformSnapshot | null; gain: number; duration: number; color: string;
  /** Bar or phrase lines (s); empty or omitted when beat lines are off (the playback bar's default). */
  lines?: number[]; lineColor?: string; phraseKind?: "bar" | "phrase8" | "phrase16" | "none";
  /** "peaks": a symmetric peak bar every 2 px (beat grid). "minmax": one bar per analysis bin from its min to its max, quiet files scaled up,
   *  unobserved stretches as a dotted rail (playback bar). */
  style?: "peaks" | "minmax";
  /** minmax only: outline of the bars, the centre line and the unknown rail. */
  stroke?: string; centreLine?: string; rail?: string;
}

/** A waveform bin that can be drawn: finite and inside -1..1 (the playback bar is strict about it, the strip only needs finite values). */
export function isUsableBin(bin: WaveformSnapshot["bins"][number]): bin is NonNullable<WaveformSnapshot["bins"][number]> {
  return Boolean(bin && Number.isFinite(bin.min) && Number.isFinite(bin.max) && bin.min >= -1 && bin.max <= 1 && bin.min <= bin.max);
}
/** Display-only multiplier for quiet files (never changes the audio or the stored data). */
export function minmaxScale(w: WaveformSnapshot | null): number {
  if (!w) return 1;
  const gain = levelGain(w);
  if (gain !== null) return gain;
  let peak = 0;
  for (const b of w.bins) if (isUsableBin(b)) peak = Math.max(peak, Math.abs(b.min), Math.abs(b.max));
  return peak > 0 ? Math.min(14, 0.88 / peak) : 1;
}
/** What the min/max style draws, in bin and 0..100 units: one bar per observed bin and the runs of bins with no data. */
export function minmaxPlan(w: WaveformSnapshot | null): { bars: { x: number; top: number; bottom: number }[]; unknown: [number, number][] } {
  const bars: { x: number; top: number; bottom: number }[] = [], unknown: [number, number][] = [];
  if (!w) return { bars, unknown };
  const scale = minmaxScale(w), amp = (v: number) => Math.max(-1, Math.min(1, v * scale));
  let run: number | null = null;
  for (let i = 0; i <= w.bins.length; i++) {
    const bin = i < w.bins.length ? w.bins[i] : null;
    const observed = i < w.bins.length && isUsableBin(bin);
    if (!observed && run === null) run = i;
    if ((observed || i === w.bins.length) && run !== null) { if (i > run) unknown.push([run, i]); run = null; }
    if (observed) {
      const half = amp(level(bin!)) * 46;
      const a = 50 - half, b = 50 + half;
      bars.push({ x: i, top: Math.min(a, b), bottom: Math.max(a, b) });
    }
  }
  return { bars, unknown };
}

function drawMinMax(ctx: CanvasRenderingContext2D, r: WholeRequest, w: number, h: number) {
  const wf = r.waveform, n = wf?.bins.length ?? 0;
  if (!wf || !n) return;
  const plan = minmaxPlan(wf), px = w / n, v = h / 100;
  ctx.globalAlpha = 0.9; ctx.strokeStyle = r.centreLine ?? r.color; ctx.lineWidth = 1;
  ctx.beginPath(); ctx.moveTo(0, h / 2); ctx.lineTo(w, h / 2); ctx.stroke(); ctx.globalAlpha = 1;
  if (plan.unknown.length) {
    ctx.save(); ctx.strokeStyle = r.rail ?? r.color; ctx.globalAlpha = 0.58; ctx.lineWidth = 2; ctx.lineCap = "round"; ctx.setLineDash([2 * px, 2.8 * px]);
    ctx.beginPath(); for (const [a, b] of plan.unknown) { ctx.moveTo(a * px, 0.91 * h); ctx.lineTo(b * px, 0.91 * h); } ctx.stroke(); ctx.restore();
  }
  const bw = Math.max(0.5, 0.7 * px);
  ctx.fillStyle = r.color;
  for (const b of plan.bars) ctx.fillRect(b.x * px + 0.15 * px, b.top * v, bw, Math.max(1, (b.bottom - b.top)) * v);
  if (r.stroke) {
    ctx.strokeStyle = r.stroke; ctx.globalAlpha = 0.2; ctx.lineWidth = 0.28 * Math.min(px, v);
    for (const b of plan.bars) ctx.strokeRect(b.x * px + 0.15 * px, b.top * v, bw, Math.max(1, (b.bottom - b.top)) * v);
    ctx.globalAlpha = 1;
  }
}

/** The whole track at once, drawn once per size/waveform/colour. Style "peaks": peak bars every 2 px plus optional bar or phrase marks, drawn twice
 *  (dim and accent) by the beat grid for the played tint. Style "minmax": the playback bar's per-bin min/max bars. */
export function drawWhole(canvas: HTMLCanvasElement, r: WholeRequest): void {
  const w = Math.max(1, Math.round(r.width)), h = r.height;
  canvas.width = Math.ceil(w * r.dpr); canvas.height = Math.ceil(h * r.dpr);
  canvas.style.width = `${w}px`; canvas.style.height = `${h}px`;
  const ctx = canvas.getContext("2d"); if (!ctx) return;
  ctx.setTransform(r.dpr, 0, 0, r.dpr, 0, 0); ctx.clearRect(0, 0, w, h);
  if (r.style === "minmax") { drawMinMax(ctx, r, w, h); return; }
  const mid = h / 2, usableH = h * 0.5 - 5;
  const lines = r.lines ?? [];
  ctx.strokeStyle = r.lineColor ?? r.color; ctx.lineWidth = r.phraseKind === "bar" ? 1 : 1.4;
  ctx.beginPath();
  for (const t of lines) { const x = Math.round(t / r.duration * w) + 0.5; ctx.moveTo(x, r.phraseKind === "bar" ? h * 0.3 : 6); ctx.lineTo(x, r.phraseKind === "bar" ? h * 0.7 : h - 6); }
  ctx.stroke();
  const wf = r.waveform;
  ctx.strokeStyle = r.color; ctx.lineWidth = 1.3; ctx.lineCap = "round"; ctx.beginPath();
  for (let x = 1; x < w; x += 2) {
    let peak = 0;
    if (wf && wf.bins.length) {
      const a = Math.floor((x - 1) / w * wf.bins.length), b = Math.max(a + 1, Math.ceil((x + 1) / w * wf.bins.length));
      for (let i = a; i < b && i < wf.bins.length; i++) { const bin = wf.bins[i]; if (bin && usable(bin)) peak = Math.max(peak, level(bin)); }
    }
    const half = Math.max(0.8, Math.min(1, peak * r.gain) ** 0.85 * usableH);
    ctx.moveTo(x, mid - half); ctx.lineTo(x, mid + half);
  }
  ctx.stroke();
}
