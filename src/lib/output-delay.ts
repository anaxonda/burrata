/**
 * Output delay: how long after the reported playback position the sound reaches the listener (AirPlay, Bluetooth,
 * big device buffers). ONE model for every client: lyrics, beat views, waveform and the party screen all use
 * `effectiveMs(record)` = (measured ?? system) + manual.
 *
 * - Native (desktop/Android app): the host reports the record (`get_output_delay` / `set_output_delay` tools);
 *   the Rust side (`crates/burrata-engine/src/output_delay.rs`) correlates microphone audio with the PCM the engine
 *   played, using the selected native mixer even when a remote server supplies the track.
 * - Browser (web player, phone browsers, LAN guests): the record lives in localStorage per browser output; the
 *   system part is `AudioContext.outputLatency + baseLatency`; "Test sound" records the microphone
 *   (getUserMedia, HTTPS only, on a user click) against the sweeps or the media element and uses the
 *   same correlation as the Rust side (`estimateDelay`, mirrored from `estimate_delay`).
 */

export const MANUAL_LIMIT_MS = 2000;
export const MAX_DELAY_SECONDS = 4;
export const MEASURE_SECONDS = 8;
export const MIN_CONFIDENCE = 7;
export const WEAK_MESSAGE = "Too quiet or too noisy — try again";
export const INSECURE_MESSAGE = "Microphone measurement needs a secure connection.";
const CORRELATION_RATE = 8000;

import { audioSessionType } from "./audio-session";
import type { MeasureMethod } from "./tap-delay";
import type { TransportCapabilities } from "./transport";

/** Remote desktop uses native decoders behind its media-element adapter.
 * A web controller can also switch the audible player to daemon speakers. */
export function nativeDelayOutput(caps: Pick<TransportCapabilities, "tauri" | "remoteServer" | "webPlayback" | "browserAudio">): boolean {
  return Boolean(caps.tauri || caps.remoteServer || (caps.webPlayback && !caps.browserAudio));
}

export const REMOTE_CLICKS_MESSAGE = "The clicks would play on this device, not on the server's speakers.";
/** Tap to clicks plays through this page. Does the music come out of the same device? */
export function clicksReachOutput(caps: Pick<TransportCapabilities, "tauri" | "embedded" | "browserAudio">): boolean {
  return Boolean(caps.tauri || caps.embedded || caps.browserAudio);
}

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
export function describeDelay(r: OutputDelayRecord): string {
  const name = r.kind === "airplay" && !/airplay/i.test(r.label) ? `AirPlay ${r.label}` : r.label;
  const ms = deviceDelayMs(r);
  const source = delaySource(r) === "measured" ? "measured" : "reported by system";
  return `Playing on: ${name} · ` + (ms ? `${(ms / 1000).toFixed(2)} s late (${source})` : "no delay");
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
  const history = r - m;
  const votes: Extract<DelayEstimate, { ok: true }>[] = [];
  for (let i = 0; i < 4; i++) {
    const start = Math.floor(i * m / 4), end = Math.floor((i + 1) * m / 4);
    const v = correlate(reference.subarray(start, history + end), mic.subarray(start, end), false);
    if (v.ok) votes.push(v);
  }
  if (votes.length < 3) return { ok: false, reason: "weak", message: WEAK_MESSAGE };
  votes.sort((a, b) => a.delayMs - b.delayMs);
  if (votes.length === 4 && votes[3].delayMs - votes[0].delayMs <= 20) {
    return { ok: true, delayMs: (votes[1].delayMs + votes[2].delayMs) / 2, confidence: Math.min(votes[1].confidence, votes[2].confidence) };
  }
  for (let i = 2; i < votes.length; i++) if (votes[i].delayMs - votes[i - 2].delayMs <= 20) return votes[i - 1];
  return { ok: false, reason: "ambiguous", message: "Inconsistent music delays — try the test sound" };
}

export function calibrationSignal(rate: number): Float32Array {
  const n = Math.floor(rate * 1.5);
  return Float32Array.from({ length: n * 2 }, (_, i) => {
    const t = (i % n) / rate;
    const edge = Math.min(t, 1.5 - t, 0.06) / 0.06;
    const cycles = i < n ? 350 * t + 700 * t * t : 2450 * t - 700 * t * t;
    return 0.04 * (1 - Math.cos(Math.PI * edge)) * Math.sin(2 * Math.PI * cycles);
  });
}

