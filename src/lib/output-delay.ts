/**
 * Output delay: how long after the reported playback position the sound reaches the listener (AirPlay, Bluetooth,
 * big device buffers). ONE model for every client: lyrics, beat views, waveform and the party screen all use
 * `effectiveMs(record)` = (measured ?? system) + manual.
 *
 * - Native (desktop/Android app): the host reports the record (`get_output_delay` / `set_output_delay` tools);
 *   the Rust side (`crates/burrata-engine/src/output_delay.rs`) correlates microphone audio with the PCM the engine
 *   played. The TS here only does the math and the display text.
 * - Browser (web player, phone browsers, LAN guests): the record lives in localStorage per browser output; the
 *   system part is `AudioContext.outputLatency + baseLatency`; "Measure exactly" records the microphone
 *   (getUserMedia, HTTPS or localhost only, on a user click) against the media element's own audio and uses the
 *   same correlation as the Rust side (`estimateDelay`, mirrored from `estimate_delay`).
 */

export const MANUAL_LIMIT_MS = 2000;
export const MAX_DELAY_SECONDS = 3;
export const MEASURE_SECONDS = 8;
export const MIN_CONFIDENCE = 7;
export const WEAK_MESSAGE = "Too quiet or too noisy — try again";
export const INSECURE_MESSAGE = "Measuring needs a secure connection — use the slider";
const CORRELATION_RATE = 8000;

import type { MeasureMethod } from "./tap-delay";

export type DelaySource = "measured" | "system" | "none";

export interface OutputDelayRecord {
  deviceKey: string;
  label: string;
  /** "airplay" | "network" | "local" | "unknown" | "web" */
  kind: string;
  systemDelayMs: number | null;
  measuredDelayMs: number | null;
  measuredAt: number | null;
  /** How the measurement was made. */
  measuredMethod?: MeasureMethod | null;
  manualAdjustMs: number;
}

export function clampManual(ms: number): number {
  return Number.isFinite(ms) ? Math.max(-MANUAL_LIMIT_MS, Math.min(MANUAL_LIMIT_MS, Math.round(ms))) : 0;
}
export function deviceDelayMs(r: Pick<OutputDelayRecord, "systemDelayMs" | "measuredDelayMs">): number {
  return r.measuredDelayMs ?? r.systemDelayMs ?? 0;
}
export function delaySource(r: Pick<OutputDelayRecord, "systemDelayMs" | "measuredDelayMs">): DelaySource {
  return r.measuredDelayMs != null ? "measured" : r.systemDelayMs != null ? "system" : "none";
}
/** The one number lyrics, beat views, waveform and party screen shift by (milliseconds, later = positive). */
export function effectiveMs(r: Pick<OutputDelayRecord, "systemDelayMs" | "measuredDelayMs" | "manualAdjustMs">): number {
  return deviceDelayMs(r) + clampManual(r.manualAdjustMs);
}
export function formatSeconds(ms: number): string {
  return `${ms >= 0 ? "+" : "−"}${(Math.abs(ms) / 1000).toFixed(2)} s`;
}
/** "AirPlay Living room: +1.84 s (measured)" */
export function describeDelay(r: OutputDelayRecord): string {
  const source = delaySource(r);
  const name = r.kind === "airplay" && !/airplay/i.test(r.label) ? `AirPlay ${r.label}` : r.label;
  const tag = source === "measured" ? (r.measuredMethod === "tap-beat" || r.measuredMethod === "tap-clicks" ? "measured by tapping" : "measured") : source === "system" ? "reported by system" : "not known yet";
  return `${name}: ${source === "none" ? "0.00 s" : formatSeconds(deviceDelayMs(r))} (${tag})${r.manualAdjustMs ? `, ${formatSeconds(r.manualAdjustMs)} adjusted` : ""}`;
}
const methodOf = (x: unknown): MeasureMethod | null => (x === "mic" || x === "tap-beat" || x === "tap-clicks" ? x : null);
/** Parse a host `get_output_delay` / `set_output_delay` answer into a record. */
export function recordFromHost(v: any): OutputDelayRecord {
  const num = (x: unknown) => (typeof x === "number" && Number.isFinite(x) ? x : null);
  return {
    deviceKey: String(v?.deviceKey ?? "default"),
    label: String(v?.label ?? "This device"),
    kind: String(v?.kind ?? "unknown"),
    systemDelayMs: num(v?.systemDelayMs),
    measuredDelayMs: num(v?.measuredDelayMs),
    measuredAt: num(v?.measuredAt),
    measuredMethod: methodOf(v?.measuredMethod),
    manualAdjustMs: clampManual(Number(v?.manualAdjustMs ?? 0)),
  };
}

