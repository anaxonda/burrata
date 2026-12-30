import { describe, expect, it, vi } from "vitest";
import {
  clicksReachOutput, measureInBrowser, nativeDelayOutput, calibrationSignal, estimateSignal, withMusicPaused, canMeasureWithMic, describeDelay, downsampleTo8k, effectiveMs, estimateDelay, loadWebRecord, recordFromHost, saveWebRecord, webSystemDelayMs,
  WEAK_MESSAGE, heardPosition, type OutputDelayRecord,
} from "./output-delay";

const FS = 8000;
function lcg(seed: number) { let s = seed >>> 0; return () => { s = (Math.imul(s, 1664525) + 1013904223) >>> 0; return s / 2 ** 31 - 1; }; }
function song(seconds: number): Float32Array {
  const n = seconds * FS, out = new Float32Array(n), rnd = lcg(7);
  for (let i = 0; i < n; i++) {
    const t = i / FS, env = Math.exp(-((t * 2.3) % 1) * 9);
    out[i] = 0.5 * env * rnd() + 0.2 * Math.sin(2 * Math.PI * (220 + 55 * (Math.floor(t * 0.37) % 5)) * t);
  }
  return out;
}
function scenario(delayMs: number, noise: number, gain: number) {
  const ref = song(12), m = 8 * FS, r = ref.length, lag = Math.round(delayMs / 1000 * FS), rnd = lcg(99);
  const mic = new Float32Array(m);
  for (let i = 0; i < m; i++) { const idx = r - m + i - lag; mic[i] = (idx >= 0 ? ref[idx] : 0) * gain + noise * rnd(); }
  return { ref, mic };
}
const rec = (p: Partial<OutputDelayRecord> = {}): OutputDelayRecord => ({ deviceKey: "k", label: "Living room", kind: "airplay", systemDelayMs: null, measuredDelayMs: null, measuredAt: null, manualAdjustMs: 0, ...p });

describe("estimateDelay", () => {
  it.each([0, 120, 1840, 2900, 3800])("finds a %i ms delay", (ms) => {
    const { ref, mic } = scenario(ms, 0.02, 0.3);
    const e = estimateDelay(ref, mic);
    expect(e.ok).toBe(true);
    if (e.ok) expect(Math.abs(e.delayMs - ms)).toBeLessThan(3);
  });
  it("copes with loud room noise", () => {
    const { ref, mic } = scenario(1840, 0.15, 0.3);
    const e = estimateDelay(ref, mic);
    expect(e.ok && Math.abs(e.delayMs - 1840) < 5).toBe(true);
  });
  it("refuses silence and noise with the retry message", () => {
    const { ref } = scenario(500, 0, 0);
    expect(estimateDelay(ref, new Float32Array(8 * FS))).toMatchObject({ ok: false, message: WEAK_MESSAGE });
    expect(estimateDelay(ref, scenario(500, 0.2, 0).mic)).toMatchObject({ ok: false, reason: "weak" });
  });
  it("downsamples to 8 kHz", () => {
    expect(downsampleTo8k(new Float32Array(48000).fill(0.5), 48000).length).toBe(8000);
  });
});

describe("effective delay", () => {
  it("is measured, else system, plus manual", () => {
    expect(effectiveMs(rec())).toBe(0);
    expect(effectiveMs(rec({ systemDelayMs: 1500, manualAdjustMs: -60 }))).toBe(1440);
    expect(effectiveMs(rec({ systemDelayMs: 1500, measuredDelayMs: 1840, manualAdjustMs: 40 }))).toBe(1880);
  });
  it("describes the source", () => {
    expect(describeDelay(rec())).toBe("Playing on: AirPlay Living room · no delay");
    expect(describeDelay(rec({ label: "Snapcast_Stream", kind: "network", measuredDelayMs: 1200, manualAdjustMs: 50 }))).toBe("Playing on: Snapcast_Stream · 1.20 s late (measured)");
    expect(describeDelay(rec({ measuredDelayMs: 1840 }))).toBe("Playing on: AirPlay Living room · 1.84 s late (measured)");
    expect(describeDelay(rec({ systemDelayMs: 1500 }))).toBe("Playing on: AirPlay Living room · 1.50 s late (reported by system)");
  });
  it("reads host answers defensively", () => {
    expect(recordFromHost({ deviceKey: "a", manualAdjustMs: 99999, systemDelayMs: "x" })).toMatchObject({ manualAdjustMs: 2000, systemDelayMs: null });
  });
});