export function estimateSignal(mic: Float32Array): DelayEstimate {
  const signal = calibrationSignal(CORRELATION_RATE);
  const n = signal.length / 2, width = n + MAX_DELAY_SECONDS * CORRELATION_RATE;
  if (mic.length < n + width || rms(mic) < 1e-5) return { ok: false, reason: "silent", message: "No test signal heard — check the microphone and volume" };
  const measure = (i: number) => correlate(mic.subarray(i, i + width), signal.subarray(i, i + n), true);
  const a = measure(0), b = measure(n);
  if (!a.ok || !b.ok) return { ok: false, reason: "weak", message: "Too noisy to hear the test signal — try again" };
  if (Math.abs(a.delayMs - b.delayMs) > 20) return { ok: false, reason: "ambiguous", message: "Inconsistent delays — keep the microphone still and try again" };
  return { ok: true, delayMs: (a.delayMs + b.delayMs) / 2, confidence: Math.min(a.confidence, b.confidence) };
}

function correlate(reference: Float32Array, mic: Float32Array, signal: boolean): DelayEstimate {
  const fs = CORRELATION_RATE, r = reference.length, m = mic.length;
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
  const at = (lag: number) => Math.abs(cr[signal ? lag : base - lag]);
  let best = -Infinity, bestLag = 0;
  for (let lag = 0; lag <= maxLag; lag++) if (at(lag) > best) { best = at(lag); bestLag = lag; }
  const guard = Math.floor(0.05 * fs);
  let sum = 0, sum2 = 0, count = 0;
  for (let lag = 0; lag <= maxLag; lag++) {
    if (Math.abs(lag - bestLag) <= guard) continue;
    const v = at(lag); sum += v; sum2 += v * v; count++;
  }
  if (count < 16) return { ok: false, reason: "short", message: "Play music for at least ten seconds first" };
  const mean = sum / count, std = Math.sqrt(Math.max(0, sum2 / count - mean * mean));
  const confidence = std > 0 ? (best - mean) / std : 0;
  if (confidence < MIN_CONFIDENCE) return { ok: false, reason: "weak", message: WEAK_MESSAGE, confidence };
  let lagF = bestLag;
  if (bestLag > 0 && bestLag < maxLag) {
    const y0 = at(bestLag - 1), y2 = at(bestLag + 1), d = y0 - 2 * best + y2;
    if (Math.abs(d) > 1e-12) lagF += Math.max(-0.5, Math.min(0.5, 0.5 * (y0 - y2) / d));
  }
  return { ok: true, delayMs: (lagF / fs) * 1000, confidence };
}

// ---------------------------------------------------------- browser measure

// An AudioContext that runs keeps a silent stream open: processor time for nothing and a sound device that never
// sleeps. So one exists only while something sounds through it, and reading the delay opens its own and closes it.
let sharedContext: AudioContext | null = null;
let tappedContext = false;
let closeTimer: ReturnType<typeof setTimeout> | undefined;
/** The page's one AudioContext, for what sounds through it (the clicks, measuring). Made on first use; see restWebAudio. */
export function webAudioContext(): AudioContext | null {
  clearTimeout(closeTimer);
  try {
    if (!sharedContext && typeof AudioContext !== "undefined") sharedContext = new AudioContext({ latencyHint: "playback" });
  } catch { sharedContext = null; }
  return sharedContext;
}

/** Nothing sounds through the context any more: suspend it, and close it after a pause. A song that was routed through
 *  it for a measurement keeps playing through it, so then it stays. */
export function restWebAudio(closeAfterMs = 30_000): void {
  const ctx = sharedContext;
  if (!ctx || tappedContext) return;
  void ctx.suspend?.()?.catch(() => {});
  clearTimeout(closeTimer);
  closeTimer = setTimeout(() => {
    if (sharedContext !== ctx) return;
    sharedContext = null;
    void ctx.close?.()?.catch(() => {});
  }, closeAfterMs);
}

const READ_WAIT_MS = 2000, READ_STEP_MS = 50, RETRY_UNREPORTED_MS = 60_000;
const systemStoreKey = "burrata.system-delay.v1";
let reading: { key: string; value: Promise<number | null>; unreportedAt?: number } | null = null;
const readDelays = new Map<string, number>();

