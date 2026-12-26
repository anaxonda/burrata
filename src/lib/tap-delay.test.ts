import { describe, expect, it } from "vitest";
import { CLICK_OFFSETS_MS, CLICKS_PER_ACCENT, estimateClickDelay, estimateTapDelay, periodicBeats, TAP_ANTICIPATION_MS, TAP_HIGH_CLICKS_MESSAGE, TAP_UNEVEN_MESSAGE } from "./tap-delay";

function lcg(seed: number) { let s = seed >>> 0; return () => { s = (Math.imul(s, 1664525) + 1013904223) >>> 0; return s / 2 ** 32 - 0.5; }; }
/** Taps for a listener who hears the beat `delay` ms late and taps `early` ms before what they hear. */
function taps(count: number, period: number, delay: number, jitter: number, early = TAP_ANTICIPATION_MS, seed = 3) {
  const rnd = lcg(seed);
  return Array.from({ length: count }, (_, k) => 5000 + k * period + delay - early + rnd() * 2 * jitter);
}
const beats = periodicBeats(0, 500);

describe("estimateTapDelay", () => {
  it.each([0, 120, 210, 240])("recovers a %i ms delay with jitter and the habitual early tap", (delay) => {
    const r = estimateTapDelay(taps(12, 500, delay, 15), beats, 500, 0);
    expect(r.ok && Math.abs(r.delayMs - delay) < 12).toBe(true);
  });
  it("finds a long AirPlay delay from the system prior, beyond half a beat when the prior is within half a beat", () => {
    const r = estimateTapDelay(taps(12, 500, 1840, 15), beats, 500, 1700);
    expect(r.ok && Math.abs(r.delayMs - 1840) < 12).toBe(true);
  });
  it("discards slips (missed or doubled taps) but keeps the rest", () => {
    const t = taps(12, 500, 180, 10);
    t[2] += 190; t[7] -= 170;
    const r = estimateTapDelay(t, beats, 500, 0);
    expect(r.ok && r.kept === 10 && Math.abs(r.delayMs - 180) < 12).toBe(true);
  });
  it("refuses uneven taps and too few taps", () => {
    expect(estimateTapDelay(taps(12, 500, 180, 120), beats, 500, 0)).toMatchObject({ ok: false, message: TAP_UNEVEN_MESSAGE });
    expect(estimateTapDelay(taps(6, 500, 180, 5), beats, 500, 0)).toMatchObject({ ok: false });
  });
  it("never reports a negative delay", () => {
    const r = estimateTapDelay(taps(12, 500, 0, 2, 60), beats, 500, 0);
    expect(r.ok && r.delayMs >= 0).toBe(true);
  });
});

describe("estimateClickDelay", () => {
  const heard = (delay: number, jitter: number, seed: number, every = CLICKS_PER_ACCENT) => {
    const rnd = lcg(seed);
    return CLICK_OFFSETS_MS.filter((_, i) => i % every === 0).map((at) => 9000 + at + delay - TAP_ANTICIPATION_MS + rnd() * 2 * jitter);
  };
  it("keeps one steady speed", () => {
    expect(new Set(CLICK_OFFSETS_MS.slice(1).map((at, i) => at - CLICK_OFFSETS_MS[i]!)).size).toBe(1);
  });
  it.each([0, 40, 150, 700, 1400, 2000, 2340, 2550])("finds a %i ms delay without knowing anything about the output", (delay) => {
    for (let seed = 1; seed <= 20; seed++) {
      const r = estimateClickDelay(heard(delay, 35, seed), 9000);
      expect(r.ok && Math.abs(r.delayMs - delay) < 30).toBe(true);
    }
  });
  it("survives a missed first click and a slip", () => {
    const t = heard(2011, 20, 5).slice(1);
    t[3]! += 180;
    const r = estimateClickDelay(t, 9000);
    expect(r.ok && Math.abs(r.delayMs - 2011) < 30).toBe(true);
  });
  it("accepts taps on every click on a wired output, and asks for the high clicks where the delay is unknown", () => {
    const every = heard(60, 20, 4, 1);
    const wired = estimateClickDelay(every, 9000, 0);
    expect(wired.ok && Math.abs(wired.delayMs - 60) < 30).toBe(true);
    expect(estimateClickDelay(every, 9000)).toMatchObject({ ok: false, message: TAP_HIGH_CLICKS_MESSAGE });
  });
  it("refuses uneven and too few taps", () => {
    expect(estimateClickDelay(heard(200, 260, 7), 9000)).toMatchObject({ ok: false, message: TAP_UNEVEN_MESSAGE });
    expect(estimateClickDelay(heard(200, 5, 7).slice(0, 4), 9000)).toMatchObject({ ok: false });
  });
});