describe("browser store", () => {
  const memory = () => { const m = new Map<string, string>(); return { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v) }; };
  it("keeps one record per output and forgets empty ones", () => {
    const s = memory();
    saveWebRecord(s, { ...rec({ deviceKey: "web:a", kind: "web", measuredDelayMs: 300, measuredAt: 1, manualAdjustMs: 20 }) });
    saveWebRecord(s, { ...rec({ deviceKey: "web:b", kind: "web", manualAdjustMs: -10 }) });
    expect(loadWebRecord(s, "web:a", "A", 100)).toMatchObject({ measuredDelayMs: 300, manualAdjustMs: 20, systemDelayMs: 100 });
    expect(loadWebRecord(s, "web:b", "B", null).manualAdjustMs).toBe(-10);
    saveWebRecord(s, rec({ deviceKey: "web:b", kind: "web" }));
    expect(loadWebRecord(s, "web:b", "B", null).manualAdjustMs).toBe(0);
  });
  it("derives the system part from AudioContext latencies", () => {
    expect(webSystemDelayMs({ outputLatency: 0.18, baseLatency: 0.01 })).toBe(190);
    expect(webSystemDelayMs({ baseLatency: 0.01 })).toBeNull();
  });
});

describe("test sound", () => {
  it.each([50, 500, 2270, 3800])("matches both sweeps at %i ms with reverb and masking", ms => {
    const signal = calibrationSignal(FS), random = lcg(432);
    const mic = Float32Array.from({ length: 8 * FS }, (_, i) => {
      const j = i - ms * 8;
      return 0.05 * ((signal[j] ?? 0) + 0.45 * (signal[j - 337] ?? 0)) + 0.004 * random() + 0.015 * Math.sin(i * 2 * Math.PI * 440 / FS);
    });
    const e = estimateSignal(mic);
    expect(e.ok && Math.abs(e.delayMs - ms) < 3).toBe(true);
  });
  it("rejects inconsistent sweeps and silence", () => {
    const mic = new Float32Array(8 * FS), s = calibrationSignal(FS);
    expect(estimateSignal(mic)).toMatchObject({ reason: "silent" });
    mic.set(s.subarray(0, 12000), 800);
    mic.set(s.subarray(12000), 13600);
    expect(estimateSignal(mic)).toMatchObject({ reason: "ambiguous" });
  });
  it.each([true, false])("restores playback even on error, initially paused %s", async paused => {
    const audio = { paused, currentTime: 17.2, pause() { this.paused = true; }, async play() { this.paused = false; } };
    await expect(withMusicPaused(audio as HTMLMediaElement, async () => {
      expect(audio.paused).toBe(true);
      throw Error("capture failed");
    })).rejects.toThrow("capture failed");
    expect(audio).toMatchObject({ paused, currentTime: 17.2 });
  });
  it("requires HTTPS even on a trusted HTTP origin", () => {
    const win = { isSecureContext: true, navigator: { mediaDevices: { getUserMedia() {} } } };
    expect(canMeasureWithMic({ ...win, location: { protocol: "http:" } })).toBe(false);
    expect(canMeasureWithMic({ ...win, location: { protocol: "https:" } })).toBe(true);
  });
});

it("ignores a louder unrelated music window when the other three agree", () => {
  const { ref, mic } = scenario(2270, 0, 0.05);
  mic.set(ref.subarray(32000 - 400, 48000 - 400));
  const result = estimateDelay(ref, mic);
  expect(result.ok && Math.abs(result.delayMs - 2270) < 1).toBe(true);
});

it("lets clicks measure only an output of this device", () => {
  expect(clicksReachOutput({ tauri: true })).toBe(true);
  // A browser or a connected app playing by itself, and the Android app on its own engine.
  expect(clicksReachOutput({ tauri: false, browserAudio: true })).toBe(true);
  expect(clicksReachOutput({ tauri: false, embedded: true, browserAudio: false })).toBe(true);
  // A remote control of the server's speakers.
  expect(clicksReachOutput({ tauri: false, browserAudio: false })).toBe(false);
});