// ------------------------------------------------------------ browser store

export const webStoreKey = "burrata.output-delay.v1";
type Store = Record<string, { measuredDelayMs: number | null; measuredAt: number | null; measuredMethod?: MeasureMethod | null; manualAdjustMs: number }>;

function readStore(storage: Pick<Storage, "getItem">): Store {
  try {
    const v = JSON.parse(storage.getItem(webStoreKey) ?? "{}");
    return v && typeof v === "object" ? v : {};
  } catch { return {}; }
}
/** System-reported part in the browser: what the audio stack says sits after the media element. */
export function webSystemDelayMs(ctx: { outputLatency?: number; baseLatency?: number } | null | undefined): number | null {
  if (!ctx || typeof ctx.outputLatency !== "number" || !Number.isFinite(ctx.outputLatency) || ctx.outputLatency <= 0) return null;
  const base = typeof ctx.baseLatency === "number" && Number.isFinite(ctx.baseLatency) ? ctx.baseLatency : 0;
  return Math.round((ctx.outputLatency + base) * 1000);
}
/** Per browser output key: the selected output's id when the browser exposes it, else the default output. */
export function webDeviceKey(sinkId?: string): string { return `web:${sinkId || "default"}`; }
export function loadWebRecord(storage: Pick<Storage, "getItem">, key: string, label: string, system: number | null): OutputDelayRecord {
  const s = readStore(storage)[key];
  return {
    deviceKey: key, label, kind: "web", systemDelayMs: system,
    measuredDelayMs: typeof s?.measuredDelayMs === "number" ? s.measuredDelayMs : null,
    measuredAt: typeof s?.measuredAt === "number" ? s.measuredAt : null,
    measuredMethod: methodOf(s?.measuredMethod),
    manualAdjustMs: clampManual(Number(s?.manualAdjustMs ?? 0)),
  };
}
export function saveWebRecord(storage: Pick<Storage, "getItem" | "setItem">, r: OutputDelayRecord): void {
  const all = readStore(storage);
  if (r.measuredDelayMs == null && r.manualAdjustMs === 0) delete all[r.deviceKey];
  else all[r.deviceKey] = { measuredDelayMs: r.measuredDelayMs, measuredAt: r.measuredAt, measuredMethod: r.measuredMethod ?? null, manualAdjustMs: clampManual(r.manualAdjustMs) };
  const keys = Object.keys(all);
  for (const k of keys.slice(0, Math.max(0, keys.length - 32))) delete all[k];
  try { storage.setItem(webStoreKey, JSON.stringify(all)); } catch { /* storage full or blocked */ }
}

// -------------------------------------------------------------- correlation

function fft(re: Float64Array, im: Float64Array, inverse: boolean): void {
  const n = re.length;
  for (let i = 1, j = 0; i < n; i++) {
    let bit = n >> 1;
    for (; j & bit; bit >>= 1) j ^= bit;
    j ^= bit;
    if (i < j) { [re[i], re[j]] = [re[j], re[i]]; [im[i], im[j]] = [im[j], im[i]]; }
  }
  for (let len = 2; len <= n; len <<= 1) {
    const ang = (2 * Math.PI / len) * (inverse ? 1 : -1);
    const wr = Math.cos(ang), wi = Math.sin(ang);
    for (let s = 0; s < n; s += len) {
      let cr = 1, ci = 0;
      for (let k = 0; k < len / 2; k++) {
        const a = s + k, b = a + len / 2;
        const tr = re[b] * cr - im[b] * ci, ti = re[b] * ci + im[b] * cr;
        re[b] = re[a] - tr; im[b] = im[a] - ti; re[a] += tr; im[a] += ti;
        const nr = cr * wr - ci * wi; ci = cr * wi + ci * wr; cr = nr;
      }
    }
  }
  if (inverse) for (let i = 0; i < n; i++) { re[i] /= n; im[i] /= n; }
}