/** The last delay the browser reported for this output, now or in an earlier session. */
export function knownSystemDelayMs(key: string): number | null {
  const now = readDelays.get(key);
  if (now !== undefined) return now;
  try {
    const stored = JSON.parse(localStorage.getItem(systemStoreKey) ?? "{}")?.[key];
    return typeof stored === "number" ? stored : null;
  } catch { return null; }
}
function rememberSystemDelay(key: string, ms: number): void {
  readDelays.set(key, ms);
  try {
    const all = Object.entries({ ...JSON.parse(localStorage.getItem(systemStoreKey) ?? "{}"), [key]: ms });
    localStorage.setItem(systemStoreKey, JSON.stringify(Object.fromEntries(all.slice(-32))));
  } catch { /* storage full or blocked */ }
}
/** Asks a context of its own for the delay of output `key`: once, until the output changes or `forgetSystemDelay`.
 *  An output that reports nothing yet is asked again after a minute. In a browser call it only inside a click:
 *  starting a context can stop a playing song on a phone. */
export function readSystemDelayMs(key: string): Promise<number | null> {
  if (!reading || reading.key !== key || reading.unreportedAt !== undefined && Date.now() - reading.unreportedAt >= RETRY_UNREPORTED_MS) {
    const mine: NonNullable<typeof reading> = reading = { key, value: probeSystemDelayMs() };
    void mine.value.then(ms => { if (ms == null) mine.unreportedAt = Date.now(); else rememberSystemDelay(key, ms); });
  }
  return reading.value;
}
/** What to show for output `key` now, without waiting. The apps also read it (a browser page never does here) and
 *  pass a differing reading to `onReading` when it arrives. */
export function systemDelayMs(key: string, isApp: boolean, onReading: (ms: number) => void): number | null {
  const known = knownSystemDelayMs(key);
  if (isApp) void readSystemDelayMs(key).then(ms => { if (ms != null && ms !== known) onReading(ms); });
  return known;
}
export function forgetSystemDelay(): void { reading = null; }
async function probeSystemDelayMs(): Promise<number | null> {
  let ctx: AudioContext;
  try {
    if (typeof AudioContext === "undefined") return null;
    ctx = new AudioContext({ latencyHint: "playback" });
  } catch { return null; }
  void ctx.resume?.()?.catch(() => {});
  // The latency reads 0 until the context has run for a moment.
  for (let waited = 0; typeof ctx.outputLatency === "number" && !(ctx.outputLatency > 0) && waited < READ_WAIT_MS; waited += READ_STEP_MS) {
    await new Promise(resolve => setTimeout(resolve, READ_STEP_MS));
  }
  const value = webSystemDelayMs(ctx);
  void ctx.close?.()?.catch(() => {});
  return value;
}

export function canMeasureWithMic(win: { isSecureContext?: boolean; location?: { protocol: string }; navigator?: { mediaDevices?: { getUserMedia?: unknown } } } = globalThis as any): boolean {
  return win.location?.protocol === "https:" && !!win.isSecureContext && typeof win.navigator?.mediaDevices?.getUserMedia === "function";
}

const tapped = new WeakMap<HTMLMediaElement, { ctx: AudioContext; source: MediaElementAudioSourceNode }>();

export async function withMusicPaused<T>(audio: HTMLMediaElement, run: () => Promise<T>, stillPlaying = () => true): Promise<T> {
  const resume = !audio.paused, src = audio.src;
  if (resume) audio.pause();
  const position = audio.currentTime;
  try { return await run(); }
  finally {
    if (resume && stillPlaying() && audio.paused && audio.src === src && audio.currentTime === position) await audio.play();
  }
}