it("chooses the mixer that owns the audible player", () => {
  expect(nativeDelayOutput({ tauri: true })).toBe(true);
  expect(nativeDelayOutput({ tauri: false, webPlayback: true, browserAudio: false })).toBe(true);
  expect(nativeDelayOutput({ tauri: false, webPlayback: true, browserAudio: true, remoteServer: true })).toBe(true);
  expect(nativeDelayOutput({ tauri: false, webPlayback: true, browserAudio: true })).toBe(false);
});

it("uses one selected Web Audio destination for music and both sweeps and releases the mic", async () => {
  const stop = vi.fn(), setSinkId = vi.fn(), destination = {};
  const node = () => ({ connect: vi.fn(), disconnect: vi.fn() });
  const music = node(), processor = { ...node(), onaudioprocess: null as null | ((event: unknown) => void) };
  const audio = { src: "track", paused: true, volume: 0.4, currentTime: 18, sinkId: "speaker" };
  const samples = new Float32Array(3 * FS);
  const test = {
    ...node(), stop: vi.fn(),
    start() {
      const ref = new Float32Array(8 * FS), mic = new Float32Array(ref.length);
      ref.set(samples, 2000);
      mic.set(samples, 2000 + 2270 * 8);
      processor.onaudioprocess?.({ inputBuffer: { length: ref.length, getChannelData: (i: number) => i ? mic : ref } });
    },
  };
  class Context {
    sampleRate = FS;
    currentTime = 0;
    destination = destination;
    setSinkId = setSinkId;
    async resume() {}
    createMediaStreamSource = node;
    createMediaElementSource = () => music;
    createBufferSource = () => test;
    createBuffer = () => ({ getChannelData: () => samples });
    createScriptProcessor = () => processor;
    createChannelMerger = node;
  }
  vi.stubGlobal("isSecureContext", true);
  vi.stubGlobal("location", { protocol: "https:" });
  vi.stubGlobal("AudioContext", Context);
  vi.stubGlobal("navigator", { mediaDevices: { getUserMedia: async () => ({ getTracks: () => [{ stop }] }) } });
  try {
    const result = await measureInBrowser(audio as HTMLMediaElement);
    expect(result.ok && Math.abs(result.delayMs - 2270) < 1).toBe(true);
    expect(setSinkId).toHaveBeenCalledWith("speaker");
    expect(music.connect).toHaveBeenCalledWith(destination);
    expect(test.connect).toHaveBeenCalledWith(destination);
    expect(stop).toHaveBeenCalledOnce();
    expect(audio).toMatchObject({ paused: true, currentTime: 18 });
  } finally { vi.unstubAllGlobals(); }
});

it("does not undo a user pause made while calibration holds playback", async () => {
  const audio = { paused: false, currentTime: 9, pause() { this.paused = true; }, play: vi.fn() };
  await withMusicPaused(audio as unknown as HTMLMediaElement, async () => undefined, () => false);
  expect(audio.play).not.toHaveBeenCalled();
});

describe("acceptBlockReason", () => {
  it("requires a successful lookup and a matching non-empty device key", async () => {
    const { acceptBlockReason } = await import("./output-delay");
    expect(acceptBlockReason("a", false, "a")).toMatch(/confirm/);
    expect(acceptBlockReason("", true, "a")).toMatch(/identified/);
    expect(acceptBlockReason("a", true, "")).toMatch(/identified/);
    expect(acceptBlockReason("a", true, undefined)).toMatch(/identified/);
    expect(acceptBlockReason("a", true, "b")).toMatch(/changed/);
    expect(acceptBlockReason("a", true, "a")).toBeNull();
  });
});

describe("heard position", () => {
  it("is the engine position less the delay", () => {
    expect(heardPosition(62, 2000)).toBe(60);
    expect(heardPosition(1, 2000)).toBe(0);
  });
  it("holds at a requested time until the delayed sound reaches it, so a small forward step never goes backward", () => {
    expect(heardPosition(60.1, 2000, 60.1)).toBe(60.1);
    expect(heardPosition(61, 2000, 60.1)).toBe(60.1);
    expect(heardPosition(63, 2000, 60.1)).toBe(61);
  });
  it("ignores a request the engine has not applied, or has moved well before", () => {
    expect(heardPosition(30, 2000, 90)).toBe(28);
  });
});