/** Mono samples at `rate` to the 8 kHz correlation rate (box-filter decimation). */
export function downsampleTo8k(samples: Float32Array, rate: number): Float32Array {
  const ratio = rate / CORRELATION_RATE;
  const out = new Float32Array(Math.floor(samples.length / ratio));
  for (let n = 0; n < out.length; n++) {
    const start = n * ratio, end = Math.min((n + 1) * ratio, samples.length);
    let sum = 0, weight = 0;
    for (let i = Math.floor(start); i < Math.ceil(end); i++) {
      const w = Math.max(0, Math.min(end, i + 1) - Math.max(start, i));
      sum += samples[i] * w; weight += w;
    }
    out[n] = weight > 0 ? sum / weight : 0;
  }
  return out;
}
const rms = (x: Float32Array) => { let s = 0; for (const v of x) s += v * v; return x.length ? Math.sqrt(s / x.length) : 0; };

export type DelayEstimate = { ok: true; delayMs: number; confidence: number } | { ok: false; reason: "silent" | "weak" | "ambiguous" | "short"; message: string; confidence?: number };

/**
 * Delay of `mic` behind `reference` (both 8 kHz mono; last samples taken at the same moment; reference longer than
 * the recording by at least the search window). GCC-PHAT over 150–3400 Hz; mirrors `estimate_delay` in Rust.
 */
export function estimateDelay(reference: Float32Array, mic: Float32Array): DelayEstimate {
  const fs = CORRELATION_RATE;
  const r = reference.length, m = mic.length;
  if (m < fs * 4 || r <= m) return { ok: false, reason: "short", message: "Play music for at least ten seconds first" };
  if (rms(reference) < 1e-4 || rms(mic) < 1e-5) return { ok: false, reason: "silent", message: WEAK_MESSAGE };
  const maxLag = Math.min(MAX_DELAY_SECONDS * fs, r - m);
  let size = 1; while (size < r + m) size <<= 1;
  const ar = new Float64Array(size), ai = new Float64Array(size), br = new Float64Array(size), bi = new Float64Array(size);
  ar.set(reference); br.set(mic);
  fft(ar, ai, false); fft(br, bi, false);
  const binHz = fs / size;
  const lo = Math.floor(150 / binHz), hi = Math.floor(3400 / binHz);
  const xr = new Float64Array(size), xi = new Float64Array(size);
  let meanMag = 0;
  for (let k = lo; k <= hi; k++) {
    const a = ar[k] * br[k] + ai[k] * bi[k], b = ai[k] * br[k] - ar[k] * bi[k];
    xr[k] = a; xi[k] = b; meanMag += Math.hypot(a, b);
  }
  meanMag /= Math.max(1, hi - lo + 1);
  const floor = meanMag * 1e-2 + 1e-30;
  const cr = new Float64Array(size), ci = new Float64Array(size);
  for (let k = lo; k <= hi; k++) {
    const w = 1 / (Math.hypot(xr[k], xi[k]) + floor);
    cr[k] = xr[k] * w; ci[k] = xi[k] * w; cr[size - k] = xr[k] * w; ci[size - k] = -xi[k] * w;
  }
  fft(cr, ci, true);
  const base = r - m;
  const at = (lag: number) => cr[base - lag];
  let best = -Infinity, bestLag = 0;
  for (let lag = 0; lag <= maxLag; lag++) if (at(lag) > best) { best = at(lag); bestLag = lag; }
  const guard = Math.floor(0.05 * fs);
  let sum = 0, sum2 = 0, count = 0, second = -Infinity;
  for (let lag = 0; lag <= maxLag; lag++) {
    if (Math.abs(lag - bestLag) <= guard) continue;
    const v = at(lag); sum += v; sum2 += v * v; count++; if (v > second) second = v;
  }
  if (count < 16) return { ok: false, reason: "short", message: "Play music for at least ten seconds first" };
  const mean = sum / count, std = Math.sqrt(Math.max(0, sum2 / count - mean * mean));
  const confidence = std > 0 ? (best - mean) / std : 0;
  if (confidence < MIN_CONFIDENCE) return { ok: false, reason: "weak", message: WEAK_MESSAGE, confidence };
  if (second - mean > 0.85 * (best - mean)) return { ok: false, reason: "ambiguous", message: "The music repeats too exactly to tell the delay — try another song", confidence };
  let lagF = bestLag;
  if (bestLag > 0 && bestLag < maxLag) {
    const y0 = at(bestLag - 1), y2 = at(bestLag + 1), d = y0 - 2 * best + y2;
    if (Math.abs(d) > 1e-12) lagF += Math.max(-0.5, Math.min(0.5, 0.5 * (y0 - y2) / d));
  }
  return { ok: true, delayMs: (lagF / fs) * 1000, confidence };
}

// ---------------------------------------------------------- browser measure

