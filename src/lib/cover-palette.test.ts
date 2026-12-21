import { describe, expect, it } from "vitest";
import { contrastRatio, ensureContrast, paletteFromPixels, rgbToHsl } from "./cover-palette";
import { amplitudeAt, tileSignature, waveformGain, TILE_SECONDS } from "./beat-strip-render";

const solid = (rgb: [number, number, number], n = 64) => Array.from({ length: n }, () => [...rgb, 255]).flat();
const hexRgb = (h: string): [number, number, number] => { const n = parseInt(h.slice(1), 16); return [(n >> 16) & 255, (n >> 8) & 255, n & 255]; };

describe("cover palette", () => {
  it("takes the accent hue from the cover and keeps it readable on dark and light glass", () => {
    for (const cover of [[230, 120, 40], [40, 120, 230], [250, 235, 120], [120, 30, 140]] as [number, number, number][]) {
      const p = paletteFromPixels(solid(cover));
      expect(contrastRatio(hexRgb(p.accent), [18, 18, 24])).toBeGreaterThanOrEqual(7);
      expect(contrastRatio(hexRgb(p.accentLight), [246, 244, 241])).toBeGreaterThanOrEqual(4.5);
      const dh = Math.abs(rgbToHsl(hexRgb(p.accent))[0] - rgbToHsl(cover)[0]);
      expect(Math.min(dh, 360 - dh)).toBeLessThan(20);
    }
  });
  it("a small saturated detail beats a large grey area", () => {
    const px = [...solid([120, 120, 120], 90), ...solid([30, 160, 220], 10)];
    expect(rgbToHsl(hexRgb(paletteFromPixels(px).accent))[0]).toBeGreaterThan(180);
  });
  it("falls back to a muted warm neutral for grey or missing covers", () => {
    const p = paletteFromPixels(solid([128, 128, 128]));
    expect(rgbToHsl(hexRgb(p.accent))[1]).toBeLessThan(0.3);
    expect(paletteFromPixels([]).accent).toMatch(/^#[0-9a-f]{6}$/);
  });
  it("ensureContrast reaches the target or gives up at the lightness limit", () => {
    expect(contrastRatio(ensureContrast([60, 0.9, 0.2], [18, 18, 24], 7, "lighter"), [18, 18, 24])).toBeGreaterThanOrEqual(7);
  });
});

describe("strip waveform maths", () => {
  const wf = { generation: 1, trackId: "t", durationSeconds: 10, source: "local-analysis" as const, complete: true, bins: [{ min: -0.2, max: 0.2 }, { min: -0.6, max: 0.5 }, null, { min: -1, max: 0.9 }, { min: -0.1, max: 0.1 }] };
  it("interpolates between bin centres and reports unobserved audio as null", () => {
    expect(amplitudeAt(wf, 1)).toBeCloseTo(0.2, 6); // centre of bin 0
    expect(amplitudeAt(wf, 3)).toBeCloseTo(0.6, 6);
    expect(amplitudeAt(wf, 3 + 1)).toBeCloseTo(0.3, 6); // halfway to the missing bin: only one neighbour, fades
    expect(amplitudeAt(wf, -1)).toBeNull(); expect(amplitudeAt(wf, 11)).toBeNull();
    expect(amplitudeAt({ ...wf, bins: [null, null] }, 3)).toBeNull();
  });
  it("gain lifts quiet files within bounds and signatures change only when observed bins change", () => {
    expect(waveformGain(wf)).toBe(1);
    expect(waveformGain({ ...wf, bins: [{ min: -0.1, max: 0.1 }] })).toBe(4);
    expect(waveformGain(null)).toBe(1);
    const a = tileSignature(wf, 0), b = tileSignature({ ...wf, bins: [...wf.bins.slice(0, 2), { min: -0.3, max: 0.3 }, ...wf.bins.slice(3)] }, 0);
    expect(a).not.toBe(b);
    // Same coverage, different amplitudes (a better analysis) still changes the signature.
    const louder = tileSignature({ ...wf, bins: wf.bins.map(b => b ? { min: b.min * 0.5, max: b.max * 0.5 } : b) }, 0);
    expect(louder).not.toBe(a);
    expect(louder.split("/").slice(0, 2)).toEqual(a.split("/").slice(0, 2));
    expect(TILE_SECONDS).toBeGreaterThan(0);
  });
});