export async function measureInBrowser(audio: HTMLMediaElement, method: "signal" | "music" = "signal", stillPlaying = () => true): Promise<DelayEstimate> {
  if (!canMeasureWithMic()) return { ok: false, reason: "weak", message: INSECURE_MESSAGE };
  if (method === "music" && audio.paused) return { ok: false, reason: "short", message: "Play some music, then measure" };
  const ctx = webAudioContext();
  if (!ctx) return { ok: false, reason: "weak", message: "This browser cannot measure the delay — use Fine adjustment" };
  await ctx.resume();
  const sink = audio.sinkId ?? "";
  const routed = ctx as AudioContext & { sinkId?: string; setSinkId?: (id: string) => Promise<void> };
  if (sink !== (routed.sinkId ?? "")) {
    if (!routed.setSinkId) return { ok: false, reason: "weak", message: "This browser cannot measure the selected output" };
    await routed.setSinkId(sink);
  }
  const initialSrc = audio.src;
  audioSessionType("auto");
  const stream = await navigator.mediaDevices.getUserMedia({ audio: { echoCancellation: false, noiseSuppression: false, autoGainControl: false } })
    .catch((refused: unknown) => { audioSessionType("playback"); throw refused; });
  try {
    if (audio.src !== initialSrc || (audio.sinkId ?? "") !== sink) throw Error("Playback changed during measurement");
    let tap = tapped.get(audio);
    if (!tap) {
      tap = { ctx, source: ctx.createMediaElementSource(audio) };
      tap.source.connect(ctx.destination);
      tapped.set(audio, tap);
      tappedContext = true;
    }
    const source = tap.source;
    // Keep the sweep peak below the recent music RMS as well as the
    // element volume cap. A paused element has no live samples to meter.
    let amplitude = audio.volume * 0.5;
    if (method === "signal" && !audio.paused) {
      const meter = ctx.createAnalyser();
      meter.fftSize = 8192;
      source.connect(meter);
      try {
        await new Promise(resolve => setTimeout(resolve, 250));
        const recent = new Float32Array(meter.fftSize);
        meter.getFloatTimeDomainData(recent);
        amplitude = Math.min(audio.volume, rms(recent) / 0.08);
      } finally { source.disconnect(meter); }
    }
    const capture = async (): Promise<DelayEstimate> => {
      // Capture both channels in the same render blocks. The rendered reference
      // gives us the sweep onset independently of permission and startup latency.
      const rate = ctx.sampleRate, signal = method === "signal";
      const length = rate * (MEASURE_SECONDS + (signal ? 0 : MAX_DELAY_SECONDS));
      const ref = new Float32Array(length), mic = new Float32Array(length);
      const input = ctx.createMediaStreamSource(stream), pair = ctx.createChannelMerger(2);
      const node = ctx.createScriptProcessor(2048, 2, 1);
      const test = ctx.createBufferSource();
      const reference = signal ? test : source;
      let fill = 0;
      try {
        reference.connect(pair, 0, 0);
        input.connect(pair, 0, 1);
        pair.connect(node);
        node.onaudioprocess = ({ inputBuffer }) => {
          const n = Math.min(length - fill, inputBuffer.length);
          ref.set(inputBuffer.getChannelData(0).subarray(0, n), fill);
          mic.set(inputBuffer.getChannelData(1).subarray(0, n), fill);
          fill += n;
        };
        node.connect(ctx.destination);
        if (signal) {
          const samples = calibrationSignal(rate);
          const buffer = ctx.createBuffer(1, samples.length, rate);
          buffer.getChannelData(0).set(samples.map(v => audio.muted ? 0 : v * amplitude));
          test.buffer = buffer;
          test.connect(ctx.destination);
          test.start(ctx.currentTime + 0.25);
        }
        const deadline = performance.now() + (length / rate + 3) * 1000;
        while (fill < length && performance.now() < deadline) {
          await new Promise(r => setTimeout(r, 50));
          if (audio.src !== initialSrc || (audio.sinkId ?? "") !== sink || (signal && (!audio.paused || audio.muted || audio.volume < amplitude))) {
            throw Error("Playback changed during measurement");
          }
        }
        if (fill < length) return { ok: false, reason: "short", message: "Microphone capture interrupted" };
      } finally {
        node.onaudioprocess = null;
        if (test.buffer) test.stop();
        reference.disconnect(pair);
        for (const n of [test, input, pair, node]) n.disconnect();
      }
      if (signal) {
        const onset = ref.findIndex(v => v !== 0);
        return estimateSignal(downsampleTo8k(onset < 0 ? new Float32Array() : mic.subarray(Math.max(0, onset - 1)), rate));
      }
      return estimateDelay(downsampleTo8k(ref, rate), downsampleTo8k(mic.subarray(MAX_DELAY_SECONDS * rate), rate));
    };
    return await (method === "signal" ? withMusicPaused(audio, capture, stillPlaying) : capture());
  } finally {
    for (const t of stream.getTracks()) t.stop();
    audioSessionType("playback");
  }
}

/** Why a pending measurement must not be saved now, or null when it is safe: the current route lookup must have succeeded and name the same, non-empty device. */
export function acceptBlockReason(pendingDeviceKey: string, refreshed: boolean, currentDeviceKey: string | null | undefined): string | null {
  if (!refreshed) return "Could not confirm the current output — try again";
  if (!pendingDeviceKey || !currentDeviceKey) return "The output could not be identified — measure again";
  if (pendingDeviceKey !== currentDeviceKey) return "The output changed since this was measured — measure again";
  return null;
}

/** Where the listener is: the engine position less the output delay. Just after a seek the sound still has to travel the delay, so the
 *  display holds at the requested time (`seekTarget`) instead of jumping back behind it. */
export function heardPosition(position: number, delayMs: number, seekTarget: number | null = null): number {
  const held = seekTarget !== null && position >= seekTarget - 1 ? Math.min(seekTarget, position) : 0;
  return Math.max(0, position - delayMs / 1000, held);
}