let sharedContext: AudioContext | null = null;
/** One AudioContext per page: its latencies are the browser's system-reported part, and measuring taps through it. */
export function webAudioContext(): AudioContext | null {
  try {
    if (!sharedContext && typeof AudioContext !== "undefined") sharedContext = new AudioContext({ latencyHint: "playback" });
  } catch { sharedContext = null; }
  return sharedContext;
}

export function canMeasureWithMic(win: { isSecureContext?: boolean; navigator?: { mediaDevices?: { getUserMedia?: unknown } } } = globalThis as any): boolean {
  return !!win.isSecureContext && typeof win.navigator?.mediaDevices?.getUserMedia === "function";
}

const tapped = new WeakMap<HTMLMediaElement, { ctx: AudioContext; source: MediaElementAudioSourceNode }>();

/**
 * Measure in a browser: records the microphone (user action required; HTTPS or localhost) while the given media
 * element plays, and correlates it with that element's own audio, tapped through the same AudioContext clock.
 * Routing an element through WebAudio is permanent for that element, which is why this only runs on a click.
 */
export async function measureInBrowser(audio: HTMLMediaElement, seconds = MEASURE_SECONDS): Promise<DelayEstimate & { cpuMs?: number }> {
  if (!canMeasureWithMic()) return { ok: false, reason: "weak", message: INSECURE_MESSAGE };
  if (audio.paused) return { ok: false, reason: "short", message: "Play some music, then measure" };
  const stream = await navigator.mediaDevices.getUserMedia({ audio: { echoCancellation: false, noiseSuppression: false, autoGainControl: false } });
  try {
    let tap = tapped.get(audio);
    if (!tap) {
      const ctx = webAudioContext();
      if (!ctx) return { ok: false, reason: "weak", message: "This browser cannot measure the delay — use the slider" };
      tap = { ctx, source: ctx.createMediaElementSource(audio) };
      tap.source.connect(ctx.destination);
      tapped.set(audio, tap);
    }
    const { ctx, source } = tap;
    await ctx.resume();
    const rate = ctx.sampleRate;
    const keep = Math.ceil((seconds + MAX_DELAY_SECONDS + 0.5) * rate);
    const ref = new Float32Array(keep); let refFill = 0;
    const micBuf = new Float32Array(Math.ceil(seconds * rate)); let micFill = 0;
    const micSource = ctx.createMediaStreamSource(stream);
    const silent = ctx.createGain(); silent.gain.value = 0; silent.connect(ctx.destination);
    const refNode = ctx.createScriptProcessor(2048, 1, 1), micNode = ctx.createScriptProcessor(2048, 1, 1);
    source.connect(refNode); refNode.connect(silent);
    let refEnd = -1; // reference fill at the moment the recording completed, so both end together
    refNode.onaudioprocess = (e) => {
      if (refEnd >= 0) return;
      const d = e.inputBuffer.getChannelData(0);
      if (refFill + d.length > keep) { ref.copyWithin(0, d.length); refFill = keep - d.length; }
      ref.set(d, refFill); refFill += d.length;
    };
    micNode.onaudioprocess = (e) => {
      if (micFill >= micBuf.length) return;
      const d = e.inputBuffer.getChannelData(0);
      const n = Math.min(d.length, micBuf.length - micFill);
      micBuf.set(d.subarray(0, n), micFill); micFill += n;
      if (micFill >= micBuf.length) refEnd = refFill;
    };
    // The estimator needs a reference longer than the recording by the whole search window: record the
    // reference alone for that long (pre-roll) before the microphone starts.
    await new Promise((r) => setTimeout(r, MAX_DELAY_SECONDS * 1000));
    micSource.connect(micNode); micNode.connect(silent);
    const started = performance.now();
    while (refEnd < 0 && performance.now() - started < (seconds + 3) * 1000) await new Promise((r) => setTimeout(r, 50));
    refNode.onaudioprocess = null; micNode.onaudioprocess = null;
    for (const n of [refNode, micNode, micSource, silent]) { try { n.disconnect(); } catch { /* already */ } }
    try { source.disconnect(refNode); } catch { /* already */ }
    if (refEnd < 0) return { ok: false, reason: "silent", message: WEAK_MESSAGE };
    const t0 = performance.now();
    const result = estimateDelay(downsampleTo8k(ref.subarray(0, refEnd), rate), downsampleTo8k(micBuf.subarray(0, micFill), rate));
    return result.ok ? { ...result, cpuMs: performance.now() - t0 } : result;
  } finally {
    for (const t of stream.getTracks()) t.stop();
  }
}
