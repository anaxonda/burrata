import { describe, expect, it } from "vitest";
import { CLICK_OFFSETS_MS, estimateClickDelay, estimateTapDelay, periodicBeats, TAP_ANTICIPATION_MS, TAP_UNEVEN_MESSAGE } from "./tap-delay";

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
  const heard = (delay: number, jitter: number, seed: number, from = 0, to = CLICK_OFFSETS_MS.length) => {
    const rnd = lcg(seed);
    return CLICK_OFFSETS_MS.slice(from, to).map((at) => 9000 + at + delay - TAP_ANTICIPATION_MS + rnd() * 2 * jitter);
  };
  it.each([0, 40, 150, 780, 1000, 1560, 2000, 2340, 2950])("finds a %i ms delay without knowing anything about the output", (delay) => {
    for (let seed = 1; seed <= 20; seed++) {
      const r = estimateClickDelay(heard(delay, 35, seed), 9000);
      expect(r.ok && Math.abs(r.delayMs - delay) < 25).toBe(true);
    }
  });
  it("survives late starts, missed taps and a late change of speed", () => {
    const t = heard(2011, 20, 5);
    t[9]! += 120; t[10]! += 60;
    const r = estimateClickDelay(t.filter((_, i) => ![0, 1, 2, 6, 13].includes(i)), 9000);
    expect(r.ok && Math.abs(r.delayMs - 2011) < 25).toBe(true);
  });
  it("never picks a wrong delay when only one of the two speeds was tapped", () => {
    for (const [from, to] of [[0, 9], [9, 18]] as const) for (const delay of [0, 700, 2000]) {
      const r = estimateClickDelay(heard(delay, 15, 2, from, to), 9000);
      expect(!r.ok || Math.abs(r.delayMs - delay) < 25).toBe(true);
    }
  });
});
